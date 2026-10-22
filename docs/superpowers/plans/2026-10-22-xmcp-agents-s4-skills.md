# xmcp agents slice 4: Skills Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:**
- Agents find and use global skills through MCP tools. A skill is instructions plus an optional script that Claude runs itself with Bash.
- An agent that finds no fitting skill writes a draft. You approve or reject it with `xmcp skills`.
- Skills can be exported to a project's `.claude/skills/`, but only when asked.

**Architecture:**
- **Skills are directories** under `skills.dir` (default `~/.xmcp/skills/<name>/`), each with a `SKILL.md` (a frontmatter block plus Markdown instructions) and an optional `run.sh` / `run.py`.
- **Drafts** live in `<dir>/.drafts/<name>/`. Approving moves a draft up; rejecting deletes it.
- **The disk is the index:** a new `xmcp::skills` module reads the directory on each call. There are few skills, so a scan is cheap, and files you edit by hand show up at once.
- **xmcp never runs a script.** `skill_get` returns the command, and Claude runs it with Bash under normal permissions.
- **Starter skills** are embedded in the binary and installed once, on first use.

**Tech Stack:** Rust 2024, std fs, `include_str!`. No new dependencies: the frontmatter is a few `key: value` lines, parsed by hand.

**Spec:** `docs/superpowers/specs/2026-10-22-xmcp-agents-design.md`, sections "Skills" and "MCP tools". Slice index: `docs/superpowers/plans/2026-10-22-xmcp-agents-slices.md`. Slices 1–3 are on `feat/agents`:
- `config::load_default()` with `skills.dir` (`"~/.xmcp/skills"`) and `skills.interpreters` (`["bash", "python3"]`)
- `XmcpServer::me()` and `CrewMember.handle`
- `root::canonical`
- the tool pattern in `src/mcp.rs` (raw `JsonObject` → `parse::<T>` → `to_result`)

## Global Constraints

- Commits: conventional style (`feat: …`), **no `Co-Authored-By` or any other trailer**, local only, never push.
- Skill names match `^[a-z0-9][a-z0-9-]{0,63}$`; anything else → `"skill names are lowercase letters, digits and dashes (at most 64)"`.
- **`SKILL.md` format** (exact field names; only `name` and `description` are required):

```
---
name: run-tests
description: Run this project's tests and print only failures
run: bash run.sh
args: [filter]  (optional test name filter)
author: @abc123
---
<Markdown instructions>
```

- **`run`:** `<interpreter> <file>`, where the interpreter must be in `skills.interpreters`.
  - The script file sits next to `SKILL.md`: `run.sh` for `bash`, `run.py` for `python3`, `run` otherwise.
  - `skill_get` returns the run command as `<interpreter> '<absolute script path>'`, single-quoted with `'` escaped as `'\''`.
- **xmcp never executes skill scripts.**
- **Drafts** never appear in `skill_list` and `skill_get`. Only `xmcp skills` and the draft's author see them (the author gets the run command for testing back from `skill_write`).
- **Starter skills** are installed at most once each, tracked by names in `<dir>/.installed`. A starter skill you edit or delete is never overwritten or recreated.
- **Tests never touch the real `~/.xmcp`.**
  - Every spawned `xmcp` gets `XMCP_CONFIG` pointing to a tempdir `config.toml` whose `[skills] dir` is in the tempdir.
  - Unit tests call the module with tempdir paths.
  - Starter skills install lazily (on the first skill tool call), so other tests that start `serve` never write any.

## Review Focus

1. **A hand-edited `SKILL.md` with broken frontmatter or a missing field:** it's skipped with a warning, and every other skill still lists. `xmcp skills -l` shows it as broken with the reason. Test → Task 1 (`broken_skill_is_skipped_not_fatal`).
2. **Unsafe names** (`../x`, `a/b`, `.drafts`, `Foo`, empty, 65 chars): rejected before anything touches disk. Test → Task 2 (`names_are_validated_before_disk`).
3. **A draft that updates an approved skill:** the approved one keeps working until the draft is approved, and approval replaces it. Test → Task 2 (`draft_update_replaces_only_on_approval`).
4. **A starter skill you edited or deleted:** never overwritten or recreated. Test → Task 3 (`starter_skills_install_once`).
5. **A skills directory path with spaces or quotes:** the run command still works when pasted into a shell. Test → Task 1 (`run_command_quotes_paths`).

