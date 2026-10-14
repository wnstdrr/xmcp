use super::{NOW, Result, Store};
use crate::pid::pid_alive;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Connect,
    Disconnect,
    Write,
    Read,
    Search,
    List,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::Connect => "connect",
            EventKind::Disconnect => "disconnect",
            EventKind::Write => "write",
            EventKind::Read => "read",
            EventKind::Search => "search",
            EventKind::List => "list",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "connect" => EventKind::Connect,
            "disconnect" => EventKind::Disconnect,
            "write" => EventKind::Write,
            "read" => EventKind::Read,
            "search" => EventKind::Search,
            "list" => EventKind::List,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: i64,
    pub ts: String,
    pub agent_id: Option<i64>,
    /// `None` if the row holds a kind this build doesn't know.
    pub kind: Option<EventKind>,
    pub memory_id: Option<i64>,
    pub detail: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    pub id: i64,
    pub name: String,
    pub pid: i64,
    pub started_at: String,
    pub last_seen: String,
    /// Project root; set for agents in the global activity DB.
    pub project: Option<String>,
}

/// Append an event. Call inside the same transaction as the change it records.
pub(crate) fn log_event(
    conn: &Connection,
    agent: Option<i64>,
    kind: EventKind,
    memory_id: Option<i64>,
    detail: Option<Value>,
) -> Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO events (ts, agent_id, kind, memory_id, detail) VALUES ({NOW}, ?1, ?2, ?3, ?4)"
        ),
        params![agent, kind.as_str(), memory_id, detail.map(|d| d.to_string())],
    )?;
    if let Some(id) = agent {
        conn.execute(
            &format!("UPDATE agents SET last_seen = {NOW} WHERE id = ?1"),
            [id],
        )?;
    }
    Ok(())
}

fn event_from_row(r: &Row) -> rusqlite::Result<Event> {
    let kind: String = r.get(3)?;
    let detail: Option<String> = r.get(5)?;
    Ok(Event {
        id: r.get(0)?,
        ts: r.get(1)?,
        agent_id: r.get(2)?,
        kind: EventKind::parse(&kind),
        memory_id: r.get(4)?,
        detail: detail.and_then(|d| serde_json::from_str(&d).ok()),
    })
}

fn agent_from_row(r: &Row) -> rusqlite::Result<Agent> {
    Ok(Agent {
        id: r.get(0)?,
        name: r.get(1)?,
        pid: r.get(2)?,
        started_at: r.get(3)?,
        last_seen: r.get(4)?,
        project: r.get(5)?,
    })
}

const AGENT_COLS: &str = "id, name, pid, started_at, last_seen, project";

impl Store {
    /// Insert an agent row and its `connect` event. Returns the agent id.
    /// Also records a `disconnect` for any connected agent whose process is
    /// gone (killed without a clean shutdown).
    pub fn register_agent(&mut self, name: &str, pid: u32) -> Result<i64> {
        self.register(name, pid, None)
    }

    /// [`Store::register_agent`] for the global DB, recording the agent's project.
    pub fn register_agent_with_project(
        &mut self,
        name: &str,
        pid: u32,
        project: &str,
    ) -> Result<i64> {
        self.register(name, pid, Some(project))
    }

