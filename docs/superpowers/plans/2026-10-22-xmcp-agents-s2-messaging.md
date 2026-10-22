# xmcp agents slice 2: Messaging & memory scopes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:**
- Agents can broadcast to their project and send direct messages.
- Unread messages show up in Claude's context through hooks: at session start, on each prompt, and after each tool call.
- Memories can be private to their author.
- Handoff notes go to a named agent and stay for future agents.
- Settings live in `~/.xmcp/config.toml`.

**Architecture:**
- **Migration v5.** It adds `messages` and `message_reads`, which are used in the global DB. It also rebuilds `memories` to allow kind `handoff` plus `scope`, `owner` and `recipient`, which are used in the project DB.
- **Messages** live in the global DB, next to `crew`.
- **Memory visibility:** `xmcp serve` computes an `Access` (its own session id, plus the other agents still running in the project) and passes it to every memory call.
- **Hook delivery:**
  - The hook writes stdout **only** to inject context, as JSON `hookSpecificOutput.additionalContext`.
  - That happens on `SessionStart`, `UserPromptSubmit` and the new `PostToolUse`.
  - Delivered messages are marked read.
- **CLI:** `xmcp say` sends as you (sender `NULL`).

**Tech Stack:** Rust 2024, rusqlite (bundled, JSON1), rmcp 3.5, clap 4, serde, `toml = "1"` (new dependency of `xmcp`; `xmcp-view` already uses it).

**Spec:** `docs/superpowers/specs/2026-10-22-xmcp-agents-design.md`. Slice index: `docs/superpowers/plans/2026-10-22-xmcp-agents-slices.md`. Slice 1 is built on `feat/agents`: `crew` table, `Store::crew_*`, `AgentStatus`, `XmcpServer::me()`, `root::project_key(env, cwd)`, `pid::claude_pid()`, `Store::crew_reap()`.

## Global Constraints

- Commits: conventional style (`feat: …`), **no `Co-Authored-By` or any other trailer**, local only, never push.
- `xmcp hook` never fails and stays within its 2 s budget.
  - It writes stdout only as one JSON object `{"hookSpecificOutput":{"hookEventName":"<event>","additionalContext":"<text>"}}`, on `SessionStart`, `UserPromptSubmit` or `PostToolUse`, and only when there is something to deliver. On every other path, stdout stays empty.
- Injected text is at most `messages.inject_max_chars` characters (default 4000).
- Broadcasts reach every agent of the same project (the same `crew.project` key) except the sender. Agents only get broadcasts sent at or after their `crew.started_at`.
- Direct messages are addressed by handle (`@abc123`, with or without `@`). The user is the sender when `sender` is `NULL`, shown as `user`.
- `memory_write` defaults to scope `project`.
  - **Private memory:** readable by its owner. Once the owner is no longer live (`done`, `failed`, `ended`, or unknown to the global DB), any agent in the project can read it.
  - Without an agent identity, only project-scope memories are visible.
- Handoff notes have kind `handoff` and are always project scope, with an optional recipient handle. Writing one with a recipient also sends that agent a direct message.
- Config path: `$XMCP_CONFIG`, else `~/.xmcp/config.toml`. A missing file gives defaults; a bad file gives defaults plus a warning.
- Tests never touch the real `~/.xmcp`. Spawned `xmcp` processes get `XMCP_GLOBAL_DB` and `XMCP_CONFIG` in a tempdir, and have `CLAUDE_CODE_SESSION_ID`, `CLAUDE_PID` and `XMCP_PROJECT` removed unless set on purpose.

## Review Focus

1. **Messages longer than the injection budget, or many unread at once:** never more than `inject_max_chars`. What doesn't fit stays unread, and a footer tells the agent to call `msg_inbox`. Test → Task 5 (`render_respects_budget_and_reports_rest`).
2. **The sender's own broadcast, and broadcasts from before the agent started:** neither is delivered back. Test → Task 2 (`broadcast_skips_sender_and_older_messages`).
3. **Upgrading an existing project DB** (memories written before v5): every memory survives with the same id, search still works, and they read as `project` scope. Test → Task 3 (`v5_rebuild_keeps_memories_and_search`).
4. **Private memory of a live agent asked for by id or in search/list by another agent:** behaves as if it doesn't exist (`NotFound`; absent from lists). Test → Task 3 (`private_hidden_until_owner_ends`).
5. **A direct message to an unknown handle, or an empty body:** a tool error naming the problem, and nothing stored. Test → Task 4 (`msg_send_rejects_unknown_handle_and_blank_body`).

---

### Task 1: Config file

**Files:**
- Create: `src/config.rs`
- Modify: `src/lib.rs` (`pub mod config;`), `Cargo.toml` (`toml = "1"` under `[dependencies]`)

