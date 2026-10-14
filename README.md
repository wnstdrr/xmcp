# xmcp

Shared project memory for coding agents, served over MCP, plus a terminal view
that shows agents working as a Conway's Game of Life.

Every agent session launches its own `xmcp serve` over stdio. All sessions in the
same project share one SQLite file (`<project>/.xmcp/xmcp.db`), so a decision
one agent records is searchable by the others. `xmcp tui` watches that file and
animates the activity.

## Quick start: watch every Claude session

```sh
# 1. Install both binaries (once). The viewer's first build takes a few minutes.
cd /path/to/xmcp
cargo install --path .        # xmcp: MCP server, hooks, TUI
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
the session's own project (see root resolution below), and activity is also
mirrored to the global view.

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
would start two servers and show up as two agents.

```sh
claude mcp add xmcp -- xmcp serve --project /abs/path/to/repo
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

## Run

```sh
# panes 1..n: agents
cd ~/code/myapp && claude

# another pane: watch
cd ~/code/myapp && xmcp tui
```

The TUI shows "waiting for agents…" until the first agent creates the DB. It is
live-only: it animates what happens after it starts.

### Global view: every project at once

```sh
xmcp tui --global
```

Every `xmcp serve` also copies its agents and events (not memory contents) into
`~/.xmcp/global.db`. The global view shows every active agent from every project
around one shared nucleus, labelled `<project-dir>/<client>`, e.g.
`xmcp/claude-code`. The nucleus counts memories created anywhere.

- `XMCP_GLOBAL_DB=/path/global.db` uses a different global file.
- `XMCP_GLOBAL=0` turns the mirror off for that server.
- Mirroring is best-effort: if the global DB can't be written, tools keep
  working and a warning goes to stderr.
- Clients on the 2026-07-28 protocol (Claude Code) skip the MCP handshake, so an
  agent appears on its first tool call, not when the session starts.

### Graphical view: `xmcp-view`

A Bevy window showing every Claude Code session on this machine as a colored
ring node on the Game-of-Life field. Each node is labelled `<project>/claude`
and has a thought card with the session's **task** (latest prompt) and its
**current action** (latest tool call, e.g. `Edit src/mcp.rs`, `Bash cargo test`),
or `waiting for you` when Claude has finished its turn.

```sh
cargo install --path view   # once: builds the viewer (Bevy; takes a few minutes)
xmcp hooks install          # once: registers the hooks (see below)
xmcp-view                   # every session, every project
xmcp-view --project ~/code/myapp   # only sessions working under that directory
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
- `xmcp hook` prints nothing and never fails a session. Prompts are stored in
  plain text in `~/.xmcp/global.db`; set `XMCP_HOOK_PROMPTS=0` to store
  `(prompt hidden)` instead.
- `xmcp hooks uninstall` removes only xmcp's entries.
- Keys: `space` pause, `+`/`-` speed, `q`/`Esc` quit.

### Keys

| Key | Action |
|---|---|
| `space` | pause / resume |
| `+` / `-` | double / halve speed (1–60 Hz, default 10) |
| `q` / `Esc` | quit |

### Legend

- **Colony**: each agent's colored cells, on a diagonal around the center. Every action adds a puff of new cells.
- **Nucleus**: the white square in the center. It holds one 2×2 block per memory entry.
- **Glider (agent color)**: a `memory_write` travelling to the nucleus.
- **Glider (white)**: a read (`memory_get`, `memory_list`, `memory_search`) travelling back to the agent.
- **Decay**: an idle agent's colony is never reseeded, so it dies out. Dimmed names have disconnected or exited.

## Project root resolution

`serve` and `tui` pick the project root the same way. The first match wins:

1. `--project DIR`
2. the `XMCP_PROJECT` env var
3. the nearest ancestor of the cwd containing `.xmcp/` or `.git`
4. the cwd

## Tools

| Tool | Args | Returns |
|---|---|---|
| `memory_write` | `kind` (`decision`\|`spec`\|`note`), `title`, `body`, `tags?`, `id?` | `{"id": n}`; creates the entry, or updates it if `id` is given |
| `memory_get` | `id` | the full entry |
| `memory_list` | `kind?`, `tag?`, `limit?` (default 20, max 200) | entries without bodies, newest first |
| `memory_search` | `query`, `limit?` (default 10, max 50) | hits with a snippet, best first; every word must match |

Bad input (unknown kind, unknown id, blank query) returns a tool error with a
message. It does not break the session.

## Tips

- Add `.xmcp/` to `.gitignore`. The DB is local state.
- Logs go to stderr. Set `RUST_LOG=xmcp=debug` for more.
