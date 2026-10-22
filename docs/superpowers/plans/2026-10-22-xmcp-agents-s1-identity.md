# xmcp agents slice 1: Identity Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every Claude Code session becomes an addressable agent: a `crew` row with a short handle and a status. Hooks keep it current, `xmcp serve` knows which agent it serves, and agents can list each other and set their own status.

**Architecture:**
- Migration v4 adds `crew`, which hooks write in `~/.xmcp/global.db`.
- `record_session_event` upserts the crew row in the same transaction as the session row.
- `xmcp serve` now also opens the global DB. It finds its session from `CLAUDE_CODE_SESSION_ID`, and after `/clear` it follows the `claude` process pid to the newer session.
- Two new tools, `agent_list` and `agent_status`.
- The CLI gets short+long flags and `xmcp agents`.

**Tech Stack:** Rust 2024, rusqlite (bundled), rmcp 3.5, clap 4 derive, tokio; tests with tempfile + rmcp child-process client.

**Spec:** `docs/superpowers/specs/2026-10-22-xmcp-agents-design.md`. The slice index and its departures from the spec are in `docs/superpowers/plans/2026-10-22-xmcp-agents-slices.md`; read both.

## Global Constraints

- Commits: conventional style like the existing history (`feat: …`), **no `Co-Authored-By` or any other trailer**, local only, never push.
- Statuses, exactly: `starting`, `working`, `waiting`, `needs_approval`, `blocked`, `idle`, `done`, `failed`, `ended`.
- Handle: the first 6 characters of the session id with non-alphanumerics removed, lowercased. Lengthen one character at a time on a collision. Stored, so it never changes. Shown as `@<handle>`.
- `xmcp hook` never writes stdout, never fails, and stays within its 2 s budget.
- Tool errors are `isError: true` results with a readable message, never protocol errors.
- Every CLI option has a short and a long form. The hidden check flags in `xmcp-view` stay long-only.
- Tests must not touch the real `~/.xmcp`. Spawned `xmcp` processes in tests get `XMCP_GLOBAL_DB=<tempdir>/global.db`, and have `CLAUDE_CODE_SESSION_ID` and `CLAUDE_PID` removed or set explicitly (tests themselves run inside Claude Code).
- Project key = the resolved project root, canonicalized (`std::fs::canonicalize`, falling back to the path as given).

## Review Focus

1. **`xmcp serve` started outside Claude Code** (Codex, or by hand; no `CLAUDE_CODE_SESSION_ID`, no matching pid): agent tools return a clear tool error, and memory tools keep working. Test → Task 4.
2. **One project, different path spellings** (hook cwd in a subdirectory; `--project` through a symlink such as macOS `/var` → `/private/var`): one project key, so the agent shows up in `agent_list`. Tests → Task 3 (subdirectory) and Task 4 (symlink).
3. **`/clear` in a session:** `SessionEnd` for the old id, `SessionStart` for a new id, same `claude` process, and serve's env still holds the old id. Serve must act as the new session. Test → Task 4.
4. **`XMCP_GLOBAL=0`:** the hook is a silent no-op, serve's agent tools give a tool error, memory tools work. Test → Task 4.
5. **Resumed session** (ended, then a new prompt with the same id): the row comes back to `working`, `ended_at` is cleared, and the handle is unchanged. Test → Task 2.

---

### Task 1: `crew` store

**Files:**
- Create: `src/store/v4.sql`, `src/store/crew.rs`
- Modify: `src/store/mod.rs` (add `include_str!("v4.sql")` to `MIGRATIONS`, `mod crew;`, re-exports, new `StoreError` variant)

