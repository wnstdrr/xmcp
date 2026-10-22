# xmcp agents slice 3: Locks & commits Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:**
- Agents in one project can't edit the same file at once. The hook takes a whole-file lock on every edit and blocks an edit to a file another agent holds.
- Agents finish with `agent_finish`. It commits only the files they locked, locally, as `<TICKET> <Title>` with no trailers, then releases the locks and reports to the agent that started them.
- Agents xmcp starts can never `git push`.

**Architecture:**
- Migration v6 adds a `locks` table, used in the global DB.
- The `PreToolUse` hook does three things:
  - lock-checks `Edit`, `MultiEdit`, `Write` and `NotebookEdit`
  - checks `Bash` for `git push`
  - writes a `permissionDecision: "deny"` JSON object on stdout to block the call
- A new `xmcp::git` module holds the pure commit-message and push-detection helpers, plus the commit itself. Commits run serialized under an `flock` on `<root>/.xmcp/commit.lock`.
- MCP gets `lock_acquire`, `lock_release`, `lock_list` and `agent_finish`.

**Tech Stack:** Rust 2024, rusqlite, rmcp 3.5, `regex = "1"` (new; for `commits.ticket_pattern`), `libc::flock`, the `git` CLI (2.56 here) through `std::process::Command`.

**Spec:** `docs/superpowers/specs/2026-10-22-xmcp-agents-design.md`, sections "Working tree, locks and commits" and "MCP tools". Slice index: `docs/superpowers/plans/2026-10-22-xmcp-agents-slices.md`. Slices 1 and 2 are on `feat/agents` and provide:
- `crew` (with `spawned`, `parent`, `ticket`, `last_seen`), `Store::crew_*`, `crew_live_ids`, `crew_reap`
- `XmcpServer::me()`, `access()`, `write_memory()`
- `msg_send`
- `config::load_default()` (`locks.stale_secs`, `commits.subject_max`, `commits.ticket_pattern`)
- `root::project_key`, `root::canonical`
- the hook's `run()` → `record_session_event` → `deliver` flow

## Global Constraints

- Commits: conventional style (`feat: …`) for this repo's own commits, **no `Co-Authored-By` or any other trailer**, local only, never push.
- **Messages for agent commits:**
  - Subject `<TICKET> <Title>` (e.g. `PREF-322 Add lock table`), or just `<Title>` with no ticket.
  - Subject at most `commits.subject_max` (72) characters.
  - Optional body of 1–3 non-empty lines.
  - Any `Co-Authored-By:` / `Signed-off-by:` / other `*-by:` line → rejected.
  - Agent commits are local only, and only paths the agent holds locks on are staged and committed (`git add -A -- <paths>` then `git commit -m … -- <paths>`).
- **Ticket lookup** (first match wins): the agent's `crew.ticket`, then its parent's `crew.ticket`, then the first match of `commits.ticket_pattern` in the current branch name, otherwise none. A title that already starts with the ticket isn't prefixed again.
- **Locks:**
  - Whole-file, keyed by (project key, path relative to the canonical project root).
  - A lock counts as held only while its holder is live (`AgentStatus::is_live`) and was seen within `locks.stale_secs` (900). Otherwise the next agent takes it over.
  - Paths outside the project root are never locked.
- **Deny reason text** (exact): `"<path> locked by @<handle>; message them or work elsewhere"`. The blocked agent's status becomes `blocked` with that reason.
- **Push denial** applies only to agents xmcp started (`crew.spawned = 1`). Reason (exact): `"agents started by xmcp never push; commit with agent_finish and leave pushing to the user"`.
- **Hook stdout:** the hook writes stdout only as one JSON object, in exactly one of two cases:
  - the slice 2 `UserPromptSubmit` delivery
  - a `PreToolUse` deny: `{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"<reason>"}}`
  - Allowed calls print nothing.
- Tests never touch the real `~/.xmcp` or `~/.gitconfig` state. Test repos set a local `user.name` / `user.email` and `commit.gpgsign=false`.

## Review Focus

