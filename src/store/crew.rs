//! Agents: one row per Claude Code session, with a short handle and a status.

use super::{NOW, Result, Store, StoreError};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef};
use rusqlite::{OptionalExtension, Row, ToSql, params};
use serde::{Deserialize, Serialize};

str_enum! {
    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[cfg_attr(feature = "mcp", derive(schemars::JsonSchema))]
    pub enum AgentStatus {
        Starting = "starting",
        Working = "working",
        /// Waiting on you.
        Waiting = "waiting",
        NeedsApproval = "needs_approval",
        Blocked = "blocked",
        /// A spawned agent between turns.
        Idle = "idle",
        Done = "done",
        Failed = "failed",
        Ended = "ended",
    }
}

impl AgentStatus {
    /// Still running: everything but `done`, `failed` and `ended`.
    pub fn is_live(self) -> bool {
        !matches!(
            self,
            AgentStatus::Done | AgentStatus::Failed | AgentStatus::Ended
        )
    }
}

impl ToSql for AgentStatus {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for AgentStatus {
    fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
        let s = v.as_str()?;
        AgentStatus::parse(s)
            .ok_or_else(|| FromSqlError::Other(format!("unknown status {s:?}").into()))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CrewMember {
    pub session_id: String,
    pub handle: String,
    /// Project key: the canonical project root.
    pub project: String,
    pub ticket: Option<String>,
    /// Started by xmcp.
    pub spawned: bool,
    /// Parent agent's session id.
    pub parent: Option<String>,
    pub depth: i64,
    pub claude_pid: Option<i64>,
    pub status: AgentStatus,
    pub status_reason: Option<String>,
    pub task: Option<String>,
    pub started_at: String,
    pub last_seen: String,
    pub ended_at: Option<String>,
}

/// `crew_list` filter. With no `status` and not `all`, only live agents.
#[derive(Debug, Clone, Default)]
pub struct CrewFilter {
    pub project: Option<String>,
    pub status: Option<AgentStatus>,
    /// Every status, ended included.
    pub all: bool,
}

/// An agent's handle: the session id's first 6 alphanumerics, lowercased,
/// lengthened one character at a time while `taken`.
pub(crate) fn handle_for(session_id: &str, taken: impl Fn(&str) -> bool) -> String {
    let alnum: String = session_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let shortest = alnum.len().min(6);
    if let Some(h) = (shortest..=alnum.len())
        .map(|n| &alnum[..n])
        .find(|h| !h.is_empty() && !taken(h))
    {
        return h.to_string();
    }
    (2..)
        .map(|i| format!("{alnum}{i}"))
        .find(|h| !taken(h))
        .expect("some suffix is free")
}

const CREW_COLS: &str = "session_id, handle, project, ticket, spawned, parent, depth, claude_pid, \
                         status, status_reason, task, started_at, last_seen, ended_at";

fn crew_from_row(r: &Row) -> rusqlite::Result<CrewMember> {
    Ok(CrewMember {
        session_id: r.get(0)?,
        handle: r.get(1)?,
        project: r.get(2)?,
        ticket: r.get(3)?,
        spawned: r.get(4)?,
        parent: r.get(5)?,
        depth: r.get(6)?,
        claude_pid: r.get(7)?,
        status: r.get(8)?,
        status_reason: r.get(9)?,
        task: r.get(10)?,
        started_at: r.get(11)?,
        last_seen: r.get(12)?,
        ended_at: r.get(13)?,
    })
}

pub(crate) fn crew_get(
    conn: &rusqlite::Connection,
    session_id: &str,
) -> Result<Option<CrewMember>> {
    Ok(conn
        .query_row(
            &format!("SELECT {CREW_COLS} FROM crew WHERE session_id = ?1"),
            [session_id],
            crew_from_row,
        )
        .optional()?)
}

/// A free handle for `session_id`, checked against every existing row.
pub(crate) fn free_handle(conn: &rusqlite::Connection, session_id: &str) -> Result<String> {
    // A query error counts as taken; the insert's UNIQUE constraint is the backstop.
    let taken = |h: &str| {
        conn.prepare_cached("SELECT 1 FROM crew WHERE handle = ?1")
            .and_then(|mut s| s.exists([h]))
            .unwrap_or(true)
    };
    Ok(handle_for(session_id, taken))
}

impl Store {
    pub fn crew_get(&self, session_id: &str) -> Result<Option<CrewMember>> {
        crew_get(&self.conn, session_id)
    }