---

### Task 1: Skill format, loading, search, run command

**Files:**
- Create: `src/skills.rs`
- Modify: `src/lib.rs` (`pub mod skills;`)

**Interfaces:**
- Produces:
  - `pub struct Skill { pub name: String, pub description: String, pub instructions: String, pub run: Option<String>, pub args: Option<String>, pub author: Option<String>, pub draft: bool, pub dir: PathBuf }`, deriving `Debug, Clone, PartialEq, Serialize`.
  - `pub struct Broken { pub dir: PathBuf, pub reason: String }`, deriving `Debug, Clone, PartialEq, Serialize`.
  - `pub fn skills_dir(cfg: &Config) -> PathBuf`: expands a leading `~/` with `$HOME`.
  - `pub fn parse(text: &str, dir: &Path, draft: bool) -> Result<Skill, String>`. Its `Err` texts (exact):
    - `"SKILL.md must start with a --- frontmatter block"`
    - `"SKILL.md has no name"`
    - `"SKILL.md has no description"`
    - `"name {n} doesn't match its directory {d}"`
  - `pub fn render(s: &Skill) -> String`: the exact inverse of `parse` (fields in the order shown in Global Constraints, absent ones omitted).
  - `pub fn load(dir: &Path) -> (Vec<Skill>, Vec<Broken>)`: approved skills plus the drafts in `.drafts/`, sorted by (draft, name). Directories without `SKILL.md` are ignored, and unreadable or invalid ones go to `Broken`. A missing `dir` → empty.
  - `pub fn search<'a>(skills: &'a [Skill], query: Option<&str>) -> Vec<&'a Skill>`:
    - Approved skills only.
    - Every lowercase query word must appear in the name, description or instructions.
    - Ranked: more words found in the name or description first, then by name.
    - `None` or a blank query → all, by name.
  - `pub fn run_command(s: &Skill, interpreters: &[String]) -> Result<Option<String>, String>`:
    - `None` if `run` is absent.
    - An interpreter not in the list → `Err("interpreter {i} is not allowed (skills.interpreters)")`.
    - A missing script file → `Err("script {file} is missing")`.

- [ ] **Step 1: Write the failing tests** (in `src/skills.rs`; `fn put(dir: &Path, rel: &str, text: &str)` writes a file, creating parents)

