# xmcp

Shared memory, messaging, file locks, skills and agent orchestration for Claude
Code sessions, served over MCP, plus a terminal dashboard (`xmcp tui`).

Every agent session launches its own `xmcp serve` over stdio. All sessions in the
same project share one SQLite file (`<project>/.xmcp/xmcp.db`), so a decision
one agent records is searchable by the others. Claude Code hooks (`xmcp hook`)
report what each session is doing to `~/.xmcp/global.db`, which `xmcp tui`
shows live.

## Quick start

```sh
# 1. Install (once).
cd /path/to/xmcp
cargo install --path .        # xmcp: MCP server, hooks, daemon, dashboard

# 2. Put ~/.cargo/bin on your PATH (Homebrew's Rust doesn't).
echo 'export PATH="$HOME/.cargo/bin:$PATH"' >> ~/.bashrc && source ~/.bashrc

# 3. Register the hooks so every Claude Code session reports what it's doing (once).
xmcp hooks install

# 4. Give every session the xmcp tools (memory, messages, locks, skills, agents).
claude mcp add --scope user xmcp -- ~/.cargo/bin/xmcp serve

# 5. Open the dashboard, then use Claude in any repo.
xmcp tui
```

Sessions that are already running show up on their next prompt; new sessions
show up when they start. To check that the hooks are firing:

```sh
sqlite3 -column ~/.xmcp/global.db \
  "select substr(id,1,8) id, project, state, task, action from sessions order by last_seen desc limit 10"
```

If no rows appear, check that `~/.claude/settings.json` has `xmcp' hook || true`
entries and start a new Claude session. `xmcp hooks uninstall` removes only
xmcp's entries. See [Hooks](#hooks) for details.

## Install

```sh
cargo install --path .
```

This installs `xmcp` to `~/.cargo/bin`. For the graphical viewer, also run
Make sure that directory is on your `PATH`;
Homebrew's Rust doesn't add it. If you can't, use the absolute path
(`~/.cargo/bin/xmcp`, expanded) as the MCP `command`.

## Configure your agents

### Claude Code (user scope: every session, recommended)

```sh
claude mcp add --scope user xmcp -- ~/.cargo/bin/xmcp serve
```

Every Claude Code session on this machine then gets xmcp. Memory still goes to
the session's own project (see root resolution below).

### Claude Code (project scope)

Commit a `.mcp.json` at the repo root:

```json
{
  "mcpServers": {
    "xmcp": { "command": "xmcp", "args": ["serve"] }
  }
}
```

or run `claude mcp add --scope project xmcp -- xmcp serve`.

### Claude Code (user scope, pinned project)

Don't register both a user-scope and a project-scope `xmcp`: every session
would start two servers.

```sh
claude mcp add xmcp -- xmcp serve -p /abs/path/to/repo
```

### Install Locally

```bash
sudo cargo install --path . --root /usr/local   # installs /usr/local/bin/xmcp
```

### Codex

`~/.codex/config.toml`:

```toml
[mcp_servers.xmcp]
command = "xmcp"
args = ["serve", "--project", "/abs/path/to/repo"]
```

### Any other stdio MCP client

Command: absolute path to `xmcp`. Args: `["serve", "--project", "/abs/path/to/repo"]`.

## Dashboard: `xmcp tui`

A terminal dashboard of every agent (Claude Code session) on this machine:

```
┌ @4f2b9c working fix auth  ctx 471k ───────┐┌ needs you ─────────────────────────┐
│> fix the refresh token bug                ││#3 @a71e03 Write {"file_path":"…"}   │
│- Edit src/auth.rs                         ││draft greet — say hi (by @c90d12)    │
│< Fixed; tests pass.                       │└────────────────────────────────────┘
└───────────────────────────────────────────┘┌ feed ──────────────────────────────┐
▸ @a71e03 blocked        add locks  — lock …││10:42 @4f2b9c → all: deploy is frozen│
▸ @c90d12 idle           add /health        ││10:43 user → @a71e03: rebase please  │
j/k select · Tab needs you · i chat · n new agent · x stop · a/d decide · s settings · / filter · q quit
```

