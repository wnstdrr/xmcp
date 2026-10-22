use super::events::{EventDetail, EventKind, log_event};
use super::{NOW, Result, Store, StoreError};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef};
use rusqlite::{OptionalExtension, Row, ToSql, named_params};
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
        /// Notes for the next agent; give `to` for a specific one.
        Handoff = "handoff",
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

str_enum! {
    /// Who can read a memory.
    #[derive(Default, Serialize, Deserialize)]
    #[serde(rename_all = "lowercase")]
    #[cfg_attr(feature = "mcp", derive(schemars::JsonSchema))]
    pub enum Scope {
        /// Every agent in the project.
        #[default]
        Project = "project",
        /// Only its author, until the author's session ends.
        Private = "private",
    }
}

impl ToSql for Scope {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for Scope {
    fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
        Ok(Scope::parse(v.as_str()?).unwrap_or_default())
    }
}

/// Who is asking, for private memories.
#[derive(Debug, Clone, Default)]
pub struct Access {
    /// The caller's session id; it owns the memories it writes.
    pub me: Option<String>,
    /// Session ids of other agents still running, whose private memories stay
    /// hidden. `None` (unknown) hides every private memory but the caller's.
    pub live_others: Option<Vec<String>>,
}

impl Access {
    fn others_json(&self) -> Option<String> {
        self.live_others
            .as_ref()
            .map(|v| serde_json::to_string(v).expect("Vec<String> serializes"))
    }
}

/// Rows of `memories m` the caller (`:me`, `:others`) may read. Without an
/// identity (`:me` NULL) only project memories.
const VISIBLE: &str =
    "(m.scope = 'project' OR m.owner = :me OR (:me IS NOT NULL AND :others IS NOT NULL
     AND (m.owner IS NULL OR m.owner NOT IN (SELECT value FROM json_each(:others)))))";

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
    /// project (default, shared) or private (only you, until your session ends)
    pub scope: Option<Scope>,
    /// Handoff recipient handle (kind=handoff only)
    pub to: Option<String>,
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
    pub scope: Scope,
    /// Author's session id.
    pub owner: Option<String>,
    /// Handoff recipient handle.
    pub recipient: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemorySummary {
    pub id: i64,
    pub kind: MemoryKind,
    pub title: String,
    pub tags: Vec<String>,
    pub agent_id: Option<i64>,
    pub updated_at: String,
    pub scope: Scope,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchHit {
    pub id: i64,
    pub kind: MemoryKind,
    pub title: String,
    pub tags: Vec<String>,
    pub snippet: String,
    pub scope: Scope,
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

const MEMORY_COLS: &str = "m.id, m.kind, m.title, m.body, m.tags, m.agent_id, m.created_at, m.updated_at, m.scope, m.owner, m.recipient";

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
        scope: r.get(8)?,
        owner: r.get(9)?,
        recipient: r.get(10)?,
    })
}

fn visible_memory(conn: &rusqlite::Connection, access: &Access, id: i64) -> Result<Option<Memory>> {
    Ok(conn
        .query_row(
            &format!("SELECT {MEMORY_COLS} FROM memories m WHERE m.id = :id AND {VISIBLE}"),
            named_params! { ":id": id, ":me": access.me, ":others": access.others_json() },
            memory_from_row,
        )
        .optional()?)
}