```rust
const SAMPLE: &str = "---\nname: run-tests\ndescription: Run tests, print failures\nrun: bash run.sh\nargs: [filter]\n---\nRun it from the project root.\n";

#[test]
fn parse_and_render_roundtrip() {
    let d = tempfile::tempdir().unwrap();
    let s = parse(SAMPLE, &d.path().join("run-tests"), false).unwrap();
    assert_eq!((s.name.as_str(), s.run.as_deref(), s.args.as_deref()), ("run-tests", Some("bash run.sh"), Some("[filter]")));
    assert_eq!(s.instructions.trim(), "Run it from the project root.");
    assert_eq!(render(&s), SAMPLE);
}

#[test]
fn broken_skill_is_skipped_not_fatal() {
    let d = tempfile::tempdir().unwrap();
    put(d.path(), "run-tests/SKILL.md", SAMPLE);
    put(d.path(), "run-tests/run.sh", "echo ok");
    put(d.path(), "bad/SKILL.md", "no frontmatter here");
    put(d.path(), "nodesc/SKILL.md", "---\nname: nodesc\n---\nx");
    put(d.path(), ".drafts/new-one/SKILL.md", "---\nname: new-one\ndescription: d\n---\nx");
    std::fs::create_dir_all(d.path().join("empty-dir")).unwrap();
    let (skills, broken) = load(d.path());
    let names: Vec<_> = skills.iter().map(|s| (s.name.as_str(), s.draft)).collect();
    assert_eq!(names, [("run-tests", false), ("new-one", true)]);
    let reasons: Vec<_> = broken.iter().map(|b| b.reason.as_str()).collect();
    assert_eq!(reasons.len(), 2);
    assert!(reasons.contains(&"SKILL.md has no description"));
    assert_eq!(load(&d.path().join("missing")).0, vec![]);
}

#[test]
fn search_matches_all_words_approved_only() {
    let mk = |n: &str, desc: &str, draft: bool| Skill { name: n.into(), description: desc.into(), instructions: String::new(),
        run: None, args: None, author: None, draft, dir: PathBuf::new() };
    let all = vec![mk("run-tests", "run the test suite", false), mk("lint", "run clippy and fmt", false), mk("deploy", "tests then deploy", true)];
    let names = |q| search(&all, q).iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(Some("run")), ["run-tests", "lint"]); // a name match ranks first
    assert_eq!(names(Some("tests suite")), ["run-tests"]);
    assert_eq!(names(None), ["lint", "run-tests"]);
}

#[test]
fn run_command_quotes_paths() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("it's here").join("run-tests");
    put(&dir, "run.sh", "echo ok");
    let s = parse(SAMPLE, &dir, false).unwrap();
    let cmd = run_command(&s, &["bash".into()]).unwrap().unwrap();
    let out = std::process::Command::new("sh").arg("-c").arg(&cmd).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok", "{cmd}");
    assert_eq!(run_command(&s, &["python3".into()]).unwrap_err(), "interpreter bash is not allowed (skills.interpreters)");
    std::fs::remove_file(dir.join("run.sh")).unwrap();
    assert_eq!(run_command(&s, &["bash".into()]).unwrap_err(), "script run.sh is missing");
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib skills::`
Expected: compile errors (functions not defined).

- [ ] **Step 3: Implement `src/skills.rs` (format, load, search, run_command, skills_dir)**
  - Frontmatter: the lines between the first two `---` lines, split at the first `: `.
  - The instructions are everything after the closing `---\n`.

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib skills::`
Expected: 4 passed.

- [ ] **Step 5: Commit**

```bash
git add src/skills.rs src/lib.rs
git commit -m "feat(skills): SKILL.md format, loading, search and run commands"
```

---

### Task 2: Drafts: write, approve, reject

**Files:**
- Modify: `src/skills.rs`

**Interfaces:**
- Consumes: Task 1's `Skill`, `parse`, `render`, `load`.
- Produces:
  - `pub struct NewSkill { pub name: String, pub description: String, pub instructions: String, pub script: Option<String>, pub interpreter: Option<String>, pub args: Option<String> }` (`Deserialize`, `JsonSchema` under `mcp`, doc comments as tool argument docs)
  - `pub fn check_name(name: &str) -> Result<(), String>`: the Global Constraints rule and text.
  - `pub fn write_draft(dir: &Path, new: &NewSkill, author: Option<&str>, interpreters: &[String]) -> Result<Skill, String>`:
    - Checks the name first, and that `description` and `instructions` aren't blank (`"description and instructions are required"`).
    - `script` without `interpreter` defaults to `bash`. An interpreter not in the list → the Task 1 error text.
    - Writes `<dir>/.drafts/<name>/SKILL.md` and the script (`run.sh` / `run.py` / `run`), replacing an earlier draft by the same author.
    - A draft by a different author → `Err("a draft of {name} by {author} is waiting for approval")`.
    - `author` is a handle with its `@`.
  - `pub fn approve(dir: &Path, name: &str) -> Result<Skill, String>`:
    - Removes any approved `<dir>/<name>` and renames `.drafts/<name>` to `<dir>/<name>`.
    - No draft → `Err("no draft named {name}")`.
  - `pub fn reject(dir: &Path, name: &str) -> Result<(), String>`: removes the draft directory; same error when there is none.

- [ ] **Step 1: Write the failing tests**

```rust
fn new(name: &str) -> NewSkill {
    NewSkill { name: name.into(), description: "d".into(), instructions: "do it".into(), script: Some("echo hi".into()), interpreter: None, args: None }
}
const I: &[&str] = &["bash", "python3"];
fn interp() -> Vec<String> { I.iter().map(|s| s.to_string()).collect() }