**Interfaces:**
- Produces (re-exported from `xmcp::store`):
  - `AgentStatus` via `str_enum!`: `Starting="starting"`, `Working="working"`, `Waiting="waiting"`, `NeedsApproval="needs_approval"`, `Blocked="blocked"`, `Idle="idle"`, `Done="done"`, `Failed="failed"`, `Ended="ended"`.
    - Derives `Serialize, Deserialize` with `#[serde(rename_all = "snake_case")]`, and `JsonSchema` under `feature = "mcp"`.
    - `pub fn is_live(self) -> bool`: true for everything except `Done`/`Failed`/`Ended`.
    - `ToSql`/`FromSql` like `MemoryKind`.
  - `CrewMember { session_id: String, handle: String, project: String, ticket: Option<String>, spawned: bool, parent: Option<String>, depth: i64, claude_pid: Option<i64>, status: AgentStatus, status_reason: Option<String>, task: Option<String>, started_at: String, last_seen: String, ended_at: Option<String> }`, deriving `Debug, Clone, PartialEq, Serialize`.
  - `CrewFilter { project: Option<String>, status: Option<AgentStatus> }` (`Default`). With `status: None`, only live members are returned.
  - `pub(crate) fn handle_for(session_id: &str, taken: impl Fn(&str) -> bool) -> String`
  - `Store` methods:
    - `crew_get(&self, session_id: &str) -> Result<Option<CrewMember>>`
    - `crew_by_handle(&self, handle: &str) -> Result<Option<CrewMember>>` (accepts an optional leading `@`)
    - `crew_by_claude_pid(&self, pid: i64) -> Result<Option<CrewMember>>`: the live member with that pid and the newest `last_seen`
    - `crew_list(&self, f: &CrewFilter) -> Result<Vec<CrewMember>>`: newest `last_seen` first, at most 200
    - `crew_ensure(&mut self, session_id: &str, project: &str, claude_pid: Option<i64>) -> Result<CrewMember>`: inserts with status `working` if missing; otherwise returns the row unchanged
    - `crew_set_status(&mut self, session_id: &str, status: AgentStatus, reason: Option<&str>) -> Result<CrewMember>`
  - `StoreError::UnknownAgent(String)` with the message `"no agent {0}"`.

- [ ] **Step 1: Write `src/store/v4.sql`**

```sql
-- One row per Claude Code session (an agent). Written in the global DB.
CREATE TABLE crew (
  session_id TEXT PRIMARY KEY,
  handle TEXT NOT NULL UNIQUE,
  project TEXT NOT NULL,
  ticket TEXT,
  spawned INTEGER NOT NULL DEFAULT 0,
  parent TEXT,
  depth INTEGER NOT NULL DEFAULT 0,
  claude_pid INTEGER,
  status TEXT NOT NULL,
  status_reason TEXT,
  task TEXT,
  started_at TEXT NOT NULL,
  last_seen TEXT NOT NULL,
  ended_at TEXT
);
CREATE INDEX crew_project ON crew(project, last_seen);
CREATE INDEX crew_pid ON crew(claude_pid);
```

- [ ] **Step 2: Write the failing tests in `src/store/crew.rs`** (`#[cfg(test)] mod tests`, using `crate::store::tests::temp_store`)

```rust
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
    assert_eq!((a.handle.as_str(), a.status, a.depth, a.spawned), ("aaaaaa", AgentStatus::Working, 0, false));
    let b = s.crew_ensure("aaaaaa11-x", "/other", None).unwrap();
    assert_eq!(b.project, "/r/p");
    let c = s.crew_ensure("aaaaaa22-y", "/r/p", None).unwrap();
    assert_eq!(c.handle, "aaaaaa2");
}

#[test]
fn set_status_records_reason_and_unknown_agent_errors() {
    let (_d, mut s) = temp_store();
    s.crew_ensure("bbbbbb11", "/r/p", None).unwrap();
    let m = s.crew_set_status("bbbbbb11", AgentStatus::Blocked, Some("waiting on @aaaaaa")).unwrap();
    assert_eq!((m.status, m.status_reason.as_deref()), (AgentStatus::Blocked, Some("waiting on @aaaaaa")));
    let m = s.crew_set_status("bbbbbb11", AgentStatus::Working, None).unwrap();
    assert_eq!(m.status_reason, None);
    assert!(matches!(s.crew_set_status("nope", AgentStatus::Working, None), Err(StoreError::UnknownAgent(_))));
}

#[test]
fn list_filters_project_and_live_by_default() {
    let (_d, mut s) = temp_store();
    s.crew_ensure("aaaaaa11", "/r/p", None).unwrap();
    s.crew_ensure("bbbbbb11", "/r/p", None).unwrap();
    s.crew_ensure("cccccc11", "/r/q", None).unwrap();
    s.crew_set_status("bbbbbb11", AgentStatus::Ended, None).unwrap();
    let f = CrewFilter { project: Some("/r/p".into()), status: None };
    let live: Vec<_> = s.crew_list(&f).unwrap().into_iter().map(|m| m.handle).collect();
    assert_eq!(live, ["aaaaaa"]);
    let f = CrewFilter { project: Some("/r/p".into()), status: Some(AgentStatus::Ended) };
    assert_eq!(s.crew_list(&f).unwrap()[0].handle, "bbbbbb");
}

#[test]
fn by_handle_and_by_pid() {
    let (_d, mut s) = temp_store();
    s.crew_ensure("aaaaaa11", "/r/p", Some(7)).unwrap();
    assert_eq!(s.crew_by_handle("@aaaaaa").unwrap().unwrap().session_id, "aaaaaa11");
    assert_eq!(s.crew_by_claude_pid(7).unwrap().unwrap().session_id, "aaaaaa11");
    s.crew_set_status("aaaaaa11", AgentStatus::Ended, None).unwrap();
    assert_eq!(s.crew_by_claude_pid(7).unwrap(), None); // live only
}
```

