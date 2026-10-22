#!/usr/bin/env python3
"""Stand-in for `claude -p --input-format stream-json --output-format stream-json`
in tests. Ignores its arguments. Each stdin user message gets an `init` (first
time only), an echoing `assistant` message and a `result`. Exits 0 at EOF.

FAKE_MODE: `die` exits 3 before init; `silent` reads but never writes;
`ask` answers the first message with a Write tool_use and then waits;
`bg` starts a background `sleep` (like a dev server) and reports its pid.
A message `env?` is answered with `XMCP_PROJECT=<value>`."""
import json
import os
import subprocess
import sys
import uuid

mode = os.environ.get("FAKE_MODE", "")
if mode == "die":
    sys.stderr.write("fake claude: dying on purpose\n")
    sys.exit(3)
session = os.environ.get("FAKE_SESSION") or str(uuid.uuid4())
started = False
bg = subprocess.Popen(["sleep", "300"]) if mode == "bg" else None


def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    if not line.strip() or mode == "silent":
        continue
    msg = json.loads(line)
    content = msg.get("message", {}).get("content", "")
    if not started:
        out({"type": "system", "subtype": "init", "session_id": session, "model": "fake"})
        started = True
    if mode == "ask":
        out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "toolu_1",
             "name": "Write", "input": {"file_path": "a.txt", "content": "hi"}}]}})
        continue
    if content == "env?":
        content = f"XMCP_PROJECT={os.environ.get('XMCP_PROJECT')}"
    if bg:
        content = f"{content} bg={bg.pid}"
    out({"type": "assistant", "message": {"content": [{"type": "text", "text": f"echo: {content}"}]}})
    out({"type": "result", "subtype": "success", "is_error": False, "result": f"echo: {content}",
         "session_id": session})