    /// Look up an agent by handle; a leading `@` is ignored.
    pub fn crew_by_handle(&self, handle: &str) -> Result<Option<CrewMember>> {
        let handle = handle.strip_prefix('@').unwrap_or(handle);
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {CREW_COLS} FROM crew WHERE handle = ?1"),
                [handle],
                crew_from_row,
            )
            .optional()?)
    }

    /// The most recently seen live agent run by this `claude` process.
    pub fn crew_by_claude_pid(&self, pid: i64) -> Result<Option<CrewMember>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CREW_COLS} FROM crew WHERE claude_pid = ?1 ORDER BY last_seen DESC, rowid DESC"
        ))?;
        let rows = stmt.query_map([pid], crew_from_row)?;
        for m in rows {
            let m = m?;
            if m.status.is_live() {
                return Ok(Some(m));
            }
        }
        Ok(None)
    }

    /// Newest first, at most 200.
    pub fn crew_list(&self, f: &CrewFilter) -> Result<Vec<CrewMember>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CREW_COLS} FROM crew WHERE ?1 IS NULL OR project = ?1
             ORDER BY last_seen DESC, rowid DESC"
        ))?;
        let rows = stmt.query_map([&f.project], crew_from_row)?;
        let mut out = vec![];
        for m in rows {
            let m = m?;
            let keep = match f.status {
                Some(s) => m.status == s,
                None => f.all || m.status.is_live(),
            };
            if keep {
                out.push(m);
            }
            if out.len() == 200 {
                break;
            }
        }
        Ok(out)
    }

    /// This session's row, inserted as `working` if missing; an existing row is returned as is.
    pub fn crew_ensure(
        &mut self,
        session_id: &str,
        project: &str,
        claude_pid: Option<i64>,
    ) -> Result<CrewMember> {
        let tx = self.write_tx()?;
        if let Some(m) = crew_get(&tx, session_id)? {
            return Ok(m);
        }
        let handle = free_handle(&tx, session_id)?;
        tx.execute(
            &format!(
                "INSERT INTO crew (session_id, handle, project, claude_pid, status, started_at, last_seen)
                 VALUES (?1, ?2, ?3, ?4, ?5, {NOW}, {NOW})"
            ),
            params![session_id, handle, project, claude_pid, AgentStatus::Working],
        )?;
        let m = crew_get(&tx, session_id)?.expect("just inserted");
        tx.commit()?;
        Ok(m)
    }

    /// Set an agent's status; `reason` replaces (or, if `None`, clears) the old one.
    pub fn crew_set_status(
        &mut self,
        session_id: &str,
        status: AgentStatus,
        reason: Option<&str>,
    ) -> Result<CrewMember> {
        let tx = self.write_tx()?;
        let n = tx.execute(
            &format!(
                "UPDATE crew SET status = ?2, status_reason = ?3, last_seen = {NOW},
                 ended_at = CASE WHEN ?4 THEN COALESCE(ended_at, {NOW}) ELSE NULL END
                 WHERE session_id = ?1"
            ),
            params![session_id, status, reason, !status.is_live()],
        )?;
        if n == 0 {
            return Err(StoreError::UnknownAgent(session_id.to_string()));
        }
        let m = crew_get(&tx, session_id)?.expect("just updated");
        tx.commit()?;
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::StoreError;
    use crate::store::tests::temp_store;

    #[test]
    fn handle_is_first_six_alnum_lowercased_and_grows_on_collision() {
        assert_eq!(handle_for("4F2B-9c1d-77", |_| false), "4f2b9c");
        assert_eq!(handle_for("4f2b9c1d", |h| h == "4f2b9c"), "4f2b9c1");
        assert_eq!(handle_for("ab", |_| false), "ab");
        // every prefix taken: falls back to a numeric suffix
        assert_eq!(handle_for("ab", |h| h == "ab"), "ab2");
    }

    #[test]
    fn ensure_inserts_once_then_returns_existing() {
        let (_d, mut s) = temp_store();
        let a = s.crew_ensure("aaaaaa11-x", "/r/p", Some(42)).unwrap();
        assert_eq!(
            (a.handle.as_str(), a.status, a.depth, a.spawned),
            ("aaaaaa", AgentStatus::Working, 0, false)
        );
        let b = s.crew_ensure("aaaaaa11-x", "/other", None).unwrap();
        assert_eq!(b.project, "/r/p");
        let c = s.crew_ensure("aaaaaa22-y", "/r/p", None).unwrap();
        assert_eq!(c.handle, "aaaaaa2");
    }

    #[test]
    fn set_status_records_reason_and_unknown_agent_errors() {
        let (_d, mut s) = temp_store();
        s.crew_ensure("bbbbbb11", "/r/p", None).unwrap();
        let m = s
            .crew_set_status("bbbbbb11", AgentStatus::Blocked, Some("waiting on @aaaaaa"))
            .unwrap();
        assert_eq!(
            (m.status, m.status_reason.as_deref()),
            (AgentStatus::Blocked, Some("waiting on @aaaaaa"))
        );
        let m = s
            .crew_set_status("bbbbbb11", AgentStatus::Working, None)
            .unwrap();
        assert_eq!(m.status_reason, None);
        assert!(matches!(
            s.crew_set_status("nope", AgentStatus::Working, None),
            Err(StoreError::UnknownAgent(_))
        ));
    }

    #[test]
    fn list_filters_project_and_live_by_default() {
        let (_d, mut s) = temp_store();
        s.crew_ensure("aaaaaa11", "/r/p", None).unwrap();
        s.crew_ensure("bbbbbb11", "/r/p", None).unwrap();
        s.crew_ensure("cccccc11", "/r/q", None).unwrap();
        s.crew_set_status("bbbbbb11", AgentStatus::Ended, None)
            .unwrap();
        let f = CrewFilter {
            project: Some("/r/p".into()),
            ..Default::default()
        };
        let live: Vec<_> = s
            .crew_list(&f)
            .unwrap()
            .into_iter()
            .map(|m| m.handle)
            .collect();
        assert_eq!(live, ["aaaaaa"]);
        let f = CrewFilter {
            project: Some("/r/p".into()),
            status: Some(AgentStatus::Ended),
            ..Default::default()
        };
        assert_eq!(s.crew_list(&f).unwrap()[0].handle, "bbbbbb");
        let f = CrewFilter {
            all: true,
            ..Default::default()
        };
        assert_eq!(s.crew_list(&f).unwrap().len(), 3);
    }

    #[test]
    fn by_handle_and_by_pid() {
        let (_d, mut s) = temp_store();
        s.crew_ensure("aaaaaa11", "/r/p", Some(7)).unwrap();
        assert_eq!(
            s.crew_by_handle("@aaaaaa").unwrap().unwrap().session_id,
            "aaaaaa11"
        );
        assert_eq!(
            s.crew_by_claude_pid(7).unwrap().unwrap().session_id,
            "aaaaaa11"
        );
        s.crew_set_status("aaaaaa11", AgentStatus::Ended, None)
            .unwrap();
        assert_eq!(s.crew_by_claude_pid(7).unwrap(), None); // live only
    }
}