- [ ] **Step 3: Run them and check they fail**

Run: `cargo test -p xmcp --lib store::crew`
Expected: compile errors (`handle_for`, `crew_ensure`, … not defined).

- [ ] **Step 4: Implement `crew.rs` and wire it up in `mod.rs`**
  - `crew_set_status` sets `ended_at = NOW` when the status is `Ended`, `Done` or `Failed`, and clears `status_reason` when `reason` is `None`.
  - `crew_ensure` and `crew_set_status` also bump `last_seen`.
  - `handle_for`: take the alphanumeric characters, lowercased. Try prefixes of length 6, 7, … up to the full string. If all are taken, append `2`, `3`, … to the full string.
  - `crew_ensure` runs in `write_tx`, checks `taken` with `SELECT 1 FROM crew WHERE handle = ?`, and builds the row from the given values.

- [ ] **Step 5: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib store`
Expected: all pass, including `migrations_are_idempotent` (now 4 migrations).

- [ ] **Step 6: Commit**

```bash
git add src/store/v4.sql src/store/crew.rs src/store/mod.rs
git commit -m "feat(store): crew table with agent handles and statuses"
```

---

### Task 2: Hooks keep crew current

**Files:**
- Modify: `src/store/sessions.rs` (`SessionUpdate`, `record_session_event`, tests' `up` helper)
- Modify: `src/hook.rs` (`parse` sets the new fields to `None`)
- Modify: `src/store/crew.rs` (status transition function + tests)

**Interfaces:**
- Consumes: Task 1's `crew` table, `handle_for`, `AgentStatus`.
- Produces:
  - `SessionUpdate` gains `pub root: Option<String>` (the project key; `None` → use `project`) and `pub claude_pid: Option<i64>`.
  - `pub(crate) fn next_status(current: Option<AgentStatus>, kind: SessionKind, spawned: bool) -> AgentStatus` in `crew.rs`.

Transition table for `next_status` (`current` is `None` for a new row):

| kind | result |
|---|---|
| `Start` | `Working` if `spawned`, else `Waiting` |
| `Prompt`, `Tool`, `Write`, `Read` | `Working` (clears `blocked`) |
| `Stop` | unchanged if `current` is `Blocked` or `NeedsApproval`; else `Idle` if `spawned`, else `Waiting` |
| `End` | `Ended` |

- [ ] **Step 1: Write the failing tests**
  - In `crew.rs`:

```rust
#[test]
fn next_status_table() {
    use SessionKind as K; use AgentStatus as S;
    assert_eq!(next_status(None, K::Start, false), S::Waiting);
    assert_eq!(next_status(None, K::Start, true), S::Working);
    assert_eq!(next_status(Some(S::Blocked), K::Tool, false), S::Working);
    assert_eq!(next_status(Some(S::Blocked), K::Stop, false), S::Blocked);
    assert_eq!(next_status(Some(S::Working), K::Stop, true), S::Idle);
    assert_eq!(next_status(Some(S::Working), K::Stop, false), S::Waiting);
    assert_eq!(next_status(Some(S::Working), K::End, false), S::Ended);
}
```

  - In `sessions.rs` tests, the `up` helper gets `root: Some("/r/proj".into()), claude_pid: Some(99)`, and two new tests:

```rust
#[test]
fn hook_events_drive_crew_row() {
    let (_d, mut s) = temp_store();
    s.record_session_event(&up(SessionKind::Start, None)).unwrap();
    let m = s.crew_get("s-1").unwrap().unwrap();
    assert_eq!((m.handle.as_str(), m.project.as_str(), m.status, m.claude_pid), ("s1", "/r/proj", AgentStatus::Waiting, Some(99)));
    s.record_session_event(&up(SessionKind::Prompt, Some("fix auth"))).unwrap();
    let m = s.crew_get("s-1").unwrap().unwrap();
    assert_eq!((m.status, m.task.as_deref()), (AgentStatus::Working, Some("fix auth")));
}