**Interfaces:**
- Produces:
  - `pub const CONFIG_ENV: &str = "XMCP_CONFIG";`
  - `pub fn config_path() -> Option<PathBuf>`: `$XMCP_CONFIG`, else `$HOME/.xmcp/config.toml`.
  - `pub fn load(path: &Path) -> (Config, Option<String>)`, with the same contract as `view/src/settings.rs::load`. Missing file → `(default, None)`; unreadable or invalid → `(default, Some("<path>: <error>"))`.
  - `pub fn load_default() -> Config`: `config_path()` + `load`, and the warning (if any) goes to stderr.
  - `Config { agents: Agents, commits: Commits, locks: Locks, messages: Messages, approval: Approval, skills: Skills, daemon: Daemon, stream: Stream }`. Every struct derives `Debug, Clone, PartialEq, Serialize, Deserialize`, and has `#[serde(default)]` and a `Default` with the spec's values:
    - `Agents { max_running: u32 = 8, max_depth: u32 = 2, claude_bin: String = "claude", model: String = "", idle_close_secs: u64 = 1800 }`
    - `Commits { subject_max: usize = 72, ticket_pattern: String = "[A-Z]+-\\d+" }`
    - `Locks { stale_secs: u64 = 900 }`
    - `Messages { inject_max_chars: usize = 4000, broadcast_wakes: bool = false }`
    - `Approval { timeout_secs: u64 = 600 }`
    - `Skills { dir: String = "~/.xmcp/skills", interpreters: Vec<String> = ["bash", "python3"] }`
    - `Daemon { idle_exit_secs: u64 = 300 }`
    - `Stream { partial: bool = true }`

- [ ] **Step 1: Write the failing tests** (in `src/config.rs`)

```rust
#[test]
fn defaults_match_spec() {
    let c = Config::default();
    assert_eq!((c.agents.max_running, c.agents.max_depth, c.agents.idle_close_secs), (8, 2, 1800));
    assert_eq!((c.messages.inject_max_chars, c.messages.broadcast_wakes), (4000, false));
    assert_eq!((c.locks.stale_secs, c.approval.timeout_secs, c.daemon.idle_exit_secs), (900, 600, 300));
    assert_eq!(c.skills.interpreters, ["bash", "python3"]);
    assert_eq!((c.commits.subject_max, c.commits.ticket_pattern.as_str()), (72, "[A-Z]+-\\d+"));
}

#[test]
fn partial_file_overrides_only_its_keys() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    std::fs::write(&p, "[messages]\ninject_max_chars = 100\n[agents]\nmax_running = 3\n").unwrap();
    let (c, problem) = load(&p);
    assert_eq!(problem, None);
    assert_eq!((c.messages.inject_max_chars, c.agents.max_running, c.agents.max_depth), (100, 3, 2));
}

#[test]
fn missing_file_is_defaults_and_bad_file_warns() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(load(&d.path().join("nope.toml")), (Config::default(), None));
    let p = d.path().join("bad.toml");
    std::fs::write(&p, "[messages\n").unwrap();
    let (c, problem) = load(&p);
    assert_eq!(c, Config::default());
    assert!(problem.unwrap().contains("bad.toml"));
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib config`
Expected: compile errors (`Config`, `load` not defined).

- [ ] **Step 3: Implement `src/config.rs`; add the dependency and the module**

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib config`
Expected: 3 passed.

- [ ] **Step 5: Commit**

```bash
git add src/config.rs src/lib.rs Cargo.toml Cargo.lock
git commit -m "feat: ~/.xmcp/config.toml with agent, message and lock settings"
```

---

### Task 2: Messages store

**Files:**
- Create: `src/store/v5.sql`, `src/store/messages.rs`
- Modify: `src/store/mod.rs` (`MIGRATIONS` gets `v5.sql`; `mod messages;`; re-export `Message`)

**Interfaces:**
- Consumes: the `crew` table and `crew_by_handle` (slice 1).
- Produces:
  - `Message { id: i64, ts: String, project: String, sender: Option<String>, sender_handle: Option<String>, recipient: Option<String>, recipient_handle: Option<String>, body: String }`, deriving `Debug, Clone, PartialEq, Serialize`. The handles come from a `LEFT JOIN crew`.
  - `Store` methods:
    - `msg_send(&mut self, project: &str, sender: Option<&str>, to: Option<&str>, body: &str) -> Result<Message>`
      - `to` is a handle (a leading `@` is allowed) and is resolved with `crew_by_handle`; an unknown handle → `StoreError::UnknownAgent(handle)`.
      - A blank `body` → `Invalid("message body must not be empty")`.
      - `sender` and `recipient` are session ids.
    - `msg_unread(&self, session_id: &str, limit: u32) -> Result<Vec<Message>>`: oldest first. These are messages that are either addressed to the session, or broadcasts in the session's project from someone other than the session with `ts >= crew.started_at`, and that have no `message_reads` row for the session. Unknown session → empty.
    - `msg_recent(&self, session_id: &str, limit: u32) -> Result<Vec<Message>>`: the same visibility, read or not; the newest `limit`, returned oldest first.
    - `msg_mark_read(&mut self, session_id: &str, ids: &[i64]) -> Result<()>` (`INSERT OR IGNORE`)

- [ ] **Step 1: Write `src/store/v5.sql` (the messages part)**

```sql
-- Agent messages (global DB). recipient NULL = broadcast to project; sender NULL = the user.
CREATE TABLE messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts TEXT NOT NULL,
  project TEXT NOT NULL,
  sender TEXT,
  recipient TEXT,
  body TEXT NOT NULL
);
CREATE INDEX messages_project ON messages(project, id);
CREATE INDEX messages_recipient ON messages(recipient, id);
CREATE TABLE message_reads (
  message_id INTEGER NOT NULL REFERENCES messages(id),
  session_id TEXT NOT NULL,
  read_at TEXT NOT NULL,
  PRIMARY KEY (message_id, session_id)
);
```

- [ ] **Step 2: Write the failing tests** (in `src/store/messages.rs`; setup: three agents created with `crew_ensure`, `aaaaaa11` and `bbbbbb11` in `/r/p` and `cccccc11` in `/r/q`)

```rust
#[test]
fn direct_message_reaches_only_its_recipient() {
    let (_d, mut s) = three();
    let m = s.msg_send("/r/p", Some("aaaaaa11"), Some("@bbbbbb"), "hi b").unwrap();
    assert_eq!((m.sender_handle.as_deref(), m.recipient_handle.as_deref()), (Some("aaaaaa"), Some("bbbbbb")));
    assert_eq!(s.msg_unread("bbbbbb11", 50).unwrap().len(), 1);
    assert!(s.msg_unread("aaaaaa11", 50).unwrap().is_empty());
    assert!(s.msg_unread("cccccc11", 50).unwrap().is_empty());
}