- **Agents** are a stack of cards: the selected one shows its last 8 lines (`>`
  you, `-` a tool call, `<` the agent); the rest are one line each, colored by
  status. Agents that ended more than 5 minutes ago drop out.
- **Needs you** lists permission prompts of agents xmcp started and skill drafts;
  `Tab` there, then `a`/`d` to allow/deny (with an optional reason) or
  approve/reject.
- **Chat** (`i`): `@handle text` messages one agent (an idle agent xmcp started
  wakes up); anything else goes to every agent in the selected agent's project.
- `n` starts an agent on a task in the selected agent's project (or `-p`), `x`
  stops one xmcp started, `/` filters by words, `s` opens the settings form for
  `~/.xmcp/config.toml` (saved as you change it; comments in the file aren't
  kept), `q` quits.
- `xmcp tui -p DIR` shows one project only.

`xmcp tui -H` prints the same activity as plain lines instead
(`10:42:07 @4f2b9c - Edit src/auth.rs`, `10:42:09 @4f2b9c → all: …`,
`needs you: #3 …`) and reads commands on stdin: chat lines as above,
`/approve ID`, `/deny ID [reason]`, `/spawn TASK`, `/stop HANDLE`. It exits when
stdin ends.

The dashboard reads `~/.xmcp/global.db`, so install the hooks first
(`xmcp hooks install`).

## Hooks

`xmcp hooks install` merges one entry per event into `~/.claude/settings.json`
(or `$CLAUDE_SETTINGS`): `SessionStart`, `UserPromptSubmit`, `PreToolUse`,
`Notification`, `Stop` and `SessionEnd`. Each entry runs
`'<path>/xmcp' hook || true`. Your other hooks are kept, the previous file is
saved as `settings.json.bak`, and re-running it updates the path if the binary
moved. Run it again after moving or reinstalling `xmcp` somewhere else.

- Sessions appear when they start (or on their next prompt/tool call if they
  started before the hooks were installed). Ended sessions drop out of the
  dashboard after a few minutes.
- When you submit a prompt, `xmcp hook` adds the session's unread agent
  messages to Claude's context (at most `messages.inject_max_chars`, default
  4000, from `~/.xmcp/config.toml`; the rest wait for `msg_inbox`).
- Each `Edit`, `MultiEdit`, `Write` or `NotebookEdit` locks its file for that
  agent (per project). An edit to a file another running agent holds is blocked
  with `src/a.rs locked by @abc123; message them or work elsewhere`, and that
  agent shows as `blocked`. Locks go when the holder finishes, ends, or has been
  idle for `locks.stale_secs` (default 900). Edits made through Bash (`sed`,
  formatters) are not locked; agents call `lock_acquire` first.
- Agents started by xmcp can't `git push`; sessions you start can.
- The hook prints only to deliver messages or to block an edit or push, and it
  never fails a session. Prompts and Claude's final reply each turn (first line,
  truncated) are stored in plain text in `~/.xmcp/global.db`; set
  `XMCP_HOOK_PROMPTS=0` to store `(prompt hidden)` / `(reply hidden)` instead.
- `xmcp hooks uninstall` removes only xmcp's entries.
- `XMCP_GLOBAL_DB=/path/global.db` uses a different file (hooks, daemon, dashboard).
- `XMCP_GLOBAL=0` turns hook recording off, and with it agents and the dashboard.

### `xmcp agents`

```sh
xmcp agents            # agents running in this project (same as -l/--list)
xmcp agents -p ~/code/app
xmcp agents -a         # every project, ended agents included
```

```
@4f2b9c   working        xmcp             fix auth
@a71e03   blocked        xmcp             add locks — lock on src/mcp.rs
```

### `xmcp say`

Message agents from your shell. The sender shows as `user`, and agents see it on
their next prompt.

```sh
xmcp say @4f2b9c please rebase onto master   # one agent
xmcp say standup in 5                        # every agent in this project
xmcp say -p ~/code/app freeze deploys        # every agent in another project
```

## Agents xmcp starts

`agent_spawn` (from an agent) and `xmcp agents -s` (from you) start a Claude Code
agent owned by the xmcp daemon (`xmcp -d`, started on demand). Each runs as

