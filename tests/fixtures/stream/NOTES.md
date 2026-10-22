# Recorded Claude Code stream-json (2.1.308, 2026-10-22)

Recorded with `scripts/capture-stream.sh` (real `claude`, two tiny prompts).
The user's own hook output and installed command, skill, plugin and agent
lists are scrubbed; home and work paths become `/HOME` and `/WORK`.

- `turn.jsonl`: one plain turn. `approve.jsonl`: a `Write` that needed
  permission (`--permission-mode manual`), answered by the
  `--permission-prompt-tool` stub in `scripts/approve_stub.py`.

Observed:

- Order: `system` `hook_started`/`hook_response` lines (SessionStart hooks, each
  with `session_id`), then `system` `init`, then `assistant` / `user`
  (`tool_result`) / `rate_limit_event`, then `result`.
- `init` carries `session_id`, `model`, `permissionMode`, `claude_code_version`, `cwd`.
- `result`: `subtype` `success`, `is_error`, `num_turns`, `total_cost_usd`, `result`.
- `rate_limit_event` is a top-level type of its own (parse as Unknown).
- After `result` the process stays alive waiting for stdin; closing stdin exits 0.
- MCP servers loaded with `--mcp-config` under `-p` DO get `CLAUDE_CODE_SESSION_ID`.
- Permission-prompt tool input: `{"tool_name": "Write", "input": {...}, "tool_use_id": "toolu_…"}`.
  Returning text `{"behavior":"allow","updatedInput":<input>}` let the write through.
- No permission prompt at all in the user's default mode (`auto`): the plain
  `Write` ran without asking. Spawned agents in that mode rarely hit `approve`.
- No interrupt message was observed (none sent).