#[test]
fn broadcast_skips_sender_and_older_messages() {
    let (_d, mut s) = three();
    s.msg_send("/r/p", Some("aaaaaa11"), None, "to all").unwrap();
    assert_eq!(s.msg_unread("bbbbbb11", 50).unwrap()[0].body, "to all");
    assert!(s.msg_unread("aaaaaa11", 50).unwrap().is_empty()); // sender
    assert!(s.msg_unread("cccccc11", 50).unwrap().is_empty()); // other project
    // an agent that starts later doesn't get older broadcasts
    s.conn.execute("UPDATE messages SET ts = '2000-01-01T00:00:00.000Z'", []).unwrap();
    s.crew_ensure("dddddd11", "/r/p", None).unwrap();
    assert!(s.msg_unread("dddddd11", 50).unwrap().is_empty());
}

#[test]
fn mark_read_hides_from_unread_not_recent() {
    let (_d, mut s) = three();
    let m = s.msg_send("/r/p", None, Some("bbbbbb"), "from user").unwrap();
    assert_eq!(m.sender_handle, None);
    s.msg_mark_read("bbbbbb11", &[m.id]).unwrap();
    s.msg_mark_read("bbbbbb11", &[m.id]).unwrap(); // idempotent
    assert!(s.msg_unread("bbbbbb11", 50).unwrap().is_empty());
    assert_eq!(s.msg_recent("bbbbbb11", 50).unwrap().len(), 1);
}

#[test]
fn unknown_handle_and_blank_body_are_errors() {
    let (_d, mut s) = three();
    assert!(matches!(s.msg_send("/r/p", None, Some("@zzzzzz"), "x"), Err(StoreError::UnknownAgent(_))));
    assert!(matches!(s.msg_send("/r/p", None, None, "  "), Err(StoreError::Invalid(_))));
}
```

- [ ] **Step 3: Run them and check they fail**

Run: `cargo test -p xmcp --lib store::messages`
Expected: compile errors (`msg_send` etc. not defined).

- [ ] **Step 4: Implement `messages.rs` and wire it up**
  - Look up `started_at` with a join to `crew` in the unread/recent query.
  - The `ts` comparison is lexical on RFC 3339 `NOW` strings, which sort correctly.

- [ ] **Step 5: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib store`
Expected: all pass, including `migrations_are_idempotent`.

- [ ] **Step 6: Commit**

```bash
git add src/store/v5.sql src/store/messages.rs src/store/mod.rs
git commit -m "feat(store): project broadcasts and direct messages with read tracking"
```

---

### Task 3: Memory scopes and handoff notes

**Files:**
- Modify: `src/store/v5.sql` (append the `memories` rebuild), `src/store/memory.rs`, `src/store/mod.rs` (re-export `Access`, `Scope`), `benches/store.rs`, `src/mcp.rs` (call sites only: `&Access::default()`; the real wiring comes in Task 4)

