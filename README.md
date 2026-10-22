# xmcp

Shared project memory for coding agents, served over MCP, plus a graphical view
(`xmcp-view`) that shows Claude Code sessions working as a Conway's Game of Life.

Every agent session launches its own `xmcp serve` over stdio. All sessions in the
same project share one SQLite file (`<project>/.xmcp/xmcp.db`), so a decision
one agent records is searchable by the others. Claude Code hooks (`xmcp hook`)
report what each session is doing to `~/.xmcp/global.db`, which `xmcp-view`
animates.

## Quick start: watch every Claude session

```sh
# 1. Install both binaries (once). The viewer's first build takes a few minutes.
cd /path/to/xmcp
cargo install --path .        # xmcp: MCP server, hooks
cargo install --path view     # xmcp-view: graphical (Bevy) viewer

# 2. Put ~/.cargo/bin on your PATH (Homebrew's Rust doesn't).
echo 'export PATH="$HOME/.cargo/bin:$PATH"' >> ~/.bashrc && source ~/.bashrc

# 3. Register the hooks so every Claude Code session reports what it's doing (once).
xmcp hooks install

# 4. Optional: give every session the shared-memory MCP tools (needed for memory gliders).
claude mcp add --scope user xmcp -- ~/.cargo/bin/xmcp serve

# 5. Open the viewer, then use Claude in any repo.
xmcp-view
```

Sessions that are already running show up on their next prompt; new sessions
show up when they start. To check that the hooks are firing:

```sh
sqlite3 -column ~/.xmcp/global.db \
  "select substr(id,1,8) id, project, state, task, action from sessions order by last_seen desc limit 10"
```

If no rows appear, check that `~/.claude/settings.json` has `xmcp' hook || true`
entries and start a new Claude session. `xmcp hooks uninstall` removes only
xmcp's entries. See [Graphical view](#graphical-view-xmcp-view) for details.

## Install

```sh
cargo install --path .
```

This installs `xmcp` to `~/.cargo/bin`. For the graphical viewer, also run
`cargo install --path view`, which installs `xmcp-view`. Make sure that directory is on your `PATH`;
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

## Graphical view: `xmcp-view`

A Bevy window showing every Claude Code session on this machine as a colored
ring node on the Game-of-Life field. Each node is labelled `<project>/claude`
and has a thought card with the session's **task** (latest prompt) and its
**current action** (latest tool call, e.g. `Edit src/mcp.rs`, `Bash cargo test`),
or `waiting for you` when Claude has finished its turn.

```sh
cargo install --path view   # once: builds the viewer (Bevy; takes a few minutes)
xmcp hooks install          # once: registers the hooks (see below)
xmcp-view                   # every session, every project
xmcp-view -p ~/code/myapp         # only sessions working under that directory
```

`xmcp hooks install` merges one entry per event into `~/.claude/settings.json`
(or `$CLAUDE_SETTINGS`): `SessionStart`, `UserPromptSubmit`, `PreToolUse`,
`Notification`, `Stop` and `SessionEnd`. Each entry runs
`'<path>/xmcp' hook || true`. Your other hooks are kept, the previous file is
saved as `settings.json.bak`, and re-running it updates the path if the binary
moved. Run it again after moving or reinstalling `xmcp` somewhere else.

- Sessions appear when they start (or on their next prompt/tool call if they
  started before the hooks were installed). Activity reseeds a session's
  colony; idle colonies decay. Ended sessions dim, then disappear after a minute.
- xmcp memory writes/reads still fly as gliders to and from the center.
- When you submit a prompt, `xmcp hook` adds the session's unread agent
  messages to Claude's context (at most `messages.inject_max_chars`, default
  4000, from `~/.xmcp/config.toml`; the rest wait for `msg_inbox`). That is the
  only time it prints anything.
- Each `Edit`, `MultiEdit`, `Write` or `NotebookEdit` locks its file for that
  agent (per project). An edit to a file another running agent holds is blocked
  with `src/a.rs locked by @abc123; message them or work elsewhere`, and that
  agent shows as `blocked`. Locks go when the holder finishes, ends, or has been
  idle for `locks.stale_secs` (default 900). Edits made through Bash (`sed`,
  formatters) are not locked; agents call `lock_acquire` first.
- Agents started by xmcp can't `git push`; sessions you start can.
- `xmcp hook` never fails a session. Prompts and Claude's
  final reply each turn (first line, truncated) are stored in plain text in
  `~/.xmcp/global.db`; set `XMCP_HOOK_PROMPTS=0` to store `(prompt hidden)` /
  `(reply hidden)` instead.
- `xmcp hooks uninstall` removes only xmcp's entries.
- `XMCP_GLOBAL_DB=/path/global.db` uses a different file (hooks and viewer).
- `XMCP_GLOBAL=0` turns hook recording off and stops the viewer.

### Keys

