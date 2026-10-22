//! Permission prompts of agents xmcp started, answered by the user.

use super::{NOW, Result, Store, StoreError};
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Approval {
    pub id: i64,
    pub ts: String,
    pub session_id: String,
    pub handle: Option<String>,
    pub tool: String,
    pub input: Value,
    /// `pending`, `allowed`, `denied` or `expired`.
    pub status: String,
    pub reason: Option<String>,
}

const APPROVAL_SELECT: &str =
    "SELECT a.id, a.ts, a.session_id, c.handle, a.tool, a.input, a.status, a.reason
     FROM approvals a LEFT JOIN crew c ON c.session_id = a.session_id";

fn approval_from_row(r: &Row) -> rusqlite::Result<Approval> {
    let input: String = r.get(5)?;
    Ok(Approval {
        id: r.get(0)?,
        ts: r.get(1)?,
        session_id: r.get(2)?,
        handle: r.get(3)?,
        tool: r.get(4)?,
        input: serde_json::from_str(&input).unwrap_or(Value::Null),
        status: r.get(6)?,
        reason: r.get(7)?,
    })
}

impl Store {
    pub fn approval_request(&mut self, session: &str, tool: &str, input: &Value) -> Result<i64> {
        self.conn.execute(
            &format!(
                "INSERT INTO approvals (ts, session_id, tool, input, status)
                 VALUES ({NOW}, ?1, ?2, ?3, 'pending')"
            ),
            params![session, tool, input.to_string()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn approval_get(&self, id: i64) -> Result<Option<Approval>> {
        Ok(self
            .conn
            .query_row(
                &format!("{APPROVAL_SELECT} WHERE a.id = ?1"),
                [id],
                approval_from_row,
            )
            .optional()?)
    }

    fn approval_close(&mut self, id: i64, status: &str, reason: Option<&str>) -> Result<()> {
        let n = self.conn.execute(
            &format!(
                "UPDATE approvals SET status = ?2, reason = ?3, decided_at = {NOW}
                 WHERE id = ?1 AND status = 'pending'"
            ),
            params![id, status, reason],
        )?;
        if n == 0 {
            return Err(StoreError::Invalid(match self.approval_get(id)? {
                Some(a) => format!("approval {id} is already {}", a.status),
                None => format!("no approval {id}"),
            }));
        }
        Ok(())
    }

    /// Answer a pending approval; any other is an error naming its status.
    pub fn approval_decide(&mut self, id: i64, allow: bool, reason: Option<&str>) -> Result<()> {
        self.approval_close(id, if allow { "allowed" } else { "denied" }, reason)
    }

    pub fn approval_expire(&mut self, id: i64) -> Result<()> {
        self.approval_close(id, "expired", None)
    }

    /// Expire `session`'s pending approvals (it has stopped; nobody waits for them).
    pub fn approvals_expire_for(&mut self, session: &str) -> Result<usize> {
        Ok(self.conn.execute(
            &format!(
                "UPDATE approvals SET status = 'expired', reason = 'agent stopped', decided_at = {NOW}
                 WHERE session_id = ?1 AND status = 'pending'"
            ),
            [session],
        )?)
    }

    /// Pending approvals of running agents, oldest first.
    pub fn approvals_pending(&self) -> Result<Vec<Approval>> {
        let mut stmt = self.conn.prepare(&format!(
            "{APPROVAL_SELECT} WHERE a.status = 'pending'
               AND c.status NOT IN ('done', 'failed', 'ended') ORDER BY a.id"
        ))?;
        let rows = stmt.query_map([], approval_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use crate::store::tests::temp_store;

    #[test]
    fn approvals_go_with_their_agent() {
        let (_d, mut s) = temp_store();
        s.crew_ensure("s1", "/r/p", None).unwrap();
        let id = s
            .approval_request("s1", "Bash", &serde_json::json!({"command": "ls"}))
            .unwrap();
        s.approvals_expire_for("s1").unwrap();
        assert!(s.approvals_pending().unwrap().is_empty());
        assert_eq!(s.approval_get(id).unwrap().unwrap().status, "expired");
        // a pending one whose agent has ended isn't listed either
        s.crew_ensure("s2", "/r/p", None).unwrap();
        s.approval_request("s2", "Bash", &serde_json::json!({}))
            .unwrap();
        s.crew_set_status("s2", crate::store::AgentStatus::Ended, None)
            .unwrap();
        assert!(s.approvals_pending().unwrap().is_empty());
    }

    #[test]
    fn decide_once_then_report_status() {
        let (_d, mut s) = temp_store();
        s.crew_ensure("s1", "/r/p", None).unwrap();
        let id = s
            .approval_request("s1", "Bash", &serde_json::json!({"command": "ls"}))
            .unwrap();
        assert_eq!(s.approvals_pending().unwrap().len(), 1);
        s.approval_decide(id, false, Some("no")).unwrap();
        assert_eq!(
            s.approval_decide(id, true, None).unwrap_err().to_string(),
            format!("approval {id} is already denied")
        );
        assert!(s.approvals_pending().unwrap().is_empty());
        assert_eq!(
            s.approval_get(id).unwrap().unwrap().reason.as_deref(),
            Some("no")
        );
    }
}
