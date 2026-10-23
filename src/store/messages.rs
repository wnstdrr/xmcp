//! Messages between agents (and from the user), kept in the global DB.

use super::{NOW, Result, Store, StoreError};
use rusqlite::{Row, params};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Message {
    pub id: i64,
    pub ts: String,
    pub project: String,
    /// Sender's session id; `None` is the user.
    pub sender: Option<String>,
    pub sender_handle: Option<String>,
    /// Recipient's session id; `None` is a broadcast to the project.
    pub recipient: Option<String>,
    pub recipient_handle: Option<String>,
    pub body: String,
}

const MSG_SELECT: &str =
    "SELECT m.id, m.ts, m.project, m.sender, cs.handle, m.recipient, cr.handle, m.body
     FROM messages m
     LEFT JOIN crew cs ON cs.session_id = m.sender
     LEFT JOIN crew cr ON cr.session_id = m.recipient";

/// Messages session ?1 can see: addressed to it, or broadcasts in its project
/// from someone else since it started.
const VISIBLE: &str = "(m.recipient = ?1 OR (m.recipient IS NULL AND m.project = me.project
     AND m.sender IS NOT ?1 AND m.ts >= me.started_at))";

fn message_from_row(r: &Row) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get(0)?,
        ts: r.get(1)?,
        project: r.get(2)?,
        sender: r.get(3)?,
        sender_handle: r.get(4)?,
        recipient: r.get(5)?,
        recipient_handle: r.get(6)?,
        body: r.get(7)?,
    })
}

impl Store {
    /// Send `body` from `sender` (a session id; `None` = the user) to the agent
    /// with handle `to`, or to every agent in `project` when `to` is `None`.
    pub fn msg_send(
        &mut self,
        project: &str,
        sender: Option<&str>,
        to: Option<&str>,
        body: &str,
    ) -> Result<Message> {
        if body.trim().is_empty() {
            return Err(StoreError::Invalid("message body must not be empty".into()));
        }
        let recipient = match to {
            Some(h) => Some(
                self.crew_by_handle(h)?
                    .ok_or_else(|| StoreError::UnknownAgent(h.trim_start_matches('@').into()))?
                    .session_id,
            ),
            None => None,
        };
        let tx = self.write_tx()?;
        tx.execute(
            &format!(
                "INSERT INTO messages (ts, project, sender, recipient, body) VALUES ({NOW}, ?1, ?2, ?3, ?4)"
            ),
            params![project, sender, recipient, body],
        )?;
        let id = tx.last_insert_rowid();
        let m = tx.query_row(
            &format!("{MSG_SELECT} WHERE m.id = ?1"),
            [id],
            message_from_row,
        )?;
        tx.commit()?;
        Ok(m)
    }

