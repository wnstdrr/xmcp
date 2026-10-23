# xmcp agents: spawning, skills, messaging, locks, private memory, dashboard

Date: 2026-10-22
Status: draft design, pre-plan

## Intent

**Goal.** Make xmcp the hub where Claude Code agents are started, find and write skills, talk to each other, coordinate edits, and keep private memory and handoff notes. A terminal dashboard (`xmcp tui`, Ratatui) is where you watch and drive the agents. The Bevy Game-of-Life viewer is removed (and erased from history).

**Why.** Today xmcp shares memory across sessions you start by hand, and it shows what they are doing. It can't start agents. Agents can't talk to each other, and they can't share reusable procedures. They also step on each other's edits.

**What the user decided:**
- xmcp can start agents. You can start them, and agents can start other agents.
- Each Claude Code session is its own agent, with a short unique id (`@452hj3`).
- Skills hold instructions and can run scripts. They are global and reach Claude as tools.
  - An agent that finds no fitting skill writes one, which waits for approval.
  - Approval happens in the CLI or the viewer.
  - Export to `.claude/skills/` happens only when explicitly asked.
- xmcp returns a skill's run command, and Claude runs it with Bash, so normal permissions apply.
- Messages:
  - broadcast to every agent in the same project
  - direct messages to one agent
  - an idle agent sees its messages on its next turn
  - push delivery through Claude Code hooks is fine
- Handoff notes go to a specific agent and stay for future agents.
- Agent memory is private. Another agent has to ask the owner for it.
  - Once a session ends, any agent in the project can read its memory.
- The existing shared project memory stays.
- Search stays keyword-based (FTS5).
- Agents and skills live in `~/.xmcp/global.db`.
- Clients: Claude Code only.
- The dashboard is a terminal UI (`xmcp tui`, Ratatui): agents as a stack of cards, the selected one expanded into a live preview.
  - It also has a headless mode (`xmcp tui -H`) that prints all communication and details.
- Agents run inside the dashboard through Claude Code's stream-json mode, with no terminal emulator.
  - xmcp has its own Rust library for that stream.
- From the dashboard you can chat, and `@<id> …` sends a direct message.
- A background process (`xmcp -d` / `xmcp --daemon`) owns the agents xmcp starts.
- Every CLI option has a short and a long form.
- Caps: 8 agents at once and a spawn depth of 2.
  - These and every other setting can be changed in a config file and in the settings window.
- Agents work directly on the checked-out development branch, with no worktrees.
  - Agents take whole-file locks.
  - An agent commits its own work locally when it finishes, and never pushes.
  - Commits are short `PREF-322 My Title`-style messages, with no `Co-Authored-By`.
  - No line-range locks.
- `skill_list`/`skill_get` are the only skill tools; skills aren't one tool each.
- `memory_write` defaults to `project` scope; `private` is opt-in.
- Agents have a fixed set of statuses, including `blocked`.

**Success criteria:**
- From the dashboard, you can start an agent with a task, watch its conversation live, chat with it, and approve its permission prompts.
- An agent can start a child agent with `agent_spawn`, up to the caps.
- `@452hj3 do x` typed in the dashboard reaches that agent.
  - It reaches the agent on its next turn, or immediately if xmcp started it and it is idle.
- A broadcast from one agent shows up in the context of every other agent in the same project by its next turn.
- Two agents in a project can't edit the same file at once. The second one is denied, with the holder's id, and shows as `blocked`.
- `skill_list` / `skill_get` find approved skills from any project.
  - A drafted skill appears in `xmcp skills -l` and in the dashboard, and becomes usable after approval.
- Private memory is hidden from other agents while its owner runs, and readable after the owner ends.
- `xmcp tui -H` prints the same feed to a terminal.

## Architecture

```
            ┌──────────── xmcp tui (Ratatui: agent card stack) ───────┐
            │            xmcp tui -H (terminal feed)                  │
            └───────────────┬─────────────────────────────────────────┘
                            │ unix socket (JSON lines)        reads global.db
                            ▼
 xmcp -d (daemon) ── owns ──► claude -p --input/output-format stream-json …
   │  spawn caps, local git commits, routes chat & approvals            │
   │                                                                    │ stdio
   ▼                                                                    ▼
 ~/.xmcp/global.db ◄──────────── xmcp serve (one per session) ──► <root>/.xmcp/xmcp.db
   ▲                                                                    ▲
   └──────────── xmcp hook (status, message injection, file locks) ─────┘
```

