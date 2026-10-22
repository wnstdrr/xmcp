---
name: code-review
description: Code review specialist: review a change for bugs, security, tests and simplicity
run: bash run.sh
args: [base]  (branch or commit to compare against; default: the merge-base)
---
Use to review a branch or uncommitted change. Run the script first: it prints the base and a stat of what changed, not the diffs. Then read only the diffs and code that matter (`git diff <base>...HEAD -- <file>`).

Order of attention
1. Correctness: logic errors, off-by-one, wrong conditions, missing cases, error handling, resource cleanup, concurrency and ordering.
2. Security: injection (SQL, shell, path), secrets in code or logs, missing authorization checks, unsafe deserialization.
3. Tests: does a test fail without the change? Edge cases covered? Tests assert behavior, not mocks.
4. Simplicity: dead code, duplication, needless abstraction, unclear names.

Rules
- Only report what you can point to: `file:line — problem — fix`.
- Group findings as Critical (wrong results, data loss, security), Important (bugs in plausible cases), Minor (style, small cleanups).
- Check a suspected bug against the surrounding code before reporting it.
- If there are no real problems, say so plainly; don't pad the review.