```
claude -p --input-format stream-json --output-format stream-json --verbose \
  --mcp-config <xmcp serve -p PROJECT> --permission-prompt-tool mcp__xmcp__approve \
  --append-system-prompt <task, parent, ticket, rules>
```

in the project directory, in your default permission mode, with a short preamble:
its task, who started it, to lock files, never push, and to finish with
`agent_finish`. Its conversation is recorded in `~/.xmcp/global.db`
(`agent_events`); its stderr goes to `~/.xmcp/agents/<pid>.log`.

- At most `agents.max_running` (8) run at once, and agents can start agents
  only `agents.max_depth` (2) levels deep. Agents you start are depth 1.
- Between turns an agent stays alive (`idle`). A direct message to it
  (`msg_send`, `xmcp say @handle …`) starts its next turn. Idle for
  `agents.idle_close_secs` (30 min), or `done` after `agent_finish`, it is closed.
- The daemon exits after `daemon.idle_exit_secs` with no agents and no requests.
  Stopping it stops its agents, including whatever they started (each agent
  runs in its own process group). If the daemon dies without stopping them, the
  next one ends them when it starts.
- The daemon reads `~/.xmcp/config.toml` when it starts; restart it (it exits
  when idle) for changes to caps, `claude_bin` or timeouts to apply.

```sh
xmcp agents -s "add a /health endpoint" -t PREF-322   # start one (in this project)
xmcp agents -l                                         # see it
xmcp say @4f2b9c also log the uptime                   # talk to it
xmcp agents -k @4f2b9c                                 # stop it
```

### Approvals

When an agent xmcp started needs permission (whatever your default permission
mode would ask you), the prompt waits in xmcp instead of a terminal, and the
agent shows as `needs_approval`:

```sh
xmcp approvals                 # pending prompts: #id @handle tool input
xmcp approvals -a 3            # allow #3
xmcp approvals -d 3 -m "use the staging DB"   # deny #3, telling the agent why
```

A prompt nobody answers within `approval.timeout_secs` (10 min) is denied.

## Skills

Skills are shared across projects: one directory each under `~/.xmcp/skills`
(`skills.dir` in `~/.xmcp/config.toml`), with a `SKILL.md` and an optional
script:

```
---
name: code-review
description: Code review specialist: review a change for bugs, security, tests and simplicity
run: bash run.sh
args: [base]
---
<instructions for the agent>
```

xmcp never runs a script: `skill_get` returns the command (for example
`bash '/Users/you/.xmcp/skills/code-review/run.sh'`) and Claude runs it with
Bash, under your normal permissions. Interpreters are limited to
`skills.interpreters` (default `bash` and `python3`).

When no skill fits, an agent can draft one with `skill_write`. Drafts sit in
`~/.xmcp/skills/.drafts/` and can't be used until you approve them (see
`xmcp skills` below). The first skill tool call installs the starter skills
once: `code-review`, `java-lts`, `postgresql`, `shell-scripting` and
`write-a-skill`. Edit or delete them freely; they are never reinstalled.
`skill_export` copies a skill into a project's `.claude/skills`, so Claude Code
loads it natively.

### `xmcp skills`

```sh
xmcp skills                 # skills, drafts waiting for approval, broken skills (same as -l)
xmcp skills -s greet        # review a draft (SKILL.md and its script)
xmcp skills -a greet        # approve it: it replaces any skill of that name
xmcp skills -r greet        # reject (delete) the draft
xmcp skills -e greet        # copy it into this project's .claude/skills (-p for another project)
```

## Project root resolution

`serve` picks the project root as follows. The first match wins:

1. `-p/--project DIR`
2. the `XMCP_PROJECT` env var
3. the nearest ancestor of the cwd containing `.xmcp/` or `.git`
4. the cwd

## Tools

