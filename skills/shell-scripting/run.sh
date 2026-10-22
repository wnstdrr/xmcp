#!/usr/bin/env bash
# Check bash and Python scripts; print only problems, then a summary.
set -uo pipefail
n=0; bad=0
for f in "$@"; do
  n=$((n + 1))
  case "$f" in
    *.sh|*.bash)
      bash -n "$f" 2>&1 || bad=$((bad + 1))
      if command -v shellcheck >/dev/null 2>&1; then shellcheck -f gcc "$f" || bad=$((bad + 1)); fi ;;
    *.py)
      python3 -m py_compile "$f" 2>&1 || bad=$((bad + 1))
      if command -v ruff >/dev/null 2>&1; then ruff check --quiet "$f" || bad=$((bad + 1)); fi ;;
    *)
      echo "$f: not a .sh, .bash or .py file" >&2; bad=$((bad + 1)) ;;
  esac
done
if (( bad > 0 )); then echo "problems in $bad check(s) of $n files"; exit 1; fi
echo "ok: $n files"