#[test]
fn names_are_validated_before_disk() {
    let d = tempfile::tempdir().unwrap();
    for bad in ["../x", "a/b", ".drafts", "Foo", "", &"a".repeat(65), "-x"] {
        assert!(write_draft(d.path(), &new(bad), None, &interp()).is_err(), "{bad:?}");
    }
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    assert!(check_name("run-tests-2").is_ok());
}

#[test]
fn draft_update_replaces_only_on_approval() {
    let d = tempfile::tempdir().unwrap();
    write_draft(d.path(), &new("greet"), Some("@aaaaaa"), &interp()).unwrap();
    let s = approve(d.path(), "greet").unwrap();
    assert!(!s.draft && s.dir.join("run.sh").exists());
    let mut v2 = new("greet");
    v2.script = Some("print('hi')".into());
    v2.interpreter = Some("python3".into());
    write_draft(d.path(), &v2, Some("@bbbbbb"), &interp()).unwrap();
    let (skills, _) = load(d.path());
    assert_eq!(skills.iter().filter(|s| s.name == "greet").count(), 2); // approved + draft
    assert_eq!(skills.iter().find(|s| !s.draft).unwrap().run.as_deref(), Some("bash run.sh")); // old still live
    // someone else's pending draft blocks a third author
    assert!(write_draft(d.path(), &new("greet"), Some("@cccccc"), &interp()).unwrap_err().contains("waiting for approval"));
    let s = approve(d.path(), "greet").unwrap();
    assert_eq!(s.run.as_deref(), Some("python3 run.py"));
    assert!(!s.dir.join("run.sh").exists());
}

