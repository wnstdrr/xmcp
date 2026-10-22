---
name: shell-scripting
description: Shell scripting specialist for bash and Python scripts; checks scripts for errors
run: bash run.sh
args: <file>...  (scripts to check)
---
Use when writing or fixing bash or Python scripts. After writing one, run the script with the files as arguments: it prints only problems.

Pick the tool
- bash: gluing commands, short pipelines, simple file moves.
- Python: anything with real logic, parsing, JSON/CSV, or error handling beyond "stop".

Bash
- Start with `#!/usr/bin/env bash` and `set -euo pipefail`.
- Quote every expansion (`"$var"`, `"$@"`, `"$(cmd)"`); use `[[ … ]]`, not `[ … ]`.
- `local` variables in functions; `readonly` constants.
- Temp files: `tmp=$(mktemp)` with `trap 'rm -f "$tmp"' EXIT`.
- No parsing `ls`; use globs or `find -print0 | xargs -0`.
- `command -v tool` to check for a tool; print errors to stderr (`>&2`) and exit non-zero.

Python scripts
- Standard library first; `argparse` for arguments, `pathlib` for paths.
- `subprocess.run([...], check=True, text=True, capture_output=True)`; never `shell=True` with input you didn't write.
- Wrap the body in `def main() -> int:` and end with `if __name__ == "__main__": sys.exit(main())`.
- Errors to stderr with a non-zero exit; no bare `except:`.
