# xmcp agents slice 5: Stream library + daemon Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:**
- xmcp starts and owns Claude Code agents. You start them (`xmcp agents -s`), and agents start them too (`agent_spawn`), within the caps (8 running, depth 2).
- Each agent runs as `claude -p` in stream-json mode under the `xmcp -d` daemon. It stays alive between turns, is woken by direct messages, and is closed when idle or done.
- Its permission prompts wait for your approval (`xmcp approvals`).

**Architecture:**
- **`xmcp::claude`** is a small library over Claude Code's stream-json protocol. Each line is one JSON object; the library has typed events, a tolerant parser, and a process driver.
- **`xmcp -d` / `--daemon`** is a single process per user that owns every spawned agent.
  - It listens on a Unix socket (`~/.xmcp/daemon.sock`) for one-line JSON requests: `spawn`, `send`, `kill`, `list`, `ping`.
  - It writes each agent's conversation to `agent_events` and status to `crew` in the global DB.
  - Every second it delivers direct messages to idle agents, closes idle or done ones, and exits when nothing has happened for a while.
- **`xmcp serve`** gets:
  - **`agent_spawn`**, which talks to the daemon and starts it if it isn't running.
  - **`approve`**, used as `--permission-prompt-tool` for spawned agents. It records a pending approval and waits for your decision in the global DB.
- **The CLI** gets `xmcp -d`, `xmcp agents -s/-k`, and `xmcp approvals` (list, allow, deny).

**Tech Stack:**
- Rust 2024, tokio (adding the `process`, `net` and `io-util` features to the existing optional dependency), serde_json, rusqlite.
- Tests use a fake `claude` (`tests/fixtures/fake_claude.py`, Python 3) that replays recorded stream-json.

**Spec:** `docs/superpowers/specs/2026-10-22-xmcp-agents-design.md`, sections "Architecture", "Spawned agent lifecycle", "Statuses", "Messaging delivery", "Errors & lifecycle". Slice index: `docs/superpowers/plans/2026-10-22-xmcp-agents-slices.md`. Slices 1–4 are on `feat/agents`; this slice uses:
- `Store::crew_ensure`, `crew_get`, `crew_set_status`, `crew_mark_spawned(session, parent, ticket)`
- `Store::msg_unread`, `msg_mark_read`, `inject::render(msgs, max_chars)`
- `config::load_default()` (`agents.*`, `messages.*`, `approval.timeout_secs`, `daemon.idle_exit_secs`, `stream.partial`)
- `root::global_db_from_env`, `root::canonical`
- `XmcpServer::me()` and the tool pattern

## What the docs do and don't fix (from research, Claude Code 2.1.308)

- **Documented:**
  - **user input line:** `{"type":"user","message":{"role":"user","content":"<text>"},"parent_tool_use_id":null}`
  - **process lifetime:** streaming input is long-lived, and queued messages run in order
  - **output messages:**
    - `system` / `init` (with `session_id`, `model`, `tools`, `mcp_servers`) and other `system` subtypes
    - `assistant` and `user`, each with `parent_tool_use_id`
    - `result` (`result`, `session_id`, `total_cost_usd`, subtypes `success` / `error_*`), and `stream_event` (with `--include-partial-messages`)
  - **`--permission-prompt-tool mcp__<server>__<tool>`** exists, and `--permission-prompts host` (the default) sends prompts to it.
  - **MCP config:** `--mcp-config` takes a JSON file or string, and `--strict-mcp-config` ignores other MCP configs.
  - **hooks:** they run in `-p` mode, and a `PreToolUse` deny still blocks
  - **signals:** SIGINT ends a turn; SIGTERM exits 143.
- **Undocumented** (captured in Task 1 before any code relies on it):
  - the exact `approve` tool input and output
  - whether `CLAUDE_CODE_SESSION_ID` reaches MCP servers under `-p`
  - the stdio interrupt control message
  - what happens after `result` and at stdin EOF
- **Background sessions (`claude --bg`):** they reject `-p` and have no structured I/O, so they can't replace the daemon.

## Global Constraints

- Commits: conventional style (`feat: …`), **no `Co-Authored-By` or any other trailer**, local only, never push.
- **Spawned command line** (exact flags; values from config):

```
<agents.claude_bin> -p --input-format stream-json --output-format stream-json --verbose
  [--include-partial-messages]            (stream.partial)
  [--model <agents.model>]                (when non-empty)
  --mcp-config '{"mcpServers":{"xmcp":{"command":"<current xmcp exe>","args":["serve","-p","<project>"]}}}'
  --permission-prompt-tool mcp__xmcp__approve
  --append-system-prompt <PREAMBLE>
```

  - cwd = the project root.
  - The env removes `CLAUDE_CODE_SESSION_ID`, `CLAUDE_PID`, `CLAUDECODE` and `CLAUDE_CODE_ENTRYPOINT`, so the child never inherits the parent's identity.
  - The first stdin line is the task as a user message.
