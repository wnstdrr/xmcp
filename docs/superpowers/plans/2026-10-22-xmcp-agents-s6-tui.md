# xmcp agents slice 6: Terminal dashboard Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:**
- Replace the Bevy Game-of-Life viewer with a Ratatui terminal dashboard, `xmcp tui`. It shows agents as a stack of cards: the selected card expands into a live preview of that agent's conversation, and the others stay one line each.
- The dashboard has a project feed with chat (`@handle …` direct messages, broadcasts), and is where you act: answer approvals, approve or reject skill drafts, start or stop agents, and edit the config.
- `xmcp tui -H` prints the same feed to a plain terminal.
- The Game of Life and Bevy are erased from the whole git history.

**Architecture:**
- **History:** `git filter-branch` removes `view/`, `src/life/`, the old `src/tui/`, `benches/life.rs` and the Bevy spec and plan, and the slice 1 memory TUI spec and plan from every commit on `master`, `feat/agents` and `feat/slice1-memory-tui`. In each commit it also drops `pub mod life;` / `pub mod tui;` from `src/lib.rs`, and the `view` member and `life` bench from `Cargo.toml`. The archive branch is made first.
- **New branch:** `feat/tui`, from the rewritten `feat/agents`.
- **Archive:** the old history (Life, Bevy and the slice 1 memory TUI docs) is kept whole on a new branch, `archive/pre-rewrite`, and erased from `master`, `feat/agents` and `feat/slice1-memory-tui`.
- **The dashboard** is a `tui` module in the `xmcp` binary (no separate crate). It's built from:
  - **`tui::data`:** a pure snapshot of agents, conversations, the feed, approvals and drafts, read from the global DB and the skills directory every 500 ms
  - **`tui::view`:** pure Ratatui rendering of a snapshot plus UI state, tested with `TestBackend`
  - **`tui::app`:** keys → actions → store, daemon or skills calls
  - **`tui::term`:** terminal setup and restore, including after a panic
- **Headless mode** reuses `tui::data` and prints new lines.

**Tech Stack:** Rust 2024, `ratatui = "0.30"` and `crossterm = "0.29"` (current releases; new optional dependencies under the `mcp` feature, since the binary already needs it), rusqlite, the existing `xmcp::{store, daemon::client, skills, config, inject}` modules.

**Spec:** `docs/superpowers/specs/2026-10-22-xmcp-agents-design.md`. Its "Dashboard (xmcp-view)" section is rewritten in Task 2 to describe this TUI. Slice index: `docs/superpowers/plans/2026-10-22-xmcp-agents-slices.md`. Slices 1–5 are on `feat/agents`:
- `crew_*`, `msg_send` / `msg_unread`, `approvals_pending` / `approval_decide`, `agent_events_since`, `session_events_since`
- `skills::{load, approve, reject, skills_dir}`
- `daemon::client::{ensure_running, call}` with `Request::{Spawn, Kill}`
- `config::{load_default, config_path}`

## Global Constraints

- Commits: conventional style (`feat: …`), **no `Co-Authored-By` or any other trailer**, local only, never push.
- **The history rewrite runs once,** after the branch `archive/pre-rewrite` points at the old `feat/agents` tip. Old `master` and `feat/slice1-memory-tui` are its ancestors, so it holds all old history. The archive is never rewritten, and nothing is garbage-collected.
  - Intermediate commits from before the old TUI was dropped may not build after the rewrite; both branch tips must build and pass their tests.
  - The untracked `docs/user/` is never touched or committed.
- **Cards:**
  - **Unselected:** one line: `▸ @{handle} {status:<14} {task}` plus `  — {reason}` if blocked, and `  ctx {tokens}` when known.
  - **Selected:** a bordered box titled `@{handle} {status} {task}`, holding the last `ui.card_lines` (default 8) conversation lines.
  - **Line prefixes:** `>` your prompt or a message to the agent, `-` a tool call, `<` the agent's reply.
- **Status colors:** working green, idle/waiting blue, blocked/needs_approval yellow, failed red, done/ended dim. Agents that ended more than 5 minutes ago are left out.
- **Chat input** (Enter sends; you are the sender):
  - `@handle text` → a direct message (an idle spawned agent is woken by the daemon).
  - Plain text → a broadcast to the selected agent's project.
  - An empty line does nothing.