    /// Unread messages for `session_id`, oldest first.
    pub fn msg_unread(&self, session_id: &str, limit: u32) -> Result<Vec<Message>> {
        let mut stmt = self.conn.prepare(&format!(
            "{MSG_SELECT} JOIN crew me ON me.session_id = ?1
             WHERE {VISIBLE} AND NOT EXISTS
               (SELECT 1 FROM message_reads r WHERE r.message_id = m.id AND r.session_id = ?1)
             ORDER BY m.id LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![session_id, limit], message_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest `limit` messages `session_id` can see, read or not, oldest first.
    pub fn msg_recent(&self, session_id: &str, limit: u32) -> Result<Vec<Message>> {
        let mut stmt = self.conn.prepare(&format!(
            "{MSG_SELECT} JOIN crew me ON me.session_id = ?1
             WHERE {VISIBLE} ORDER BY m.id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![session_id, limit], message_from_row)?;
        let mut out: Vec<Message> = rows.collect::<rusqlite::Result<_>>()?;
        out.reverse();
        Ok(out)
    }

    /// The newest `limit` messages (in `project`, or everywhere), oldest first.
    pub fn msg_feed(&self, project: Option<&str>, limit: u32) -> Result<Vec<Message>> {
        let mut stmt = self.conn.prepare(&format!(
            "{MSG_SELECT} WHERE ?1 IS NULL OR m.project = ?1 ORDER BY m.id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![project, limit], message_from_row)?;
        let mut out: Vec<Message> = rows.collect::<rusqlite::Result<_>>()?;
        out.reverse();
        Ok(out)
    }

    /// Messages after id `after`, oldest first.
    pub fn msg_since(&self, after: i64, limit: u32) -> Result<Vec<Message>> {
        let mut stmt = self.conn.prepare(&format!(
            "{MSG_SELECT} WHERE m.id > ?1 ORDER BY m.id LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![after, limit], message_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn msg_mark_read(&mut self, session_id: &str, ids: &[i64]) -> Result<()> {
        let tx = self.write_tx()?;
        for id in ids {
            tx.execute(
                &format!(
                    "INSERT OR IGNORE INTO message_reads (message_id, session_id, read_at) VALUES (?1, ?2, {NOW})"
                ),
                params![id, session_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::StoreError;
    use crate::store::tests::temp_store;

    /// Agents aaaaaa and bbbbbb in /r/p, cccccc in /r/q.
    fn three() -> (tempfile::TempDir, Store) {
        let (d, mut s) = temp_store();
        s.crew_ensure("aaaaaa11", "/r/p", None).unwrap();
        s.crew_ensure("bbbbbb11", "/r/p", None).unwrap();
        s.crew_ensure("cccccc11", "/r/q", None).unwrap();
        (d, s)
    }

    #[test]
    fn direct_message_reaches_only_its_recipient() {
        let (_d, mut s) = three();
        let m = s
            .msg_send("/r/p", Some("aaaaaa11"), Some("@bbbbbb"), "hi b")
            .unwrap();
        assert_eq!(
            (m.sender_handle.as_deref(), m.recipient_handle.as_deref()),
            (Some("aaaaaa"), Some("bbbbbb"))
        );
        assert_eq!(s.msg_unread("bbbbbb11", 50).unwrap().len(), 1);
        assert!(s.msg_unread("aaaaaa11", 50).unwrap().is_empty());
        assert!(s.msg_unread("cccccc11", 50).unwrap().is_empty());
    }

    #[test]
    fn broadcast_skips_sender_and_older_messages() {
        let (_d, mut s) = three();
        s.msg_send("/r/p", Some("aaaaaa11"), None, "to all")
            .unwrap();
        assert_eq!(s.msg_unread("bbbbbb11", 50).unwrap()[0].body, "to all");
        assert!(s.msg_unread("aaaaaa11", 50).unwrap().is_empty()); // sender
        assert!(s.msg_unread("cccccc11", 50).unwrap().is_empty()); // other project
        // an agent that starts later doesn't get older broadcasts
        s.conn
            .execute("UPDATE messages SET ts = '2000-01-01T00:00:00.000Z'", [])
            .unwrap();
        s.crew_ensure("dddddd11", "/r/p", None).unwrap();
        assert!(s.msg_unread("dddddd11", 50).unwrap().is_empty());
    }

    #[test]
    fn mark_read_hides_from_unread_not_recent() {
        let (_d, mut s) = three();
        let m = s
            .msg_send("/r/p", None, Some("bbbbbb"), "from user")
            .unwrap();
        assert_eq!(m.sender_handle, None);
        s.msg_mark_read("bbbbbb11", &[m.id]).unwrap();
        s.msg_mark_read("bbbbbb11", &[m.id]).unwrap(); // idempotent
        assert!(s.msg_unread("bbbbbb11", 50).unwrap().is_empty());
        assert_eq!(s.msg_recent("bbbbbb11", 50).unwrap().len(), 1);
    }

    #[test]
    fn unknown_handle_and_blank_body_are_errors() {
        let (_d, mut s) = three();
        assert!(matches!(
            s.msg_send("/r/p", None, Some("@zzzzzz"), "x"),
            Err(StoreError::UnknownAgent(_))
        ));
        assert!(matches!(
            s.msg_send("/r/p", None, None, "  "),
            Err(StoreError::Invalid(_))
        ));
    }
}