- **`PREAMBLE`** (exact text; `{…}` are filled in):

```
You are an xmcp agent started by {parent} for: {task}
Work in {project} on the checked-out branch. Edits lock files automatically; lock_acquire before editing through Bash. Never git push.
When the task is done, call agent_finish (summary, commit_title) — it commits only your locked files as "{ticket_or_TICKET} <title>" and reports to {parent}.
Use msg_send to talk to other agents and agent_list to see them. Messages to you arrive as new turns.
```

  - `{parent}` is `@handle`, or `the user` when you started it.
  - `{ticket_or_TICKET}` is the ticket, or `<TICKET>` when there is none.
- **Caps:**
  - `agents.max_running` counts the daemon's live child processes (all projects).
  - The depth check is parent depth + 1 ≤ `agents.max_depth` (you start agents at depth 1).
  - Refusals (exact): `"agent cap reached: {n} running (agents.max_running)"` and `"spawn depth {d} is over agents.max_depth ({max})"`.
- **Statuses** for spawned agents:
  - `starting` at spawn, `working` from the first event after a message is sent, `idle` on `result`.
  - Statuses already set elsewhere are left alone (`done`, `blocked`, `needs_approval`).
  - Exit with a non-zero code and no `done` → `failed`; any other exit → `ended`.
- **The daemon's 1 s tick:**
  - **Wake idle agents:** for each `idle` agent, take `msg_unread` direct messages (and broadcasts if `messages.broadcast_wakes`), `render` them, send that as a new user message, and mark it read.
  - **Close done agents:** `done` → close stdin.
  - **Close idle agents:** `idle` for `agents.idle_close_secs` → close stdin.
  - **Exit:** after `daemon.idle_exit_secs` with no children and no requests.
- **Daemon files:**
  - socket `$XMCP_DAEMON_SOCK`, else `~/.xmcp/daemon.sock`
  - pidfile next to the socket (`daemon.pid`)
  - A second `xmcp -d` finds a live pid → exits 0 printing `daemon already running (pid N)`.
- **Approvals:**
  - `approve` sets the agent to `needs_approval` and inserts a pending row.
  - It polls every 250 ms until the row is decided or `approval.timeout_secs` pass, at which point the row expires and the call is denied with `"no answer from the user in {n}s"`.
  - The status then goes back to `working`.
- **Tests never run the real `claude` and never touch `~/.xmcp`:**
  - `XMCP_CONFIG` sets `agents.claude_bin` to `tests/fixtures/fake_claude.py`.
  - `XMCP_GLOBAL_DB` and `XMCP_DAEMON_SOCK` point into a tempdir.
  - Task 1 is the one step that runs the real `claude`, and only with your OK.

## Review Focus

1. **The parent session dies, or the daemon is killed:** every child is killed with it (process group / `kill_on_drop`), statuses end as `ended`, and nothing keeps running unowned. Test → Task 5 (`daemon_shutdown_ends_children`).
2. **Two `agent_spawn` calls race at the cap**, or two clients start the daemon at once: never more than `max_running`, and only one daemon. Tests → Task 5 (`cap_holds_under_concurrent_spawns`) and Task 4 (`second_daemon_exits`).
3. **`claude` is missing, exits at once, or never sends `init`:** spawn returns a clear error within 30 s; no zombie row stays `starting`. Test → Task 5 (`spawn_fails_cleanly_when_claude_dies`).
4. **A permission prompt while you're away:** the call is denied after the timeout with a clear reason; the agent goes back to `working`; the row is `expired`. Test → Task 8 (`approval_times_out_to_deny`).
5. **Unknown or new stream-json event types** from a newer Claude Code: kept as `Unknown`, logged, never fatal. Test → Task 2 (`unknown_events_are_kept`).

---

### Task 1: Capture the real protocol

**Files:**
- Create: `scripts/capture-stream.sh`, `tests/fixtures/stream/turn.jsonl`, `tests/fixtures/stream/approve.jsonl`, `tests/fixtures/stream/NOTES.md`

This is the one task that runs the real `claude` (two tiny prompts on your account). Ask before running it.

**Interfaces:**
- Produces:
  - The fixtures every later task tests against.
  - `NOTES.md`, which records the observed answers to the undocumented points:
    - the `approve` tool's input keys and the allow/deny output it accepts
    - whether `CLAUDE_CODE_SESSION_ID` reached the MCP server
    - the behavior after `result` (alive? waiting?) and at stdin EOF
    - the interrupt message, if one is visible