#[test]
fn reject_removes_the_draft_and_unknown_interpreter_fails() {
    let d = tempfile::tempdir().unwrap();
    write_draft(d.path(), &new("x"), None, &interp()).unwrap();
    reject(d.path(), "x").unwrap();
    assert_eq!(reject(d.path(), "x").unwrap_err(), "no draft named x");
    let mut r = new("y");
    r.interpreter = Some("ruby".into());
    assert!(write_draft(d.path(), &r, None, &interp()).unwrap_err().contains("ruby is not allowed"));
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib skills::`
Expected: compile errors (`write_draft` etc. not defined).

- [ ] **Step 3: Implement `check_name`, `write_draft`, `approve` and `reject`**

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib skills::`
Expected: 7 passed.

- [ ] **Step 5: Commit**

```bash
git add src/skills.rs
git commit -m "feat(skills): drafts that wait for approval"
```

---

### Task 3: Starter skills and export

**Files:**
- Create: `skills/postgresql/SKILL.md`, `skills/java-lts/SKILL.md`, `skills/java-lts/run.sh`, `skills/shell-scripting/SKILL.md`, `skills/shell-scripting/run.sh`, `skills/code-review/SKILL.md`, `skills/code-review/run.sh`, `skills/write-a-skill/SKILL.md`
- Modify: `src/skills.rs`

**Interfaces:**
- Produces:
  - `pub fn ensure_starters(dir: &Path) -> std::io::Result<Vec<String>>`:
    - Writes each embedded starter skill (via `include_str!` of the files above) whose name isn't yet in `<dir>/.installed`.
    - Appends the names to `.installed` and returns those just installed.
    - Never touches an existing directory: if `<dir>/<name>` already exists, the name is only recorded.
  - `pub fn export(s: &Skill, dest_root: &Path) -> std::io::Result<PathBuf>`:
    - Writes `<dest_root>/<name>/SKILL.md` with frontmatter holding only `name` and `description`, then the instructions.
    - If the skill has a `run` line, appends `\n\nRun it with: \`<interpreter> .claude/skills/<name>/<file>\` <args>\n`.
    - Copies the script file.
    - Returns the directory.
- **Starter content** (written in this task). These are specialist skills: concise expert instructions (aim for at most ~60 lines each, since they cost tokens when loaded), plus a small script where one helps. Script output stays terse.
  - **`postgresql`** (instructions only):
    - Schema and types (`timestamptz`, `numeric` for money, `jsonb` with GIN).
    - Indexes (btree, partial, covering, GIN), and reading `EXPLAIN (ANALYZE, BUFFERS)`.
    - Safe migrations: `CREATE INDEX CONCURRENTLY`; add a nullable column, then backfill in batches, then add the constraint `NOT VALID` → `VALIDATE`; `SET lock_timeout`.
    - Transactions and isolation, `SELECT … FOR UPDATE SKIP LOCKED` queues, pooling, avoiding N+1 and `SELECT *`, parameterized queries only.
  - **`java-lts`** (`bash`; instructions plus script):
    - **Instructions:** target the project's LTS release (Java 21 or 25). Check the version before using a feature: records and sealed types (17+), pattern matching for `switch` and record patterns (21+), virtual threads (21+), and newer finalized features only on 25. Also: Maven/Gradle commands, JUnit 5, `Optional` only as a return type, immutability, try-with-resources.
    - **`run.sh`** prints `java -version` (first line), the build tool (Maven/Gradle wrapper or not), and the configured release (`maven.compiler.release` / `<release>` in `pom.xml`, `toolchain`/`languageVersion` or `sourceCompatibility` in Gradle files), in at most 5 lines.
  - **`shell-scripting`** (`bash`; instructions plus script):
    - **Bash:** `set -euo pipefail`, quote every expansion, `[[ ]]`, `"$@"`, `mktemp` with `trap` cleanup, `shellcheck`-clean.
    - **Python scripts:** stdlib first, `argparse`, `pathlib`, `subprocess.run([...], check=True)` with no `shell=True`, `if __name__ == "__main__":`, an exit code on failure.
    - Pick bash for gluing commands and Python once logic, parsing or JSON is involved.
    - **`run.sh <file>…`** checks each file: `.sh`/`.bash` with `bash -n`, plus `shellcheck -f gcc` if it's installed; `.py` with `python3 -m py_compile`, plus `ruff check --quiet` if it's installed. It prints only problems, then a final `ok: N files` line, and exits non-zero on any problem.
  - **`code-review`** (`bash`; instructions plus script):
    - **Instructions:** review the change for correctness first (logic, edge cases, error handling, concurrency), then security (injection, secrets, authz), tests, and simplicity. Read only the diffs that matter. Report findings as `file:line — problem — fix`, grouped Critical / Important / Minor, and say plainly when there are none.
    - **`run.sh [base]`** (default: the merge-base with `origin/HEAD`, else `main`, else `master`, else `HEAD~1`) prints the base, then `git diff --stat <base>...HEAD`, then `git status --short` for uncommitted changes. It never prints whole diffs, to save tokens.
  - **`write-a-skill`** (instructions only): when to write a skill (a repeatable task with no fitting skill in `skill_list`); keep instructions short, scripts small and output terse; use `skill_write`; then tell the user the approval command `xmcp skills -a <name>` and that the skill can't be used until it's approved.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn starter_skills_install_once() {
    let d = tempfile::tempdir().unwrap();
    let first = ensure_starters(d.path()).unwrap();
    assert_eq!(first, ["code-review", "java-lts", "postgresql", "shell-scripting", "write-a-skill"]);
    let (skills, broken) = load(d.path());
    assert!(broken.is_empty(), "{broken:?}");
    assert_eq!(skills.len(), 5);
    // your edit survives; your delete sticks
    let edited = SAMPLE.replace("run-tests", "code-review");
    std::fs::write(d.path().join("code-review/SKILL.md"), &edited).unwrap();
    std::fs::remove_dir_all(d.path().join("postgresql")).unwrap();
    assert!(ensure_starters(d.path()).unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(d.path().join("code-review/SKILL.md")).unwrap(), edited);
    assert!(!d.path().join("postgresql").exists());
}

#[test]
fn starter_scripts_run() {
    let d = tempfile::tempdir().unwrap();
    ensure_starters(d.path()).unwrap();
    let (skills, _) = load(d.path());
    let run = |name: &str, extra: &str| {
        let s = skills.iter().find(|s| s.name == name).unwrap();
        let cmd = format!("{} {extra}", run_command(s, &["bash".into()]).unwrap().unwrap());
        std::process::Command::new("sh").arg("-c").arg(&cmd).current_dir(env!("CARGO_MANIFEST_DIR")).output().unwrap()
    };
    let out = run("code-review", "HEAD~1");
    assert!(out.status.success() && !out.stdout.is_empty(), "{out:?}");
    // shell-scripting flags a broken script and passes a good one
    let bad = d.path().join("bad.sh");
    std::fs::write(&bad, "if then\n").unwrap();
    assert!(!run("shell-scripting", bad.to_str().unwrap()).status.success());
    let good = d.path().join("good.py");
    std::fs::write(&good, "print('ok')\n").unwrap();
    let out = run("shell-scripting", good.to_str().unwrap());
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("ok: 1 files"), "{out:?}");
    assert!(run("java-lts", "").status.success()); // reports even without a JDK
}

