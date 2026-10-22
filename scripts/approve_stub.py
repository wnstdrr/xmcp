#!/usr/bin/env python3
"""Minimal stdio MCP server with one tool, `approve`, for recording Claude
Code's permission-prompt-tool contract. Logs every call's raw arguments (and
whether CLAUDE_CODE_SESSION_ID reached it) to $STUB_LOG, and allows the call."""
import json
import os
import sys


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def log(entry):
    path = os.environ.get("STUB_LOG")
    if path:
        with open(path, "a") as f:
            f.write(json.dumps(entry) + "\n")


log({"event": "start", "CLAUDE_CODE_SESSION_ID": os.environ.get("CLAUDE_CODE_SESSION_ID")})
for line in sys.stdin:
    if not line.strip():
        continue
    req = json.loads(line)
    method, rid = req.get("method"), req.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": req["params"].get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "xmcp", "version": "0"}}})
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": rid, "result": {"tools": [{
            "name": "approve",
            "description": "Permission prompts (recording stub)",
            "inputSchema": {"type": "object"}}]}})
    elif method == "tools/call":
        args = req["params"].get("arguments", {})
        log({"event": "call", "arguments": args})
        out = {"behavior": "allow", "updatedInput": args.get("input", {})}
        send({"jsonrpc": "2.0", "id": rid, "result": {
            "content": [{"type": "text", "text": json.dumps(out)}]}})
    elif rid is not None:
        send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": method}})