impl Store {
    /// Create or update a memory and log a `write` event.
    pub fn memory_write(
        &mut self,
        agent: Option<i64>,
        access: &Access,
        w: &WriteMemory,
    ) -> Result<i64> {
        if w.title.trim().is_empty() {
            return Err(StoreError::Invalid("title must not be empty".into()));
        }
        if w.to.is_some() && w.kind != MemoryKind::Handoff {
            return Err(StoreError::Invalid("to is only for handoff notes".into()));
        }
        let tags = serde_json::to_string(&w.tags).expect("Vec<String> serializes");
        let tx = self.write_tx()?;
        let (id, created) = match w.id {
            None => {
                let scope = w.scope.unwrap_or_default();
                check_scope(w.kind, scope, access)?;
                tx.execute(
                    &format!(
                        "INSERT INTO memories (kind, title, body, tags, agent_id, created_at, updated_at,
                                               scope, owner, recipient)
                         VALUES (:kind, :title, :body, :tags, :agent, {NOW}, {NOW}, :scope, :owner, :to)"
                    ),
                    named_params! {
                        ":kind": w.kind, ":title": w.title, ":body": w.body, ":tags": tags,
                        ":agent": agent, ":scope": scope, ":owner": access.me, ":to": w.to,
                    },
                )?;
                (tx.last_insert_rowid(), true)
            }
            Some(id) => {
                let old = visible_memory(&tx, access, id)?.ok_or(StoreError::NotFound(id))?;
                if w.scope.is_some_and(|s| s != old.scope) {
                    return Err(StoreError::Invalid("scope can't change on update".into()));
                }
                check_scope(w.kind, old.scope, access)?;
                tx.execute(
                    &format!(
                        "UPDATE memories SET kind = :kind, title = :title, body = :body, tags = :tags,
                         recipient = COALESCE(:to, recipient), updated_at = {NOW} WHERE id = :id"
                    ),
                    named_params! {
                        ":kind": w.kind, ":title": w.title, ":body": w.body, ":tags": tags,
                        ":to": w.to, ":id": id,
                    },
                )?;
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

    /// A memory the caller may read; others' live private memories are `NotFound`.
    pub fn memory_get(&mut self, agent: Option<i64>, access: &Access, id: i64) -> Result<Memory> {
        let tx = self.write_tx()?;
        let m = visible_memory(&tx, access, id)?.ok_or(StoreError::NotFound(id))?;
        log_event(&tx, agent, EventKind::Read, Some(id), None)?;
        tx.commit()?;
        Ok(m)
    }

    /// Newest-updated first. Default limit 20, max 200.
    pub fn memory_list(
        &mut self,
        agent: Option<i64>,
        access: &Access,
        f: &ListFilter,
    ) -> Result<Vec<MemorySummary>> {
        let limit = clamp_limit(f.limit, 20, 200);
        let tx = self.write_tx()?;
        let out = {
            let mut stmt = tx.prepare(&format!(
                "SELECT m.id, m.kind, m.title, m.tags, m.agent_id, m.updated_at, m.scope FROM memories m
                 WHERE (:kind IS NULL OR m.kind = :kind)
                   AND (:tag IS NULL OR EXISTS (SELECT 1 FROM json_each(m.tags) WHERE value = :tag))
                   AND {VISIBLE}
                 ORDER BY m.updated_at DESC, m.id DESC LIMIT :limit"
            ))?;
            let rows = stmt.query_map(
                named_params! {
                    ":kind": f.kind, ":tag": f.tag, ":limit": limit,
                    ":me": access.me, ":others": access.others_json(),
                },
                |r| {
                    Ok(MemorySummary {
                        id: r.get(0)?,
                        kind: r.get(1)?,
                        title: r.get(2)?,
                        tags: parse_tags(r.get(3)?),
                        agent_id: r.get(4)?,
                        updated_at: r.get(5)?,
                        scope: r.get(6)?,
                    })
                },
            )?;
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
        access: &Access,
        query: &str,
        limit: Option<u32>,
    ) -> Result<Vec<SearchHit>> {
        let q = fts_query(query)
            .ok_or_else(|| StoreError::Invalid("query must not be empty".into()))?;
        let limit = clamp_limit(limit, 10, 50);
        let tx = self.write_tx()?;
        let out = {
            let mut stmt = tx.prepare(&format!(
                "SELECT m.id, m.kind, m.title, m.tags, snippet(memories_fts, 1, '[', ']', '…', 12), m.scope
                 FROM memories_fts JOIN memories m ON m.id = memories_fts.rowid
                 WHERE memories_fts MATCH :q AND {VISIBLE}
                 ORDER BY bm25(memories_fts) LIMIT :limit"
            ))?;
            let rows = stmt.query_map(
                named_params! {
                    ":q": q, ":limit": limit, ":me": access.me, ":others": access.others_json(),
                },
                |r| {
                    Ok(SearchHit {
                        id: r.get(0)?,
                        kind: r.get(1)?,
                        title: r.get(2)?,
                        tags: parse_tags(r.get(3)?),
                        snippet: r.get(4)?,
                        scope: r.get(5)?,
                    })
                },
            )?;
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

/// Handoff notes are shared; private memories need an author.
fn check_scope(kind: MemoryKind, scope: Scope, access: &Access) -> Result<()> {
    if kind == MemoryKind::Handoff && scope == Scope::Private {
        return Err(StoreError::Invalid(
            "handoff notes are always project scope".into(),
        ));
    }
    if scope == Scope::Private && access.me.is_none() {
        return Err(StoreError::Invalid(
            "private memories need an agent identity (Claude Code and the global DB)".into(),
        ));
    }
    Ok(())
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
            scope: None,
            to: None,
        }
    }

    fn who(me: &str, others: &[&str]) -> Access {
        Access {
            me: Some(me.into()),
            live_others: Some(others.iter().map(|s| s.to_string()).collect()),
        }
    }

    #[test]
    fn private_hidden_until_owner_ends() {
        let (_d, mut s) = temp_store();
        let mut w = note("secret plan", "only mine", &[]);
        w.scope = Some(Scope::Private);
        let id = s.memory_write(None, &who("a", &[]), &w).unwrap();
        // b while a is live: invisible everywhere
        let b_live = who("b", &["a"]);
        assert!(matches!(
            s.memory_get(None, &b_live, id),
            Err(StoreError::NotFound(_))
        ));
        assert!(
            s.memory_list(None, &b_live, &ListFilter::default())
                .unwrap()
                .is_empty()
        );
        assert!(
            s.memory_search(None, &b_live, "secret", None)
                .unwrap()
                .is_empty()
        );
        // a sees it; once a has ended, b does too
        assert_eq!(
            s.memory_get(None, &who("a", &["b"]), id).unwrap().scope,
            Scope::Private
        );
        assert_eq!(
            s.memory_get(None, &who("b", &[]), id)
                .unwrap()
                .owner
                .as_deref(),
            Some("a")
        );
        // no identity: private hidden, even when the live agents are known
        let anon = Access {
            me: None,
            live_others: Some(vec![]),
        };
        assert!(matches!(
            s.memory_get(None, &anon, id),
            Err(StoreError::NotFound(_))
        ));
        assert!(
            s.memory_list(None, &Access::default(), &ListFilter::default())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn scope_and_handoff_rules() {
        let (_d, mut s) = temp_store();
        let mut w = note("t", "b", &[]);
        w.scope = Some(Scope::Private);
        assert!(matches!(
            s.memory_write(None, &Access::default(), &w),
            Err(StoreError::Invalid(_))
        ));
        let mut h = note("handoff", "next steps", &[]);
        h.kind = MemoryKind::Handoff;
        h.to = Some("bbbbbb".into());
        let id = s.memory_write(None, &who("a", &[]), &h).unwrap();
        let m = s.memory_get(None, &who("b", &["a"]), id).unwrap();
        assert_eq!(
            (m.kind, m.recipient.as_deref(), m.owner.as_deref()),
            (MemoryKind::Handoff, Some("bbbbbb"), Some("a"))
        );
        h.scope = Some(Scope::Private);
        assert!(matches!(
            s.memory_write(None, &who("a", &[]), &h),
            Err(StoreError::Invalid(_))
        ));
        let mut n = note("t", "b", &[]);
        n.to = Some("bbbbbb".into());
        assert!(matches!(
            s.memory_write(None, &who("a", &[]), &n),
            Err(StoreError::Invalid(_))
        ));
        // update can't flip scope
        let pid = s
            .memory_write(None, &who("a", &[]), &note("p", "b", &[]))
            .unwrap();
        let mut u = note("p", "b2", &[]);
        u.id = Some(pid);
        u.scope = Some(Scope::Private);
        assert!(matches!(
            s.memory_write(None, &who("a", &[]), &u),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
    fn v5_rebuild_keeps_memories_and_search() {
        // a v4 DB with one memory, then migrate
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("old.db");
        {
            let c = rusqlite::Connection::open(&path).unwrap();
            for sql in &crate::store::MIGRATIONS[..4] {
                c.execute_batch(sql).unwrap();
            }
            c.pragma_update(None, "user_version", 4).unwrap();
            c.execute(
                "INSERT INTO memories (id, kind, title, body, tags, created_at, updated_at)
                 VALUES (7, 'decision', 'use jwt', 'refresh tokens', '[]', 'x', 'x')",
                [],
            )
            .unwrap();
        }
        let mut s = Store::open_path(&path).unwrap();
        let m = s.memory_get(None, &Access::default(), 7).unwrap();
        assert_eq!(
            (m.title.as_str(), m.scope, m.owner),
            ("use jwt", Scope::Project, None)
        );
        assert_eq!(
            s.memory_search(None, &Access::default(), "jwt", None)
                .unwrap()[0]
                .id,
            7
        );
    }

    #[test]
    fn create_then_get_roundtrips() {
        let (_d, mut s) = temp_store();
        let a = s.register_agent("a", 1).unwrap();
        let id = s
            .memory_write(Some(a), &Access::default(), &note("t", "b", &["x", "y"]))
            .unwrap();
        let m = s.memory_get(Some(a), &Access::default(), id).unwrap();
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
        let id = s
            .memory_write(Some(a), &Access::default(), &note("t", "v1", &[]))
            .unwrap();
        let before = s.memory_get(None, &Access::default(), id).unwrap();
        let mut w = note("t2", "v2", &[]);
        w.id = Some(id);
        w.kind = MemoryKind::Decision;
        assert_eq!(s.memory_write(Some(b), &Access::default(), &w).unwrap(), id);
        let after = s.memory_get(None, &Access::default(), id).unwrap();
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
        let id = s
            .memory_write(None, &Access::default(), &note("t", "b", &[]))
            .unwrap();
        let mut w = note("t", "b2", &[]);
        w.id = Some(id);
        s.memory_write(None, &Access::default(), &w).unwrap();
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
            s.memory_write(None, &Access::default(), &w),
            Err(StoreError::NotFound(999))
        ));
        assert_eq!(s.max_event_id().unwrap(), 0);
    }

    #[test]
    fn rejects_empty_title() {
        let (_d, mut s) = temp_store();
        assert!(matches!(
            s.memory_write(None, &Access::default(), &note("  ", "b", &[])),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
    fn get_unknown_is_not_found() {
        let (_d, mut s) = temp_store();
        assert!(matches!(
            s.memory_get(None, &Access::default(), 7),
            Err(StoreError::NotFound(7))
        ));
    }

    #[test]
    fn list_filters_by_kind_and_tag_and_limit() {
        let (_d, mut s) = temp_store();
        s.memory_write(None, &Access::default(), &note("n1", "", &["db"]))
            .unwrap();
        let mut d = note("d1", "", &["db", "auth"]);
        d.kind = MemoryKind::Decision;
        s.memory_write(None, &Access::default(), &d).unwrap();
        s.memory_write(None, &Access::default(), &note("n2", "", &["auth"]))
            .unwrap();

        let titles = |v: Vec<MemorySummary>| v.into_iter().map(|m| m.title).collect::<Vec<_>>();
        assert_eq!(
            titles(
                s.memory_list(None, &Access::default(), &ListFilter::default())
                    .unwrap()
            ),
            vec!["n2", "d1", "n1"]
        );
        let f = ListFilter {
            kind: Some(MemoryKind::Note),
            ..Default::default()
        };
        assert_eq!(
            titles(s.memory_list(None, &Access::default(), &f).unwrap()),
            vec!["n2", "n1"]
        );
        let f = ListFilter {
            tag: Some("db".into()),
            ..Default::default()
        };
        assert_eq!(
            titles(s.memory_list(None, &Access::default(), &f).unwrap()),
            vec!["d1", "n1"]
        );
        let f = ListFilter {
            limit: Some(1),
            ..Default::default()
        };
        assert_eq!(
            titles(s.memory_list(None, &Access::default(), &f).unwrap()),
            vec!["n2"]
        );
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
        s.memory_write(
            None,
            &Access::default(),
            &note("db", "we use postgres", &[]),
        )
        .unwrap();
        let id = s
            .memory_write(
                None,
                &Access::default(),
                &note("auth spec", "jwt tokens, jwt refresh", &["auth"]),
            )
            .unwrap();
        let hits = s
            .memory_search(None, &Access::default(), "jwt", None)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, id);
        assert!(hits[0].snippet.contains("[jwt]"), "{}", hits[0].snippet);
    }

    #[test]
    fn search_sees_updates() {
        let (_d, mut s) = temp_store();
        let id = s
            .memory_write(None, &Access::default(), &note("t", "alpha", &[]))
            .unwrap();
        let mut w = note("t", "beta", &[]);
        w.id = Some(id);
        s.memory_write(None, &Access::default(), &w).unwrap();
        assert!(
            s.memory_search(None, &Access::default(), "alpha", None)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            s.memory_search(None, &Access::default(), "beta", None)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn search_tolerates_fts_syntax_chars() {
        let (_d, mut s) = temp_store();
        s.memory_write(None, &Access::default(), &note("auth-spec", "x", &[]))
            .unwrap();
        for q in ["auth-spec", "\"unbalanced", "a AND OR", "*", "title:x"] {
            assert!(
                s.memory_search(None, &Access::default(), q, None).is_ok(),
                "query {q:?} errored"
            );
        }
        assert_eq!(
            s.memory_search(None, &Access::default(), "auth-spec", None)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn search_rejects_blank_query() {
        let (_d, mut s) = temp_store();
        assert!(matches!(
            s.memory_search(None, &Access::default(), "   ", None),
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
                        s.memory_write(
                            None,
                            &Access::default(),
                            &note(&format!("t{t}-{i}"), "b", &[]),
                        )
                        .unwrap();
                        s.memory_search(None, &Access::default(), "b", None)
                            .unwrap();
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
