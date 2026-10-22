//! Claude Code sessions as reported by hooks (`xmcp hook`), kept in the global DB.

use super::{NOW, Result, Store, crew};
use rusqlite::{OptionalExtension, Row, params};

str_enum! {
    pub enum SessionKind {
        Start = "start",
        Prompt = "prompt",
        Tool = "tool",
        Stop = "stop",
        End = "end",
        /// xmcp memory_write seen in a tool call
        Write = "write",
        /// xmcp memory_get/list/search seen in a tool call
        Read = "read",
    }
}

str_enum! {
    /// Where a session is, as last reported by its hooks.
    pub enum SessionState {
        Working = "working",
        /// Waiting for the user (Stop or Notification).
        Idle = "idle",
        Ended = "ended",
    }
}

impl SessionKind {
    /// The state a session is in after this observation.
    pub fn state(self) -> SessionState {
        match self {
            SessionKind::Stop => SessionState::Idle,
            SessionKind::End => SessionState::Ended,
            SessionKind::Start
            | SessionKind::Prompt
            | SessionKind::Tool
            | SessionKind::Write
            | SessionKind::Read => SessionState::Working,
        }
    }
}

/// One hook observation to record.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionUpdate {
    pub session_id: String,
    /// The session's cwd; stored as `project` the first time a session is seen.
    pub project: String,
    pub kind: SessionKind,
    /// Task (prompt) or action (tool) summary.
    pub text: Option<String>,
    /// Write events: whether a new memory was created.
    pub created: Option<bool>,
    /// Project key (canonical project root) for the session's agent; `None` uses `project`.
    pub root: Option<String>,
    /// The `claude` process running the session.
    pub claude_pid: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub id: String,
    pub project: String,
    pub started_at: String,
    pub last_seen: String,
    pub task: Option<String>,
    pub action: Option<String>,
    pub state: SessionState,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionEvent {
    pub id: i64,
    pub ts: String,
    pub session_id: String,
    pub kind: Option<SessionKind>,
    pub text: Option<String>,
    pub created: Option<bool>,
}

const SESSION_COLS: &str = "id, project, started_at, last_seen, task, action, state";

fn session_from_row(r: &Row) -> rusqlite::Result<Session> {
    Ok(Session {
        id: r.get(0)?,
        project: r.get(1)?,
        started_at: r.get(2)?,
        last_seen: r.get(3)?,
        task: r.get(4)?,
        action: r.get(5)?,
        state: {
            let s: String = r.get(6)?;
            // Unknown states (a newer build) read as working.
            SessionState::parse(&s).unwrap_or(SessionState::Working)
        },
    })
}

fn event_from_row(r: &Row) -> rusqlite::Result<SessionEvent> {
    let kind: String = r.get(3)?;
    Ok(SessionEvent {
        id: r.get(0)?,
        ts: r.get(1)?,
        session_id: r.get(2)?,
        kind: SessionKind::parse(&kind),
        text: r.get(4)?,
        created: r.get(5)?,
    })
}

impl Store {
    /// Apply one hook observation: upsert the session, move its state and log the event.
    pub fn record_session_event(&mut self, u: &SessionUpdate) -> Result<()> {
        let tx = self.write_tx()?;
        tx.execute(
            &format!(
                "INSERT INTO sessions (id, project, started_at, last_seen, state)
                 VALUES (?1, ?2, {NOW}, {NOW}, ?3)
                 ON CONFLICT(id) DO UPDATE SET last_seen = {NOW}"
            ),
            params![u.session_id, u.project, SessionState::Working.as_str()],
        )?;
        let text = match u.kind {
            SessionKind::Prompt => ", task = ?2, action = NULL",
            SessionKind::Tool => ", action = ?2",
            _ => "",
        };
        // ?2 is bound for every kind; statements that don't use it ignore it.
        tx.execute(
            &format!("UPDATE sessions SET state = ?3{text} WHERE id = ?1 AND ?2 IS ?2"),
            params![u.session_id, u.text, u.kind.state().as_str()],
        )?;
        tx.execute(
            &format!(
                "INSERT INTO session_events (ts, session_id, kind, text, created) VALUES ({NOW}, ?1, ?2, ?3, ?4)"
            ),
            params![u.session_id, u.kind.as_str(), u.text, u.created],
        )?;
        crew::record(&tx, u)?;
        tx.commit()?;
        Ok(())
    }