#[test]
fn ended_session_revives_with_same_handle() {
    let (_d, mut s) = temp_store();
    s.record_session_event(&up(SessionKind::Prompt, Some("a"))).unwrap();
    s.record_session_event(&up(SessionKind::End, None)).unwrap();
    let m = s.crew_get("s-1").unwrap().unwrap();
    assert_eq!(m.status, AgentStatus::Ended);
    assert!(m.ended_at.is_some());
    s.record_session_event(&up(SessionKind::Prompt, Some("b"))).unwrap();
    let m = s.crew_get("s-1").unwrap().unwrap();
    assert_eq!((m.status, m.ended_at, m.handle.as_str()), (AgentStatus::Working, None, "s1"));
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib store`
Expected: compile errors (missing `root`/`claude_pid` fields, `next_status`).

- [ ] **Step 3: Implement**
  - Add the two fields to `SessionUpdate`, and set them to `None` in `hook::parse`.
  - Write `next_status`.
  - In `record_session_event`, inside the existing transaction and after the `sessions` upsert, upsert `crew`:
    - **Insert:** handle from `handle_for`; `project = root.unwrap_or(project)`; status `next_status(None, …)`; `task` from a `Prompt`.
    - **Update:** `last_seen`; `claude_pid` when given; status via `next_status(Some(current), kind, spawned)`; `task` on `Prompt`; `ended_at` set on `End`, cleared otherwise; `status_reason` cleared unless the status stays `Blocked`/`NeedsApproval`.
    - The project of an existing row is never changed.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp`
Expected: all pass, including the existing `sessions` and `hook` tests.

- [ ] **Step 5: Commit**

```bash
git add src/store/sessions.rs src/store/crew.rs src/hook.rs
git commit -m "feat(store): hook observations keep crew status current"
```

---

### Task 3: Hook fills project root and `claude` pid

**Files:**
- Modify: `src/pid.rs` (process ancestry)
- Modify: `src/root.rs` (`canonical`)
- Modify: `src/hook.rs` (`run`)
- Test: `tests/hook_cli.rs`

**Interfaces:**
- Produces:
  - `pid::parent_of(pid: i64) -> Option<(i64, String)>`: (parent pid, executable basename), from `ps -o ppid=,comm= -p <pid>`.
  - `pid::claude_pid() -> Option<i64>`: `$CLAUDE_PID` if it parses; otherwise walk up from `std::os::unix::process::parent_id()`, skipping shells (`sh`, `bash`, `zsh`, `dash`, `fish`), at most 4 steps, and return the first non-shell pid.
  - `root::canonical(p: &Path) -> PathBuf`: `fs::canonicalize(p)`, falling back to `p` as given.
  - `root::project_key(cwd: &Path) -> String`: `canonical(&resolve(None, None, cwd))` as a lossy string.

- [ ] **Step 1: Write the failing tests**
  - `pid.rs`:

```rust
#[test]
fn parent_of_self_is_our_parent() {
    let (ppid, _comm) = parent_of(std::process::id() as i64).unwrap();
    assert_eq!(ppid, std::os::unix::process::parent_id() as i64);
    assert_eq!(parent_of(i32::MAX as i64), None);
}
```

  - `root.rs`: `project_key` of `<tmp>/repo/a/b` (with `<tmp>/repo/.git` created) equals `canonical(<tmp>/repo)`.
  - `tests/hook_cli.rs`. The `hook()` helper must `env_remove("CLAUDE_PID")`.

```rust
#[test]
fn hook_records_crew_at_project_root_from_subdir() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("a/b")).unwrap();
    let g = dir.path().join("global.db");
    let input = fixture("SessionStart").replace("/r/proj", repo.join("a/b").to_str().unwrap());
    let (code, out) = hook(&g, &input, &[("CLAUDE_PID", "4242")]);
    assert_eq!((code, out.as_str()), (0, ""));
    let m = Store::open_path(&g).unwrap().crew_get("s-1").unwrap().unwrap();
    assert_eq!(m.project, std::fs::canonicalize(&repo).unwrap().to_string_lossy());
    assert_eq!(m.claude_pid, Some(4242));
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib pid root && cargo test -p xmcp --test hook_cli`
Expected: compile errors / `project` equals the subdirectory and `claude_pid` is `None`.

- [ ] **Step 3: Implement**
  - Add `parent_of`, `claude_pid`, `canonical` and `project_key`.
  - In `hook::run`, after `parse`, set `root = Some(project_key(cwd))` when `cwd` is non-empty, and `claude_pid = pid::claude_pid()` on every update. Compute both once.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp`
Expected: all pass. `hook_records_a_session_silently` still has empty stdout.

- [ ] **Step 5: Commit**

```bash
git add src/pid.rs src/root.rs src/hook.rs tests/hook_cli.rs
git commit -m "feat(hook): crew rows keyed by project root with the claude pid"
```

---

### Task 4: `xmcp serve` knows its agent; `agent_list` / `agent_status`

**Files:**
- Modify: `src/mcp.rs`
- Test: `tests/mcp_stdio.rs`
- Modify: `README.md` (Tools table: two rows; a short "Agents" note on handles and statuses)

**Interfaces:**
- Consumes: Tasks 1–3 (`crew_*`, `pid::claude_pid`, `root::canonical`, `root::global_db_from_env`).
- Produces:
  - `XmcpServer::new(store: Store, global: Option<Store>, root: &Path) -> Self`. The server keeps the project key `canonical(root)` and `session: Option<String>` read once from `CLAUDE_CODE_SESSION_ID`.
  - `fn me(&self) -> Result<CrewMember, StoreError>`, which resolves this server's agent:
    1. If `global` is `None` → `Invalid("agent tools need the global DB (~/.xmcp/global.db); XMCP_GLOBAL=0 turns it off")`.
    2. If `session` is set and its row is missing or live → `crew_ensure(session, key, claude_pid())`.
    3. If its row has ended, or `session` is unset → `crew_by_claude_pid(claude_pid())`, if one is found.
    4. Else, with `session` set → that ended row.
    5. Else → `Invalid("no Claude Code session: CLAUDE_CODE_SESSION_ID is unset and no hook has reported this claude process")`.
  - Tool `agent_list`, args `AgentListArgs { project: Option<String>, status: Option<AgentStatus> }`; `project` defaults to this server's key (`"all"` = every project). Returns `{"you": "<handle>" | null, "agents": [CrewMember…]}`. `you` is null when `me()` fails; the list still works whenever the global DB is open.
  - Tool `agent_status`, args `AgentStatusArgs { status: AgentStatus, reason: Option<String> }`. Only `blocked`, `waiting` and `working` are accepted; anything else → `Invalid("agents can set status to blocked, waiting or working")`. Returns the updated `CrewMember`.
  - Tool descriptions (exact):
    - `agent_list`: `"List agents (Claude sessions) in this project: handle, status, reason, task. \"you\" is your own handle."`
    - `agent_status`: `"Set your own status: blocked (give a reason), waiting, or working."`
  - `serve()` opens the global DB with `Store::open_path`. On failure it logs at `warn` and runs with `None`.

- [ ] **Step 1: Write the failing tests in `tests/mcp_stdio.rs`**

Change `connect` to `connect_env(root, global: &Path, name, env: &[(&str, Option<&str>)])`.
- It sets `XMCP_GLOBAL_DB=global`, then removes `CLAUDE_CODE_SESSION_ID`, `CLAUDE_PID` and `XMCP_GLOBAL`, then applies `env` (`None` = remove).
- `connect(root, name)` calls it with `root.join(".xmcp/global.db")` and `&[]`, so existing tests never share a global DB.
- New tests put the project in `dir/proj` and the global DB at `dir/global.db`. Below, `connect_env(&proj, "a", …)` is shorthand for `connect_env(&proj, &dir.path().join("global.db"), "a", …)`.

```rust
#[tokio::test]
async fn agent_tools_know_who_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let c = connect_env(&proj, "a", &[("CLAUDE_CODE_SESSION_ID", Some("abcdef12-0000"))]).await;
    let l = json_of(&call(&c, "agent_list", json!({})).await);
    assert_eq!(l["you"], "abcdef");
    assert_eq!(l["agents"][0]["status"], "working");
    let m = json_of(&call(&c, "agent_status", json!({"status": "blocked", "reason": "need @x"})).await);
    assert_eq!((m["status"].as_str(), m["status_reason"].as_str()), (Some("blocked"), Some("need @x")));
    let bad = call(&c, "agent_status", json!({"status": "done"})).await;
    assert_eq!(bad.is_error, Some(true));
}