- [ ] **Step 1: Write `scripts/capture-stream.sh`**
  - In a temporary git repo:
    1. **`turn.jsonl`:** send `{"type":"user","message":{"role":"user","content":"Reply with the single word: ok"},"parent_tool_use_id":null}` to `claude -p --input-format stream-json --output-format stream-json --verbose --strict-mcp-config`. Read until `result`, wait 3 s to see whether the process stays alive, then close stdin and record the exit code.
    2. **`approve.jsonl`:** run with `--mcp-config` pointing at a debug build of `xmcp serve` (`RUST_LOG=xmcp=debug`, which logs each `approve` call's raw arguments to stderr) and `--permission-prompt-tool mcp__xmcp__approve`, with the prompt `Create a file named hello.txt containing hi`.
  - Save stdout to `turn.jsonl` / `approve.jsonl` with any absolute home paths replaced by `/HOME`.

- [ ] **Step 2: Ask the user, then run it:** `bash scripts/capture-stream.sh`.
  - Expected: both files contain a `system`/`init` line and a `result` line.
  - Record the observed answers in `NOTES.md`.
  - If the `approve` contract differs from Task 8's assumptions (input `{tool_name, input, tool_use_id?}`; output text `{"behavior":"allow","updatedInput":{…}}` / `{"behavior":"deny","message":"…"}`), write a ledger `Ruling:` and update Task 8's interface before starting it.

- [ ] **Step 3: Commit**

```bash
git add scripts/capture-stream.sh tests/fixtures/stream
git commit -m "test: recorded Claude Code stream-json fixtures"
```

---

### Task 2: Stream event types

**Files:**
- Create: `src/claude/mod.rs`, `src/claude/events.rs`
- Modify: `src/lib.rs` (`#[cfg(feature = "mcp")] pub mod claude;`)

**Interfaces:**
- Produces:
  - `pub enum StreamEvent { Init { session_id: String, model: Option<String> }, Assistant { text: String, tool_uses: Vec<ToolUse> }, ToolResult { tool_use_id: String, is_error: bool, text: String }, Result { is_error: bool, subtype: String, text: Option<String>, cost_usd: Option<f64> }, Partial { text: String }, System { subtype: String }, Unknown(serde_json::Value) }`
  - `pub struct ToolUse { pub id: String, pub name: String, pub input: serde_json::Value }`
  - `pub fn parse_line(line: &str) -> Option<StreamEvent>`: a blank line → `None`; invalid JSON → `Some(Unknown(Value::String(line)))`.
    - `assistant` content blocks: `text` blocks are joined with `\n` into `text`, and `tool_use` blocks become `tool_uses`.
    - `user` messages whose content holds `tool_result` blocks → one `ToolResult` per block (text truncated to 2000 chars).
    - `stream_event` with a `content_block_delta` / `text_delta` → `Partial`.
  - `pub fn user_message(text: &str) -> String`: the documented input line, without a trailing newline.

- [ ] **Step 1: Write the failing tests** (in `src/claude/events.rs`)

```rust
fn fixture(name: &str) -> Vec<StreamEvent> {
    std::fs::read_to_string(format!("{}/tests/fixtures/stream/{name}", env!("CARGO_MANIFEST_DIR")))
        .unwrap().lines().filter_map(parse_line).collect()
}

#[test]
fn recorded_turn_parses() {
    let ev = fixture("turn.jsonl");
    assert!(matches!(&ev[0], StreamEvent::Init { session_id, .. } if !session_id.is_empty()));
    assert!(ev.iter().any(|e| matches!(e, StreamEvent::Assistant { text, .. } if text.to_lowercase().contains("ok"))));
    assert!(matches!(ev.last().unwrap(), StreamEvent::Result { is_error: false, .. }));
}

#[test]
fn recorded_tool_use_parses() {
    let ev = fixture("approve.jsonl");
    assert!(ev.iter().any(|e| matches!(e, StreamEvent::Assistant { tool_uses, .. } if !tool_uses.is_empty())));
    assert!(ev.iter().any(|e| matches!(e, StreamEvent::ToolResult { .. })));
}

#[test]
fn unknown_events_are_kept() {
    assert!(matches!(parse_line(r#"{"type":"future_thing","x":1}"#), Some(StreamEvent::Unknown(_))));
    assert!(matches!(parse_line("not json"), Some(StreamEvent::Unknown(_))));
    assert!(matches!(parse_line(r#"{"type":"system","subtype":"compact_boundary"}"#), Some(StreamEvent::System { .. })));
    assert_eq!(parse_line("  "), None);
}

#[test]
fn user_message_is_the_documented_shape() {
    let v: serde_json::Value = serde_json::from_str(&user_message("hi \"there\"")).unwrap();
    assert_eq!(v, serde_json::json!({"type":"user","message":{"role":"user","content":"hi \"there\""},"parent_tool_use_id":null}));
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib claude::`
Expected: compile errors.

- [ ] **Step 3: Implement `events.rs`.** Parse to `serde_json::Value` first, then match on `type`/`subtype`, so new fields never break parsing.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib claude::`
Expected: 4 passed.

- [ ] **Step 5: Commit**

```bash
git add src/claude src/lib.rs
git commit -m "feat(claude): typed, tolerant stream-json events"
```

---

### Task 3: Process driver and fake `claude`

**Files:**
- Create: `src/claude/agent.rs`, `tests/fixtures/fake_claude.py`
- Modify: `src/claude/mod.rs`, `Cargo.toml` (tokio features `process`, `net`, `io-util` on the optional dependency)

**Interfaces:**
- Consumes: Task 2's `parse_line` and `user_message`.
- Produces:
  - `pub struct SpawnOpts { pub claude_bin: String, pub cwd: PathBuf, pub args: Vec<String> }` (the args after the binary)
  - `pub struct AgentProc { child: tokio::process::Child, stdin: Option<ChildStdin> }`
  - `pub async fn spawn(opts: &SpawnOpts, first: &str) -> std::io::Result<(AgentProc, tokio::sync::mpsc::Receiver<StreamEvent>)>`:
    - Starts the child with `kill_on_drop(true)`, piped stdio, the identity env vars removed (Global Constraints), and stderr appended to `~/.xmcp/agents/<pid>.log` (`$XMCP_AGENT_LOGS` overrides the directory).
    - Writes `first` as a user message.
    - A reader task forwards parsed events, and the channel closes at EOF.
  - `impl AgentProc { pub async fn send(&mut self, text: &str) -> io::Result<()>; pub fn close(&mut self); pub fn kill(&mut self); pub async fn wait(&mut self) -> io::Result<std::process::ExitStatus>; pub fn pid(&self) -> Option<u32> }`
  - **`tests/fixtures/fake_claude.py`:**
    - Ignores its arguments.
    - On each stdin user line, it emits (the first time only) `{"type":"system","subtype":"init","session_id":$FAKE_SESSION or a uuid4,"model":"fake"}`, then `{"type":"assistant","message":{"content":[{"type":"text","text":"echo: <content>"}]}}`, then `{"type":"result","subtype":"success","is_error":false,"result":"echo: <content>"}`.
    - Exits 0 at stdin EOF.
    - **Fault modes** (selected by the env var `FAKE_MODE`): `die` exits 3 before `init`; `silent` reads but never writes; `ask` sends one `assistant` `tool_use` for `Write` and then waits.

- [ ] **Step 1: Write the failing test** (in `src/claude/agent.rs`, `#[tokio::test]`)

```rust
fn fake() -> SpawnOpts {
    SpawnOpts { claude_bin: format!("{}/tests/fixtures/fake_claude.py", env!("CARGO_MANIFEST_DIR")),
                cwd: std::env::temp_dir(), args: vec![] }
}

#[tokio::test]
async fn two_turns_then_close() {
    let (mut p, mut rx) = spawn(&fake(), "hello").await.unwrap();
    let mut texts = vec![];
    while let Some(e) = rx.recv().await {
        match e {
            StreamEvent::Assistant { text, .. } => texts.push(text),
            StreamEvent::Result { .. } if texts.len() == 1 => p.send("again").await.unwrap(),
            StreamEvent::Result { .. } => p.close(),
            _ => {}
        }
    }
    assert_eq!(texts, ["echo: hello", "echo: again"]);
    assert!(p.wait().await.unwrap().success());
}
```

- [ ] **Step 2: Run it and check it fails**

Run: `cargo test -p xmcp --lib claude::agent`
Expected: compile errors.

- [ ] **Step 3: Implement `agent.rs` and `fake_claude.py`** (executable, `#!/usr/bin/env python3`).

- [ ] **Step 4: Run the test and check it passes**

Run: `cargo test -p xmcp --lib claude::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/claude Cargo.toml Cargo.lock tests/fixtures/fake_claude.py
git commit -m "feat(claude): spawn and drive a stream-json Claude process"
```

---

### Task 4: Daemon skeleton: socket, pidfile, `xmcp -d`, client

**Files:**
- Create: `src/daemon/mod.rs` (server), `src/daemon/client.rs`, `src/daemon/proto.rs`
- Modify: `src/lib.rs` (`#[cfg(feature = "mcp")] pub mod daemon;`), `src/main.rs` (`Cli` gets `#[arg(short, long)] daemon: bool`, `cmd: Option<Cmd>`, `args_conflicts_with_subcommands`), `tests/daemon.rs` (new; `[[test]] required-features = ["mcp"]`)

**Interfaces:**
- Produces:
  - In `proto.rs`:
    - `#[serde(tag = "op", rename_all = "snake_case")] pub enum Request { Ping, Spawn { project: String, task: String, parent: Option<String>, ticket: Option<String> }, Send { handle: String, text: String }, Kill { handle: String }, List }`
    - `pub enum Response { Ok { data: serde_json::Value }, Err { error: String } }`, serialized as `{"ok":true,"data":…}` or `{"ok":false,"error":"…"}`.
    - One JSON line per request; one per response; the connection then closes.
  - `pub fn socket_path() -> PathBuf`: `$XMCP_DAEMON_SOCK`, else `~/.xmcp/daemon.sock`.
  - `pub async fn run() -> anyhow::Result<()>`:
    - Takes the pidfile, or returns `Ok` after printing `daemon already running (pid N)` if the pid in it is alive.
    - Binds the socket, removing a stale one first.
    - Serves requests; `Ping` → `{"pid": n}`.
    - Exits after `daemon.idle_exit_secs` with no children and no requests, removing the socket and pidfile.
    - SIGTERM/SIGINT → clean shutdown.
  - In `client.rs`:
    - `pub async fn call(req: &Request) -> anyhow::Result<serde_json::Value>`: an `Err` response → `anyhow` error with that text.
    - `pub async fn ensure_running() -> anyhow::Result<()>`: if `Ping` fails, starts `current_exe -d` detached (`process_group(0)`, stdio null), then retries `Ping` for up to 3 s.

- [ ] **Step 1: Write the failing tests** (`tests/daemon.rs`)
  - Helper `env(dir)`: sets `XMCP_DAEMON_SOCK`, `XMCP_GLOBAL_DB`, `XMCP_CONFIG` (with `daemon.idle_exit_secs = 2` and `agents.claude_bin` = the fake) and `XMCP_AGENT_LOGS`, all in `dir`.

```rust
#[test]
fn daemon_answers_ping_and_exits_when_idle() {
    let d = tempfile::tempdir().unwrap();
    let mut child = xmcp(&d).arg("-d").spawn().unwrap();
    wait_for(|| d.path().join("daemon.sock").exists());
    assert!(raw(&d, r#"{"op":"ping"}"#).contains("\"ok\":true"));
    assert!(raw(&d, r#"{"op":"nope"}"#).contains("\"ok\":false"));
    let st = wait_exit(&mut child, std::time::Duration::from_secs(6)); // idle_exit_secs = 2
    assert!(st.expect("daemon exited").success());
    assert!(!d.path().join("daemon.sock").exists());
}

#[test]
fn second_daemon_exits() {
    let d = tempfile::tempdir().unwrap();
    let mut first = xmcp(&d).arg("-d").spawn().unwrap();
    wait_for(|| d.path().join("daemon.sock").exists());
    let out = xmcp(&d).arg("--daemon").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("daemon already running (pid "));
    first.kill().unwrap();
}
```

  - Plus helpers: `xmcp(&d)` builds the `Command` with `env`, `raw(&d, line)` writes one line to the socket and returns the reply, `wait_for` polls up to 5 s, and `wait_exit(&mut Child, Duration) -> Option<ExitStatus>` polls `try_wait`.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --test daemon`
Expected: FAIL (`-d` not accepted).

- [ ] **Step 3: Implement `proto.rs`, `run`, `client.rs` and the `-d/--daemon` flag.** `Spawn`, `Send`, `Kill` and `List` reply `{"ok":false,"error":"not implemented"}` until Task 5.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --test daemon && cargo test -p xmcp`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/daemon src/lib.rs src/main.rs tests/daemon.rs Cargo.toml
git commit -m "feat(daemon): xmcp -d with a socket, pidfile and idle exit"
```

---

### Task 5: Spawning and lifecycle

**Files:**
- Create: `src/store/v7.sql`, `src/store/agent_events.rs`
- Modify: `src/store/mod.rs`, `src/daemon/mod.rs`, `tests/daemon.rs`

**Interfaces:**
- Consumes: Task 3's `spawn`/`AgentProc`, Task 4's server, slices 1–3's crew API.
- Produces:
  - v7 table (global DB):

```sql
CREATE TABLE agent_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts TEXT NOT NULL,
  session_id TEXT NOT NULL,
  kind TEXT NOT NULL,          -- you|assistant|tool|result|error
  text TEXT
);
CREATE INDEX agent_events_session ON agent_events(session_id, id);
```

  - `Store::agent_event(&mut self, session: &str, kind: &str, text: &str) -> Result<()>` and `agent_events_since(&self, after: i64, limit: u32) -> Result<Vec<(i64, String, String, String, Option<String>)>>` (id, ts, session, kind, text).
  - **The daemon's `Spawn`:**
    1. Check the caps (Global Constraints) under one daemon-wide mutex.
    2. `spawn` with the command line from Global Constraints.
    3. Wait for `Init`, up to 30 s. Timeout or exit → kill, `Err("claude exited before starting: {last stderr line}")` or `Err("claude didn't start within 30s")`.
    4. `crew_ensure(session, project, pid)`, then `crew_mark_spawned(session, parent, ticket)`, then `crew_set_status(starting→working)`.
    5. Record `agent_event(you, task)`.
    6. Reply `{"handle", "session_id"}`.
  - **Per agent, a task reads events:**
    - `Assistant` → `agent_event("assistant", text)`, plus one `agent_event("tool", "<name> <first 80 chars of input>")` per tool use, and status `working`.
    - `Result` → `agent_event("result", text)` and status `idle` (unless `done`/`blocked`/`needs_approval`).
    - When the channel closes → wait for the exit → `failed` / `ended` (Global Constraints).
  - **`Send { handle, text }`:** writes a user message and records `agent_event("you", text)`. An unknown handle or an ended agent → error.
  - **`Kill { handle }`:** kill → `ended` with the reason `killed`.
  - **`List`:** `[{handle, session_id, project, status, pid}]` for the daemon's children.
  - **Tick (1 s):** close `done` agents and agents idle longer than `idle_close_secs` (wake-up comes in Task 6).
  - **Shutdown:** kill every child and set each live one to `ended` with the reason `daemon stopped`.

- [ ] **Step 1: Write the failing tests** (`tests/daemon.rs`)

```rust
#[test]
fn spawn_send_and_status() {
    let d = tempfile::tempdir().unwrap();
    let mut daemon = start_daemon(&d);                         // helper: spawn -d, wait for socket
    let r = req(&d, json!({"op":"spawn","project":"/r/p","task":"hello","parent":null,"ticket":"PREF-1"}));
    let handle = r["data"]["handle"].as_str().unwrap().to_string();
    wait_for(|| status(&d, &handle) == "idle");               // helper: crew status by handle from global DB
    req(&d, json!({"op":"send","handle":handle,"text":"again"}));
    wait_for(|| events(&d).iter().filter(|e| e.0 == "assistant").count() == 2); // kinds from agent_events
    let m = crew(&d, &handle);
    assert!(m.spawned && m.ticket.as_deref() == Some("PREF-1") && m.depth == 1);
    daemon.kill().unwrap();
}