**Interfaces:**
- Produces:
  - `Scope` via `str_enum!`: `Project="project"` (default), `Private="private"`. Serde lowercase, `JsonSchema` under `mcp`, `ToSql`/`FromSql` (unknown reads as `Project`).
  - `MemoryKind` gains `Handoff = "handoff"`.
  - `Access { me: Option<String>, live_others: Option<Vec<String>> }` (`Default`). `live_others = None` means unknown, so every private memory except `me`'s is hidden.
  - `WriteMemory` gains:
    - `scope: Option<Scope>` (create: `None` → `Project`; update: `None` keeps it, and a different value → `Invalid("scope can't change on update")`)
    - `to: Option<String>` (recipient handle, for `handoff` only)
  - `Memory` gains `scope: Scope`, `owner: Option<String>` (author session id), `recipient: Option<String>` (handle). `MemorySummary` and `SearchHit` gain `scope: Scope`.
  - Signatures (an `access` parameter after `agent`):
    - `memory_write(&mut self, agent: Option<i64>, access: &Access, w: &WriteMemory) -> Result<i64>`
    - `memory_get(&mut self, agent: Option<i64>, access: &Access, id: i64) -> Result<Memory>`
    - `memory_list(&mut self, agent: Option<i64>, access: &Access, f: &ListFilter) -> Result<Vec<MemorySummary>>`
    - `memory_search(&mut self, agent: Option<i64>, access: &Access, query: &str, limit: Option<u32>) -> Result<Vec<SearchHit>>`
  - `handoffs_for(&self, handle: &str, limit: u32) -> Result<Vec<Memory>>`: newest handoff notes with no recipient or `recipient = handle`. Read-only, no event.
- **Write rules:**
  - `owner = access.me` on create.
  - `Private` without `access.me` → `Invalid("private memories need an agent identity (Claude Code and the global DB)")`.
  - `kind = handoff` with `Private` → `Invalid("handoff notes are always project scope")`.
  - `to` with any kind other than `handoff` → `Invalid("to is only for handoff notes")`.
  - Updating a memory the caller can't see → `NotFound(id)`.
- **Visibility (SQL):** `scope = 'project' OR owner = :me OR (:others IS NOT NULL AND owner NOT IN (SELECT value FROM json_each(:others)))`, where `:others` is `live_others` as a JSON array.

- [ ] **Step 1: Append the rebuild to `v5.sql`**
  - The CHECK on `kind` can only change by rebuilding the table:
    1. `CREATE TABLE memories_v5 (...)`: the same columns, plus `kind CHECK (kind IN ('decision','spec','note','handoff'))`, `scope TEXT NOT NULL DEFAULT 'project' CHECK (scope IN ('project','private'))`, `owner TEXT`, `recipient TEXT`.
    2. `INSERT ... SELECT` all old columns.
    3. `DROP TABLE memories`, then `ALTER TABLE memories_v5 RENAME TO memories`.
    4. Recreate the three `memories_ai/ad/au` triggers exactly as in `v1.sql`.
  - `memories_fts` is untouched; its rowids still match because the ids are kept.

- [ ] **Step 2: Write the failing tests** (in `memory.rs`)

```rust
fn who(me: &str, others: &[&str]) -> Access {
    Access { me: Some(me.into()), live_others: Some(others.iter().map(|s| s.to_string()).collect()) }
}

#[test]
fn private_hidden_until_owner_ends() {
    let (_d, mut s) = temp_store();
    let mut w = note("secret plan", "only mine", &[]);
    w.scope = Some(Scope::Private);
    let id = s.memory_write(None, &who("a", &[]), &w).unwrap();
    // b while a is live: invisible everywhere
    let b_live = who("b", &["a"]);
    assert!(matches!(s.memory_get(None, &b_live, id), Err(StoreError::NotFound(_))));
    assert!(s.memory_list(None, &b_live, &ListFilter::default()).unwrap().is_empty());
    assert!(s.memory_search(None, &b_live, "secret", None).unwrap().is_empty());
    // a sees it; once a has ended, b does too
    assert_eq!(s.memory_get(None, &who("a", &["b"]), id).unwrap().scope, Scope::Private);
    assert_eq!(s.memory_get(None, &who("b", &[]), id).unwrap().owner.as_deref(), Some("a"));
    // no identity: private hidden
    assert!(s.memory_list(None, &Access::default(), &ListFilter::default()).unwrap().is_empty());
}

#[test]
fn scope_and_handoff_rules() {
    let (_d, mut s) = temp_store();
    let mut w = note("t", "b", &[]);
    w.scope = Some(Scope::Private);
    assert!(matches!(s.memory_write(None, &Access::default(), &w), Err(StoreError::Invalid(_))));
    let mut h = note("handoff", "next steps", &[]);
    h.kind = MemoryKind::Handoff;
    h.to = Some("bbbbbb".into());
    let id = s.memory_write(None, &who("a", &[]), &h).unwrap();
    assert_eq!(s.handoffs_for("bbbbbb", 5).unwrap()[0].id, id);
    assert!(s.handoffs_for("cccccc", 5).unwrap().is_empty());
    h.scope = Some(Scope::Private);
    assert!(matches!(s.memory_write(None, &who("a", &[]), &h), Err(StoreError::Invalid(_))));
    let mut n = note("t", "b", &[]);
    n.to = Some("bbbbbb".into());
    assert!(matches!(s.memory_write(None, &who("a", &[]), &n), Err(StoreError::Invalid(_))));
    // update can't flip scope
    let pid = s.memory_write(None, &who("a", &[]), &note("p", "b", &[])).unwrap();
    let mut u = note("p", "b2", &[]);
    u.id = Some(pid);
    u.scope = Some(Scope::Private);
    assert!(matches!(s.memory_write(None, &who("a", &[]), &u), Err(StoreError::Invalid(_))));
}

#[test]
fn v5_rebuild_keeps_memories_and_search() {
    // a v4 DB with one memory, then migrate
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("old.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        for sql in &crate::store::MIGRATIONS[..4] { c.execute_batch(sql).unwrap(); }
        c.pragma_update(None, "user_version", 4).unwrap();
        c.execute("INSERT INTO memories (id, kind, title, body, tags, created_at, updated_at)
                   VALUES (7, 'decision', 'use jwt', 'refresh tokens', '[]', 'x', 'x')", []).unwrap();
    }
    let mut s = Store::open_path(&path).unwrap();
    let m = s.memory_get(None, &Access::default(), 7).unwrap();
    assert_eq!((m.title.as_str(), m.scope, m.owner), ("use jwt", Scope::Project, None));
    assert_eq!(s.memory_search(None, &Access::default(), "jwt", None).unwrap()[0].id, 7);
}
```

  - Existing tests in `memory.rs` and the `note()` helper get `scope: None, to: None`, and `&Access::default()` at every call. Make `MIGRATIONS` `pub(crate)`.