| Key | Action |
|---|---|
| `space` | pause / resume |
| `+` / `-` | double / halve speed (1–1024 Hz, default 10; above the frame rate several generations run per frame, at most 64) |
| `n` | step one generation while paused (hold to keep stepping) |
| `a` | colour cells by age (newborn lighter, long-lived darker) |
| `g` | show / hide the population graph |
| `,` | open / close the settings window |
| `#` | show / hide cell grid lines (when zoomed in) |
| `q` / `Esc` | quit |
| `l` | show / hide the conversation log |
| `PgUp` / `PgDn` / `End` | scroll the log back / forward / to live |
| `/` or `ctrl-r` | search the log history |
| drag (left mouse) | pan |
| scroll | zoom toward the cursor |

The world is fixed at twice the startup window and starts zoomed to fit;
resizing the window only changes how much you see.

The bottom-left log shows each session's conversation as it happens, colored
like its colony: `>` your prompt, `-` a tool call, `<` Claude's reply. It starts
empty and fills with new activity. Over the log, the wheel scrolls it instead of
zooming; while scrolled back, new lines don't move the view.

Search (`/` or `ctrl-r`) covers the last 10,000 recorded events, not just this
window's log. Type to filter, dmenu-style: every space-separated word must
appear, any order, ignoring case. The newest match is selected; `ctrl-r` / `↑`
/ wheel up go older, `↓` / wheel down newer. `Enter` closes and centers on that
session if it's still live; `Esc` returns to the live log. While searching,
keys type into the query rather than acting as shortcuts.

### Settings

`,` opens the settings window. Its tabs cover the Life rule (`B3/S23` notation,
with presets such as HighLife and Day & Night), edges (absorbing, wrap-around or
hard), the tie rule, seeding and growth, zoom, speed, polling, log, graph and
card sizes, age shading, grid lines and every colour. Changes apply live and are
saved to `~/.xmcp/view.toml` (`$XMCP_VIEW_CONFIG` overrides) half a second after
the last edit; **Reset to defaults** restores the original behaviour. World
scale and cell size resize the board, so they take effect with **Rebuild
world**. While the window has focus, the viewer's keys and pan/zoom are off.

### Legend

- **Colony**: each session's colored cells, on a diagonal around the center. Activity reseeds it.
- **Context**: `ctx 471k` on a card is the context-window tokens of the session's latest request, read from its Claude Code transcript (`$CLAUDE_CONFIG_DIR/projects`, default `~/.claude/projects`); only the usage numbers are read. Refreshed every 2 s; absent if no transcript is found.
- **Growth**: while a session works on a prompt (until Claude stops), its colony is topped up toward a target that rises 4 cells per second plus 12 per tool call (capped at 800), so busy sessions grow and idle ones settle or shrink.
- **Card stats**: `gen` is generations since the session's colony appeared (frozen when it ends); `pop` is its live cells. A suffix appears once the colony settles: `still` (unchanging), `pN` (oscillates with period N in place), `ship pN` (repeats every N generations while moving). A colony's in-flight gliders count as part of it, so it reads as settled only once they land.
- **Ties**: a newborn whose three parents are all different colours takes the colour with the fewest live cells (the underdog).
- **Nucleus**: the white square in the center. It holds one 2×2 block per memory created while hooks were recording.
- **Glider (agent color)**: a `memory_write` travelling to the nucleus.
- **Glider (white)**: a read (`memory_get`, `memory_list`, `memory_search`) travelling back to the session.
- **Decay**: an idle session's colony is never reseeded, so it dies out. Ended sessions dim, then disappear.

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
cargo bench -p xmcp --bench life --bench store   # Life + SQLite store
cargo bench -p xmcp-view --bench view            # viewer (builds Bevy in release once)
```

Results (Apple M5 Pro, 2026-10-15; default 1280x800 world = 426x266 cells).
Compare a change with `-- --save-baseline before`, then `-- --baseline before`;
numbers vary by ±10-50% when the machine is busy, so repeat surprising ones.

| Benchmark | Time |
|---|---|
| `grid_step/426x266` (35% random soup) | 1.51 ms |
| `grid_step/sim_board` (the viewer's real, mostly empty board) | 106 µs |
| `grid_step/1024x1024` | 16.1 ms |
| `sim_step/4_colonies` (incl. population, stability, history) | 132 µs |
| `sim_top_up` | 39 µs |
| `memory_write` | 76 µs |
| `memory_search/1k_memories` | 291 µs |
| `record_session_event` | 38 µs |
| `session_history/10k` | 3.36 ms |
| `paint/plain`, `paint/age_colors` | 35-41 µs |
| `paint_graph/8x500` | 15 µs |
| `search/type_query_10k` (7 keystrokes) | 0.70 ms |
| `context/first_read_4mb` | 2.84 ms |
| `context/follow_one_line` | 12 µs |

## Tips

- Add `.xmcp/` to `.gitignore`. The DB is local state.
- Logs go to stderr. Set `RUST_LOG=xmcp=debug` for more.
