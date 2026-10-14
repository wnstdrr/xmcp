# xmcp

Shared project memory for coding agents, served over MCP, plus a terminal view
that shows agents working as a Conway's Game of Life.

Every agent session launches its own `xmcp serve` over stdio. All sessions in the
same project share one SQLite file (`<project>/.xmcp/xmcp.db`), so a decision
one agent records is searchable by the others. `xmcp tui` watches that file and
animates the activity.

## Install

```sh
cargo install --path .
```

This installs `xmcp` to `~/.cargo/bin`. Make sure that directory is on your `PATH`;
Homebrew's Rust doesn't add it. If you can't, use the absolute path
(`~/.cargo/bin/xmcp`, expanded) as the MCP `command`.

## Configure your agents

### Claude Code (project scope, recommended)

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

```sh
claude mcp add xmcp -- xmcp serve --project /abs/path/to/repo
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
