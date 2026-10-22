#!/usr/bin/env bash
# Show what a review covers: the base, a diff stat, and uncommitted changes (never full diffs).
set -uo pipefail
base="${1:-}"
if [[ -z "$base" ]]; then
  for b in origin/HEAD main master; do
    if git rev-parse --verify -q "$b" >/dev/null; then
      base=$(git merge-base HEAD "$b" 2>/dev/null) && break
    fi
  done
  [[ -z "$base" ]] && base="HEAD~1"
fi
echo "base: $(git log -1 --format='%h %s' "$base")"
git diff --stat "$base"...HEAD | tail -40
changes=$(git status --short | head -40)
if [[ -n "$changes" ]]; then echo "uncommitted:"; echo "$changes"; fi