- [ ] **Step 3: Run them and check they fail**

Run: `cargo test -p xmcp --lib store::memory`
Expected: compile errors (`Access`, `Scope`, the new fields).

- [ ] **Step 4: Implement**
  - Update `memory.rs`, plus the call sites in `src/mcp.rs` and `benches/store.rs` (`&Access::default()`).
  - The visibility clause is one SQL fragment shared by get/list/search/update.

- [ ] **Step 5: Run the tests and check they pass**

Run: `cargo test -p xmcp && cargo check -p xmcp --benches`
Expected: all pass; benches compile.

- [ ] **Step 6: Commit**

```bash
git add src/store/v5.sql src/store/memory.rs src/store/mod.rs src/mcp.rs benches/store.rs
git commit -m "feat(store): private memories and handoff notes"
```

---

### Task 4: MCP tools: messages, scoped memory, handoffs

**Files:**
- Modify: `src/mcp.rs`, `tests/mcp_stdio.rs`, `README.md` (Tools table)

**Interfaces:**
- Consumes: Task 2's `msg_*` methods, Task 3's `Access`/`Scope`/`WriteMemory.to`, slice 1's `me()` and `crew_list`.
- Produces:
  - `fn access(&self) -> Access`:
    - `me = self.me().ok().map(|m| m.session_id)`
    - `live_others` = session ids of live crew in `me`'s project (or `self.project`), excluding `me`
    - `None` when the global DB is off
  - The memory tools pass `&self.access()`. The `memory_write` schema shows `scope?` and `to?`, documented as: `/// project (default, shared) or private (only you, until your session ends)` and `/// Handoff recipient handle (kind=handoff only)`.
  - **Handoff with `to`:**
    - The handle is checked with `crew_by_handle` **before** writing (unknown → tool error, nothing stored).
    - After the write, `msg_send(project, Some(me), Some(to), "handoff note #<id>: <title> (memory_get <id>)")`.
  - Tool `msg_send`:
    - Args `MsgSendArgs { body: String, to: Option<String> }`.
    - Returns the stored `Message`.
    - Description (exact): `"Message agents: omit \"to\" to broadcast to every agent in this project, or give a handle (@abc123) for one agent. They see it on their next turn."`
  - Tool `msg_inbox`:
    - Args `MsgInboxArgs { unread_only: Option<bool> /* default true */, limit: Option<u32> /* default 20, max 100 */ }`.
    - Returns messages oldest first and marks them read.
    - Description (exact): `"Your messages (direct and project broadcasts), oldest first; returned messages are marked read."`
  - Server instructions (exact): `"Shared project memory and messaging for agents working on this repo. Record decisions, specs and notes with memory_write; check memory_search before starting work. Talk to other agents with msg_send; agent_list shows who is here."`

- [ ] **Step 1: Write the failing tests** (in `tests/mcp_stdio.rs`, using `proj_dir()` and `connect_env` from slice 1)