| Tool | Args | Returns |
|---|---|---|
| `memory_write` | `kind` (`decision`\|`spec`\|`note`\|`handoff`), `title`, `body`, `tags?`, `id?`, `scope?` (`project` default\|`private`), `to?` (handoff recipient handle) | `{"id": n}`; creates the entry, or updates it if `id` is given; a handoff with `to` also messages that agent |
| `memory_get` | `id` | the full entry |
| `memory_list` | `kind?`, `tag?`, `limit?` (default 20, max 200) | entries without bodies, newest first |
| `memory_search` | `query`, `limit?` (default 10, max 50) | hits with a snippet, best first; every word must match |
| `agent_list` | `project?` (default this project, `all` for every project), `status?` | `{"you": handle, "agents": [...]}`; running agents unless `status` is given |
| `agent_status` | `status` (`blocked`\|`waiting`\|`working`), `reason?` | your updated agent |
| `msg_send` | `body`, `to?` (handle) | the message; without `to` it goes to every agent in the project |
| `msg_inbox` | `unread_only?` (default true), `limit?` (default 20, max 100) | your messages oldest first, marked read |
| `lock_acquire` | `paths` (relative to the project, or absolute) | your locks; all or nothing, error names the holder (edits through Edit/Write lock automatically) |
| `lock_release` | `paths?` (default all of yours) | `{"released": n}` |
| `lock_list` | — | the project's locks and their holders |
| `agent_finish` | `summary`, `commit_title`, `commit_body?`, `handoff_to?` | commits your locked files, releases your locks, reports to the agent that started you, marks you `done` |
| `skill_list` | `query?` | approved skills: name and description |
| `skill_get` | `name` | instructions and the command that runs its script (Claude runs it with Bash) |
| `skill_write` | `name`, `description`, `instructions`, `script?`, `interpreter?`, `args?` | a draft that waits for your approval, and the command to approve it |
| `skill_export` | `name` | copies a skill into the project's `.claude/skills` (only when you ask); never overwrites a skill xmcp didn't export |
| `agent_spawn` | `task`, `ticket?` | `{"handle"}` of a new agent xmcp starts in this project; it reports back to you when it finishes |
| `approve` | (internal) | the `--permission-prompt-tool` of agents xmcp starts; waits for `xmcp approvals` |

### Agents

Every Claude Code session is an agent, addressed as `@<handle>`: the first six
letters and digits of its session id (longer if two would collide). Its status
is one of `starting`, `working`, `waiting` (on you), `needs_approval`,
`blocked` (with a reason), `idle`, `done`, `failed` or `ended`; hooks keep it
current and `agent_status` lets an agent mark itself blocked. Agents live in
`~/.xmcp/global.db`, so the agent tools need Claude Code (`xmcp serve` reads
`CLAUDE_CODE_SESSION_ID`), and the global DB on (not `XMCP_GLOBAL=0`). Install
the hooks (`xmcp hooks install`) for live statuses.

Private memories (`scope: private`) are visible only to their author while its
session runs; after it ends, any agent in the project can read them.

`agent_finish` commits only the files the agent locked, locally (never
pushed), as `<TICKET> <title>`: subject at most 72 characters, up to three body
lines, no `Co-Authored-By` or other trailers. The ticket is the agent's own,
else its parent's, else the first `[A-Z]+-\d+` in the branch name
(`commits.ticket_pattern`), else none. Other changes in the tree, staged or not,
are left alone. If the commit fails, nothing is released and the agent can fix
it and call `agent_finish` again.

Bad input (unknown kind, unknown id, blank query) returns a tool error with a
message. It does not break the session.

## Benchmarks

[criterion](https://docs.rs/criterion) benchmarks for the hot paths:

```bash
cargo bench -p xmcp --bench store   # SQLite store
```

Results (Apple M5 Pro, 2026-10-15).
Compare a change with `-- --save-baseline before`, then `-- --baseline before`;
numbers vary by ±10-50% when the machine is busy, so repeat surprising ones.

| Benchmark | Time |
|---|---|
| `memory_write` | 76 µs |
| `memory_search/1k_memories` | 291 µs |
| `record_session_event` | 38 µs |
| `session_history/10k` | 3.36 ms |

## Tips

- Add `.xmcp/` to `.gitignore`. The DB is local state.
- Logs go to stderr. Set `RUST_LOG=xmcp=debug` for more.