- **`xmcp serve`** (exists). Tools grow (see below). It opens the global DB as well as the project DB. If the daemon is running, it connects to it for `agent_spawn`, `agent_finish` and `approve`. If the daemon isn't running, it starts it detached.
- **`xmcp -d` / `--daemon`** (new). A single instance per user, which a pidfile and the socket enforce. It:
  - spawns and owns the agents xmcp starts (in their own process group)
  - parses their stream-json output
  - writes their conversations to the global DB
  - starts and stops agents for the dashboard
  - serializes agents' git commits in each project
  - exits when no agents are running and no request has come in for `daemon.idle_exit_secs`
  - Socket: `~/.xmcp/daemon.sock`.
- **`xmcp hook`** (exists). Its job grows:
  - status updates
  - delivering unread messages into context
  - auto-acquiring and checking file locks
- **`xmcp tui`** (new, replaces the Bevy viewer):
  - It reads the global DB every 500 ms and talks to the daemon to start and stop agents.
  - `-H/--headless` prints the feed to stdout instead of drawing.

### Stream library: `xmcp::claude`

A module behind the `mcp` feature.

- `Agent::spawn(opts) -> (AgentHandle, impl Stream<Item = StreamEvent>)` runs `claude -p --input-format stream-json --output-format stream-json --verbose` (plus `--include-partial-messages` if `stream.partial`).
- `StreamEvent` is a serde enum over the output lines: `system/init` (gives `session_id`, tools, model), `assistant`, `user` (tool results), `stream_event` (partial tokens), `result` (cost, turns, is_error), and `Unknown(Value)` for anything else.
- `AgentHandle::send(text)` writes a user message line. `interrupt()` and `kill()` are also on the handle.
- At startup it checks `claude --version` against a supported range. An unknown version logs a warning and still runs.
- Reference for the protocol: Anthropic's TypeScript and Python Agent SDKs, which wrap the same CLI protocol.
- Tests: recorded sample output, plus a fake `claude` script.

### Spawned agent command line

```
claude -p --input-format stream-json --output-format stream-json --verbose
       --mcp-config <generated: xmcp serve -p <main root>>
       --permission-prompt-tool mcp__xmcp__approve
       --append-system-prompt <xmcp agent preamble: id, parent, task, ticket, tools, lock/commit/no-push rules>
```

- cwd is the project root.
- The env carries `XMCP_AGENT_PARENT=<parent id>` and `XMCP_AGENT_DEPTH=<n>`.
- The initial task is sent as the first stream message.

## Identity

- An agent is one Claude Code session.
  - Its key is the Claude session id (a UUID).
  - Its handle is the first 6 hex characters (`452hj3` style), lengthened by one character at a time on a collision among live agents.
  - The handle is stored in the table, so it never changes.
- **Spawned agents:** the daemon learns the session id from `system/init`.
- **Sessions you start by hand:** hooks report the session id, as they do today.
- **Mapping `xmcp serve` to its session.** The MCP server isn't told its session id, so it records its parent pid (the `claude` process). The hook records the same `claude` pid (found by walking up from the hook's parent process) together with the session id. Rows are matched on that pid.
  - For spawned agents, the daemon passes `XMCP_SESSION` in the MCP config env, so no matching is needed.
  - *Builder: check whether Claude Code exposes the session id to MCP servers directly (env or request `_meta`) and prefer that.*
- Depth: sessions you start are depth 0, and a spawned agent is its parent's depth + 1.
- `agent_spawn` is refused when `depth + 1 > agents.max_depth` or when live spawned agents ≥ `agents.max_running`.

## Spawned agent lifecycle *(designer's calls)*

- **After a turn (`idle`):** the `claude -p` process stays alive, waiting for stream input, so you or other agents can keep chatting with it.
  - It is closed after `agents.idle_close_secs` (default 1800) with no input; its status becomes `ended` and its locks are released.
- **After `agent_finish` (`done`):** the daemon closes stdin and reaps the process.
- **Cap:** `max_running` counts live spawned processes (`starting`/`working`/`waiting`/`needs_approval`/`blocked`/`idle`), per user, across all projects (the daemon is per user).
- **The parent gets the child's result:** `agent_finish`'s `summary` is sent to the parent automatically as a direct message from the child. If the parent is spawned and idle, the message wakes it. A hand-started parent sees it on its next turn.
  - The preamble tells parents not to poll.

## Statuses

