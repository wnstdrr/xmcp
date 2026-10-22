//! Whole-file edit locks, per project, kept in the global DB.

use super::{NOW, Result, Store, StoreError};
use rusqlite::{OptionalExtension, Row, named_params, params};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Lock {
    pub project: String,
    /// Relative to the project root.
    pub path: String,
    /// Holder's session id.
    pub holder: String,
    pub holder_handle: Option<String>,
    pub acquired_at: String,
}

const LOCK_SELECT: &str = "SELECT l.project, l.path, l.holder, c.handle, l.acquired_at
     FROM locks l LEFT JOIN crew c ON c.session_id = l.holder";

fn lock_from_row(r: &Row) -> rusqlite::Result<Lock> {
    Ok(Lock {
        project: r.get(0)?,
        path: r.get(1)?,
        holder: r.get(2)?,
        holder_handle: r.get(3)?,
        acquired_at: r.get(4)?,
    })
}

impl Store {
    /// Lock `paths` for `holder`, all or nothing. A lock blocks only while its
    /// holder is running and was seen within `stale_secs`; otherwise it is taken over.
    pub fn lock_acquire(
        &mut self,
        project: &str,
        holder: &str,
        paths: &[String],
        stale_secs: u64,
    ) -> Result<Vec<Lock>> {
        let tx = self.write_tx()?;
        for path in paths {
            let blocker: Option<String> = tx
                .query_row(
                    "SELECT c.handle FROM locks l JOIN crew c ON c.session_id = l.holder
                     WHERE l.project = :project AND l.path = :path AND l.holder != :me
                       AND c.status NOT IN ('done', 'failed', 'ended')
                       AND (julianday('now') - julianday(c.last_seen)) * 86400 < :stale",
                    named_params! {
                        ":project": project, ":path": path, ":me": holder, ":stale": stale_secs as f64,
                    },
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(h) = blocker {
                return Err(StoreError::Locked {
                    path: path.clone(),
                    holder: h,
                });
            }
        }
        for path in paths {
            tx.execute(
                &format!(
                    "INSERT INTO locks (project, path, holder, acquired_at) VALUES (?1, ?2, ?3, {NOW})
                     ON CONFLICT(project, path) DO UPDATE SET holder = excluded.holder,
                       acquired_at = excluded.acquired_at WHERE holder != excluded.holder"
                ),
                params![project, path, holder],
            )?;
        }
        let mut out = vec![];
        {
            let mut stmt = tx.prepare(&format!(
                "{LOCK_SELECT} WHERE l.project = ?1 AND l.path = ?2 AND l.holder = ?3"
            ))?;
            for path in paths {
                if let Some(l) = stmt
                    .query_row(params![project, path, holder], lock_from_row)
                    .optional()?
                {
                    out.push(l);
                }
            }
        }
        tx.commit()?;
        Ok(out)
    }

    /// Release `holder`'s locks on `paths` (all of them when `None`). Returns how many.
    pub fn lock_release(
        &mut self,
        project: &str,
        holder: &str,
        paths: Option<&[String]>,
    ) -> Result<usize> {
        let tx = self.write_tx()?;
        let n = match paths {
            None => tx.execute(
                "DELETE FROM locks WHERE project = ?1 AND holder = ?2",
                params![project, holder],
            )?,
            Some(paths) => {
                let mut n = 0;
                for path in paths {
                    n += tx.execute(
                        "DELETE FROM locks WHERE project = ?1 AND holder = ?2 AND path = ?3",
                        params![project, holder, path],
                    )?;
                }
                n
            }
        };
        tx.commit()?;
        Ok(n)
    }

    /// The project's locks, by path.
    pub fn lock_list(&self, project: &str) -> Result<Vec<Lock>> {
        let mut stmt = self.conn.prepare(&format!(
            "{LOCK_SELECT} WHERE l.project = ?1 ORDER BY l.path"
        ))?;
        let rows = stmt.query_map([project], lock_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::temp_store;
    use crate::store::{AgentStatus, SessionKind, SessionUpdate};

    fn p(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Agents aaaaaa and bbbbbb in /r/p.
    fn two() -> (tempfile::TempDir, Store) {
        let (d, mut s) = temp_store();
        s.crew_ensure("aaaaaa11", "/r/p", None).unwrap();
        s.crew_ensure("bbbbbb11", "/r/p", None).unwrap();
        (d, s)
    }

    #[test]
    fn acquire_is_all_or_nothing_and_names_the_holder() {
        let (_d, mut s) = two();
        s.lock_acquire("/r/p", "aaaaaa11", &p(&["src/a.rs"]), 900)
            .unwrap();
        let e = s
            .lock_acquire("/r/p", "bbbbbb11", &p(&["src/b.rs", "src/a.rs"]), 900)
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            "src/a.rs locked by @aaaaaa; message them or work elsewhere"
        );
        assert!(
            s.lock_list("/r/p")
                .unwrap()
                .iter()
                .all(|l| l.holder == "aaaaaa11")
        ); // b.rs not taken
        // re-acquiring your own lock is fine
        assert_eq!(
            s.lock_acquire("/r/p", "aaaaaa11", &p(&["src/a.rs"]), 900)
                .unwrap()
                .len(),
            1
        );
        // same path in another project is a different lock
        s.lock_acquire("/r/q", "bbbbbb11", &p(&["src/a.rs"]), 900)
            .unwrap();
    }

    #[test]
    fn ended_or_stale_holder_is_taken_over() {
        let (_d, mut s) = two();
        s.lock_acquire("/r/p", "aaaaaa11", &p(&["x"]), 900).unwrap();
        s.crew_set_status("aaaaaa11", AgentStatus::Ended, None)
            .unwrap();
        assert_eq!(
            s.lock_acquire("/r/p", "bbbbbb11", &p(&["x"]), 900).unwrap()[0].holder,
            "bbbbbb11"
        );
        // stale: holder live but not seen for longer than stale_secs
        s.crew_ensure("cccccc11", "/r/p", None).unwrap();
        s.lock_acquire("/r/p", "cccccc11", &p(&["y"]), 900).unwrap();
        s.conn
            .execute(
                "UPDATE crew SET last_seen = '2000-01-01T00:00:00.000Z' WHERE session_id = 'cccccc11'",
                [],
            )
            .unwrap();
        assert!(s.lock_acquire("/r/p", "bbbbbb11", &p(&["y"]), 900).is_ok());
    }

    #[test]
    fn release_some_or_all_and_session_end_releases() {
        let (_d, mut s) = two();
        s.lock_acquire("/r/p", "aaaaaa11", &p(&["x", "y", "z"]), 900)
            .unwrap();
        assert_eq!(
            s.lock_release("/r/p", "aaaaaa11", Some(&p(&["x"])))
                .unwrap(),
            1
        );
        assert_eq!(s.lock_release("/r/p", "bbbbbb11", None).unwrap(), 0); // not b's
        assert_eq!(s.lock_list("/r/p").unwrap().len(), 2);
        let end = SessionUpdate {
            session_id: "aaaaaa11".into(),
            project: "/r/p".into(),
            kind: SessionKind::End,
            text: None,
            created: None,
            root: Some("/r/p".into()),
            claude_pid: None,
        };
        s.record_session_event(&end).unwrap();
        assert!(s.lock_list("/r/p").unwrap().is_empty());
    }
}