```rust
#[tokio::test]
async fn agents_message_each_other() {
    let (_d, proj, g) = proj_dir();
    let a = connect_env(&proj, &g, "a", &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))]).await;
    let b = connect_env(&proj, &g, "b", &[("CLAUDE_CODE_SESSION_ID", Some("bbbbbb11"))]).await;
    json_of(&call(&b, "agent_list", json!({})).await); // registers b
    json_of(&call(&a, "msg_send", json!({"body": "all hands"})).await);
    json_of(&call(&a, "msg_send", json!({"body": "just you", "to": "@bbbbbb"})).await);
    let inbox = json_of(&call(&b, "msg_inbox", json!({})).await);
    let bodies: Vec<_> = inbox.as_array().unwrap().iter().map(|m| m["body"].as_str().unwrap()).collect();
    assert_eq!(bodies, ["all hands", "just you"]);
    assert_eq!(json_of(&call(&b, "msg_inbox", json!({})).await), json!([]));
    assert_eq!(json_of(&call(&b, "msg_inbox", json!({"unread_only": false})).await).as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn msg_send_rejects_unknown_handle_and_blank_body() {
    let (_d, proj, g) = proj_dir();
    let a = connect_env(&proj, &g, "a", &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))]).await;
    let r = call(&a, "msg_send", json!({"body": "x", "to": "@nobody"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("nobody"));
    assert_eq!(call(&a, "msg_send", json!({"body": " "})).await.is_error, Some(true));
}

#[tokio::test]
async fn private_memory_and_handoff_over_mcp() {
    let (_d, proj, g) = proj_dir();
    let a = connect_env(&proj, &g, "a", &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))]).await;
    let b = connect_env(&proj, &g, "b", &[("CLAUDE_CODE_SESSION_ID", Some("bbbbbb11"))]).await;
    json_of(&call(&b, "agent_list", json!({})).await);
    let p = json_of(&call(&a, "memory_write", json!({"kind": "note", "title": "mine", "body": "x", "scope": "private"})).await);
    let r = call(&b, "memory_get", json!({"id": p["id"]})).await;
    assert_eq!(r.is_error, Some(true)); // a is live
    let h = json_of(&call(&a, "memory_write", json!({"kind": "handoff", "title": "auth next", "body": "do refresh", "to": "@bbbbbb"})).await);
    let inbox = json_of(&call(&b, "msg_inbox", json!({})).await);
    assert!(inbox[0]["body"].as_str().unwrap().contains(&format!("#{}", h["id"])));
    let bad = call(&a, "memory_write", json!({"kind": "handoff", "title": "t", "body": "b", "to": "@nobody"})).await;
    assert_eq!(bad.is_error, Some(true));
}
```

  - Add `msg_send` and `msg_inbox` to the tool-name loop in `tools_roundtrip_and_log_events`.
  - `connect_env` also sets `XMCP_CONFIG=<global's dir>/config.toml` and removes `XMCP_PROJECT`.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --test mcp_stdio`
Expected: the new tests fail (unknown tool `msg_send`; the `scope` field is ignored, so `b` reads `a`'s memory).

- [ ] **Step 3: Implement it in `src/mcp.rs`** (same raw-args → `parse` → `to_result` pattern)

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp`
Expected: all pass.

- [ ] **Step 5: Update the README:** Tools rows for `msg_send` and `msg_inbox`; `memory_write` row gains `scope?`, `kind` gains `handoff`, plus `to?`.

- [ ] **Step 6: Commit**

```bash
git add src/mcp.rs tests/mcp_stdio.rs README.md
git commit -m "feat(mcp): msg_send, msg_inbox; private memory and handoff notes"
```

---

### Task 5: Hook delivers messages into context

**Files:**
- Create: `src/inject.rs` (pure rendering)
- Modify: `src/lib.rs`, `src/hook.rs`, `src/hooks_config.rs` (tests only, if the event count is asserted), `tests/hook_cli.rs`, `tests/fixtures/hooks/PostToolUse-Bash.json` (new), `README.md` (hooks section)

**Interfaces:**
- Consumes: Task 1's `config::load_default`, Task 2's `msg_unread`/`msg_mark_read`, Task 3's `handoffs_for`, and slice 1's `crew_get`/`crew_list`/`project_key`.
- Produces:
  - `HookEvent.kind` becomes `Option<SessionKind>` (`None` = deliver only, record nothing).
  - `EVENTS` becomes `[HookEvent; 7]`, adding `HookEvent { name: "PostToolUse", matcher: Some("*"), kind: None }`.
  - `xmcp hooks install` then registers `PostToolUse` too; no other `hooks_config` change.
  - `HookEvent` gains `inject: bool`: true for `SessionStart`, `UserPromptSubmit` and `PostToolUse`.
  - In `src/inject.rs`:
    - `Intro { handle: String, peers: Vec<(String, AgentStatus, Option<String>)>, handoffs: Vec<(i64, String, Option<String>)> }`. Peers are (handle, status, task); handoffs are (id, title, author handle).
    - `pub fn render(intro: Option<&Intro>, msgs: &[Message], max_chars: usize) -> Option<(String, Vec<i64>)>`: the text and the ids of the messages included in full (to mark read). Returns `None` when there's no intro and no messages.