#[test]
fn export_writes_claude_skill_with_relative_run() {
    let d = tempfile::tempdir().unwrap();
    put(d.path(), "skills/run-tests/SKILL.md", SAMPLE);
    put(d.path(), "skills/run-tests/run.sh", "echo ok");
    let (skills, _) = load(&d.path().join("skills"));
    let out = export(&skills[0], &d.path().join("proj/.claude/skills")).unwrap();
    let md = std::fs::read_to_string(out.join("SKILL.md")).unwrap();
    assert!(md.starts_with("---\nname: run-tests\ndescription: Run tests, print failures\n---\n"), "{md}");
    assert!(md.contains("Run it with: `bash .claude/skills/run-tests/run.sh` [filter]"), "{md}");
    assert!(out.join("run.sh").exists());
}
```

- [ ] **Step 2: Run them and check they fail**

Run: `cargo test -p xmcp --lib skills::`
Expected: compile errors (`ensure_starters`, `export` not defined).

- [ ] **Step 3: Write the starter skill files and implement `ensure_starters` and `export`**

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --lib skills::`
Expected: 10 passed.

- [ ] **Step 5: Commit**

```bash
git add skills src/skills.rs
git commit -m "feat(skills): starter skills installed once; export to .claude/skills"
```

---

### Task 4: Skill tools

**Files:**
- Modify: `src/mcp.rs`, `tests/mcp_stdio.rs`, `README.md` (Tools table, a "Skills" section)

**Interfaces:**
- Consumes: Tasks 1–3, `config::load_default`, `me()`.
- Produces:
  - `XmcpServer` installs the starter skills on the first skill tool call (`ensure_starters(skills_dir(cfg))` behind a `OnceLock<()>`; errors are logged and ignored).
  - Tool `skill_list`:
    - Args `SkillListArgs { query: Option<String> }`.
    - Returns `[{name, description}]` from `search`.
    - Description (exact): `"Find skills (shared, reusable instructions and scripts) by keyword. Check here before doing a repeatable task by hand."`
  - Tool `skill_get`:
    - Args `SkillGetArgs { name: String }`.
    - Returns `{name, description, instructions, run, args}`, where `run` is the `run_command` string or null.
    - An unknown or draft-only name → `Invalid("no skill named {name}")`; a `run_command` error → `Invalid(that text)`.
    - Description (exact): `"Get a skill's instructions and the command to run its script (run it yourself with Bash)."`
  - Tool `skill_write`:
    - Args: `NewSkill`.
    - Calls `write_draft` with the author = `@` + `me().handle` (or `None` without an identity).
    - Returns `{"name", "status": "draft", "test_with": <run command or null>, "approve": "xmcp skills -a <name>"}`.
    - Description (exact): `"Draft a new skill (instructions, optional script) when none fits. It can't be used until the user approves it: tell them to run the approve command in the result."`
  - Tool `skill_export`:
    - Args `SkillExportArgs { name: String, dest: Option<String> }`.
    - `dest` defaults to `<project>/.claude/skills`, where project is `me().project` or the server's project key.
    - Returns `{"exported_to": path}`.
    - Description (exact): `"Copy an approved skill into a project's .claude/skills so Claude Code loads it natively. Only when the user asks for it."`