- **Keys** (exact; shown in a footer line):
  - `j`/`k` or `↓`/`↑`: select an agent
  - `Tab`: focus the stack, then the "needs you" list
  - `i`: chat; `Esc`: leave chat or a prompt
  - `n`: new agent (a prompt asks for the task); `x`: stop the selected agent (spawned only; asks `y/n`)
  - `a`/`d`: allow or deny the selected approval, or approve or reject the selected draft. A deny asks for an optional reason.
  - `s`: the settings form for `~/.xmcp/config.toml` (Task 8)
  - `/`: filter agents and feed lines by words (the old viewer's dmenu-style match)
  - `q` or `Ctrl-c`: quit
- The terminal is always restored (raw mode off, alternate screen left), including after a panic.
- **Tests never touch `~/.xmcp` or a real terminal.** Rendering uses `ratatui::backend::TestBackend`, and data comes from a tempdir global DB, skills dir and config.

## Review Focus

1. **The history rewrite leaves a broken or half-rewritten repo:**
   - Both branch tips build and pass their tests.
   - No `view/` or `src/life/` path is reachable from any branch.
   - `archive/pre-rewrite` still reaches the old commits.
   - The untracked `docs/user/todos.md` is unchanged.
   - Test → Task 1 (`scripts/verify-rewrite.sh`).
2. **A panic or error inside the TUI leaves the terminal raw or in the alternate screen.** Test → Task 3 (`restore_runs_on_drop_and_panic`).
3. **A tiny terminal** (e.g. 40×10), a long task or message, and wide or emoji characters: no panic, lines truncated, and the selected card still visible. Test → Task 5 (`renders_at_tiny_sizes_without_panicking`).
4. **The DB is missing, locked or written mid-read:** the TUI shows "waiting for agents…" or the last snapshot, never crashes. Test → Task 4 (`missing_db_is_an_empty_snapshot`).
5. **Chat to an unknown handle, or a stop/approve/spawn that fails** (daemon down): a one-line error in the footer, and nothing else changes. Test → Task 7 (`failed_actions_show_in_the_footer`).

---

### Task 1: Erase the Game of Life and Bevy from history; start `feat/tui`

**Files:**
- Create (outside the repo, in the session scratchpad): `erase-life.sh`, `strip_cargo.py`, `verify-rewrite.sh`
- Rewrites: the history of `master`, `feat/agents` and `feat/slice1-memory-tui`
- Creates: the branch `feat/tui`

**Interfaces:**
- Produces: the rewritten branches plus `feat/tui`, from which every later task works.
- The files that exist only in the old history are read from `archive/pre-rewrite` by Task 3: `view/src/context.rs` and `view/src/search.rs`.

- [ ] **Step 1: Write `strip_cargo.py`** (it reads a `Cargo.toml` on stdin and writes it to stdout):
  - `members = [".", "view"]` → `members = ["."]`
  - Removes the three-line `[[bench]]\nname = "life"\nharness = false` block.
  - Removes the `ratatui`/`crossterm` dependency lines from old-TUI commits, and drops them from the `mcp` feature list. Task 3 adds them back at current versions.
  - Leaves every other line byte-for-byte unchanged.

- [ ] **Step 2: Write `erase-life.sh`**

```bash
#!/usr/bin/env bash
set -euo pipefail
cd /Users/cc/repository/xmcp
git diff --quiet && git diff --cached --quiet          # tracked tree must be clean
git merge-base --is-ancestor master feat/agents
git merge-base --is-ancestor feat/slice1-memory-tui feat/agents
git branch archive/pre-rewrite feat/agents             # all old history, never rewritten
strip="$(cd "$(dirname "$0")" && pwd)/strip_cargo.py"
export strip
git filter-branch -f --prune-empty --index-filter '
  git rm -r -q --cached --ignore-unmatch view src/life src/tui benches/life.rs \
    docs/superpowers/plans/2026-10-14-xmcp-bevy-view.md \
    docs/superpowers/specs/2026-10-14-xmcp-bevy-view-design.md \
    docs/superpowers/plans/2026-10-14-xmcp-slice1-memory-tui.md \
    docs/superpowers/specs/2026-10-14-xmcp-memory-tui-design.md
  if git cat-file -e "$GIT_COMMIT:src/lib.rs" 2>/dev/null; then
    b=$(git show "$GIT_COMMIT:src/lib.rs" | grep -vE "^pub mod (life|tui);" | git hash-object -w --stdin)
    git update-index --cacheinfo 100644,"$b",src/lib.rs
  fi
  if git cat-file -e "$GIT_COMMIT:Cargo.toml" 2>/dev/null; then
    b=$(git show "$GIT_COMMIT:Cargo.toml" | python3 "$strip" | git hash-object -w --stdin)
    git update-index --cacheinfo 100644,"$b",Cargo.toml
  fi
' -- master feat/agents feat/slice1-memory-tui
git for-each-ref --format='%(refname)' refs/original | xargs -n1 git update-ref -d
git checkout -q feat/agents
git checkout -q -b feat/tui
```

  Attribute lines on `pub mod life` in old commits, if any, are found by checking `git show archive/pre-rewrite:src/lib.rs` before running; widen the `grep -vE` if needed.

- [ ] **Step 3: Write `verify-rewrite.sh`.** It fails (non-zero) unless all of these hold:
  - `git log master feat/agents feat/tui --name-only --format=` lists no `view/`, `src/life/`, `src/tui/`, `benches/life.rs`, `*bevy*` or `*memory-tui*` path.
  - `git rev-parse archive/pre-rewrite:view/src/context.rs` resolves, and `git log --oneline archive/pre-rewrite | wc -l` equals the old `feat/agents` count.
  - `git status --porcelain` shows only `?? docs/user/` (plus ignored files).
  - `cargo test --workspace -q` passes on `feat/tui`, and on `master` too, checked out in a temporary worktree under the scratchpad (`git worktree add … master`, then removed).

- [ ] **Step 4: Run the rewrite, then the check**

Run: `bash <scratchpad>/erase-life.sh && bash <scratchpad>/verify-rewrite.sh`
Expected:
- the check exits 0
- `git log --oneline master | wc -l` is lower than before (view-only commits pruned)
- `git branch` shows `feat/tui` checked out

- [ ] **Step 5: There is nothing to commit here.** Record the old and new tip hashes in the ledger.

---

### Task 2: Remove what's left of the viewer, and update the spec

**Files:**
- Modify: `src/main.rs` (drop `Cmd::View`), `src/hook.rs` (doc comment and test name: "drives the gliders" → "records xmcp memory activity"), `src/text.rs` (comment), `src/config.rs` (comment "no viewer" → "no requests"), `src/root.rs` (comment), `README.md` (remove "Graphical view", "Keys", "Settings", "Legend" and the quick start's viewer steps; describe `xmcp tui` briefly, as a pointer to Task 8's full section), `docs/superpowers/specs/2026-10-22-xmcp-agents-design.md` (rewrite the "Dashboard (xmcp-view)" section to match this plan's Global Constraints, and remove the Life mentions), `docs/superpowers/plans/2026-10-22-xmcp-agents-slices.md` (row 6 → "Terminal dashboard (Ratatui)", plus a departure note: Life and Bevy removed and erased from history), `tests/agents_cli.rs`

- [ ] **Step 1: Write the failing test** (`tests/agents_cli.rs`)

```rust
#[test]
fn view_subcommand_is_gone_and_help_mentions_tui() {
    let out = Command::new(env!("CARGO_BIN_EXE_xmcp")).arg("view").output().unwrap();
    assert!(!out.status.success());
    let help = String::from_utf8(Command::new(env!("CARGO_BIN_EXE_xmcp")).arg("--help").output().unwrap().stdout).unwrap();
    assert!(!help.contains("xmcp-view") && !help.to_lowercase().contains("game of life"), "{help}");
}
```

- [ ] **Step 2: Run it and check it fails**

Run: `cargo test -p xmcp --test agents_cli view_subcommand`
Expected: FAIL (`view` still exists).

- [ ] **Step 3: Make the removals and doc edits listed above.** `grep -rniE "life|glider|nucleus|bevy|xmcp-view" src README.md docs/superpowers/specs/2026-10-22* docs/superpowers/plans/2026-10-22*` returns nothing (or only the departure note in the slice index).

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test --workspace`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src README.md docs/superpowers tests/agents_cli.rs
git commit -m "chore: remove the viewer; dashboard becomes a terminal UI"
```

---

### Task 3: `xmcp tui` skeleton, terminal lifecycle, ported helpers

**Files:**
- Create: `src/tui/mod.rs`, `src/tui/term.rs`, `src/tui/text.rs` (ported search matching), `src/tui/context.rs` (ported context sizes)
- Modify: `Cargo.toml` (`ratatui = { version = "0.30", optional = true }` and `crossterm = { version = "0.29", optional = true }` added to the `mcp` feature), `src/lib.rs` (`#[cfg(feature = "mcp")] pub mod tui;`), `src/main.rs` (`Cmd::Tui { #[arg(short, long)] project: Option<PathBuf>, #[arg(short = 'H', long)] headless: bool }`)

**Interfaces:**
- Produces:
  - `tui::term::Guard`: `Guard::enter() -> io::Result<(Guard, Terminal<CrosstermBackend<Stdout>>)>` enables raw mode and the alternate screen. Its `Drop` disables both, and `Guard::install_panic_hook()` restores the terminal before the default panic message.
  - `tui::term::restore_fns`, for tests: `pub(crate) fn restore(w: &mut impl Write) -> io::Result<()>`, which writes the leave-alternate-screen and show-cursor sequences.
  - `tui::text::matches(query: &str, line: &str) -> bool`: ported verbatim from `archive/pre-rewrite:view/src/search.rs` (`git show …`), with its unit tests. The old Bevy search struct is not ported.
  - `tui::context::{ContextWatch, format_tokens, projects_dir}`: ported from `view/src/context.rs` with its tests; Bevy types replaced by plain `std` types.
  - `tui::run(project: Option<PathBuf>, headless: bool) -> anyhow::Result<()>`: for now it draws an empty frame with the title `xmcp` and quits on `q`.

- [ ] **Step 1: Write the failing tests**

```rust
// src/tui/term.rs
#[test]
fn restore_runs_on_drop_and_panic() {
    let mut buf = Vec::new();
    restore(&mut buf).unwrap();
    let s = String::from_utf8_lossy(&buf);
    assert!(s.contains("\x1b[?1049l"), "leaves the alternate screen: {s:?}");
    assert!(s.contains("\x1b[?25h"), "shows the cursor: {s:?}");
}
```

  - Plus the ported tests of `text::matches` and `context` (unchanged assertions), and a CLI check in `tests/agents_cli.rs`: `xmcp tui --help` lists `-H, --headless` and `-p, --project`.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib tui::`
Expected: compile errors.

- [ ] **Step 3: Implement and port.** Copy the old files' logic with `git show archive/pre-rewrite:view/src/search.rs` and `…/context.rs`, keeping their tests.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib tui:: && cargo test -p xmcp --test agents_cli`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock src/tui src/lib.rs src/main.rs tests/agents_cli.rs
git commit -m "feat(tui): xmcp tui skeleton with safe terminal restore"
```

---

### Task 4: Snapshot of what to show

**Files:**
- Create: `src/tui/data.rs`
- Modify: `src/store/sessions.rs`, `src/store/agent_events.rs`, `src/store/messages.rs` (per-session and feed queries)

**Interfaces:**
- Consumes: the slices 1–5 store, `skills::load`, `tui::context::ContextWatch`.
- Produces:
  - Store additions:
    - `session_events_for(&self, session: &str, limit: u32) -> Result<Vec<SessionEvent>>`, newest `limit`, returned oldest first
    - `agent_events_for(&self, session: &str, limit: u32) -> Result<Vec<AgentEventRow>>`, same order
    - `msg_feed(&self, project: Option<&str>, limit: u32) -> Result<Vec<Message>>`: the newest `limit` messages (broadcasts and direct messages), oldest first
  - `pub enum Who { You, Tool, Agent }` and `pub struct Line { pub ts: String, pub who: Who, pub text: String }`
  - `pub struct Card { pub member: CrewMember, pub lines: Vec<Line>, pub ctx_tokens: Option<u64> }`
  - `pub enum Need { Approval(Approval), Draft(Skill) }`
  - `pub struct Snapshot { pub cards: Vec<Card>, pub feed: Vec<Message>, pub needs: Vec<Need>, pub waiting: bool }`
    - `waiting` is true when there's no DB or no agent at all.
  - `pub fn snapshot(db: Option<&Path>, skills_dir: &Path, project: Option<&str>, card_lines: u32) -> Snapshot`:
    - **Cards:** live agents plus those ended within 5 minutes, filtered to `project` when given, ordered by status group (working, needs_approval, blocked, waiting, idle, then done/failed/ended) and then `last_seen` (newest first).
    - **Lines per card:** hook `session_events` (prompt → You, tool → Tool, stop with text → Agent) merged by `ts` with `agent_events` (you → You, tool → Tool, assistant/result → Agent; empty results skipped), keeping the last `card_lines`.
    - **Feed:** `msg_feed(project, 200)`.
    - **Needs:** pending approvals, then drafts.
    - Any DB error → the previous behaviour is up to the caller; `snapshot` returns `Snapshot { waiting: true, .. }` with empty vectors.

- [ ] **Step 1: Write the failing tests** (in `src/tui/data.rs`, with a temp global DB and skills dir)

```rust
#[test]
fn missing_db_is_an_empty_snapshot() {
    let d = tempfile::tempdir().unwrap();
    let s = snapshot(Some(&d.path().join("nope.db")), d.path(), None, 8);
    assert!(s.waiting && s.cards.is_empty() && s.needs.is_empty());
    assert!(snapshot(None, d.path(), None, 8).waiting);
}

#[test]
fn cards_merge_hook_and_stream_lines_in_order() {
    // hook prompt "fix auth" (session aaaaaa11), then a spawned agent bbbbbb11 with
    // agent_events you/tool/assistant; then a stop with reply for aaaaaa11
    let (d, db) = seeded();   // helper: writes the rows above via Store
    let s = snapshot(Some(&db), d.path(), None, 8);
    let a = s.cards.iter().find(|c| c.member.handle == "aaaaaa").unwrap();
    assert_eq!(a.lines.iter().map(|l| (&l.who, l.text.as_str())).collect::<Vec<_>>(),
               [(&Who::You, "fix auth"), (&Who::Agent, "done: fixed")]);
    let b = s.cards.iter().find(|c| c.member.handle == "bbbbbb").unwrap();
    assert_eq!(b.lines.iter().map(|l| &l.who).collect::<Vec<_>>(), [&Who::You, &Who::Tool, &Who::Agent]);
}

#[test]
fn ordering_needs_and_ended_cutoff() {
    // one working, one idle, one ended 10 min ago (last_seen/ended_at back-dated), one pending approval, one draft
    let (d, db) = seeded_mix();
    let s = snapshot(Some(&db), &d.path().join("skills"), None, 8);
    assert_eq!(s.cards.iter().map(|c| c.member.status.as_str()).collect::<Vec<_>>(), ["working", "idle"]);
    assert!(matches!(s.needs[0], Need::Approval(_)) && matches!(s.needs[1], Need::Draft(_)));
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib tui::data`
Expected: compile errors.

- [ ] **Step 3: Implement the store queries and `snapshot`.** Open the DB with `Store::open_path` only if the file exists, so a missing DB is never created.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/tui/data.rs src/store
git commit -m "feat(tui): snapshot of agents, conversations, feed and pending decisions"
```

---

### Task 5: The agent stack

**Files:**
- Create: `src/tui/view.rs`, `src/tui/state.rs`

**Interfaces:**
- Consumes: Task 4's `Snapshot`, `Card`, `Line`, `Who`.
- Produces:
  - `pub struct Ui { pub selected: usize, pub focus: Focus, pub input: Option<Input>, pub filter: String, pub status_line: Option<String>, pub card_lines: u32 }`, plus `enum Focus { Stack, Needs }`, `enum Input { Chat(String), NewTask(String), DenyReason(i64, String), Confirm(Action) }` and `enum Action { Kill(String) }`.
  - `Ui::select_next(&mut self, n: usize)` and `select_prev`: wrap around, and clamp when `n` changes. Selection follows the handle across snapshots: `Ui::keep_selection(&mut self, prev: &Snapshot, next: &Snapshot)`.
  - `pub fn draw(f: &mut Frame, snap: &Snapshot, ui: &Ui)`:
    - **Layout:** at ≥ 100 columns, the stack on the left (55%) and the feed and needs on the right; narrower, they're stacked vertically.
    - The footer line is the key hint, or `ui.status_line`.
    - **Card format:** Global Constraints. Long text is cut with `…` to the width, using `unicode-width` through ratatui's `Line::width`.
    - The selected card is scrolled into view.
    - With `snap.waiting`, the stack shows `waiting for agents… (start one with n, or use Claude Code with xmcp hooks installed)`.

- [ ] **Step 1: Write the failing tests** (`src/tui/view.rs`, `TestBackend`)

```rust
fn render(snap: &Snapshot, ui: &Ui, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| draw(f, snap, ui)).unwrap();
    t.backend().buffer().content().chunks(w as usize)
        .map(|r| r.iter().map(|c| c.symbol()).collect::<String>()).collect::<Vec<_>>().join("\n")
}

#[test]
fn selected_card_expands_others_are_one_line() {
    let snap = three_cards();   // @aaaaaa working "fix auth" with 3 lines, @bbbbbb blocked (reason), @cccccc idle
    let out = render(&snap, &Ui::default(), 100, 30);
    assert!(out.contains("@aaaaaa working"), "{out}");
    assert!(out.contains("> fix the refresh token bug") && out.contains("- Edit src/auth.rs") && out.contains("< Fixed; tests pass."), "{out}");
    assert!(out.contains("▸ @bbbbbb blocked") && out.contains("— lock on src/mcp.rs"), "{out}");
    assert!(!out.contains("< cc reply"), "unselected card shows no lines: {out}");
    let mut ui = Ui::default(); ui.select_next(3);
    let out = render(&snap, &ui, 100, 30);
    assert!(out.contains("▸ @aaaaaa working") && out.contains("lock on src/mcp.rs"), "{out}");
}

#[test]
fn renders_at_tiny_sizes_without_panicking() {
    let mut snap = three_cards();
    snap.cards[0].member.task = Some("🚀 ".repeat(200));
    for (w, h) in [(40, 10), (20, 5), (1, 1), (200, 60)] {
        let _ = render(&snap, &Ui::default(), w, h);
    }
}

#[test]
fn selection_follows_the_handle_across_snapshots() {
    let a = three_cards();
    let mut ui = Ui::default(); ui.select_next(3);            // @bbbbbb
    let mut b = three_cards(); b.cards.swap(0, 2);            // order changed
    ui.keep_selection(&a, &b);
    assert_eq!(b.cards[ui.selected].member.handle, "bbbbbb");
}

#[test]
fn waiting_message_when_nothing_to_show() {
    let out = render(&Snapshot { waiting: true, ..Default::default() }, &Ui::default(), 100, 20);
    assert!(out.contains("waiting for agents…"), "{out}");
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib tui::view`
Expected: compile errors.

- [ ] **Step 3: Implement `state.rs` and the stack half of `draw`.** The feed and needs pane can be an empty block for now.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/tui
git commit -m "feat(tui): agent cards stack; the selected one previews its conversation"
```

---

### Task 6: Feed, needs list and chat

**Files:**
- Modify: `src/tui/view.rs`, `src/tui/state.rs`; create `src/tui/app.rs`

**Interfaces:**
- Consumes: Tasks 4–5, `Store::msg_send`.
- Produces:
  - **The right pane:**
    - **Top:** "needs you" lists pending approvals (`#{id} @{handle} {tool} {input…}`) and drafts (`draft {name} — {description} (by {author})`). The selected item is highlighted when focus is on Needs.
    - **Below:** the feed: `{HH:MM} {from} → {to}: {body}` (`from`/`to` as in `inject::render`), newest at the bottom.
    - **Bottom:** the input line, when chatting.
  - `pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Effect>`: pure. It updates `Ui` and returns what to do.
  - `pub enum Effect { Send { to: Option<String>, project: String, body: String }, Spawn { project: String, task: String }, Kill(String), Approve(i64, bool, Option<String>), Draft(String, bool), Settings, Quit }`
  - `pub struct App { pub ui: Ui, pub snap: Snapshot, pub project: Option<String> }`
  - `pub fn apply(effect: &Effect, db: &Path, skills_dir: &Path) -> Result<String, String>`: calls `apply_with_socket(effect, db, skills_dir, &daemon::socket_path())`.
  - `pub fn apply_with_socket(…, sock: &Path) -> Result<String, String>`: runs `Send` against the store and returns `sent to @h` / `sent to all in {project}`. The other effects arrive in Task 7. Tests call it with an explicit socket, so no process env is mutated.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn chat_direct_and_broadcast() {
    let mut app = app_with(three_cards());               // selected @aaaaaa in project /r/p
    for k in "i@bbbbbb please rebase".chars() { on_key(&mut app, key(k)); }
    assert_eq!(on_key(&mut app, enter()), Some(Effect::Send { to: Some("bbbbbb".into()), project: "/r/p".into(), body: "please rebase".into() }));
    for k in "istandup".chars() { on_key(&mut app, key(k)); }
    assert_eq!(on_key(&mut app, enter()), Some(Effect::Send { to: None, project: "/r/p".into(), body: "standup".into() }));
    on_key(&mut app, key('i'));
    assert_eq!(on_key(&mut app, enter()), None);          // empty line: nothing
    assert!(app.ui.input.is_none());
}

#[test]
fn feed_and_needs_render() {
    let snap = with_feed_and_needs();   // one broadcast from @aaaaaa, one DM from user, one approval #3, one draft greet
    let out = render(&snap, &Ui::default(), 120, 30);
    assert!(out.contains("@aaaaaa → all: deploy is frozen") && out.contains("user → @bbbbbb: rebase"), "{out}");
    assert!(out.contains("#3 @bbbbbb Write") && out.contains("draft greet — say hi"), "{out}");
}

#[test]
fn apply_send_writes_the_message() {
    let (d, db) = seeded();
    let r = apply(&Effect::Send { to: Some("aaaaaa".into()), project: "/r/p".into(), body: "hi".into() }, &db, d.path());
    assert_eq!(r.unwrap(), "sent to @aaaaaa");
    assert_eq!(Store::open_path(&db).unwrap().msg_unread("aaaaaa11", 5).unwrap()[0].body, "hi");
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib tui::`
Expected: compile errors.

- [ ] **Step 3: Implement**

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/tui
git commit -m "feat(tui): project feed, needs-you list and chat"
```

---

### Task 7: Actions, and the live loop

**Files:**
- Modify: `src/tui/app.rs`, `src/tui/mod.rs` (`run` loop)

**Interfaces:**
- Consumes: Task 6's `Effect`/`apply`, `daemon::client`, `skills::{approve, reject}`, `Store::approval_decide`.
- Produces:
  - `apply` handles every `Effect`:
    - **`Spawn`:** `ensure_running` + `Request::Spawn { parent: None }` → `started @h`
    - **`Kill`:** `Request::Kill` → `stopped @h`
    - **`Approve(id, allow, reason)`:** `approval_decide` → `allowed #id` / `denied #id`
    - **`Draft(name, ok)`:** `approve`/`reject` → `approved {name}` / `rejected {name}`
    - **Errors** come back as `Err(one line)` and go to `ui.status_line`.
    - Daemon calls block on a small `tokio` runtime made once in `run`.
  - **Keys:** `n` → `Input::NewTask` → Enter → `Spawn { project: the selected agent's project, or the `-p`/cwd project }`. `x` on a spawned card → `Input::Confirm(Kill)` → `y`. `a`/`d` on Needs (`d` on an approval → `Input::DenyReason`). `s` → `Settings`. `/` → filter mode. `q` → `Quit`.
  - **`run`:**
    1. Terminal guard.
    2. Every 500 ms, `snapshot(…)` + `keep_selection`; crossterm `poll(100ms)` for keys.
    3. `apply` the effects.
    4. `Settings`: opens the settings form (Task 8).
    5. Redraw on change.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn failed_actions_show_in_the_footer() {
    let (d, db) = seeded();                                // no daemon socket configured to a live daemon
    let mut app = app_with(snapshot(Some(&db), d.path(), None, 8));
    let e = Effect::Kill("aaaaaa".into());
    let r = apply_with_socket(&e, &db, d.path(), &d.path().join("no-daemon.sock"));
    assert!(r.is_err());
    app.ui.status_line = r.err();
    let out = render(&app.snap, &app.ui, 100, 20);
    assert!(out.lines().last().unwrap().contains("not reachable"), "{out}");
}

#[test]
fn approvals_and_drafts_from_the_needs_list() {
    let (d, db) = seeded_mix();                            // approval #1, draft greet
    let mut app = app_with(snapshot(Some(&db), &d.path().join("skills"), None, 8));
    on_key(&mut app, tab());                               // focus Needs, first item = approval #1
    assert_eq!(on_key(&mut app, key('a')), Some(Effect::Approve(1, true, None)));
    on_key(&mut app, key('j'));                            // draft greet
    assert_eq!(on_key(&mut app, key('a')), Some(Effect::Draft("greet".into(), true)));
    assert_eq!(apply(&Effect::Approve(1, true, None), &db, d.path()).unwrap(), "allowed #1");
    assert_eq!(apply(&Effect::Draft("greet".into(), true), &db, &d.path().join("skills")).unwrap(), "approved greet");
}

#[test]
fn kill_asks_first_and_new_task_spawns_in_the_selected_project() {
    let mut app = app_with(three_cards());   // @aaaaaa is spawned, project /r/p
    assert_eq!(on_key(&mut app, key('x')), None);           // asks y/n
    assert_eq!(on_key(&mut app, key('y')), Some(Effect::Kill("aaaaaa".into())));
    for k in "nadd health".chars() { on_key(&mut app, key(k)); }
    assert_eq!(on_key(&mut app, enter()), Some(Effect::Spawn { project: "/r/p".into(), task: "add health".into() }));
}
```


- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib tui::`
Expected: failures and compile errors.

- [ ] **Step 3: Implement the effects, keys and the `run` loop.** `daemon::client::call` gains a `call_at(sock: &Path, req)`, and `call` uses `socket_path()`.

- [ ] **Step 4: Run all tests and check they pass, then a manual smoke run**

Run: `cargo test --workspace`
Expected: all pass.
Manual: `cargo run -- tui`, with a tempdir `XMCP_GLOBAL_DB` and `XMCP_CONFIG` pointing to the fake claude:
- `n` starts an agent, the card fills in, `i@<handle> hi` gets an echo
- `x`, `y` stops it
- `q` leaves the terminal clean

- [ ] **Step 5: Commit**

```bash
git add src/tui src/daemon/client.rs
git commit -m "feat(tui): start/stop agents, answer approvals, approve drafts, edit config"
```

---

### Task 8: Settings form

**Files:**
- Create: `src/tui/settings.rs`
- Modify: `src/config.rs` (`save`), `src/tui/state.rs`, `src/tui/view.rs`, `src/tui/app.rs`

**Interfaces:**
- Consumes: `config::{Config, load, config_path}`, Task 6/7's `on_key`/`draw`.
- Produces:
  - `config::save(path: &Path, cfg: &Config) -> std::io::Result<()>`: `toml::to_string_pretty`, creating the parent directory, written atomically (temp file + rename). Comments in a hand-written file are not kept; the form says so on first save.
  - `pub enum Kind { Int, Bool, Text, List }`
  - `pub struct Field { pub section: &'static str, pub key: &'static str, pub kind: Kind, pub help: &'static str, pub get: fn(&Config) -> String, pub set: fn(&mut Config, &str) -> Result<(), String> }`
  - `pub fn fields() -> Vec<Field>`: one per leaf of `Config`, in file order (agents, commits, locks, messages, approval, skills, daemon, stream).
    - **Validation** (exact errors): Int → `"{key} must be a whole number"`; `max_running` and `max_depth` → `"{key} must be at least 1"` when 0 (`inject_max_chars` accepts 0, which turns delivery off); List → comma-separated, trimmed, non-empty items; `ticket_pattern` → must compile as a regex (`"ticket_pattern is not a valid regex: …"`).
  - `Ui` gains `settings: Option<SettingsUi { selected: usize, editing: Option<String>, cfg: Config, path: PathBuf, notice: Option<String> }>`.
  - **Keys in the form:**
    - `j`/`k` move between fields.
    - `Enter` edits, then `Enter` validates and saves (or shows the error and keeps editing); `Esc` cancels the edit.
    - `Space` toggles a Bool and saves.
    - `s` or `Esc` (not editing) closes.
  - **Rendering:** a full-screen box titled `settings — <path>`. One row per field (`[{section}] {key:<18} {value}`), the selected one highlighted, its `help` underneath. The footer says `saved` / the error / `the daemon uses new values after it restarts (it exits when idle)`.

- [ ] **Step 1: Write the failing tests**

```rust
// src/tui/settings.rs
#[test]
fn every_config_key_has_a_field() {
    let leaves: usize = toml::Value::try_from(Config::default()).unwrap().as_table().unwrap()
        .values().map(|t| t.as_table().unwrap().len()).sum();
    assert_eq!(fields().len(), leaves);
}

#[test]
fn set_validates_and_get_reads_back() {
    let mut c = Config::default();
    let f = |k: &str| fields().into_iter().find(|f| f.key == k).unwrap();
    assert_eq!((f("max_running").set)(&mut c, "x").unwrap_err(), "max_running must be a whole number");
    assert_eq!((f("max_running").set)(&mut c, "0").unwrap_err(), "max_running must be at least 1");
    (f("max_running").set)(&mut c, "4").unwrap();
    assert_eq!((f("max_running").get)(&c), "4");
    (f("interpreters").set)(&mut c, "bash, python3 ,node").unwrap();
    assert_eq!(c.skills.interpreters, ["bash", "python3", "node"]);
    assert!((f("ticket_pattern").set)(&mut c, "([").unwrap_err().starts_with("ticket_pattern is not a valid regex"));
    (f("inject_max_chars").set)(&mut c, "0").unwrap();   // 0 = off
}

#[test]
fn form_edits_save_to_the_file() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("config.toml");
    let mut app = app_with(Snapshot::default());
    open_settings(&mut app, &path);                       // the `s` key, with a given path
    // first field is agents.max_running (8): Enter, Backspace, 3, Enter
    on_key(&mut app, enter()); on_key(&mut app, backspace()); on_key(&mut app, key('3')); on_key(&mut app, enter());
    assert_eq!(config::load(&path).0.agents.max_running, 3);
    let out = render(&app.snap, &app.ui, 100, 30);
    assert!(out.contains("[agents] max_running") && out.contains("saved"), "{out}");
}
```

  - Plus a `config.rs` test: `save` then `load` round-trips a changed `Config`.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib settings; cargo test -p xmcp --lib config::`
Expected: compile errors.

- [ ] **Step 3: Implement `config::save`, `settings.rs`, and the form's state, keys and rendering**

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test --workspace`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/config.rs src/tui
git commit -m "feat(tui): settings form for ~/.xmcp/config.toml"
```

---

### Task 9: Headless mode, and the README

**Files:**
- Create: `src/tui/headless.rs`
- Modify: `src/tui/mod.rs`, `README.md`, `tests/agents_cli.rs`

**Interfaces:**
- Consumes: Task 4's store queries, Task 6/7's `apply`.
- Produces:
  - **`xmcp tui -H`** prints one line per new item, oldest first, starting from "now". Formats:
    - `{HH:MM:SS} @{handle} {> | - | <} {text}` for conversation lines
    - `{HH:MM:SS} {from} → {to}: {body}` for messages
    - `{HH:MM:SS} needs you: #{id} @{handle} {tool} {input…}` for new approvals
    - `{HH:MM:SS} draft {name} by {author}` for new drafts
  - **Its stdin commands:** chat lines (the same `@` rules), `/approve ID`, `/deny ID [reason]`, `/spawn TASK`, `/stop HANDLE`. Each is answered with the `apply` result on its own line.
  - It exits on stdin EOF or SIGINT.
  - `pub fn format_line(…)` is pure and unit-tested.

- [ ] **Step 1: Write the failing test** (`tests/agents_cli.rs`)

```rust
#[test]
fn headless_prints_new_activity_and_takes_commands() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    Store::open_path(&g).unwrap().crew_ensure("abcdef12", "/r/p", None).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_xmcp")).args(["tui", "-H"])
        .env("XMCP_GLOBAL_DB", &g).env("XMCP_CONFIG", dir.path().join("none.toml")).env_remove("XMCP_GLOBAL")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(700));
    Store::open_path(&g).unwrap().msg_send("/r/p", Some("abcdef12"), None, "deploy is frozen").unwrap();
    writeln!(child.stdin.as_mut().unwrap(), "@abcdef rebase please").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    drop(child.stdin.take());
    let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    assert!(out.contains("@abcdef → all: deploy is frozen"), "{out}");
    assert!(out.contains("sent to @abcdef"), "{out}");
}
```

- [ ] **Step 2: Run it and check it fails**

Run: `cargo test -p xmcp --test agents_cli headless`
Expected: FAIL.

- [ ] **Step 3: Implement headless mode, and write the README's "Dashboard: `xmcp tui`" section:** layout (with an ASCII sketch of the card stack), keys, chat rules, needs-you, `-H` and its commands, and that it reads `~/.xmcp/global.db` (hooks installed).

- [ ] **Step 4: Run all tests and check they pass**

Run: `cargo test --workspace`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/tui README.md tests/agents_cli.rs
git commit -m "feat(tui): headless mode prints the feed and takes commands"
```

---

## Departures from the spec (decided while planning, from your instructions)

- **No Game of Life, no Bevy:** both are erased from history (kept on `archive/pre-rewrite`, together with the slice 1 memory TUI docs), and the dashboard is a Ratatui TUI inside the `xmcp` binary (`xmcp tui`), not a separate `xmcp-view` crate. Life-only spec items are dropped: the menu between dashboard and Life, message gliders, and the puff on skill use.
- **Agents are a card stack** (the selected card expands with a live preview) rather than a left list plus a center conversation pane.
- **Settings are a full-screen form** (`s`) that saves `~/.xmcp/config.toml` on each change; comments in a hand-edited file are not kept.
- **Headless mode is `xmcp tui -H`,** not `xmcp-view -H`.
- **Ported from the old viewer** (via `archive/pre-rewrite`): the word-filter match and Claude context sizes on cards. Everything else in the viewer (camera, Life, settings UI) is dropped.

## Done when

- Verification:
  - the rewrite check passes
  - `cargo test --workspace` passes on `feat/tui`
  - no Life or Bevy paths are reachable from any branch
- `archive/pre-rewrite` holds the old history unchanged.
- `xmcp tui` shows the agents of a real session (hooks installed) as a card stack and previews the selected one live; chat, approvals, drafts, start and stop all work from it.
- `xmcp tui -H` prints the same activity to a plain terminal.