- **Exact text** (one item per line; `{to}` is `you` for direct messages, `all` for broadcasts; the sender is `@handle`, or `user` when `sender` is `None`):

```
xmcp: you are agent @{handle}. Agents here: @{h} ({status}: {task}), …  (or "no other agents")
Use msg_send to talk to them, msg_inbox for messages, agent_list for status.
Handoff notes: #{id} "{title}" from @{author}; …            (line only if any)
Messages:                                                    (line only if any message)
- @{sender} → {to}: {body}
… {n} more unread: call msg_inbox                            (only if some didn't fit)
```

  - Messages are added whole while the text stays ≤ `max_chars`. If even the first doesn't fit, it is cut to fit, ending in `…`, and stays unread.
  - In `hook::run`: after recording, for an `inject` event:
    1. Load the config.
    2. Read `msg_unread(session, 50)` from the global DB.
    3. On `SessionStart`, build an `Intro` from `crew_get` (own handle), the live `crew_list` of the project (peers, excluding self), and `handoffs_for(handle, 5)` from `<root>/.xmcp/xmcp.db` if that file already exists (never create it).
    4. `render`, then print the JSON object (Global Constraints), then `msg_mark_read` the ids.
  - If anything fails, print nothing.

- [ ] **Step 1: Write the failing tests**
  - In `src/inject.rs`:

```rust
fn msg(id: i64, from: Option<&str>, to_me: bool, body: &str) -> Message { /* fill fields; recipient Some("me") if to_me */ }

#[test]
fn render_lists_messages_from_agents_and_user() {
    let (text, ids) = render(None, &[msg(1, Some("abc123"), false, "hi all"), msg(2, None, true, "do x")], 4000).unwrap();
    assert!(text.contains("- @abc123 → all: hi all"), "{text}");
    assert!(text.contains("- user → you: do x"), "{text}");
    assert_eq!(ids, [1, 2]);
    assert_eq!(render(None, &[], 4000), None);
}

#[test]
fn render_respects_budget_and_reports_rest() {
    let long = "x".repeat(300);
    let msgs: Vec<_> = (1..=5).map(|i| msg(i, Some("abc123"), true, &long)).collect();
    let (text, ids) = render(None, &msgs, 700).unwrap();
    assert!(text.chars().count() <= 700);
    assert_eq!(ids, [1, 2]);
    assert!(text.ends_with("3 more unread: call msg_inbox"), "{text}");
    let (text, ids) = render(None, &msgs[..1], 100).unwrap();
    assert!(text.chars().count() <= 100 && text.contains('…'));
    assert!(ids.is_empty());
}

#[test]
fn intro_names_self_peers_and_handoffs() {
    let intro = Intro { handle: "me1234".into(), peers: vec![("abc123".into(), AgentStatus::Working, Some("fix auth".into()))], handoffs: vec![(7, "auth next".into(), Some("abc123".into()))] };
    let (text, _) = render(Some(&intro), &[], 4000).unwrap();
    assert!(text.starts_with("xmcp: you are agent @me1234."));
    assert!(text.contains("@abc123 (working: fix auth)"));
    assert!(text.contains("#7 \"auth next\" from @abc123"));
}
```

  - In `src/hook.rs`, `every_installed_event_is_parsed` only checks events with `Some(kind)`, and a new test checks that `PostToolUse` parses to no updates.
  - In `tests/hook_cli.rs`, the fixture `PostToolUse-Bash.json` is a copy of `PreToolUse-Bash.json` with `"hook_event_name": "PostToolUse"` and a `"tool_response": {}` field:

```rust
#[test]
fn hook_delivers_unread_once_as_additional_context() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    let cfg = dir.path().join("config.toml");
    // s-1 exists (SessionStart, cwd /r/proj); another agent broadcasts to /r/proj
    hook(&g, &fixture("SessionStart"), &[("XMCP_CONFIG", cfg.to_str().unwrap())]);
    {
        let mut s = Store::open_path(&g).unwrap();
        let key = s.crew_get("s-1").unwrap().unwrap().project;
        s.crew_ensure("other111", &key, None).unwrap();
        s.msg_send(&key, Some("other111"), None, "deploy is frozen").unwrap();
    }
    let (code, out) = hook(&g, &fixture("PostToolUse-Bash"), &[("XMCP_CONFIG", cfg.to_str().unwrap())]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    assert!(v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("@other1 → all: deploy is frozen"));
    // delivered once
    assert_eq!(hook(&g, &fixture("PostToolUse-Bash"), &[("XMCP_CONFIG", cfg.to_str().unwrap())]).1, "");
    // non-inject events stay silent even with unread mail
    Store::open_path(&g).unwrap().msg_send("/r/proj", None, Some("s1"), "x").ok();
    assert_eq!(hook(&g, &fixture("Stop"), &[("XMCP_CONFIG", cfg.to_str().unwrap())]).1, "");
}

#[test]
fn session_start_introduces_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    let (_, out) = hook(&g, &fixture("SessionStart"), &[]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().starts_with("xmcp: you are agent @s1."));
}
```

  - Update `hook_records_a_session_silently`: `SessionStart` now prints the intro, so assert empty stdout only for the other events, and that `SessionStart`'s stdout parses as JSON.
  - The `hook()` helper sets `XMCP_CONFIG` to a nonexistent tempdir path unless one is passed.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib inject hook && cargo test -p xmcp --test hook_cli`
Expected: compile errors (`inject` missing; `kind` is not an `Option`), then hook tests fail on empty stdout.

- [ ] **Step 3: Implement `inject.rs`, the `HookEvent` changes and the delivery in `hook::run`.** Update the module doc comment ("Never writes stdout…") to describe the single exception.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp`
Expected: all pass, including the `hooks_config` install/upgrade tests (now 7 events).