#[test]
fn cap_holds_under_concurrent_spawns() {
    let d = tempfile::tempdir().unwrap();          // config: agents.max_running = 2
    let _daemon = start_daemon_with(&d, "[agents]\nmax_running = 2\n");
    let replies: Vec<_> = (0..4).map(|i| { let d = d.path().to_path_buf();
        std::thread::spawn(move || req_at(&d, json!({"op":"spawn","project":"/r/p","task":format!("t{i}"),"parent":null,"ticket":null}))) })
        .collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(replies.iter().filter(|r| r["ok"] == true).count(), 2);
    assert!(replies.iter().any(|r| r["error"].as_str().unwrap_or("").starts_with("agent cap reached: 2 running")));
}

#[test]
fn spawn_fails_cleanly_when_claude_dies() {
    let d = tempfile::tempdir().unwrap();
    let _daemon = start_daemon_env(&d, &[("FAKE_MODE", "die")]);
    let r = req(&d, json!({"op":"spawn","project":"/r/p","task":"x","parent":null,"ticket":null}));
    assert_eq!(r["ok"], false);
    assert!(r["error"].as_str().unwrap().starts_with("claude exited before starting"));
    assert!(crew_all(&d).iter().all(|m| m.status != AgentStatus::Starting));
}

#[test]
fn done_and_idle_agents_are_closed_and_shutdown_ends_children() {
    // config: agents.idle_close_secs = 2
    let d = tempfile::tempdir().unwrap();
    let mut daemon = start_daemon_with(&d, "[agents]\nidle_close_secs = 2\n");
    let a = spawn_handle(&d, "a");
    let b = spawn_handle(&d, "b");
    set_status(&d, &a, AgentStatus::Done);                    // as agent_finish would
    wait_for(|| list(&d).iter().all(|x| x.handle != a));      // closed and reaped
    wait_for(|| status(&d, &b) == "ended");                   // idle close after 2 s
    let c = spawn_handle(&d, "c");
    daemon_term(&mut daemon);                                  // SIGTERM
    assert_eq!(status(&d, &c), "ended");
}
```

  - Named `daemon_shutdown_ends_children` in Review Focus: that is the last part of `done_and_idle_agents_are_closed_and_shutdown_ends_children`.
  - Small helpers in `tests/daemon.rs`: `req`, `req_at`, `start_daemon*`, `status`, `crew`, `crew_all`, `set_status`, `events`, `list`, `spawn_handle`, `daemon_term`.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --test daemon`