`starting`, `working`, `waiting` (on you), `needs_approval`, `blocked`, `idle`, `done`, `failed`, `ended`.

| Status | Set by |
|---|---|
| `starting` | daemon at spawn, until `system/init` |
| `working` | prompt/tool hooks, or a stream turn starts |
| `waiting` | `Stop`/`Notification` hook on a session you started; or a spawned agent's turn ended with a question to you (`agent_status`) |
| `needs_approval` | `approve` tool called and not yet answered |
| `blocked` | a lock is denied, or the agent calls `agent_status(blocked, reason)`; `reason` is stored and shown |
| `idle` | a spawned agent's turn ended (`result`) and it hasn't asked for anything |
| `done` | `agent_finish` |
| `failed` | `result.is_error`, a crash, or a nonzero exit |
| `ended` | `SessionEnd` hook, process gone, or killed |

`blocked` clears on the agent's next tool call.

The existing `sessions.state` (`working`/`idle`/`ended`) is migrated to this set.

## Data model

### Global DB (`~/.xmcp/global.db`), migration v4+

The v1 table `agents` (integer id, per process) already exists in both DBs, and `memories.agent_id` and `events` reference it. So the new table is named `crew` *(builder's call)*.

```sql
crew (                        -- one per Claude session; links to sessions(id)
  session_id TEXT PRIMARY KEY REFERENCES sessions(id),
  handle TEXT NOT NULL UNIQUE,
  project TEXT NOT NULL,      -- project root
  ticket TEXT NULL,           -- e.g. PREF-322
  spawned INTEGER NOT NULL,   -- 1 if xmcp started it
  parent TEXT NULL,           -- parent session_id
  depth INTEGER NOT NULL,
  claude_pid INTEGER NULL,
  status TEXT NOT NULL,
  status_reason TEXT NULL,
  task TEXT NULL,
  started_at TEXT NOT NULL, ended_at TEXT NULL
);

messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts TEXT NOT NULL,
  project TEXT NOT NULL,
  sender TEXT NULL,           -- session_id; NULL = you (dashboard/CLI)
  recipient TEXT NULL,        -- session_id; NULL = broadcast to project
  body TEXT NOT NULL
);
message_reads (message_id, session_id, read_at, PRIMARY KEY (message_id, session_id));

skills (
  name TEXT PRIMARY KEY,      -- kebab-case
  description TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('draft','approved','rejected')),
  author TEXT NULL,           -- session_id; NULL = shipped or written by you
  dir TEXT NOT NULL,          -- ~/.xmcp/skills/<name> or ~/.xmcp/skills/.drafts/<name>
  created_at, updated_at, approved_at NULL
);
skills_fts                    -- FTS5(name, description, instructions)

locks (
  project TEXT NOT NULL,
  path TEXT NOT NULL,         -- relative to the project root
  holder TEXT NOT NULL,       -- session_id
  acquired_at TEXT NOT NULL,
  PRIMARY KEY (project, path)
);

agent_events                  -- conversation lines of spawned agents (from the stream),
                              -- same shape as session_events so the log/search reuse it
```

- Session conversations of agents you start yourself keep coming from hooks (`session_events`).

### Project DB (`<root>/.xmcp/xmcp.db`)

```sql
ALTER TABLE memories ADD COLUMN scope TEXT NOT NULL DEFAULT 'project'
  CHECK (scope IN ('project','private'));
ALTER TABLE memories ADD COLUMN owner TEXT NULL;   -- session_id for private
-- kind gains 'handoff'
handoffs (memory_id PRIMARY KEY REFERENCES memories(id), recipient TEXT NULL)
```

- **Private memory:** readable by its owner. Once the owner's agent is `done`, `failed` or `ended`, any agent in the project can read it. Other agents' list and search results leave out readable-later rows while the owner is live.
- **Handoff notes** are memories of kind `handoff`:
  - always `project` scope
  - with an optional `recipient`
  - the recipient gets them in its next message injection
  - they stay listable by future agents (`memory_list kind=handoff`)

## MCP tools (new)

| Tool | Args | Returns / effect |
|---|---|---|
| `agent_list` | `project?` (default: this one), `status?` | handles, status, reason, task, parent |
| `agent_spawn` | `task`, `ticket?`, `name?` | `{handle}`; refused past caps |
| `agent_status` | `status` (`blocked`\|`waiting`\|`working`), `reason?` | sets own status |
| `agent_finish` | `summary`, `commit_title`, `commit_body?`, `handoff_to?` | commits own locked files locally on the current branch (`<TICKET> <Title>`, no trailers, never pushes), releases locks, sends `summary` to the parent, optional handoff note, status `done` |
| `msg_send` | `body`, `to?` (handle) | broadcast to the project when `to` is omitted |
| `msg_inbox` | `unread_only?` (default true), `limit?` | messages, marked read |
| `lock_acquire` | `paths[]` | all or nothing; error names the holders |
| `lock_release` | `paths[]?` (default all own) | |
| `lock_list` | — | project locks |
| `skill_list` | `query?` | approved skills: name, description |
| `skill_get` | `name` | instructions + absolute run command (e.g. `bash /Users/…/.xmcp/skills/foo/run.sh`) and arg usage |
| `skill_write` | `name`, `description`, `instructions`, `script?`, `interpreter?` | creates/updates a **draft**; announces it to you |
| `skill_export` | `name`, `dest?` (default `<root>/.claude/skills/`) | writes `SKILL.md` + script; only when asked |
| `approve` | Claude Code permission-prompt-tool input | blocks until you allow or deny in the dashboard or CLI, or `approval.timeout_secs` passes → deny |

- `memory_write`, `memory_list` and `memory_search` gain `scope?`, and `memory_write` gains `kind=handoff` + `to?`.
- Every new tool records an event for the viewer.

## Skills

- **On disk:** `~/.xmcp/skills/<name>/SKILL.md` (frontmatter `name`, `description`, `run`, `args`; Markdown instructions) plus script files. Drafts live in `~/.xmcp/skills/.drafts/<name>/`. The DB indexes them.
  - `xmcp skills -s/--sync` re-indexes after you edit files by hand.
- **Interpreters:** `bash` and `python3` by default, and `skills.interpreters` in config extends the list.
- **Running:** xmcp never runs a script itself. `skill_get` returns the command, and Claude runs it with Bash under normal permissions.
  - A draft's author may run it to test it; it is just a file.
- **Approval:**
  - `xmcp skills -a/--approve <name>` and `-r/--reject <name>`
  - or approve/reject buttons in the dashboard's skills panel, which shows the instructions and the script
  - Approving moves the directory out of `.drafts/`.
- Shipped skills are installed into `~/.xmcp/skills/` on first daemon or serve start, and never overwrite your edits.

## Messaging delivery

- **Agents you start yourself:** the `UserPromptSubmit` hook prints unread messages (handoff notes arrive as direct messages) as `additionalContext`, capped at `messages.inject_max_chars`, then marks them read. This is the only hook path that writes stdout, and there is no `PostToolUse` delivery or `SessionStart` intro, to save tokens.
- **Spawned agents:**
  - Same hook on each prompt.
  - When idle, the daemon sends a direct message from you, or from another agent, as a new user message, which starts a turn.
  - Broadcasts don't wake idle agents unless `messages.broadcast_wakes = true`.
- **Dashboard chat:**
  - `@<handle> text` sends a direct message.
  - Plain text goes as a broadcast to the selected project.
  - Text typed in an agent's own pane is a prompt to that agent.

## Working tree, locks and commits

- **No worktrees.** Every agent works directly in the project checkout, on whatever development branch is checked out. xmcp never creates, switches or merges branches.
- **Locks are whole-file**, for every agent in the project (spawned or started by you):
  - `PreToolUse` on `Edit`, `MultiEdit`, `Write` and `NotebookEdit` auto-acquires the file. If another agent holds it, the hook denies the call with the reason `"<path> locked by @<handle>; message them or work elsewhere"` and sets `blocked`.
  - Locks are released by `agent_finish`, `lock_release`, the end of the session, or `locks.stale_secs` after the holder's last activity.
  - Edits made through Bash bypass locks. The agent preamble tells agents to `lock_acquire` before editing through Bash.
  - Your own edits outside Claude also bypass locks.
- **Commits:**
  - Local only.
  - The daemon serializes them, so two agents never touch the git index at once.
  - Only the agent's own locked paths are committed (`git commit -- <paths>`), so other uncommitted work in the tree (including yours) is never swept in.
  - **Message format:** `<TICKET> <Title>`, e.g. `PREF-322 Add lock table`.
    - The subject is short (≤ 72 characters), with an optional body of 1–3 short lines.
    - No `Co-Authored-By` or any other trailer.
    - xmcp builds the message from `agent_finish`'s `commit_title` and checks it.
  - **Where the ticket comes from** *(designer's call)*, in this order:
    1. `agent_spawn(ticket?)`
    2. the parent agent's ticket
    3. a `[A-Z]+-\d+` key in the branch name
    4. otherwise no prefix
- **Never push.** The preamble forbids it, and the `PreToolUse` hook denies any Bash command that runs `git push` from an agent session started by xmcp.

## Dashboard (`xmcp tui`)

- **Agents are a stack of cards.** The selected card is a box titled `@handle status task` with its last 8 conversation lines (`>` you, `-` tool, `<` the agent); the others are one line each (`▸ @handle status task — reason`, `ctx` tokens when known). Status colors: working green, idle/waiting blue, blocked/needs_approval yellow, failed red, done/ended dim. Agents ended more than 5 minutes ago drop out.
- **Right pane:** "needs you" (pending approvals and skill drafts), the project feed (broadcasts and direct messages), and the chat line.
- **Chat:** `@handle text` sends a direct message (it wakes an idle spawned agent); plain text broadcasts to the selected agent's project.
- **Keys:** `j`/`k` select, `Tab` switches to "needs you", `i` chat, `n` new agent, `x` stop an agent, `a`/`d` allow/deny an approval or approve/reject a draft, `s` settings, `/` filter, `q` quit.
- **Settings:** a full-screen form for every `~/.xmcp/config.toml` key, validated and saved on each change.
- **`-H/--headless`:** one line per new item to stdout. It reads stdin lines as chat (same `@` rules) and `/approve ID`, `/deny ID [reason]`, `/spawn TASK`, `/stop HANDLE`.
- **CLI flags:** all have short and long forms (`-p/--project`, `-H/--headless`, …).

## Config

`~/.xmcp/config.toml` (`$XMCP_CONFIG` overrides). The dashboard's settings form edits it.

```toml
[agents]
max_running = 8
max_depth = 2
claude_bin = "claude"
model = ""                 # empty = Claude Code default
[commits]
subject_max = 72
ticket_pattern = "[A-Z]+-\\d+"
idle_close_secs = 1800
[locks]
stale_secs = 900
[messages]
inject_max_chars = 4000
broadcast_wakes = false
[approval]
timeout_secs = 600
[skills]
dir = "~/.xmcp/skills"
interpreters = ["bash", "python3"]
[daemon]
idle_exit_secs = 300
[stream]
partial = true
```

## CLI

| Command | Effect |
|---|---|
| `xmcp -d`, `--daemon` | run the daemon in the foreground (normally auto-started) |
| `xmcp serve -p/--project DIR` | as today |
| `xmcp agents -l/--list`, `-s/--spawn "<task>" [-p DIR]`, `-k/--kill <handle>` | |
| `xmcp say "<@handle> text" [-p DIR]` | chat from the shell |
| `xmcp skills -l/--list`, `-a/--approve`, `-r/--reject`, `-e/--export <name> [-p DIR]`, `-s/--sync` | |
| `xmcp hooks install/uninstall` | as today |

## Errors & lifecycle

- **Daemon unreachable:** spawn, approve and chat calls return a tool error; memory, messages, skills and locks still work, since they are DB-only.
- **Daemon exits:** its process group (the spawned agents) is killed, and they become `ended` with a reason.
- **A spawned agent crashes:** status `failed`, and its locks are released.
- **Hook budget:** stays at 2 s. Lock checks and message injection must fit inside it. On timeout the hook allows the call and doesn't inject anything.
- **stream-json parse errors:** logged; the unknown line is kept as `Unknown`; the agent keeps running.

## Testing

- **store:** messages and read tracking, broadcast vs. direct, lock acquire/deny/release/stale, skill draft→approve, private-memory visibility before and after the owner ends, handle collisions, migrations on existing DBs.
- **commits:** message format and checks, ticket lookup order, only locked paths are staged, `git push` is denied by the hook.
- **claude stream:** recorded sample output for every event type; fake `claude` for spawn/send/interrupt/exit.
- **daemon:** caps and depth refusal, serialized commits only of locked paths, idle wake on direct message, approval round trip and timeout.
- **hook:** lock denial payload, `additionalContext` injection and mark-read, stays silent for other events.
- **mcp:** every new tool end to end over stdio, as today.
- **view:** dashboard state reducers (pure), and headless output formatting.

## Out of scope

- clients other than Claude Code
- line-range locks, git worktrees of any kind
- pushing, branch creation and merging
- embedding/semantic search
- xmcp running skill scripts itself
- remote or multi-machine agents
