//! What agents xmcp started said and did, as read from their stream-json.

use super::{NOW, Result, Store};
use rusqlite::params;

/// (id, ts, session id, kind, text) of one recorded line.
pub type AgentEventRow = (i64, String, String, String, Option<String>);

impl Store {
    /// Record one line: `kind` is `you`, `assistant`, `tool`, `result` or `error`.
    pub fn agent_event(&mut self, session: &str, kind: &str, text: &str) -> Result<()> {
        self.conn.execute(
            &format!(
                "INSERT INTO agent_events (ts, session_id, kind, text) VALUES ({NOW}, ?1, ?2, ?3)"
            ),
            params![session, kind, text],
        )?;
        Ok(())
    }

    /// The newest `limit` lines of one agent, oldest first.
    pub fn agent_events_for(&self, session: &str, limit: u32) -> Result<Vec<AgentEventRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts, session_id, kind, text FROM agent_events
             WHERE session_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![session, limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        let mut out: Vec<AgentEventRow> = rows.collect::<rusqlite::Result<_>>()?;
        out.reverse();
        Ok(out)
    }

    /// The newest line's id (0 when there is none).
    pub fn max_agent_event_id(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM agent_events", [], |r| {
                r.get(0)
            })?)
    }

    /// Lines after id `after`, oldest first.
    pub fn agent_events_since(&self, after: i64, limit: u32) -> Result<Vec<AgentEventRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts, session_id, kind, text FROM agent_events
             WHERE id > ?1 ORDER BY id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after, limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use crate::store::tests::temp_store;

    #[test]
    fn events_roundtrip_in_order() {
        let (_d, mut s) = temp_store();
        s.agent_event("s1", "you", "hi").unwrap();
        s.agent_event("s1", "assistant", "hello").unwrap();
        let ev = s.agent_events_since(0, 10).unwrap();
        assert_eq!(
            ev.iter()
                .map(|e| (e.3.as_str(), e.4.as_deref()))
                .collect::<Vec<_>>(),
            [("you", Some("hi")), ("assistant", Some("hello"))]
        );
        assert_eq!(s.agent_events_since(ev[0].0, 10).unwrap().len(), 1);
    }
}