Expected: the new tests fail ("not implemented").

- [ ] **Step 3: Implement v7, the `agent_events` store, and spawning, events, lifecycle, tick and shutdown in the daemon**

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --test daemon && cargo test -p xmcp`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/store src/daemon tests/daemon.rs
git commit -m "feat(daemon): spawn agents within caps; track, close and reap them"
```

---

### Task 6: Wake idle agents on messages

**Files:**
- Modify: `src/daemon/mod.rs`, `tests/daemon.rs`

**Interfaces:**
- Consumes: `msg_unread`, `msg_mark_read`, `inject::render`, `config.messages`.
- Produces: in the tick, for each `idle` child:
  - Take its unread messages (direct messages only, unless `broadcast_wakes`).
  - `render` them with `inject_max_chars`.
  - If there is text: `send` it, record `agent_event("you", text)`, `msg_mark_read`.
  - Broadcasts left unread are delivered by the hook on the next turn.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn direct_message_wakes_an_idle_agent() {
    let d = tempfile::tempdir().unwrap();
    let _daemon = start_daemon(&d);
    let h = spawn_handle(&d, "first");
    wait_for(|| status(&d, &h) == "idle");
    let mut g = Store::open_path(&d.path().join("global.db")).unwrap();
    g.msg_send("/r/p", None, Some(&h), "please rebase").unwrap();
    g.msg_send("/r/p", None, None, "fyi broadcast").unwrap();
    wait_for(|| events(&d).iter().any(|e| e.0 == "assistant" && e.1.contains("please rebase")));
    assert!(!events(&d).iter().any(|e| e.1.contains("fyi broadcast"))); // broadcasts don't wake
}
```

- [ ] **Step 2: Run it and check it fails**

Run: `cargo test -p xmcp --test daemon direct_message`
Expected: FAIL (timeout).

- [ ] **Step 3: Implement the wake-up in the tick**

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --test daemon`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/daemon tests/daemon.rs
git commit -m "feat(daemon): direct messages wake idle agents"
```

---

### Task 7: `agent_spawn` tool and `xmcp agents -s/-k`

**Files:**
- Modify: `src/mcp.rs`, `src/main.rs`, `tests/daemon.rs`, `README.md`

**Interfaces:**
- Consumes: Task 4's `client::{call, ensure_running}` and Task 5's `Request::Spawn` / `Kill`.
- Produces:
  - Tool `agent_spawn`:
    - Args `SpawnArgs { task: String, ticket: Option<String> }`.
    - It calls `ensure_running`, then `Spawn { project: me.project, task, parent: Some(me.session_id), ticket: ticket or me.ticket }`, and returns `{handle}`.
    - Description (exact): `"Start another agent on a task in this project. It reports back to you with a message when it finishes (agent_finish). Limited by agents.max_running and agents.max_depth."`
  - CLI:
    - `xmcp agents -s/--spawn "<task>" [-t/--ticket T] [-p/--project DIR]`: you are the parent (`parent: null`, depth 1). Prints `started @{handle}`.
    - `xmcp agents -k/--kill <handle>` prints `killed @{handle}`.
    - `xmcp agents -l` is unchanged.

- [ ] **Step 1: Write the failing test** (`tests/daemon.rs`)

```rust
#[test]
fn cli_spawn_starts_the_daemon_and_kill_stops_the_agent() {
    let d = tempfile::tempdir().unwrap();               // no daemon running yet
    let p = d.path().join("proj"); std::fs::create_dir_all(p.join(".git")).unwrap();
    let out = xmcp(&d).args(["agents", "-s", "say hi", "-t", "PREF-7", "-p", p.to_str().unwrap()]).output().unwrap();
    let s = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(s.starts_with("started @"), "{s}");
    let h = s.trim().trim_start_matches("started @").to_string();
    wait_for(|| status(&d, &h) == "idle");
    let out = xmcp(&d).args(["agents", "-k", &h]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), format!("killed @{h}"));
    wait_for(|| status(&d, &h) == "ended");
    req(&d, json!({"op":"ping"})); // daemon still up for others
}
```

  - The MCP side (`agent_spawn` reaching the daemon and depth being counted from the parent) gets a `tests/mcp_stdio.rs` test, `agent_spawn_counts_depth_from_the_caller`:
    - A caller at depth 2 (made with `crew_mark_spawned` twice) with `max_depth = 2` gets the exact refusal `"spawn depth 3 is over agents.max_depth (2)"`.
    - A depth-0 caller gets a handle.
    - `connect_env` adds `XMCP_DAEMON_SOCK` in the tempdir.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --test daemon cli_spawn; cargo test -p xmcp --test mcp_stdio agent_spawn`
