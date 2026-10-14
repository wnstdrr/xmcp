use super::events::{EventDetail, EventKind, log_event};
use super::{NOW, Result, Store, StoreError};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef};
use rusqlite::{OptionalExtension, Row, ToSql, params};
use serde::{Deserialize, Serialize};

str_enum! {
    #[derive(Default, Serialize, Deserialize)]
    #[serde(rename_all = "lowercase")]
    #[cfg_attr(feature = "mcp", derive(schemars::JsonSchema))]
    pub enum MemoryKind {
        Decision = "decision",
        Spec = "spec",
        #[default]
        Note = "note",
    }
}

impl ToSql for MemoryKind {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

/// The schema's CHECK constraint keeps other strings out; one would read as an error.
impl FromSql for MemoryKind {
    fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
        let s = v.as_str()?;
        MemoryKind::parse(s)
            .ok_or_else(|| FromSqlError::Other(format!("unknown kind {s:?}").into()))
    }
}

/// `memory_write` arguments: create a memory, or update one by id.
#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(feature = "mcp", derive(schemars::JsonSchema))]
pub struct WriteMemory {
    pub kind: MemoryKind,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Existing memory id to update; omit to create a new entry
    pub id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Memory {
    pub id: i64,
    pub kind: MemoryKind,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub agent_id: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemorySummary {
    pub id: i64,
    pub kind: MemoryKind,
    pub title: String,
    pub tags: Vec<String>,
    pub agent_id: Option<i64>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchHit {
    pub id: i64,
    pub kind: MemoryKind,
    pub title: String,
    pub tags: Vec<String>,
    pub snippet: String,
}

/// `memory_list` arguments.
#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(feature = "mcp", derive(schemars::JsonSchema))]
pub struct ListFilter {
    /// Filter by kind
    pub kind: Option<MemoryKind>,
    /// Only entries carrying this exact tag
    pub tag: Option<String>,
    /// Max entries (default 20, max 200)
    pub limit: Option<u32>,
}

fn clamp_limit(limit: Option<u32>, default: u32, max: u32) -> u32 {
    limit.unwrap_or(default).clamp(1, max)
}

fn parse_tags(raw: String) -> Vec<String> {
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Turn free text into an FTS5 query: every whitespace-separated token is
/// quoted, so `auth-spec` or `"unbalanced` can't raise FTS syntax errors.
/// Tokens are implicitly ANDed.
pub(crate) fn fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split_whitespace()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

fn memory_from_row(r: &Row) -> rusqlite::Result<Memory> {
    Ok(Memory {
        id: r.get(0)?,
        kind: r.get(1)?,
        title: r.get(2)?,
        body: r.get(3)?,
        tags: parse_tags(r.get(4)?),
        agent_id: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

impl Store {
    /// Create or update a memory and log a `write` event.
    pub fn memory_write(&mut self, agent: Option<i64>, w: &WriteMemory) -> Result<i64> {
        if w.title.trim().is_empty() {
            return Err(StoreError::Invalid("title must not be empty".into()));
        }
        let tags = serde_json::to_string(&w.tags).expect("Vec<String> serializes");
        let tx = self.write_tx()?;
        let (id, created) = match w.id {
            None => {
                tx.execute(
                    &format!(
                        "INSERT INTO memories (kind, title, body, tags, agent_id, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, {NOW}, {NOW})"
                    ),
                    params![w.kind, w.title, w.body, tags, agent],
                )?;
                (tx.last_insert_rowid(), true)
            }
            Some(id) => {
                let n = tx.execute(
                    &format!(
                        "UPDATE memories SET kind = ?1, title = ?2, body = ?3, tags = ?4, updated_at = {NOW}
                         WHERE id = ?5"
                    ),
                    params![w.kind, w.title, w.body, tags, id],
                )?;
                if n == 0 {
                    return Err(StoreError::NotFound(id));
                }
                (id, false)
            }
        };
        log_event(
            &tx,
            agent,
            EventKind::Write,
            Some(id),
            Some(EventDetail::Write { created }),
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn memory_get(&mut self, agent: Option<i64>, id: i64) -> Result<Memory> {
        let tx = self.write_tx()?;
        let m = tx
            .query_row(
                "SELECT id, kind, title, body, tags, agent_id, created_at, updated_at
                 FROM memories WHERE id = ?1",
                [id],
                memory_from_row,
            )
            .optional()?
            .ok_or(StoreError::NotFound(id))?;
        log_event(&tx, agent, EventKind::Read, Some(id), None)?;
        tx.commit()?;
        Ok(m)
    }

    /// Newest-updated first. Default limit 20, max 200.
    pub fn memory_list(
        &mut self,
        agent: Option<i64>,
        f: &ListFilter,
    ) -> Result<Vec<MemorySummary>> {
        let limit = clamp_limit(f.limit, 20, 200);
        let tx = self.write_tx()?;
        let out = {
            let mut stmt = tx.prepare(
                "SELECT id, kind, title, tags, agent_id, updated_at FROM memories m
                 WHERE (?1 IS NULL OR kind = ?1)
                   AND (?2 IS NULL OR EXISTS (SELECT 1 FROM json_each(m.tags) WHERE value = ?2))
                 ORDER BY updated_at DESC, id DESC LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![f.kind, f.tag, limit], |r| {
                Ok(MemorySummary {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    title: r.get(2)?,
                    tags: parse_tags(r.get(3)?),
                    agent_id: r.get(4)?,
                    updated_at: r.get(5)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        log_event(
            &tx,
            agent,
            EventKind::List,
            None,
            Some(EventDetail::List { count: out.len() }),
        )?;
        tx.commit()?;
        Ok(out)
    }

    /// Full-text search over title/body/tags ranked by bm25. Default limit 10, max 50.
    pub fn memory_search(
        &mut self,
        agent: Option<i64>,
        query: &str,
        limit: Option<u32>,
    ) -> Result<Vec<SearchHit>> {
        let q = fts_query(query)
            .ok_or_else(|| StoreError::Invalid("query must not be empty".into()))?;
        let limit = clamp_limit(limit, 10, 50);
        let tx = self.write_tx()?;
        let out = {
            let mut stmt = tx.prepare(
                "SELECT m.id, m.kind, m.title, m.tags, snippet(memories_fts, 1, '[', ']', '…', 12)
                 FROM memories_fts JOIN memories m ON m.id = memories_fts.rowid
                 WHERE memories_fts MATCH ?1
                 ORDER BY bm25(memories_fts) LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![q, limit], |r| {
                Ok(SearchHit {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    title: r.get(2)?,
                    tags: parse_tags(r.get(3)?),
                    snippet: r.get(4)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        log_event(
            &tx,
            agent,
            EventKind::Search,
            None,
            Some(EventDetail::Search {
                query: query.to_string(),
                count: out.len(),
            }),
        )?;
        tx.commit()?;
        Ok(out)
    }

    pub fn memory_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM memories", [], |r| r.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::temp_store;

    fn note(title: &str, body: &str, tags: &[&str]) -> WriteMemory {
        WriteMemory {
            id: None,
            kind: MemoryKind::Note,
            title: title.into(),
            body: body.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        }
    }

    #[test]
    fn create_then_get_roundtrips() {
        let (_d, mut s) = temp_store();
        let a = s.register_agent("a", 1).unwrap();
        let id = s
            .memory_write(Some(a), &note("t", "b", &["x", "y"]))
            .unwrap();
        let m = s.memory_get(Some(a), id).unwrap();
        assert_eq!(
            (m.kind, m.title.as_str(), m.body.as_str()),
            (MemoryKind::Note, "t", "b")
        );
        assert_eq!(m.tags, vec!["x", "y"]);
        assert_eq!(m.agent_id, Some(a));
    }

    #[test]
    fn update_keeps_author_and_created_at() {
        let (_d, mut s) = temp_store();
        let a = s.register_agent("a", 1).unwrap();
        let b = s.register_agent("b", 2).unwrap();
        let id = s.memory_write(Some(a), &note("t", "v1", &[])).unwrap();
        let before = s.memory_get(None, id).unwrap();
        let mut w = note("t2", "v2", &[]);
        w.id = Some(id);
        w.kind = MemoryKind::Decision;
        assert_eq!(s.memory_write(Some(b), &w).unwrap(), id);
        let after = s.memory_get(None, id).unwrap();
        assert_eq!(
            (after.kind, after.title.as_str(), after.body.as_str()),
            (MemoryKind::Decision, "t2", "v2")
        );
        assert_eq!(after.agent_id, Some(a));
        assert_eq!(after.created_at, before.created_at);
        assert_eq!(s.memory_count().unwrap(), 1);
    }

    #[test]
    fn write_event_records_created_flag() {
        let (_d, mut s) = temp_store();
        let id = s.memory_write(None, &note("t", "b", &[])).unwrap();
        let mut w = note("t", "b2", &[]);
        w.id = Some(id);
        s.memory_write(None, &w).unwrap();
        let evs = s.events_since(0, 10).unwrap();
        let flags: Vec<_> = evs.iter().map(|e| e.detail.clone()).collect();
        assert_eq!(
            flags,
            vec![
                Some(EventDetail::Write { created: true }),
                Some(EventDetail::Write { created: false })
            ]
        );
        assert!(
            evs.iter()
                .all(|e| e.kind == Some(EventKind::Write) && e.memory_id == Some(id))
        );
    }

    #[test]
    fn update_unknown_id_is_not_found_and_logs_nothing() {
        let (_d, mut s) = temp_store();
        let mut w = note("t", "b", &[]);
        w.id = Some(999);
        assert!(matches!(
            s.memory_write(None, &w),
            Err(StoreError::NotFound(999))
        ));
        assert_eq!(s.max_event_id().unwrap(), 0);
    }

    #[test]
    fn rejects_empty_title() {
        let (_d, mut s) = temp_store();
        assert!(matches!(
            s.memory_write(None, &note("  ", "b", &[])),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
    fn get_unknown_is_not_found() {
        let (_d, mut s) = temp_store();
        assert!(matches!(
            s.memory_get(None, 7),
            Err(StoreError::NotFound(7))
        ));
    }

    #[test]
    fn list_filters_by_kind_and_tag_and_limit() {
        let (_d, mut s) = temp_store();
        s.memory_write(None, &note("n1", "", &["db"])).unwrap();
        let mut d = note("d1", "", &["db", "auth"]);
        d.kind = MemoryKind::Decision;
        s.memory_write(None, &d).unwrap();
        s.memory_write(None, &note("n2", "", &["auth"])).unwrap();

        let titles = |v: Vec<MemorySummary>| v.into_iter().map(|m| m.title).collect::<Vec<_>>();
        assert_eq!(
            titles(s.memory_list(None, &ListFilter::default()).unwrap()),
            vec!["n2", "d1", "n1"]
        );
        let f = ListFilter {
            kind: Some(MemoryKind::Note),
            ..Default::default()
        };
        assert_eq!(titles(s.memory_list(None, &f).unwrap()), vec!["n2", "n1"]);
        let f = ListFilter {
            tag: Some("db".into()),
            ..Default::default()
        };
        assert_eq!(titles(s.memory_list(None, &f).unwrap()), vec!["d1", "n1"]);
        let f = ListFilter {
            limit: Some(1),
            ..Default::default()
        };
        assert_eq!(titles(s.memory_list(None, &f).unwrap()), vec!["n2"]);
    }

    #[test]
    fn kinds_round_trip_as_lowercase_strings() {
        for k in [MemoryKind::Decision, MemoryKind::Spec, MemoryKind::Note] {
            let json = serde_json::to_string(&k).unwrap();
            assert_eq!(json, format!("\"{}\"", k.as_str()));
            assert_eq!(serde_json::from_str::<MemoryKind>(&json).unwrap(), k);
        }
        assert!(serde_json::from_str::<MemoryKind>("\"todo\"").is_err());
    }

    #[test]
    fn search_ranks_and_snippets() {
        let (_d, mut s) = temp_store();
        s.memory_write(None, &note("db", "we use postgres", &[]))
            .unwrap();
        let id = s
            .memory_write(
                None,
                &note("auth spec", "jwt tokens, jwt refresh", &["auth"]),
            )
            .unwrap();
        let hits = s.memory_search(None, "jwt", None).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, id);
        assert!(hits[0].snippet.contains("[jwt]"), "{}", hits[0].snippet);
    }

    #[test]
    fn search_sees_updates() {
        let (_d, mut s) = temp_store();
        let id = s.memory_write(None, &note("t", "alpha", &[])).unwrap();
        let mut w = note("t", "beta", &[]);
        w.id = Some(id);
        s.memory_write(None, &w).unwrap();
        assert!(s.memory_search(None, "alpha", None).unwrap().is_empty());
        assert_eq!(s.memory_search(None, "beta", None).unwrap().len(), 1);
    }

    #[test]
    fn search_tolerates_fts_syntax_chars() {
        let (_d, mut s) = temp_store();
        s.memory_write(None, &note("auth-spec", "x", &[])).unwrap();
        for q in ["auth-spec", "\"unbalanced", "a AND OR", "*", "title:x"] {
            assert!(
                s.memory_search(None, q, None).is_ok(),
                "query {q:?} errored"
            );
        }
        assert_eq!(s.memory_search(None, "auth-spec", None).unwrap().len(), 1);
    }

    #[test]
    fn search_rejects_blank_query() {
        let (_d, mut s) = temp_store();
        assert!(matches!(
            s.memory_search(None, "   ", None),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
    fn two_connections_write_concurrently() {
        let dir = tempfile::tempdir().unwrap();
        drop(Store::open(dir.path()).unwrap());
        let handles: Vec<_> = (0..2)
            .map(|t| {
                let root = dir.path().to_path_buf();
                std::thread::spawn(move || {
                    let mut s = Store::open(&root).unwrap();
                    for i in 0..50 {
                        s.memory_write(None, &note(&format!("t{t}-{i}"), "b", &[]))
                            .unwrap();
                        s.memory_search(None, "b", None).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(
            Store::open(dir.path()).unwrap().memory_count().unwrap(),
            100
        );
    }
}
