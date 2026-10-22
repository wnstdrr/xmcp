#!/usr/bin/env bash
# Record real Claude Code stream-json fixtures (two tiny prompts on your account).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
python3 "$here/capture_stream.py" "$here/../tests/fixtures/stream"