    pub fn session(&self, id: &str) -> Result<Option<Session>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {SESSION_COLS} FROM sessions WHERE id = ?1"),
                [id],
                session_from_row,
            )
            .optional()?)
    }

    /// Sessions not ended and seen within `max_idle_minutes`, oldest first.
    pub fn sessions_active(&self, max_idle_minutes: u32) -> Result<Vec<Session>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SESSION_COLS} FROM sessions
             WHERE state != ?2 AND (julianday('now') - julianday(last_seen)) * 1440 < ?1
             ORDER BY started_at, id"
        ))?;
        let rows = stmt.query_map(
            params![max_idle_minutes, SessionState::Ended.as_str()],
            session_from_row,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest `limit` hook observations of one session, oldest first.
    pub fn session_events_for(&self, session: &str, limit: u32) -> Result<Vec<SessionEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts, session_id, kind, text, created FROM session_events
             WHERE session_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![session, limit], event_from_row)?;
        let mut out: Vec<SessionEvent> = rows.collect::<rusqlite::Result<_>>()?;
        out.reverse();
        Ok(out)
    }

    /// RFC 3339 time `secs` seconds ago, comparable with stored timestamps.
    pub fn ts_ago(&self, secs: u64) -> Result<String> {
        Ok(self.conn.query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?1)",
            [format!("-{secs} seconds")],
            |r| r.get(0),
        )?)
    }

    pub fn session_events_since(&self, after: i64, limit: u32) -> Result<Vec<SessionEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts, session_id, kind, text, created FROM session_events
             WHERE id > ?1 ORDER BY id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after, limit], event_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest `limit` events, oldest first, each with its session's project.
    pub fn session_history(&self, limit: u32) -> Result<Vec<(SessionEvent, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT * FROM (
               SELECT e.id, e.ts, e.session_id, e.kind, e.text, e.created, s.project
               FROM session_events e JOIN sessions s ON s.id = e.session_id
               ORDER BY e.id DESC LIMIT ?1)
             ORDER BY id",
        )?;
        let rows = stmt.query_map([limit], |r| Ok((event_from_row(r)?, r.get(6)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn max_session_event_id(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM session_events", [], |r| {
                r.get(0)
            })?)
    }

    /// Memories created by hook-observed writes.
    pub fn created_session_writes(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM session_events WHERE kind = ?1 AND created = 1",
            [SessionKind::Write.as_str()],
            |r| r.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::AgentStatus;
    use crate::store::tests::temp_store;

    fn up(kind: SessionKind, text: Option<&str>) -> SessionUpdate {
        SessionUpdate {
            session_id: "s-1".into(),
            project: "/r/proj".into(),
            kind,
            text: text.map(String::from),
            created: None,
            root: Some("/r/proj".into()),
            claude_pid: Some(99),
        }
    }

    #[test]
    fn hook_events_drive_crew_row() {
        let (_d, mut s) = temp_store();
        s.record_session_event(&up(SessionKind::Start, None))
            .unwrap();
        let m = s.crew_get("s-1").unwrap().unwrap();
        assert_eq!(
            (
                m.handle.as_str(),
                m.project.as_str(),
                m.status,
                m.claude_pid
            ),
            ("s1", "/r/proj", AgentStatus::Waiting, Some(99))
        );
        s.record_session_event(&up(SessionKind::Prompt, Some("fix auth")))
            .unwrap();
        let m = s.crew_get("s-1").unwrap().unwrap();
        assert_eq!(
            (m.status, m.task.as_deref()),
            (AgentStatus::Working, Some("fix auth"))
        );
    }

    #[test]
    fn done_survives_the_end_of_the_turn() {
        let (_d, mut s) = temp_store();
        s.record_session_event(&up(SessionKind::Prompt, Some("a")))
            .unwrap();
        s.crew_set_status("s-1", AgentStatus::Done, None).unwrap();
        s.record_session_event(&up(SessionKind::Tool, Some("x")))
            .unwrap();
        s.record_session_event(&up(SessionKind::Stop, None))
            .unwrap();
        let m = s.crew_get("s-1").unwrap().unwrap();
        assert_eq!(m.status, AgentStatus::Done);
        assert!(m.ended_at.is_some());
    }

    #[test]
    fn ended_session_revives_with_same_handle() {
        let (_d, mut s) = temp_store();
        s.record_session_event(&up(SessionKind::Prompt, Some("a")))
            .unwrap();
        s.record_session_event(&up(SessionKind::End, None)).unwrap();
        let m = s.crew_get("s-1").unwrap().unwrap();
        assert_eq!(m.status, AgentStatus::Ended);
        assert!(m.ended_at.is_some());
        s.record_session_event(&up(SessionKind::Prompt, Some("b")))
            .unwrap();
        let m = s.crew_get("s-1").unwrap().unwrap();
        assert_eq!(
            (m.status, m.ended_at, m.handle.as_str()),
            (AgentStatus::Working, None, "s1")
        );
    }

    #[test]
    fn first_event_creates_working_session() {
        let (_d, mut s) = temp_store();
        s.record_session_event(&up(SessionKind::Start, None))
            .unwrap();
        let x = s.session("s-1").unwrap().unwrap();
        assert_eq!(
            (x.project.as_str(), x.state),
            ("/r/proj", SessionState::Working)
        );
        assert_eq!((x.task, x.action), (None, None));
    }

    #[test]
    fn prompt_sets_task_and_clears_action() {
        let (_d, mut s) = temp_store();
        s.record_session_event(&up(SessionKind::Tool, Some("Bash ls")))
            .unwrap();
        s.record_session_event(&up(SessionKind::Prompt, Some("fix auth")))
            .unwrap();
        let x = s.session("s-1").unwrap().unwrap();
        assert_eq!(
            (x.task.as_deref(), x.action.as_deref()),
            (Some("fix auth"), None)
        );
    }

    #[test]
    fn tool_sets_action_keeps_task() {
        let (_d, mut s) = temp_store();
        s.record_session_event(&up(SessionKind::Prompt, Some("fix auth")))
            .unwrap();
        s.record_session_event(&up(SessionKind::Tool, Some("Edit src/a.rs")))
            .unwrap();
        let x = s.session("s-1").unwrap().unwrap();
        assert_eq!(
            (x.task.as_deref(), x.action.as_deref()),
            (Some("fix auth"), Some("Edit src/a.rs"))
        );
    }

    #[test]
    fn stop_idles_end_ends_and_prompt_revives() {
        let (_d, mut s) = temp_store();
        let state = |s: &Store| s.session("s-1").unwrap().unwrap().state;
        s.record_session_event(&up(SessionKind::Stop, None))
            .unwrap();
        assert_eq!(state(&s), SessionState::Idle);
        s.record_session_event(&up(SessionKind::Prompt, Some("again")))
            .unwrap();
        assert_eq!(state(&s), SessionState::Working);
        s.record_session_event(&up(SessionKind::End, None)).unwrap();
        assert_eq!(state(&s), SessionState::Ended);
    }

    #[test]
    fn project_is_kept_from_first_sight() {
        let (_d, mut s) = temp_store();
        s.record_session_event(&up(SessionKind::Start, None))
            .unwrap();
        let mut moved = up(SessionKind::Tool, Some("Bash cd"));
        moved.project = "/elsewhere".into();
        s.record_session_event(&moved).unwrap();
        assert_eq!(s.session("s-1").unwrap().unwrap().project, "/r/proj");
    }

    #[test]
    fn history_is_newest_events_oldest_first_with_project() {
        let (_d, mut s) = temp_store();
        s.record_session_event(&up(SessionKind::Prompt, Some("one")))
            .unwrap();
        let mut b = up(SessionKind::Tool, Some("two"));
        b.session_id = "s-2".into();
        b.project = "/r/other".into();
        s.record_session_event(&b).unwrap();
        s.record_session_event(&up(SessionKind::Stop, Some("three")))
            .unwrap();
        let got: Vec<_> = s
            .session_history(2)
            .unwrap()
            .into_iter()
            .map(|(e, p)| (e.text.unwrap(), p))
            .collect();
        assert_eq!(
            got,
            vec![
                ("two".to_string(), "/r/other".to_string()),
                ("three".to_string(), "/r/proj".to_string()),
            ]
        );
    }

    #[test]
    fn events_since_cursor_and_created_count() {
        let (_d, mut s) = temp_store();
        s.record_session_event(&up(SessionKind::Start, None))
            .unwrap();
        let mut w = up(SessionKind::Write, None);
        w.created = Some(true);
        s.record_session_event(&w).unwrap();
        w.created = Some(false);
        s.record_session_event(&w).unwrap();
        assert_eq!(s.max_session_event_id().unwrap(), 3);
        let evs = s.session_events_since(1, 10).unwrap();
        assert_eq!(
            evs.iter().map(|e| e.kind).collect::<Vec<_>>(),
            vec![Some(SessionKind::Write); 2]
        );
        assert_eq!(evs[0].created, Some(true));
        assert_eq!(s.created_session_writes().unwrap(), 1);
    }

    #[test]
    fn active_excludes_ended_and_stale() {
        let (_d, mut s) = temp_store();
        s.record_session_event(&up(SessionKind::Start, None))
            .unwrap();
        let mut other = up(SessionKind::Start, None);
        other.session_id = "s-2".into();
        s.record_session_event(&other).unwrap();
        other.kind = SessionKind::End;
        s.record_session_event(&other).unwrap();
        s.record_session_event(&{
            let mut u = up(SessionKind::Start, None);
            u.session_id = "s-3".into();
            u
        })
        .unwrap();
        s.conn
            .execute(
                "UPDATE sessions SET last_seen = '2000-01-01T00:00:00.000Z' WHERE id = 's-3'",
                [],
            )
            .unwrap();
        let ids: Vec<String> = s
            .sessions_active(30)
            .unwrap()
            .into_iter()
            .map(|x| x.id)
            .collect();
        assert_eq!(ids, vec!["s-1"]);
    }
}