#[tokio::test]
async fn symlinked_project_path_is_one_project() {
    // macOS tempdirs live under /var → /private/var; also create an explicit symlink
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&proj, &link).unwrap();
    let a = connect_env(&proj, "a", &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))]).await;
    let b = connect_env(&link, "b", &[("CLAUDE_CODE_SESSION_ID", Some("bbbbbb11"))]).await;
    json_of(&call(&a, "agent_list", json!({})).await);
    let l = json_of(&call(&b, "agent_list", json!({})).await);
    assert_eq!(l["agents"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn after_clear_serve_follows_the_new_session() {
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let g = dir.path().join("global.db");
    // the test process is serve's parent, so it plays `claude`
    let me = std::process::id() as i64;
    {
        let mut s = Store::open_path(&g).unwrap();
        s.crew_ensure("old11111", proj.to_str().unwrap(), Some(me)).unwrap();
        s.crew_set_status("old11111", AgentStatus::Ended, None).unwrap();
        s.crew_ensure("new22222", proj.to_str().unwrap(), Some(me)).unwrap();
    }
    let c = connect_env(&proj, "a", &[("CLAUDE_CODE_SESSION_ID", Some("old11111"))]).await;
    assert_eq!(json_of(&call(&c, "agent_list", json!({})).await)["you"], "new222");
}

#[tokio::test]
async fn without_claude_session_agent_tools_error_but_memory_works() {
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let c = connect(&proj, "codex").await;
    let r = call(&c, "agent_status", json!({"status": "working"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("CLAUDE_CODE_SESSION_ID"));
    json_of(&call(&c, "memory_write", json!({"kind": "note", "title": "t", "body": "b"})).await);
}

#[tokio::test]
async fn global_off_agent_tools_error_but_memory_works() {
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let c = connect_env(&proj, "a", &[("XMCP_GLOBAL", Some("0")), ("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))]).await;
    let r = call(&c, "agent_list", json!({})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("XMCP_GLOBAL=0"));
    json_of(&call(&c, "memory_write", json!({"kind": "note", "title": "t", "body": "b"})).await);
}
```

Also add `"agent_list"` and `"agent_status"` to the tool-name loop in `tools_roundtrip_and_log_events`.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --test mcp_stdio`
Expected: new tests fail (unknown tool `agent_list`).

- [ ] **Step 3: Implement it in `src/mcp.rs`**
  - Follow the existing tool pattern: raw `JsonObject` args → `parse::<T>` → `to_result`.
  - Keep `global` as `Option<Arc<Mutex<Store>>>`.
  - The `Store::crew_*` methods return `StoreError`, and `UnknownAgent` maps to a tool error like `Invalid`.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp`
Expected: all pass.

- [ ] **Step 5: Update the README**
  - Two Tools rows.
  - Under "Tools", a paragraph: each Claude session is an agent with handle `@<first 6 of session id>`, the statuses list, and that agent tools need Claude Code and the global DB.

- [ ] **Step 6: Commit**

```bash
git add src/mcp.rs tests/mcp_stdio.rs README.md
git commit -m "feat(mcp): agent_list and agent_status; serve resolves its session"
```

---

### Task 5: CLI short flags and `xmcp agents`

**Files:**
- Modify: `src/main.rs`, `view/src/main.rs`, `Cargo.toml` (`[[test]] name = "agents_cli"`, `required-features = ["mcp"]`)
- Create: `tests/agents_cli.rs`
- Modify: `README.md` (flags, `xmcp agents`)

**Interfaces:**
- Consumes: `Store::crew_list`, `CrewFilter`, `root::canonical`, `root::global_db_from_env`.
- Produces:
  - `xmcp serve -p/--project DIR`.
  - `xmcp agents [-l/--list] [-p/--project DIR] [-a/--all]`. `--list` is the default action; `-p` defaults to the resolved project of the cwd; `-a` lists every project and includes ended agents.
  - Output, one line per agent: `@{handle:<8} {status:<14} {project_basename:<16} {task or "-"}{" — " + reason if any}`. With no agents: `no agents`.
  - `xmcp-view -p/--project DIR`.

- [ ] **Step 1: Write the failing test `tests/agents_cli.rs`**

```rust
use std::process::Command;
use xmcp::store::{AgentStatus, Store};

#[test]
fn agents_list_prints_handles_status_and_reason() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    {
        let mut s = Store::open_path(&g).unwrap();
        s.crew_ensure("abcdef12", "/r/alpha", None).unwrap();
        s.crew_set_status("abcdef12", AgentStatus::Blocked, Some("lock on src/a.rs")).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_xmcp"))
        .args(["agents", "-l", "-a"])
        .env("XMCP_GLOBAL_DB", &g)
        .env_remove("XMCP_GLOBAL")
        .output()
        .unwrap();
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success());
    assert!(s.contains("@abcdef") && s.contains("blocked") && s.contains("alpha") && s.contains("lock on src/a.rs"), "{s}");
}

#[test]
fn short_project_flag_works_for_serve() {
    let out = Command::new(env!("CARGO_BIN_EXE_xmcp")).args(["serve", "--help"]).output().unwrap();
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("-p, --project"), "{s}");
}
```

- [ ] **Step 2: Run it and check it fails**

Run: `cargo test -p xmcp --test agents_cli`
Expected: FAIL (`agents` is not a subcommand; `-p` is missing from the help).

- [ ] **Step 3: Implement**
  - Add `short` to every `#[arg(long)]` in `src/main.rs` and to `--project` in `view/src/main.rs`; leave the hidden check flags long-only.
  - Add `Cmd::Agents { list, project, all }` and a `fn agents(…) -> anyhow::Result<()>` that prints as specified above.

- [ ] **Step 4: Run all tests and check they pass, including a viewer check**

Run: `cargo test --workspace && cargo build -p xmcp-view`
Expected: all pass; the viewer builds.

- [ ] **Step 5: Update the README**
  - Use `-p` in the examples.
  - Add an `xmcp agents` subsection with sample output.

- [ ] **Step 6: Commit**

```bash
git add src/main.rs view/src/main.rs Cargo.toml tests/agents_cli.rs README.md
git commit -m "feat(cli): short flags; xmcp agents lists agents and statuses"
```

---

## Done when

- `cargo test --workspace` passes.
- After `cargo install --path .`, and in a fresh Claude Code session in this repo:
  - `xmcp agents -l` shows the session with its handle and status.
  - The session's `agent_list` tool returns `you` = that handle.