- [ ] **Step 5: Update the README hooks section:** `PostToolUse` is registered; hooks deliver unread messages and a session intro into Claude's context; stdout is used only for that; re-run `xmcp hooks install` after upgrading.

- [ ] **Step 6: Commit**

```bash
git add src/inject.rs src/lib.rs src/hook.rs src/hooks_config.rs tests/hook_cli.rs tests/fixtures/hooks/PostToolUse-Bash.json README.md
git commit -m "feat(hook): deliver messages and a session intro into Claude's context"
```

---

### Task 6: `xmcp say`

**Files:**
- Modify: `src/main.rs`, `tests/agents_cli.rs`, `README.md`

**Interfaces:**
- Consumes: `Store::msg_send`, `root::project_key`, `root::global_db_from_env`.
- Produces: `xmcp say [-p/--project DIR] <TEXT>…` (all remaining args joined with spaces).
  - If the first word is `@handle`, it's a direct message with the rest as the body. Otherwise it's a broadcast to the project key of `-p`, else of the cwd (honoring `XMCP_PROJECT`).
  - Sender `None` (you).
  - Prints `sent #{id} to @{handle}` or `sent #{id} to all agents in {project basename}`.
  - An unknown handle exits non-zero with `no agent @{handle}`.

- [ ] **Step 1: Write the failing tests** (in `tests/agents_cli.rs`)

```rust
#[test]
fn say_sends_direct_and_broadcast_as_user() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    let proj = dir.path().join("p");
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    let key = std::fs::canonicalize(&proj).unwrap().to_string_lossy().into_owned();
    Store::open_path(&g).unwrap().crew_ensure("abcdef12", &key, None).unwrap();
    let say = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_xmcp")).arg("say").args(args)
        .env("XMCP_GLOBAL_DB", &g).env_remove("XMCP_GLOBAL").env_remove("XMCP_PROJECT").output().unwrap();
    let o = say(&["@abcdef", "please", "rebase"]);
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("sent #1 to @abcdef"));
    let o = say(&["-p", proj.to_str().unwrap(), "standup", "in", "5"]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("to all agents in p"));
    let unread = Store::open_path(&g).unwrap().msg_unread("abcdef12", 10).unwrap();
    assert_eq!(unread.iter().map(|m| (m.sender.clone(), m.body.as_str())).collect::<Vec<_>>(),
               [(None, "please rebase"), (None, "standup in 5")]);
    let o = say(&["@nobody", "hi"]);
    assert!(!o.status.success());
}
```

- [ ] **Step 2: Run it and check it fails**

Run: `cargo test -p xmcp --test agents_cli`
Expected: FAIL (`say` is not a subcommand).

- [ ] **Step 3: Implement `Cmd::Say { project: Option<PathBuf> (#[arg(short, long)]), text: Vec<String> (#[arg(required = true, trailing_var_arg = true)]) }` and `fn say(…) -> anyhow::Result<()>`**

- [ ] **Step 4: Run all tests and check they pass, and that the viewer builds**

Run: `cargo test --workspace && cargo build -p xmcp-view`
Expected: all pass; the viewer builds.

- [ ] **Step 5: Update the README:** an `xmcp say` subsection with both forms.

- [ ] **Step 6: Commit**

```bash
git add src/main.rs tests/agents_cli.rs README.md
git commit -m "feat(cli): xmcp say messages agents as the user"
```

---

## Departures from the spec (decided while planning)

- **`handoffs` table → a `memories.recipient` column holding the handle.** Handles never change, and a column avoids a join and a second table in the project DB.
- **`owner` is set for every memory an identified agent writes,** not just private ones. Handoff notes need their author, and visibility still depends only on `scope`.
- **`SessionStart` also injects an intro** (own handle, peers, recent handoff notes). Sessions you start yourself get no xmcp preamble otherwise, and the intro is how "notes for future agents" reach them.

## Done when

- `cargo test --workspace` passes.
- After `cargo install --path .` and `xmcp hooks install`:
  - Two Claude sessions in one repo can `msg_send`, and each other's messages show up in context on the next prompt or tool call without calling `msg_inbox`.
  - `xmcp say @<handle> hi` reaches that session.