    fn register(&mut self, name: &str, pid: u32, project: Option<&str>) -> Result<i64> {
        let gone: Vec<i64> = self
            .connected_agents()?
            .into_iter()
            .filter(|a| !pid_alive(a.pid))
            .map(|a| a.id)
            .collect();
        let tx = self.write_tx()?;
        for id in gone {
            log_event(&tx, Some(id), EventKind::Disconnect, None, None)?;
        }
        tx.execute(
            &format!(
                "INSERT INTO agents (name, pid, started_at, last_seen, project) VALUES (?1, ?2, {NOW}, {NOW}, ?3)"
            ),
            params![name, pid, project],
        )?;
        let id = tx.last_insert_rowid();
        log_event(&tx, Some(id), EventKind::Connect, None, None)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn disconnect_agent(&mut self, id: i64) -> Result<()> {
        let tx = self.write_tx()?;
        log_event(&tx, Some(id), EventKind::Disconnect, None, None)?;
        tx.commit()?;
        Ok(())
    }

    pub fn agent(&self, id: i64) -> Result<Option<Agent>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {AGENT_COLS} FROM agents WHERE id = ?1"),
                [id],
                agent_from_row,
            )
            .optional()?)
    }

    /// Agents with no `disconnect` event, oldest first. Liveness of the pid is
    /// the caller's concern.
    pub fn connected_agents(&self) -> Result<Vec<Agent>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {AGENT_COLS} FROM agents a WHERE NOT EXISTS (
               SELECT 1 FROM events e WHERE e.agent_id = a.id AND e.kind = 'disconnect')
             ORDER BY id"
        ))?;
        let rows = stmt.query_map([], agent_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn events_since(&self, after: i64, limit: u32) -> Result<Vec<Event>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts, agent_id, kind, memory_id, detail FROM events
             WHERE id > ?1 ORDER BY id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after, limit], event_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The event most recently logged through this connection.
    pub fn last_event(&self) -> Result<Option<Event>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, ts, agent_id, kind, memory_id, detail FROM events WHERE id = ?1",
                [self.conn.last_insert_rowid()],
                event_from_row,
            )
            .optional()?)
    }

    /// Re-log `ev` (from another store) here under `agent`. Unknown kinds are skipped.
    pub fn copy_event(&mut self, ev: &Event, agent: Option<i64>) -> Result<()> {
        let Some(kind) = ev.kind else { return Ok(()) };
        let tx = self.write_tx()?;
        log_event(&tx, agent, kind, ev.memory_id, ev.detail.clone())?;
        tx.commit()?;
        Ok(())
    }

    /// Writes that created a memory, counted from events (the global DB has no memories).
    pub fn created_writes(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM events WHERE kind = 'write' AND json_extract(detail, '$.created')",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn max_event_id(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |r| r.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::temp_store;

    #[test]
    fn register_logs_connect_event() {
        let (_d, mut s) = temp_store();
        let id = s.register_agent("claude-code", 42).unwrap();
        let evs = s.events_since(0, 100).unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, Some(EventKind::Connect));
        assert_eq!(evs[0].agent_id, Some(id));
        let a = s.agent(id).unwrap().unwrap();
        assert_eq!((a.name.as_str(), a.pid), ("claude-code", 42));
        assert!(a.started_at.ends_with('Z'));
    }

    #[test]
    fn disconnect_removes_from_connected() {
        let (_d, mut s) = temp_store();
        let a = s.register_agent("a", 1).unwrap();
        let b = s.register_agent("b", 2).unwrap();
        s.disconnect_agent(a).unwrap();
        let ids: Vec<i64> = s.connected_agents().unwrap().iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![b]);
    }

    #[test]
    fn register_closes_out_agents_whose_process_is_gone() {
        let (_d, mut s) = temp_store();
        let dead = s.register_agent("crashed", i32::MAX as u32).unwrap();
        let live = s.register_agent("live", std::process::id()).unwrap();
        let ids: Vec<i64> = s.connected_agents().unwrap().iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![live]);
        let disconnects: Vec<_> = s
            .events_since(0, 100)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == Some(EventKind::Disconnect))
            .map(|e| e.agent_id)
            .collect();
        assert_eq!(disconnects, vec![Some(dead)]);
    }

    #[test]
    fn agents_can_carry_a_project() {
        let (_d, mut s) = temp_store();
        let me = std::process::id();
        let a = s
            .register_agent_with_project("claude-code", me, "/r/xmcp")
            .unwrap();
        let b = s.register_agent("plain", me).unwrap();
        assert_eq!(
            s.agent(a).unwrap().unwrap().project.as_deref(),
            Some("/r/xmcp")
        );
        assert_eq!(s.agent(b).unwrap().unwrap().project, None);
    }

    #[test]
    fn open_path_creates_parent_dirs() {
        let dir = tempfile::tempdir().unwrap();
        Store::open_path(&dir.path().join("a/b/global.db")).unwrap();
    }

    #[test]
    fn last_event_copies_into_another_store() {
        let (_d, mut src) = temp_store();
        let (_d2, mut dst) = temp_store();
        let me = std::process::id();
        let a = src.register_agent("x", me).unwrap();
        let id = src
            .memory_write(
                Some(a),
                &crate::store::WriteMemory {
                    kind: "note".into(),
                    title: "t".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let ev = src.last_event().unwrap().unwrap();
        assert_eq!((ev.kind, ev.memory_id), (Some(EventKind::Write), Some(id)));

        let b = dst.register_agent("x", me).unwrap();
        dst.copy_event(&ev, Some(b)).unwrap();
        let got = dst.events_since(1, 10).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].agent_id, got[0].kind, got[0].memory_id),
            (Some(b), Some(EventKind::Write), Some(id))
        );
        assert_eq!(got[0].detail, ev.detail);
    }

    #[test]
    fn created_writes_are_counted_from_events() {
        let (_d, mut s) = temp_store();
        let w = crate::store::WriteMemory {
            kind: "note".into(),
            title: "t".into(),
            ..Default::default()
        };
        let id = s.memory_write(None, &w).unwrap();
        s.memory_write(None, &w).unwrap();
        s.memory_write(
            None,
            &crate::store::WriteMemory {
                id: Some(id),
                ..w.clone()
            },
        )
        .unwrap();
        assert_eq!(s.created_writes().unwrap(), 2);
    }

    #[test]
    fn events_since_respects_cursor_and_limit() {
        let (_d, mut s) = temp_store();
        for _ in 0..5 {
            s.register_agent("a", std::process::id()).unwrap();
        }
        assert_eq!(s.max_event_id().unwrap(), 5);
        let evs = s.events_since(2, 2).unwrap();
        assert_eq!(evs.iter().map(|e| e.id).collect::<Vec<_>>(), vec![3, 4]);
    }

    #[test]
    fn max_event_id_is_zero_when_empty() {
        let (_d, s) = temp_store();
        assert_eq!(s.max_event_id().unwrap(), 0);
    }
}