Expected: FAIL.

- [ ] **Step 3: Implement the tool and the CLI flags.** The depth check is in the daemon; the tool passes `parent`.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp`
Expected: all pass.

- [ ] **Step 5: Update the README**
  - An "Agents xmcp starts" section: the command line, the preamble, caps and depth, the lifecycle (idle stays alive, wake on direct message, idle close, done reap), and logs in `~/.xmcp/agents/`.
  - An `agent_spawn` tool row.
  - The `xmcp -d` and `agents -s/-k` CLI.

- [ ] **Step 6: Commit**

```bash
git add src/mcp.rs src/main.rs tests README.md
git commit -m "feat: agent_spawn and xmcp agents -s/-k start agents through the daemon"
```

---

### Task 8: Approvals

**Files:**
- Create: `src/store/approvals.rs` (and the table in `v7.sql`; it isn't released yet)
- Modify: `src/store/mod.rs`, `src/mcp.rs`, `src/main.rs`, `tests/mcp_stdio.rs`, `tests/agents_cli.rs`, `README.md`

**Interfaces:**
- Consumes: Task 1's NOTES (the confirmed contract), `crew_set_status`, `config.approval.timeout_secs`.
- Produces:
  - Table:

```sql
CREATE TABLE approvals (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts TEXT NOT NULL,
  session_id TEXT NOT NULL,
  tool TEXT NOT NULL,
  input TEXT NOT NULL,            -- JSON
  status TEXT NOT NULL CHECK (status IN ('pending','allowed','denied','expired')),
  reason TEXT,
  decided_at TEXT
);
```

  - `Store` methods:
    - `approval_request(&mut self, session: &str, tool: &str, input: &Value) -> Result<i64>`
    - `approval_get(&self, id: i64) -> Result<Option<Approval>>`
    - `approval_decide(&mut self, id: i64, allow: bool, reason: Option<&str>) -> Result<()>`: only a pending row → else `Invalid("approval {id} is already {status}")`.
    - `approval_expire(&mut self, id: i64) -> Result<()>`
    - `approvals_pending(&self) -> Result<Vec<Approval>>`
    - `Approval { id, ts, session_id, handle: Option<String>, tool, input: Value, status, reason }`
  - Tool `approve`, the permission-prompt tool:
    - Raw args `{tool_name, input, tool_use_id?}` (or the shape NOTES recorded).
    - It records the request, sets the caller `needs_approval`, and polls every 250 ms.
    - **Allowed** → returns text `{"behavior":"allow","updatedInput":<input>}`.
    - **Denied** → `{"behavior":"deny","message":"denied by the user[: reason]"}`.
    - **Timeout** → expire, and `{"behavior":"deny","message":"no answer from the user in {n}s"}`.
    - Status back to `working` afterwards.
    - Description (exact): `"Permission prompts for agents xmcp started; the user answers them with xmcp approvals."`
  - CLI: `xmcp approvals` with `-l/--list` (the default), `-a/--allow ID` and `-d/--deny ID [-m/--message TEXT]`.
    - Listing prints `#{id} @{handle} {tool} {input, one line, ≤ 100 chars}` per pending row, or `no pending approvals`.
    - Allow and deny print `allowed #{id}` / `denied #{id}`.