- **Test config:** `connect_env` writes `<global>.toml` (the `XMCP_CONFIG` it already sets) with `[skills]\ndir = "<global's dir>/skills"\n` if it doesn't exist yet.

- [ ] **Step 1: Write the failing test** (`tests/mcp_stdio.rs`)

```rust
#[tokio::test]
async fn skills_roundtrip_with_approval() {
    let (dir, proj, g) = proj_dir();
    let a = connect_env(&proj, &g, "a", &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))]).await;
    let l = json_of(&call(&a, "skill_list", json!({"query": "review"})).await);
    assert_eq!(l[0]["name"], "code-review"); // starters installed lazily
    let s = json_of(&call(&a, "skill_get", json!({"name": "code-review"})).await);
    assert!(s["run"].as_str().unwrap().starts_with("bash '"), "{s}");
    let w = json_of(&call(&a, "skill_write", json!({"name": "greet", "description": "say hi", "instructions": "run it", "script": "echo hi"})).await);
    assert_eq!((w["status"].as_str(), w["approve"].as_str()), (Some("draft"), Some("xmcp skills -a greet")));
    assert_eq!(call(&a, "skill_get", json!({"name": "greet"})).await.is_error, Some(true)); // draft not usable
    xmcp::skills::approve(&dir.path().join("skills"), "greet").unwrap();
    let s = json_of(&call(&a, "skill_get", json!({"name": "greet"})).await);
    assert_eq!(s["description"], "say hi");
    let e = json_of(&call(&a, "skill_export", json!({"name": "greet"})).await);
    assert!(std::path::Path::new(e["exported_to"].as_str().unwrap()).join("SKILL.md").exists());
    assert!(e["exported_to"].as_str().unwrap().ends_with(".claude/skills/greet"));
    assert_eq!(call(&a, "skill_write", json!({"name": "../x", "description": "d", "instructions": "i"})).await.is_error, Some(true));
}
```

  - Add the four tool names to the tool-name loop.

- [ ] **Step 2: Run it and check it fails**

Run: `cargo test -p xmcp --test mcp_stdio`
Expected: FAIL (unknown tool `skill_list`).

- [ ] **Step 3: Implement the tools and the lazy starter install in `src/mcp.rs`**

- [ ] **Step 4: Run the tests and check they pass**

Run: `cargo test -p xmcp --test mcp_stdio`
Expected: all pass.

- [ ] **Step 5: Update the README**
  - Four tool rows.
  - A "Skills" section: the layout, the `SKILL.md` format, drafts and approval, scripts run by Claude through Bash under normal permissions, the starter skills, and export.

- [ ] **Step 6: Commit**

```bash
git add src/mcp.rs tests/mcp_stdio.rs README.md
git commit -m "feat(mcp): skill_list, skill_get, skill_write, skill_export"
```

---

### Task 5: `xmcp skills` CLI

**Files:**
- Modify: `src/main.rs`, `tests/agents_cli.rs`, `README.md`

**Interfaces:**
- Consumes: Tasks 1–3.
- Produces: `xmcp skills [-l/--list] [-s/--show NAME] [-a/--approve NAME] [-r/--reject NAME] [-e/--export NAME [-p/--project DIR]]`. The flags are mutually exclusive (clap `ArgGroup`), and listing is the default.
  - **`-l`:**
    - Ensures the starter skills are installed.
    - Prints approved skills as `{name:<20} {description}`.
    - Then a `drafts:` heading and `{name:<20} {description}  (by {author}; xmcp skills -s {name} to review)`.
    - Then a `broken:` heading and `{dir}: {reason}`. Headings are omitted when their section is empty.
  - **`-s NAME`:** prints the draft if there is one, else the approved skill: `SKILL.md` verbatim, then each script file as `--- {file} ---\n{contents}`. Unknown → exit non-zero with `no skill named {name}`.
  - **`-a NAME` / `-r NAME`:** `approve` / `reject`, printing `approved {name}` / `rejected {name}`; errors exit non-zero with the message.
  - **`-e NAME [-p DIR]`:** `export` to `<project root of -p or cwd>/.claude/skills`, printing `exported to {path}`.

