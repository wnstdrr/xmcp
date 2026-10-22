---
name: write-a-skill
description: How to write a new skill when no existing one fits a repeatable task
---
Write a skill when you are about to do a task that will come up again (in this project or others) and `skill_list` has nothing that fits.

A good skill
- A one-line description that says what it does and when to use it.
- Short instructions: the steps and rules an agent needs, nothing it already knows.
- An optional small script (bash, or python3 once there is real logic) that does the mechanical part. Keep its output short: print what the agent needs, not everything.
- Takes arguments for what varies (paths, names, a base branch); describe them in `args`.

Steps
1. `skill_list` with a few keywords to be sure nothing fits.
2. `skill_write` with name (lowercase-with-dashes), description, instructions, and optionally script, interpreter and args.
3. Test it with the `test_with` command from the result.
4. Tell the user it needs approval: `xmcp skills -a <name>` (they can review it first with `xmcp skills -s <name>`). It can't be used through `skill_get` until approved.