- [ ] **Step 1: Write the failing tests**
  - In `tests/mcp_stdio.rs`, `approval_round_trip`. With `CLAUDE_CODE_SESSION_ID` set, call `approve` with `{"tool_name":"Write","input":{"file_path":"a.txt","content":"hi"}}` on a background task. Then:
    - Poll `approvals_pending()` until one row appears.
    - Check that `crew_get(session).status` is `needs_approval`.
    - `approval_decide(id, true, None)`.
    - The tool result text parses to `{"behavior":"allow","updatedInput":{"file_path":"a.txt","content":"hi"}}`, and the status is back to `working`.
  - In `tests/mcp_stdio.rs`, `approval_times_out_to_deny`: with config `[approval]\ntimeout_secs = 1`, `approve` returns `{"behavior":"deny","message":"no answer from the user in 1s"}`, and the row is `expired`.
  - In `tests/agents_cli.rs`, `approvals_cli_lists_and_decides`: seed one pending row, then:
    - `xmcp approvals` lists `#1 @… Write …`.
    - `-a 1` prints `allowed #1`.
    - A second `-a 1` fails with `approval 1 is already allowed`.

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --test mcp_stdio approval; cargo test -p xmcp --test agents_cli approvals`
Expected: FAIL.

- [ ] **Step 3: Implement the approvals store, the `approve` tool and the `xmcp approvals` CLI**

- [ ] **Step 4: Run all tests and check they pass, and that the viewer builds**

Run: `cargo test --workspace && cargo build -p xmcp-view`
Expected: all pass.

- [ ] **Step 5: Update the README:** an "Approvals" section (what waits, the timeout, the CLI), and an `approve` tool row noting it's internal.

- [ ] **Step 6: Commit**

```bash
git add src/store src/mcp.rs src/main.rs tests README.md
git commit -m "feat: permission prompts of spawned agents wait for xmcp approvals"
```

---

## Departures from the spec (decided while planning)

- **Daemon requests are one-shot JSON lines over the socket** (`spawn`, `send`, `kill`, `list`, `ping`). There's no subscription stream: the viewer (slice 6) reads conversations from `agent_events` in the global DB, as it already does for hooks.
- **Viewer connections don't keep the daemon alive.** It exits after `idle_exit_secs` with no children and no requests; the viewer restarts it on demand with `ensure_running`.
- **Interrupts are left out.** The stdio interrupt message is undocumented; `kill` and the approval deny cover stopping an agent for now. Task 1's NOTES may make it a small follow-up.
- **You start agents at depth 1, not 0.** A session you start yourself is depth 0, so its children are 1, and an agent you start from the CLI is treated the same way.

## Done when

- `cargo test --workspace` passes, without the real `claude`.
- After `cargo install --path .` and `xmcp hooks install`:
  - `xmcp agents -s "say hi"` starts an agent and `xmcp agents -l` shows it `idle`.
  - `xmcp say @<handle> what's 2+2` makes it answer, visible in `agent_events`.
  - An agent's file write shows up in `xmcp approvals`, and `xmcp approvals -a <id>` lets it through.
