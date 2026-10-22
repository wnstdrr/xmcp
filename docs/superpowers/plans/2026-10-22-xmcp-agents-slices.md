# xmcp agents: slice index

**Spec:** `docs/superpowers/specs/2026-10-22-xmcp-agents-design.md`
**Branch:** `feat/agents` (from `master` @ `307237c`)

Six slices, built in order. Each one ships working, tested software. Each slice gets its own detailed plan (`2026-10-22-xmcp-agents-s<N>-<name>.md`), written when the slice starts, so it can build on the real interfaces of the slices before it.

| # | Slice | Delivers | Depends on |
|---|---|---|---|
| 1 | **Identity** | `crew` table (one row per Claude session, handle `@452hj3`, statuses); hooks keep it current; `xmcp serve` knows its own session; `agent_list` / `agent_status` tools; short+long CLI flags; `xmcp agents -l` | — |
| 2 | **Messaging & memory scopes** | `~/.xmcp/config.toml` (`xmcp::config`); `messages` + reads; `msg_send` / `msg_inbox`; hook injection on `UserPromptSubmit` only, as `additionalContext`; private memory + `handoff` kind; `xmcp say` | 1 |
| 3 | **Locks & commits** | `locks` table + `lock_*` tools; `PreToolUse` auto-lock / deny → `blocked`; `git push` denial for spawned agents; `agent_finish` (commit only locked paths, `<TICKET> <Title>`, no trailers, summary DM to parent) | 1, 2 |
| 4 | **Skills** | `~/.xmcp/skills/` files + DB index + FTS; `skill_list` / `skill_get` / `skill_write` / `skill_export`; `xmcp skills -l/-a/-r/-e/-s`; shipped skills | 1, 2 (draft announcement) |
| 5 | **Stream lib + daemon** | `xmcp::claude` stream-json library; `xmcp -d/--daemon` (socket, pidfile, idle exit); `agent_spawn` with caps/depth; spawned agent lifecycle (idle stay-alive, idle close, done reap); `approve` permission-prompt tool; idle wake on DM; `xmcp agents -s/-k` | 1–4 |
| 6 | **Terminal dashboard (Ratatui)** | `xmcp tui`: agent card stack (selected expands into a live preview), project feed and chat with `@handle`, needs-you list (approvals, skill drafts), start/stop agents, settings form for `config.toml`; `xmcp tui -H` headless feed | 1–5 |

## Departures from the spec (decided while planning)

- **Session identity:** Claude Code sets `CLAUDE_CODE_SESSION_ID` in every MCP server's environment (checked on running `xmcp serve` processes, Claude Code 2.1.308). `xmcp serve` reads it. If a later hook reports a newer session for the same `claude` process (after `/clear`), serve follows that one. Pid matching is the fallback when the env var is missing. The spec's `XMCP_SESSION` env var for spawned agents is dropped.
- **`crew.session_id` has no foreign key to `sessions`.** In slice 5, spawned agents get a `crew` row before their first hook fires.
- **`crew.last_seen` added**, for `locks.stale_secs` (slice 3) and for ordering.
- **`sessions.state` stays `working`/`idle`/`ended`**; `crew.status` is the new, richer status, and new features read only it.
- **Config file moves to slice 2**, where it is first used (YAGNI).
- **Game of Life and Bevy removed (slice 6).** The dashboard is a Ratatui TUI in the `xmcp` binary. The Life simulation, the Bevy viewer, and their specs and plans (including the slice 1 memory TUI ones) were erased from the history of `master`, `feat/agents` and `feat/slice1-memory-tui`; the old history is kept on `archive/pre-rewrite`.