- [ ] **Step 1: Write the failing test** (`tests/agents_cli.rs`)

```rust
#[test]
fn skills_cli_lists_reviews_and_approves() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let skills = dir.path().join("skills");
    std::fs::write(&cfg, format!("[skills]\ndir = \"{}\"\n", skills.display())).unwrap();
    xmcp::skills::write_draft(&skills, &xmcp::skills::NewSkill { name: "greet".into(), description: "say hi".into(),
        instructions: "go".into(), script: Some("echo hi".into()), interpreter: None, args: None }, Some("@abcdef"), &["bash".into()]).unwrap();
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_xmcp")).arg("skills").args(args).env("XMCP_CONFIG", &cfg).output().unwrap();
    let l = String::from_utf8(run(&[]).stdout).unwrap();
    assert!(l.contains("postgresql") && l.contains("drafts:") && l.contains("greet") && l.contains("by @abcdef"), "{l}");
    let s = String::from_utf8(run(&["-s", "greet"]).stdout).unwrap();
    assert!(s.contains("name: greet") && s.contains("--- run.sh ---\necho hi"), "{s}");
    assert_eq!(String::from_utf8(run(&["-a", "greet"]).stdout).unwrap().trim(), "approved greet");
    assert!(!run(&["-a", "greet"]).status.success()); // no draft left
    let p = dir.path().join("proj");
    std::fs::create_dir_all(p.join(".git")).unwrap();
    let e = String::from_utf8(run(&["-e", "greet", "-p", p.to_str().unwrap()]).stdout).unwrap();
    assert!(e.starts_with("exported to ") && p.join(".claude/skills/greet/SKILL.md").exists(), "{e}");
}
```

- [ ] **Step 2: Run it and check it fails**

Run: `cargo test -p xmcp --test agents_cli`
Expected: FAIL (`skills` is not a subcommand).

- [ ] **Step 3: Implement `Cmd::Skills` and `fn skills(…) -> anyhow::Result<()>` in `src/main.rs`**

- [ ] **Step 4: Run all tests and check they pass, and that the viewer builds**

Run: `cargo test --workspace && cargo build -p xmcp-view`
Expected: all pass.

- [ ] **Step 5: Update the README:** an `xmcp skills` subsection (list, review with `-s`, approve, reject, export).

- [ ] **Step 6: Commit**

```bash
git add src/main.rs tests/agents_cli.rs README.md
git commit -m "feat(cli): xmcp skills lists, reviews, approves, rejects and exports"
```

---

## Departures from the spec (decided while planning)

- **No DB index or FTS for skills: the skills directory is the index.** There are few skills, so scanning them per call is cheap; skills you edit by hand appear at once; and nothing can fall out of sync. So `xmcp skills -s` means `--show` (review a draft before approving it), not `--sync`. Search is plain keyword matching rather than FTS5.
- **The draft is announced through the agent.** `skill_write` returns the approval command, and its description tells the agent to pass it on to you. The dashboard (slice 6) will also list drafts. There's no separate message to you, because messages go to agents, not to you.
- **Starter skills install on the first skill tool call or `xmcp skills`,** not at serve or daemon start. That keeps every other `serve` start (and the test suite) from writing to `~/.xmcp/skills`.
- **One draft per skill name at a time.** A different author gets an error until the waiting draft is approved or rejected.

## Done when

- `cargo test --workspace` passes.
- After `cargo install --path .`, a Claude session can `skill_list` and `skill_get code-review` and run the returned command with Bash.
- A `skill_write` draft shows up in `xmcp skills`, can be reviewed with `-s` and approved with `-a`, and is then usable.
