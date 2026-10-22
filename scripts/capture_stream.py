#!/usr/bin/env python3
"""Record real Claude Code stream-json sessions as test fixtures (runs the real
`claude`: two tiny prompts). Usage: capture_stream.py <out_dir>"""
import json
import os
import subprocess
import sys
import tempfile
import time

OUT = sys.argv[1]
HOME = os.path.expanduser("~")
HERE = os.path.dirname(os.path.abspath(__file__))
ENV = {k: v for k, v in os.environ.items()
       if k not in ("CLAUDE_CODE_SESSION_ID", "CLAUDE_PID", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT")}
BASE = ["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json",
        "--verbose", "--strict-mcp-config"]


def scrub(line):
    """Drop the user's own setup from a recorded line: hook output and the
    lists of installed commands, skills, plugins and agents."""
    try:
        d = json.loads(line)
    except ValueError:
        return line
    if d.get("subtype") == "hook_response":
        for k in ("output", "stdout", "stderr"):
            if k in d:
                d[k] = ""
    if d.get("subtype") == "init":
        for k in ("slash_commands", "skills", "plugins", "agents", "memory_paths", "tools"):
            if isinstance(d.get(k), list):
                d[k] = []
        for k in ("messaging_socket_path",):
            if k in d:
                d[k] = ""
    return json.dumps(d) + "\n"


def run(name, extra, prompt, cwd, env):
    p = subprocess.Popen(BASE + extra, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                         stderr=subprocess.PIPE, cwd=cwd, env=env, text=True)
    msg = {"type": "user", "message": {"role": "user", "content": prompt}, "parent_tool_use_id": None}
    p.stdin.write(json.dumps(msg) + "\n")
    p.stdin.flush()
    lines = []
    for line in p.stdout:
        lines.append(line)
        try:
            if json.loads(line).get("type") == "result":
                break
        except ValueError:
            pass
    time.sleep(3)
    alive_after_result = p.poll() is None
    p.stdin.close()
    lines += p.stdout.read().splitlines(True)
    code = p.wait(timeout=120)
    err = p.stderr.read()
    with open(os.path.join(OUT, name), "w") as f:
        for line in lines:
            f.write(scrub(line.replace(HOME, "/HOME").replace(cwd, "/WORK")))
    return {"alive_after_result": alive_after_result, "exit_code_after_eof": code,
            "stderr_tail": err.strip().splitlines()[-3:]}


def main():
    os.makedirs(OUT, exist_ok=True)
    notes = {}
    with tempfile.TemporaryDirectory() as work:
        work = os.path.realpath(work)
        subprocess.run(["git", "init", "-q"], cwd=work, check=True)
        notes["turn"] = run("turn.jsonl", ["--mcp-config", '{"mcpServers":{}}'],
                            "Reply with the single word: ok", work, ENV)
        log = os.path.join(work, ".stub.log")
        cfg = json.dumps({"mcpServers": {"xmcp": {
            "command": sys.executable, "args": [os.path.join(HERE, "approve_stub.py")],
            "env": {"STUB_LOG": log}}}})
        notes["approve"] = run("approve.jsonl",
                               ["--mcp-config", cfg, "--permission-prompt-tool", "mcp__xmcp__approve",
                                "--permission-mode", "manual"],
                               "Create a file named hello.txt containing hi", work, ENV)
        notes["approve"]["stub_log"] = [json.loads(l) for l in open(log)] if os.path.exists(log) else []
        notes["approve"]["hello_txt_created"] = os.path.exists(os.path.join(work, "hello.txt"))
    print(json.dumps(notes, indent=1).replace(HOME, "/HOME"))


main()