1. **Edits to a file that doesn't exist yet (`Write`), relative paths, and paths outside the project:** new and relative files lock under the same relative key as existing ones; outside paths are allowed without a lock. Test → Task 3 (`edit_paths_normalize_and_outside_is_unlocked`).
2. **A lock whose holder ended or went stale:** the next agent takes it over; it never blocks forever. Test → Task 1 (`ended_or_stale_holder_is_taken_over`).
3. **`agent_finish` when the commit fails** (not a git repo, a pre-commit hook rejects it, a bad message): clear tool error; locks still held; status not `done`; parent not notified. Test → Task 5 (`finish_failure_keeps_locks_and_status`).
4. **Your own uncommitted work elsewhere in the tree**, staged or not: never included in an agent's commit, and still staged/modified afterwards. Test → Task 2 (`commit_paths_commits_only_given_paths`).
5. **Push spelled other ways** (`git -C dir push`, `cd x && git push origin`, `git -c k=v push`) is denied; `git log --grep push` and `echo git push` are not. Test → Task 2 (`push_detection`).

---

### Task 1: Locks store

**Files:**
- Create: `src/store/v6.sql`, `src/store/locks.rs`
- Modify: `src/store/mod.rs` (migration, `mod locks;`, re-export `Lock`, new `StoreError::Locked`), `src/store/crew.rs` (`record`: `End` releases the session's locks)

**Interfaces:**
- Consumes: the `crew` table (`status`, `last_seen`, `handle`).
- Produces:
  - `StoreError::Locked { path: String, holder: String }`, with `#[error("{path} locked by @{holder}; message them or work elsewhere")]`. `holder` is the handle.
  - `Lock { project: String, path: String, holder: String, holder_handle: Option<String>, acquired_at: String }`, deriving `Debug, Clone, PartialEq, Serialize`.
  - `Store` methods:
    - `lock_acquire(&mut self, project: &str, holder: &str, paths: &[String], stale_secs: u64) -> Result<Vec<Lock>>`
      - All or nothing, in one write transaction.
      - Paths already held by `holder` are kept, and free or taken-over paths get `acquired_at = NOW`.
      - The first conflicting path → `Err(Locked { path, holder })` and nothing changes.
      - Returns the `holder`'s locks for `paths`.
    - `lock_release(&mut self, project: &str, holder: &str, paths: Option<&[String]>) -> Result<usize>` (`None` = all of the holder's locks in the project)
    - `lock_list(&self, project: &str) -> Result<Vec<Lock>>`, ordered by path
  - `crew::record` on `SessionKind::End` deletes every lock whose holder is that session, in the same transaction.

- [ ] **Step 1: Write `src/store/v6.sql`**

```sql
-- Whole-file edit locks (global DB). path is relative to the project root.
CREATE TABLE locks (
  project TEXT NOT NULL,
  path TEXT NOT NULL,
  holder TEXT NOT NULL,
  acquired_at TEXT NOT NULL,
  PRIMARY KEY (project, path)
);
CREATE INDEX locks_holder ON locks(holder);
```

- [ ] **Step 2: Write the failing tests** (in `src/store/locks.rs`; two agents `aaaaaa11` and `bbbbbb11` in `/r/p` from `crew_ensure`)

```rust
fn p(v: &[&str]) -> Vec<String> { v.iter().map(|s| s.to_string()).collect() }

#[test]
fn acquire_is_all_or_nothing_and_names_the_holder() {
    let (_d, mut s) = two();
    s.lock_acquire("/r/p", "aaaaaa11", &p(&["src/a.rs"]), 900).unwrap();
    let e = s.lock_acquire("/r/p", "bbbbbb11", &p(&["src/b.rs", "src/a.rs"]), 900).unwrap_err();
    assert_eq!(e.to_string(), "src/a.rs locked by @aaaaaa; message them or work elsewhere");
    assert!(s.lock_list("/r/p").unwrap().iter().all(|l| l.holder == "aaaaaa11")); // b.rs not taken
    // re-acquiring your own lock is fine
    assert_eq!(s.lock_acquire("/r/p", "aaaaaa11", &p(&["src/a.rs"]), 900).unwrap().len(), 1);
    // same path in another project is a different lock
    s.lock_acquire("/r/q", "bbbbbb11", &p(&["src/a.rs"]), 900).unwrap();
}

#[test]
fn ended_or_stale_holder_is_taken_over() {
    let (_d, mut s) = two();
    s.lock_acquire("/r/p", "aaaaaa11", &p(&["x"]), 900).unwrap();
    s.crew_set_status("aaaaaa11", AgentStatus::Ended, None).unwrap();
    assert_eq!(s.lock_acquire("/r/p", "bbbbbb11", &p(&["x"]), 900).unwrap()[0].holder, "bbbbbb11");
    // stale: holder live but not seen for longer than stale_secs
    s.crew_ensure("cccccc11", "/r/p", None).unwrap();
    s.lock_acquire("/r/p", "cccccc11", &p(&["y"]), 900).unwrap();
    s.conn.execute("UPDATE crew SET last_seen = '2000-01-01T00:00:00.000Z' WHERE session_id = 'cccccc11'", []).unwrap();
    assert!(s.lock_acquire("/r/p", "bbbbbb11", &p(&["y"]), 900).is_ok());
}

#[test]
fn release_some_or_all_and_session_end_releases() {
    let (_d, mut s) = two();
    s.lock_acquire("/r/p", "aaaaaa11", &p(&["x", "y", "z"]), 900).unwrap();
    assert_eq!(s.lock_release("/r/p", "aaaaaa11", Some(&p(&["x"]))).unwrap(), 1);
    assert_eq!(s.lock_release("/r/p", "bbbbbb11", None).unwrap(), 0); // not b's
    assert_eq!(s.lock_list("/r/p").unwrap().len(), 2);
    let end = SessionUpdate { session_id: "aaaaaa11".into(), project: "/r/p".into(), kind: SessionKind::End,
                              text: None, created: None, root: Some("/r/p".into()), claude_pid: None };
    s.record_session_event(&end).unwrap();
    assert!(s.lock_list("/r/p").unwrap().is_empty());
}
```

- [ ] **Step 3: Run them and check they fail**

Run: `cargo test -p xmcp --lib store::locks`
Expected: compile errors (`lock_acquire` etc. not defined).

- [ ] **Step 4: Implement `locks.rs`, `v6.sql` wiring, `StoreError::Locked`, and the `End` release in `crew::record`**
  - The conflict check joins `crew` on `holder`: a row blocks only if `holder != :me`, the holder's status is live, and `(julianday('now') - julianday(last_seen)) * 86400 < :stale`.
  - `holder_handle` comes from a `LEFT JOIN crew`.

- [ ] **Step 5: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib store`
Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add src/store/v6.sql src/store/locks.rs src/store/mod.rs src/store/crew.rs
git commit -m "feat(store): whole-file edit locks that expire with their holder"
```

---

### Task 2: `xmcp::git` helpers

**Files:**
- Create: `src/git.rs`
- Modify: `src/lib.rs` (`pub mod git;`), `Cargo.toml` (`regex = "1"`)

**Interfaces:**
- Produces:
  - `pub fn ticket_from_branch(branch: &str, pattern: &str) -> Option<String>`: the first regex match, or `None` (also when the pattern is invalid).
  - `pub fn commit_message(ticket: Option<&str>, title: &str, body: Option<&str>, subject_max: usize) -> Result<String, String>`. Its `Err` texts (exact):
    - `"commit title must be one non-empty line"`
    - `"commit subject is {n} characters; keep it to {max}"`
    - `"commit body is at most 3 lines"`
    - `"no trailers (Co-Authored-By, Signed-off-by, …) in agent commits"`
    - The output is `subject` or `subject\n\nbody`, where body lines are trimmed and blank ones dropped.
  - `pub fn is_push(command: &str) -> bool`:
    - Split on `;`, `&&`, `||`, `|` and newlines.
    - In each segment, find a `git` word that is the command (the first word, or the first after `cd …` / `env …` / `VAR=x` prefixes).
    - Skip git's global options (`-C <dir>`, `-c <k=v>`, `--git-dir=…`, `--work-tree=…`, `--no-pager`).
    - True if the subcommand is `push`.
  - `pub fn current_branch(root: &Path) -> Option<String>`: `git -C root rev-parse --abbrev-ref HEAD`.
  - `pub fn commit_paths(root: &Path, paths: &[String], message: &str) -> std::io::Result<Option<String>>`:
    1. Hold an exclusive `flock` on `<root>/.xmcp/commit.lock` (created if missing) for the duration.
    2. Find the paths that actually changed (`git status --porcelain -- <paths>`).
    3. If none → `Ok(None)`.
    4. Else `git add -A -- <changed>`, then `git commit -q -m <subject> [-m <body>] -- <changed>`.
    5. Return `Some(<short sha>)`.
    - A git failure → `Err(io::Error::other(<git's stderr, trimmed>))`.

- [ ] **Step 1: Write the failing tests** (in `src/git.rs`; `fn repo() -> TempDir` runs `git init -q`, sets `user.name`, `user.email` and `commit.gpgsign=false` locally, and makes one initial commit)

```rust
#[test]
fn messages_get_ticket_and_stay_short_without_trailers() {
    assert_eq!(commit_message(Some("PREF-322"), "Add lock table", None, 72).unwrap(), "PREF-322 Add lock table");
    assert_eq!(commit_message(Some("PREF-322"), "PREF-322 Add lock table", None, 72).unwrap(), "PREF-322 Add lock table");
    assert_eq!(commit_message(None, "Add x", Some("why\n\n because "), 72).unwrap(), "Add x\n\nwhy\nbecause");
    assert!(commit_message(None, "a\nb", None, 72).is_err());
    assert!(commit_message(None, " ", None, 72).is_err());
    assert_eq!(commit_message(None, &"x".repeat(73), None, 72).unwrap_err(), "commit subject is 73 characters; keep it to 72");
    assert!(commit_message(None, "t", Some("a\nb\nc\nd"), 72).is_err());
    assert!(commit_message(None, "t", Some("Co-Authored-By: Claude <x@y>"), 72).is_err());
    assert!(commit_message(None, "t", Some("signed-off-by: me"), 72).is_err());
}

#[test]
fn ticket_comes_from_branch_name() {
    assert_eq!(ticket_from_branch("feat/PREF-322-locks", "[A-Z]+-\\d+").as_deref(), Some("PREF-322"));
    assert_eq!(ticket_from_branch("feat/agents", "[A-Z]+-\\d+"), None);
    assert_eq!(ticket_from_branch("x", "(["), None); // bad pattern
}

#[test]
fn push_detection() {
    for yes in ["git push", "git push origin main", "cd x && git push", "git -C dir push",
                "git -c a=b push --force", "FOO=1 git push", "make; git  push"] {
        assert!(is_push(yes), "{yes}");
    }
    for no in ["git log --grep push", "echo git push", "git status", "gitpush", "grep push file"] {
        assert!(!is_push(no), "{no}");
    }
}

#[test]
fn commit_paths_commits_only_given_paths() {
    let r = repo();
    let w = |f: &str, t: &str| std::fs::write(r.path().join(f), t).unwrap();
    w("mine.rs", "new");
    w("yours.rs", "user work");
    git(&r, &["add", "yours.rs"]); // the user's staged change
    let sha = commit_paths(r.path(), &["mine.rs".into()], "PREF-1 Mine").unwrap().unwrap();
    assert_eq!(git_out(&r, &["show", "--name-only", "--format=%s", &sha]).trim(), "PREF-1 Mine\n\nmine.rs");
    assert!(git_out(&r, &["status", "--porcelain"]).contains("A  yours.rs")); // still staged, not committed
    assert_eq!(commit_paths(r.path(), &["mine.rs".into()], "again").unwrap(), None); // nothing changed
}

#[test]
fn commit_paths_reports_git_errors() {
    let d = tempfile::tempdir().unwrap(); // not a repo
    std::fs::write(d.path().join("a"), "x").unwrap();
    assert!(commit_paths(d.path(), &["a".into()], "t").is_err());
}
```

  - `git` and `git_out` are small test helpers that run `git -C <repo> …`.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib git::`
Expected: compile errors (functions not defined).

- [ ] **Step 3: Implement `src/git.rs`; add `regex`; `pub mod git;`**

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib git::`
Expected: 5 passed.

- [ ] **Step 5: Commit**

```bash
git add src/git.rs src/lib.rs Cargo.toml Cargo.lock
git commit -m "feat: git helpers for agent commits and push detection"
```

---

### Task 3: Hook guards edits and pushes

**Files:**
- Modify: `src/root.rs` (`rel_path`), `src/hook.rs` (`guard`, `run`), `tests/hook_cli.rs`, `tests/fixtures/hooks/PreToolUse-Edit.json` (new), `README.md` (hooks section)

**Interfaces:**
- Consumes: Task 1's `lock_acquire`, Task 2's `is_push`, `config::load_default`, `crew_get`, `crew_set_status`.
- Produces:
  - `root::rel_path(root: &Path, cwd: &Path, file: &str) -> Option<String>`:
    - Resolve `file` against `cwd` if it's relative.
    - Canonicalize its nearest existing ancestor and re-append the rest, so files that don't exist yet work.
    - Strip `canonical(root)`.
    - `None` if the file is outside the root.
    - Separators are `/`.
  - `pub(crate) fn guard(store: &mut Store, session: &str, root: &Path, cwd: &Path, tool: &str, input: &Value, cfg: &Config) -> Option<String>`, which returns a deny reason:
    - **Edit tools** `Edit`, `MultiEdit` and `Write` (`input.file_path`), and `NotebookEdit` (`input.notebook_path`):
      - `rel_path` → `lock_acquire(project_key, session, [rel], cfg.locks.stale_secs)`.
      - On `Locked`: `crew_set_status(session, Blocked, Some(reason))` and return the reason.
      - No session row, no path, or a path outside the root → `None`.
    - **`Bash`:** if `crew_get(session).spawned` and `is_push(input.command)` → the push reason.
    - Anything else → `None`.
  - `hook::run` calls `guard` for `PreToolUse` after recording, and on `Some(reason)` prints the deny JSON (Global Constraints). Any error → allow and print nothing.
- Fixture `PreToolUse-Edit.json`: a `PreToolUse` payload with `"tool_name": "Edit"` and `"tool_input": {"file_path": "/r/proj/src/a.rs", "old_string": "a", "new_string": "b"}`; tests replace `/r/proj` with a temp repo path.

- [ ] **Step 1: Write the failing tests**
  - In `src/root.rs`:

```rust
#[test]
fn edit_paths_normalize_and_outside_is_unlocked() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/a.rs"), "").unwrap();
    let abs = repo.join("src/a.rs");
    assert_eq!(rel_path(&repo, &repo, abs.to_str().unwrap()).as_deref(), Some("src/a.rs"));
    assert_eq!(rel_path(&repo, &repo.join("src"), "a.rs").as_deref(), Some("src/a.rs"));
    assert_eq!(rel_path(&repo, &repo, "src/new/dir/b.rs").as_deref(), Some("src/new/dir/b.rs")); // not created yet
    assert_eq!(rel_path(&repo, &repo, tmp.path().join("other.rs").to_str().unwrap()), None);
    assert_eq!(rel_path(&repo, &repo, "../escape.rs"), None);
}
```

  - In `tests/hook_cli.rs`:

```rust
#[test]
fn second_editor_is_denied_and_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let g = dir.path().join("global.db");
    let as_session = |f: &str, sid: &str| fixture(f).replace("/r/proj", repo.to_str().unwrap()).replace("\"s-1\"", &format!("\"{sid}\""));
    hook(&g, &as_session("SessionStart", "aaaaaa11"), &[]);
    hook(&g, &as_session("SessionStart", "bbbbbb11"), &[]);
    assert_eq!(hook(&g, &as_session("PreToolUse-Edit", "aaaaaa11"), &[]).1, ""); // a takes the lock
    let (code, out) = hook(&g, &as_session("PreToolUse-Edit", "bbbbbb11"), &[]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(v["hookSpecificOutput"]["permissionDecisionReason"], "src/a.rs locked by @aaaaaa; message them or work elsewhere");
    let b = Store::open_path(&g).unwrap().crew_get("bbbbbb11").unwrap().unwrap();
    assert_eq!(b.status, AgentStatus::Blocked);
}

#[test]
fn spawned_agents_cannot_push_but_you_can() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    let push = fixture("PreToolUse-Bash").replace("echo hi", "git push origin main");
    hook(&g, &fixture("SessionStart"), &[]);
    assert_eq!(hook(&g, &push, &[]).1, ""); // hand-started session: allowed
    Store::open_path(&g).unwrap().crew_mark_spawned("s-1", None, None).unwrap();
    let (_, out) = hook(&g, &push, &[]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecisionReason"],
               "agents started by xmcp never push; commit with agent_finish and leave pushing to the user");
}
```

  - Add `pub fn crew_mark_spawned(&mut self, session_id: &str, parent: Option<&str>, ticket: Option<&str>) -> Result<()>` to `crew.rs`. It sets `spawned = 1`, `parent`, `ticket`, and `depth = parent's depth + 1` (0 without a parent); an unknown session → `UnknownAgent`. Slice 5's daemon will be its main caller.
  - Its unit test, in `crew.rs`:

```rust
#[test]
fn mark_spawned_sets_depth_from_parent() {
    let (_d, mut s) = temp_store();
    s.crew_ensure("parent11", "/r/p", None).unwrap();
    s.crew_ensure("child111", "/r/p", None).unwrap();
    s.crew_mark_spawned("child111", Some("parent11"), Some("PREF-9")).unwrap();
    let c = s.crew_get("child111").unwrap().unwrap();
    assert_eq!((c.spawned, c.depth, c.parent.as_deref(), c.ticket.as_deref()), (true, 1, Some("parent11"), Some("PREF-9")));
    assert!(matches!(s.crew_mark_spawned("nope", None, None), Err(StoreError::UnknownAgent(_))));
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib root::; cargo test -p xmcp --lib crew::; cargo test -p xmcp --test hook_cli`
Expected: compile errors (`rel_path`, `crew_mark_spawned`), then the hook tests fail on empty stdout.

- [ ] **Step 3: Implement `rel_path`, `crew_mark_spawned`, `guard`, and the call in `run`.** Update the hook's module doc comment about stdout.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp`
Expected: all pass; the existing hook tests still have empty stdout.

- [ ] **Step 5: Update the README hooks section:** edits take whole-file locks per project; an edit to a file another running agent holds is blocked with the holder's handle; agents xmcp starts can't `git push`; Bash edits (sed, formatters) aren't covered.

- [ ] **Step 6: Commit**

```bash
git add src/root.rs src/hook.rs src/store/crew.rs tests/hook_cli.rs tests/fixtures/hooks/PreToolUse-Edit.json README.md
git commit -m "feat(hook): lock files on edit; deny conflicting edits and agent pushes"
```

---

### Task 4: Lock tools

**Files:**
- Modify: `src/mcp.rs`, `tests/mcp_stdio.rs`, `README.md` (Tools table)

**Interfaces:**
- Consumes: Task 1's `lock_*`, Task 3's `root::rel_path`, slice 1's `me()`.
- Produces:
  - Tool `lock_acquire`:
    - Args `LockArgs { paths: Vec<String> }`, where each path is relative to the project root or absolute.
    - Paths are normalized with `rel_path(me.project, me.project, p)`. A path outside the project → `Invalid("{p} is outside the project")`.
    - Returns your locks.
    - Description (exact): `"Lock files before editing them another way (Bash, scripts). Edits through Edit/Write lock automatically. All or nothing; names the holder on conflict."`
  - Tool `lock_release`:
    - Args `LockReleaseArgs { paths: Option<Vec<String>> }`.
    - Returns `{"released": n}`.
    - Description (exact): `"Release your file locks (all of them if paths is omitted)."`
  - Tool `lock_list`: no args. Returns the project's locks. Description (exact): `"Files locked in this project and who holds them."`
  - Stale time from `config::load_default().locks.stale_secs`.

- [ ] **Step 1: Write the failing test** (`tests/mcp_stdio.rs`)

```rust
#[tokio::test]
async fn lock_tools_roundtrip_and_conflict() {
    let (_d, proj, g) = proj_dir();
    let a = connect_env(&proj, &g, "a", &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))]).await;
    let b = connect_env(&proj, &g, "b", &[("CLAUDE_CODE_SESSION_ID", Some("bbbbbb11"))]).await;
    json_of(&call(&a, "lock_acquire", json!({"paths": ["src/a.rs"]})).await);
    let r = call(&b, "lock_acquire", json!({"paths": ["src/a.rs"]})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("locked by @aaaaaa"), "{}", text(&r));
    let l = json_of(&call(&b, "lock_list", json!({})).await);
    assert_eq!((l[0]["path"].as_str(), l[0]["holder_handle"].as_str()), (Some("src/a.rs"), Some("aaaaaa")));
    assert_eq!(json_of(&call(&a, "lock_release", json!({})).await)["released"], 1);
    json_of(&call(&b, "lock_acquire", json!({"paths": ["src/a.rs"]})).await);
    assert_eq!(call(&b, "lock_acquire", json!({"paths": ["/etc/hosts"]})).await.is_error, Some(true));
}
```

  - Add the three names to the tool-name loop in `tools_roundtrip_and_log_events`.

- [ ] **Step 2: Run it and check it fails**

Run: `cargo test -p xmcp --test mcp_stdio`
Expected: FAIL (unknown tool `lock_acquire`).

- [ ] **Step 3: Implement the three tools in `src/mcp.rs`'s agent router**

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --test mcp_stdio`
Expected: all pass.

- [ ] **Step 5: Add the three tool rows to the README**

- [ ] **Step 6: Commit**

```bash
git add src/mcp.rs tests/mcp_stdio.rs README.md
git commit -m "feat(mcp): lock_acquire, lock_release, lock_list"
```

---

### Task 5: `agent_finish`

**Files:**
- Modify: `src/mcp.rs`, `tests/mcp_stdio.rs`, `README.md` (Tools table, a short "Finishing" note)

**Interfaces:**
- Consumes:
  - Task 2's `commit_message`, `commit_paths`, `current_branch`, `ticket_from_branch`
  - Task 1's `lock_list` and `lock_release`
  - slice 1's `crew_get` and `crew_set_status`
  - slice 2's `msg_send` and `write_memory`
- Produces: tool `agent_finish`.
  - Args `FinishArgs { summary: String, commit_title: String, commit_body: Option<String>, handoff_to: Option<String> }`.
  - Description (exact): `"Finish your task: commits the files you locked (locally, never pushed) as \"<TICKET> <title>\", releases your locks, reports your summary to the agent that started you, and marks you done."`
  - **Order:**
    1. `me()`. If `me.status` isn't live → `Invalid("you have already finished")`.
    2. Paths = `me`'s locks in `me.project`.
    3. Ticket: `me.ticket`, then the parent's `ticket` (via `crew_get(parent)`), then `ticket_from_branch(current_branch(root), cfg.commits.ticket_pattern)`.
    4. `commit_message(ticket, title, body, cfg.commits.subject_max)`. On `Err(msg)` → `Invalid(msg)`.
    5. `commit_paths(Path::new(&me.project), &paths, &message)`. On `Err(e)` → `Invalid(format!("git commit failed: {e}"))`. Nothing below runs, and the locks are kept.
    6. `lock_release(me.project, me, None)`.
    7. If `me.parent` is set: `msg_send(me.project, me, parent's handle, "@{me.handle} finished: {summary}{commit suffix}")`, where the commit suffix is ` (commit {sha})` when there is one.
    8. If `handoff_to` is set: `write_memory` with kind `handoff`, title = the commit subject, body = `summary`, to = `handoff_to`.
    9. `crew_set_status(me, Done, None)`.
  - **Returns:** `{"commit": sha|null, "message": "...", "released": n, "notified": parent_handle|null, "handoff": id|null}`.

- [ ] **Step 1: Write the failing tests** (`tests/mcp_stdio.rs`)
  - Helper `git_repo(path)`: `git init -q`, local `user.name`/`user.email`/`commit.gpgsign=false`, branch `feat/PREF-9-x` (`git checkout -q -b feat/PREF-9-x`), and an initial commit.

```rust
#[tokio::test]
async fn finish_commits_locked_files_and_reports_to_parent() {
    let (_d, proj, g) = proj_dir();
    git_repo(&proj);
    let key = std::fs::canonicalize(&proj).unwrap().to_string_lossy().into_owned();
    {
        let mut s = Store::open_path(&g).unwrap();
        s.crew_ensure("parent11", &key, None).unwrap();
        s.crew_ensure("child111", &key, None).unwrap();
        s.crew_mark_spawned("child111", Some("parent11"), None).unwrap();
    }
    let c = connect_env(&proj, &g, "c", &[("CLAUDE_CODE_SESSION_ID", Some("child111"))]).await;
    std::fs::write(proj.join("mine.rs"), "x").unwrap();
    std::fs::write(proj.join("other.rs"), "y").unwrap();
    json_of(&call(&c, "lock_acquire", json!({"paths": ["mine.rs"]})).await);
    let f = json_of(&call(&c, "agent_finish", json!({"summary": "added mine", "commit_title": "Add mine"})).await);
    assert_eq!((f["message"].as_str(), f["released"].as_i64(), f["notified"].as_str()),
               (Some("PREF-9 Add mine"), Some(1), Some("parent")));
    let files = git_out(&proj, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(files.trim(), "mine.rs");
    let s = Store::open_path(&g).unwrap();
    assert_eq!(s.crew_get("child111").unwrap().unwrap().status, AgentStatus::Done);
    let inbox = s.msg_unread("parent11", 10).unwrap();
    assert!(inbox[0].body.starts_with("@child1 finished: added mine (commit "), "{}", inbox[0].body);
    assert!(s.lock_list(&key).unwrap().is_empty());
}

#[tokio::test]
async fn finish_failure_keeps_locks_and_status() {
    let (_d, proj, g) = proj_dir(); // not a git repo
    let c = connect_env(&proj, &g, "c", &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))]).await;
    std::fs::write(proj.join("a.rs"), "x").unwrap();
    json_of(&call(&c, "lock_acquire", json!({"paths": ["a.rs"]})).await);
    let r = call(&c, "agent_finish", json!({"summary": "s", "commit_title": "T"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).starts_with("git commit failed"), "{}", text(&r));
    let l = json_of(&call(&c, "lock_list", json!({})).await);
    assert_eq!(l.as_array().unwrap().len(), 1);
    assert_eq!(json_of(&call(&c, "agent_list", json!({})).await)["agents"][0]["status"], "working");
    let bad = call(&c, "agent_finish", json!({"summary": "s", "commit_title": "T", "commit_body": "Co-Authored-By: x"})).await;
    assert!(text(&bad).contains("no trailers"));
}
```

  - Add `agent_finish` to the tool-name loop.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --test mcp_stdio`
Expected: FAIL (unknown tool `agent_finish`).

- [ ] **Step 3: Implement `agent_finish` in `src/mcp.rs`**
  - Compute `let me = self.me()?` once and reuse it.
  - Never hold the project-store mutex while running git.

- [ ] **Step 4: Run all tests and check they pass, and that the viewer builds**

Run: `cargo test --workspace && cargo build -p xmcp-view`
Expected: all pass.

- [ ] **Step 5: Update the README:** an `agent_finish` row, and a "Finishing" paragraph (commit format, ticket lookup order, local only, only locked files).

- [ ] **Step 6: Commit**

```bash
git add src/mcp.rs tests/mcp_stdio.rs README.md
git commit -m "feat(mcp): agent_finish commits locked files and reports to the parent"
```

---

## Departures from the spec (decided while planning)

- **Commit serialization uses an `flock` on `<root>/.xmcp/commit.lock`**, not the daemon. `agent_finish` runs inside `xmcp serve`, and the daemon only arrives in slice 5. The lock serializes every agent's commits in a project, whichever process runs them.
- **`crew_mark_spawned` arrives now** (for the push-denial test and for parent/ticket lookup), ahead of slice 5, which will be its main caller.
- **A failed commit doesn't finish the agent.** The spec's `agent_finish` lists commit → release → report as one step; here a git failure stops before the release, so the agent can fix the problem and call it again.

## Done when

- `cargo test --workspace` passes.
- After `cargo install --path .` and `xmcp hooks install`, with two Claude sessions in one repo:
  - the second to `Edit` the same file is blocked with the first's handle
  - `agent_finish` in a session commits only the files it edited, as `<TICKET> <Title>`, with no trailer
