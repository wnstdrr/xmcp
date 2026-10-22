//! Skills: shared instructions plus an optional script, one directory each
//! under `skills.dir` (`<name>/SKILL.md`), drafts under `.drafts/`. The
//! directory is the index. xmcp never runs a script; Claude does, via Bash.

use crate::config::Config;
use serde::Serialize;
use std::path::{Path, PathBuf};

const DRAFTS: &str = ".drafts";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub instructions: String,
    /// `<interpreter> <file>`, the file next to SKILL.md.
    pub run: Option<String>,
    /// Usage of the script's arguments.
    pub args: Option<String>,
    /// `@handle` of the agent that drafted it.
    pub author: Option<String>,
    pub draft: bool,
    pub dir: PathBuf,
}

/// A skill directory whose SKILL.md can't be used, and why.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Broken {
    pub dir: PathBuf,
    pub reason: String,
}

/// `skills.dir`, with a leading `~/` expanded.
pub fn skills_dir(cfg: &Config) -> PathBuf {
    match (cfg.skills.dir.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(&cfg.skills.dir),
    }
}

/// Parse a SKILL.md found in `dir`.
pub fn parse(text: &str, dir: &Path, draft: bool) -> Result<Skill, String> {
    let no_front = || "SKILL.md must start with a --- frontmatter block".to_string();
    let rest = text.strip_prefix("---\n").ok_or_else(no_front)?;
    let (front, instructions) = match rest.find("\n---\n") {
        Some(i) => (&rest[..i], &rest[i + 5..]),
        None => (rest.strip_suffix("\n---").ok_or_else(no_front)?, ""),
    };
    let mut fields = std::collections::HashMap::new();
    for line in front.lines() {
        if let Some((k, v)) = line.split_once(':') {
            fields.insert(k.trim(), v.trim().to_string());
        }
    }
    let field = |k: &str| fields.get(k).filter(|v| !v.is_empty()).cloned();
    let name = field("name").ok_or("SKILL.md has no name")?;
    let description = field("description").ok_or("SKILL.md has no description")?;
    // The script must sit next to SKILL.md: no paths, so nothing outside the
    // skill can be run, copied over or overwritten through it.
    if let Some(run) = field("run") {
        let file = run.split_once(' ').map_or("", |(_, f)| f.trim());
        let mut parts = Path::new(file).components();
        let plain = matches!(parts.next(), Some(std::path::Component::Normal(_)))
            && parts.next().is_none()
            && !file.starts_with('~');
        if !plain {
            return Err("run must name a file in the skill's own directory".into());
        }
    }
    let dir_name = dir.file_name().map(|n| n.to_string_lossy().into_owned());
    if dir_name.as_deref() != Some(name.as_str()) {
        return Err(format!(
            "name {name} doesn't match its directory {}",
            dir_name.unwrap_or_default()
        ));
    }
    Ok(Skill {
        name,
        description,
        instructions: instructions.to_string(),
        run: field("run"),
        args: field("args"),
        author: field("author"),
        draft,
        dir: dir.to_path_buf(),
    })
}

/// The SKILL.md text for `s` (the inverse of [`parse`]).
pub fn render(s: &Skill) -> String {
    let mut out = format!("---\nname: {}\ndescription: {}\n", s.name, s.description);
    for (k, v) in [("run", &s.run), ("args", &s.args), ("author", &s.author)] {
        if let Some(v) = v {
            out.push_str(&format!("{k}: {v}\n"));
        }
    }
    out.push_str("---\n");
    out.push_str(&s.instructions);
    out
}

fn load_from(dir: &Path, draft: bool, skills: &mut Vec<Skill>, broken: &mut Vec<Broken>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        let hidden = e.file_name().to_string_lossy().starts_with('.');
        let md = path.join("SKILL.md");
        if hidden || !path.is_dir() || !md.exists() {
            continue;
        }
        match std::fs::read_to_string(&md)
            .map_err(|e| e.to_string())
            .and_then(|t| parse(&t, &path, draft))
        {
            Ok(s) => skills.push(s),
            Err(reason) => broken.push(Broken { dir: path, reason }),
        }
    }
}

/// Approved skills and drafts (by draft, then name), plus unusable ones.
pub fn load(dir: &Path) -> (Vec<Skill>, Vec<Broken>) {
    let (mut skills, mut broken) = (vec![], vec![]);
    load_from(dir, false, &mut skills, &mut broken);
    load_from(&dir.join(DRAFTS), true, &mut skills, &mut broken);
    skills.sort_by(|a, b| (a.draft, &a.name).cmp(&(b.draft, &b.name)));
    broken.sort_by(|a, b| a.dir.cmp(&b.dir));
    (skills, broken)
}

/// Approved skills matching every word of `query`, best first: words in the
/// name count double, in the description once.
pub fn search<'a>(skills: &'a [Skill], query: Option<&str>) -> Vec<&'a Skill> {
    let words: Vec<String> = query
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let mut hits: Vec<(usize, &Skill)> = skills
        .iter()
        .filter(|s| !s.draft)
        .filter_map(|s| {
            let (name, desc) = (s.name.to_lowercase(), s.description.to_lowercase());
            let body = s.instructions.to_lowercase();
            let mut score = 0;
            for w in &words {
                if name.contains(w.as_str()) {
                    score += 2;
                } else if desc.contains(w.as_str()) {
                    score += 1;
                } else if !body.contains(w.as_str()) {
                    return None;
                }
            }
            Some((score, s))
        })
        .collect();
    hits.sort_by(|(sa, a), (sb, b)| sb.cmp(sa).then_with(|| a.name.cmp(&b.name)));
    hits.into_iter().map(|(_, s)| s).collect()
}

/// `'…'` for a shell, whatever the path contains.
fn shell_quote(p: &Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"))
}

/// The command that runs `s`'s script (for Claude's Bash tool), if it has one.
pub fn run_command(s: &Skill, interpreters: &[String]) -> Result<Option<String>, String> {
    let Some(run) = &s.run else {
        return Ok(None);
    };
    let (interp, file) = run
        .split_once(' ')
        .ok_or_else(|| format!("run should be \"<interpreter> <file>\", not {run}"))?;
    let file = file.trim();
    if !interpreters.iter().any(|i| i == interp) {
        return Err(format!(
            "interpreter {interp} is not allowed (skills.interpreters)"
        ));
    }
    let script = s.dir.join(file);
    if !script.is_file() {
        return Err(format!("script {file} is missing"));
    }
    Ok(Some(format!("{interp} {}", shell_quote(&script))))
}

/// `skill_write` arguments: a new skill, or a new version of one.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[cfg_attr(feature = "mcp", derive(schemars::JsonSchema))]
pub struct NewSkill {
    /// lowercase-with-dashes, at most 64 characters
    pub name: String,
    /// One line: what it does and when to use it
    pub description: String,
    /// Markdown instructions for the agent using it
    pub instructions: String,
    /// Optional script, run by the agent with Bash (keep its output short)
    pub script: Option<String>,
    /// Script interpreter (default bash; see skills.interpreters)
    pub interpreter: Option<String>,
    /// Usage of the script's arguments, e.g. "[base]"
    pub args: Option<String>,
}

/// Skill names are directory names: lowercase letters, digits and dashes.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if ok {
        Ok(())
    } else {
        Err("skill names are lowercase letters, digits and dashes (at most 64)".into())
    }
}

fn script_file(interpreter: &str) -> &'static str {
    match interpreter {
        "bash" => "run.sh",
        "python3" => "run.py",
        _ => "run",
    }
}

fn io_err(e: std::io::Error) -> String {
    e.to_string()
}

/// Write `new` as a draft in `.drafts/<name>`, replacing an earlier draft by
/// the same author. It can't be used until approved.
pub fn write_draft(
    dir: &Path,
    new: &NewSkill,
    author: Option<&str>,
    interpreters: &[String],
) -> Result<Skill, String> {
    check_name(&new.name)?;
    if new.description.trim().is_empty() || new.instructions.trim().is_empty() {
        return Err("description and instructions are required".into());
    }
    let multiline = |t: &str| t.contains(['\n', '\r']);
    if multiline(&new.description) || new.args.as_deref().is_some_and(multiline) {
        return Err("description and args must be one line".into());
    }
    let run = match &new.script {
        Some(_) => {
            let interp = new.interpreter.as_deref().unwrap_or("bash");
            if !interpreters.iter().any(|i| i == interp) {
                return Err(format!(
                    "interpreter {interp} is not allowed (skills.interpreters)"
                ));
            }
            Some((interp, script_file(interp)))
        }
        None => None,
    };
    let target = dir.join(DRAFTS).join(&new.name);
    if let Ok(text) = std::fs::read_to_string(target.join("SKILL.md"))
        && let Ok(old) = parse(&text, &target, true)
        && old.author.as_deref() != author
    {
        let by = old.author.as_deref().unwrap_or("the user");
        return Err(format!(
            "a draft of {} by {by} is waiting for approval",
            new.name
        ));
    }
    if target.exists() {
        std::fs::remove_dir_all(&target).map_err(io_err)?;
    }
    std::fs::create_dir_all(&target).map_err(io_err)?;
    if let (Some((_, file)), Some(script)) = (run, &new.script) {
        std::fs::write(target.join(file), script).map_err(io_err)?;
    }
    let mut instructions = new.instructions.trim_end().to_string();
    instructions.push('\n');
    let skill = Skill {
        name: new.name.clone(),
        description: new.description.trim().to_string(),
        instructions,
        run: run.map(|(i, f)| format!("{i} {f}")),
        args: new.args.clone().filter(|a| !a.trim().is_empty()),
        author: author.map(String::from),
        draft: true,
        dir: target.clone(),
    };
    std::fs::write(target.join("SKILL.md"), render(&skill)).map_err(io_err)?;
    Ok(skill)
}

/// Make the draft `name` the skill `name`, replacing an approved version.
/// A broken draft is refused, and the approved version is only removed once
/// the draft has taken its place.
pub fn approve(dir: &Path, name: &str) -> Result<Skill, String> {
    check_name(name)?;
    let draft = dir.join(DRAFTS).join(name);
    if !draft.is_dir() {
        return Err(format!("no draft named {name}"));
    }
    let text = std::fs::read_to_string(draft.join("SKILL.md")).map_err(io_err)?;
    let live = dir.join(name);
    parse(&text, &live, false).map_err(|e| format!("the draft of {name} is broken: {e}"))?;
    let old = dir.join(DRAFTS).join(format!(".{name}.old"));
    if old.exists() {
        std::fs::remove_dir_all(&old).map_err(io_err)?;
    }
    let had_live = live.exists();
    if had_live {
        std::fs::rename(&live, &old).map_err(io_err)?;
    }
    if let Err(e) = std::fs::rename(&draft, &live) {
        if had_live {
            let _ = std::fs::rename(&old, &live);
        }
        return Err(e.to_string());
    }
    if had_live {
        let _ = std::fs::remove_dir_all(&old);
    }
    parse(&text, &live, false)
}

/// Throw the draft `name` away.
pub fn reject(dir: &Path, name: &str) -> Result<(), String> {
    check_name(name)?;
    let draft = dir.join(DRAFTS).join(name);
    if !draft.is_dir() {
        return Err(format!("no draft named {name}"));
    }
    std::fs::remove_dir_all(draft).map_err(io_err)
}

/// Skills shipped with xmcp: (name, [(file, contents)]), by name.
const STARTERS: &[(&str, &[(&str, &str)])] = &[
    (
        "code-review",
        &[
            ("SKILL.md", include_str!("../skills/code-review/SKILL.md")),
            ("run.sh", include_str!("../skills/code-review/run.sh")),
        ],
    ),
    (
        "java-lts",
        &[
            ("SKILL.md", include_str!("../skills/java-lts/SKILL.md")),
            ("run.sh", include_str!("../skills/java-lts/run.sh")),
        ],
    ),
    (
        "postgresql",
        &[("SKILL.md", include_str!("../skills/postgresql/SKILL.md"))],
    ),
    (
        "shell-scripting",
        &[
            (
                "SKILL.md",
                include_str!("../skills/shell-scripting/SKILL.md"),
            ),
            ("run.sh", include_str!("../skills/shell-scripting/run.sh")),
        ],
    ),
    (
        "write-a-skill",
        &[("SKILL.md", include_str!("../skills/write-a-skill/SKILL.md"))],
    ),
];

/// Install each shipped skill once (tracked in `.installed`), so a starter
/// you edit or delete is never overwritten or brought back. Returns the
/// names written now.
pub fn ensure_starters(dir: &Path) -> std::io::Result<Vec<String>> {
    let record = dir.join(".installed");
    let done = std::fs::read_to_string(&record).unwrap_or_default();
    let done: Vec<&str> = done.lines().collect();
    let (mut written, mut seen) = (vec![], vec![]);
    for (name, files) in STARTERS {
        if done.contains(name) {
            continue;
        }
        let target = dir.join(name);
        if !target.exists() {
            std::fs::create_dir_all(&target)?;
            for (file, text) in *files {
                std::fs::write(target.join(file), text)?;
            }
            written.push(name.to_string());
        }
        seen.push(*name);
    }
    if !seen.is_empty() {
        std::fs::create_dir_all(dir)?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&record)?;
        use std::io::Write;
        for name in seen {
            writeln!(f, "{name}")?;
        }
    }
    Ok(written)
}

/// Copy `s` into `dest_root/<name>` (a project's `.claude/skills`) as a
/// Claude Code skill: name and description only, plus how to run its script.
/// A skill directory already there is only replaced if xmcp exported it.
pub fn export(s: &Skill, dest_root: &Path) -> std::io::Result<PathBuf> {
    const MARKER: &str = ".xmcp-export";
    let out = dest_root.join(&s.name);
    if out.exists() && !out.join(MARKER).exists() {
        return Err(std::io::Error::other(format!(
            "{} exists and wasn't exported by xmcp; not overwriting it",
            out.display()
        )));
    }
    std::fs::create_dir_all(&out)?;
    // Claude Code reads this frontmatter as YAML; a JSON string is valid YAML.
    let mut md = format!(
        "---\nname: {}\ndescription: {}\n---\n{}",
        s.name,
        serde_json::to_string(&s.description).expect("string serializes"),
        s.instructions.trim_end()
    );
    if let Some((interp, file)) = s.run.as_deref().and_then(|r| r.split_once(' ')) {
        let file = file.trim();
        md.push_str(&format!(
            "\n\nRun it with: `{interp} .claude/skills/{}/{file}`",
            s.name
        ));
        if let Some(args) = &s.args {
            md.push_str(&format!(" {args}"));
        }
        std::fs::copy(s.dir.join(file), out.join(file))?;
    }
    md.push('\n');
    std::fs::write(out.join("SKILL.md"), md)?;
    std::fs::write(out.join(MARKER), "")?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(dir: &Path, rel: &str, text: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    const SAMPLE: &str = "---\nname: run-tests\ndescription: Run tests, print failures\nrun: bash run.sh\nargs: [filter]\n---\nRun it from the project root.\n";

    #[test]
    fn parse_and_render_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let s = parse(SAMPLE, &d.path().join("run-tests"), false).unwrap();
        assert_eq!(
            (s.name.as_str(), s.run.as_deref(), s.args.as_deref()),
            ("run-tests", Some("bash run.sh"), Some("[filter]"))
        );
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
        put(
            d.path(),
            ".drafts/new-one/SKILL.md",
            "---\nname: new-one\ndescription: d\n---\nx",
        );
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
        let mk = |n: &str, desc: &str, draft: bool| Skill {
            name: n.into(),
            description: desc.into(),
            instructions: String::new(),
            run: None,
            args: None,
            author: None,
            draft,
            dir: PathBuf::new(),
        };
        let all = vec![
            mk("run-tests", "run the test suite", false),
            mk("lint", "run clippy and fmt", false),
            mk("deploy", "tests then deploy", true),
        ];
        let names = |q| {
            search(&all, q)
                .iter()
                .map(|s| s.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(Some("run")), ["run-tests", "lint"]); // a name match ranks first
        assert_eq!(names(Some("tests suite")), ["run-tests"]);
        assert_eq!(names(None), ["lint", "run-tests"]);
    }

    fn new(name: &str) -> NewSkill {
        NewSkill {
            name: name.into(),
            description: "d".into(),
            instructions: "do it".into(),
            script: Some("echo hi".into()),
            interpreter: None,
            args: None,
        }
    }

    fn interp() -> Vec<String> {
        vec!["bash".into(), "python3".into()]
    }

    #[test]
    fn names_are_validated_before_disk() {
        let d = tempfile::tempdir().unwrap();
        let long = "a".repeat(65);
        for bad in ["../x", "a/b", ".drafts", "Foo", "", long.as_str(), "-x"] {
            assert!(
                write_draft(d.path(), &new(bad), None, &interp()).is_err(),
                "{bad:?}"
            );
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
        assert_eq!(
            skills.iter().find(|s| !s.draft).unwrap().run.as_deref(),
            Some("bash run.sh")
        ); // old still live
        // someone else's pending draft blocks a third author
        assert!(
            write_draft(d.path(), &new("greet"), Some("@cccccc"), &interp())
                .unwrap_err()
                .contains("waiting for approval")
        );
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
        assert!(
            write_draft(d.path(), &r, None, &interp())
                .unwrap_err()
                .contains("ruby is not allowed")
        );
    }

    #[test]
    fn starter_skills_install_once() {
        let d = tempfile::tempdir().unwrap();
        let first = ensure_starters(d.path()).unwrap();
        assert_eq!(
            first,
            [
                "code-review",
                "java-lts",
                "postgresql",
                "shell-scripting",
                "write-a-skill"
            ]
        );
        let (skills, broken) = load(d.path());
        assert!(broken.is_empty(), "{broken:?}");
        assert_eq!(skills.len(), 5);
        // your edit survives; your delete sticks
        let edited = SAMPLE.replace("run-tests", "code-review");
        std::fs::write(d.path().join("code-review/SKILL.md"), &edited).unwrap();
        std::fs::remove_dir_all(d.path().join("postgresql")).unwrap();
        assert!(ensure_starters(d.path()).unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(d.path().join("code-review/SKILL.md")).unwrap(),
            edited
        );
        assert!(!d.path().join("postgresql").exists());
    }

    #[test]
    fn starter_scripts_run() {
        let d = tempfile::tempdir().unwrap();
        ensure_starters(d.path()).unwrap();
        let (skills, _) = load(d.path());
        let run = |name: &str, extra: &str| {
            let s = skills.iter().find(|s| s.name == name).unwrap();
            let cmd = format!(
                "{} {extra}",
                run_command(s, &["bash".into()]).unwrap().unwrap()
            );
            std::process::Command::new("sh")
                .arg("-c")
                .arg(&cmd)
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .output()
                .unwrap()
        };
        let out = run("code-review", "HEAD~1");
        assert!(out.status.success() && !out.stdout.is_empty(), "{out:?}");
        // shell-scripting flags a broken script and passes a good one
        let bad = d.path().join("bad.sh");
        std::fs::write(&bad, "if then\n").unwrap();
        assert!(
            !run("shell-scripting", bad.to_str().unwrap())
                .status
                .success()
        );
        let good = d.path().join("good.py");
        std::fs::write(&good, "print('ok')\n").unwrap();
        let out = run("shell-scripting", good.to_str().unwrap());
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("ok: 1 files"),
            "{out:?}"
        );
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
        assert!(
            md.starts_with(
                "---\nname: run-tests\ndescription: \"Run tests, print failures\"\n---\n"
            ),
            "{md}"
        );
        assert!(
            md.contains("Run it with: `bash .claude/skills/run-tests/run.sh` [filter]"),
            "{md}"
        );
        assert!(out.join("run.sh").exists());
    }

    #[test]
    fn run_file_must_live_in_the_skill_dir() {
        let d = tempfile::tempdir().unwrap();
        for run in [
            "bash ../../x.sh",
            "bash /etc/hosts",
            "bash sub/run.sh",
            "bash ~/bin/t.sh",
        ] {
            let text = SAMPLE.replace("bash run.sh", run);
            assert_eq!(
                parse(&text, &d.path().join("run-tests"), false).unwrap_err(),
                "run must name a file in the skill's own directory",
                "{run}"
            );
        }
    }

    #[test]
    fn drafts_cannot_forge_frontmatter_lines() {
        let d = tempfile::tempdir().unwrap();
        let mut n = new("x");
        n.args = Some("a\nrun: bash /etc/hosts".into());
        assert!(write_draft(d.path(), &n, None, &interp()).is_err());
        let mut n = new("x");
        n.description = "d\r\nauthor: @someone".into();
        assert!(write_draft(d.path(), &n, None, &interp()).is_err());
    }

    #[test]
    fn export_never_overwrites_a_skill_it_did_not_write() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "skills/run-tests/SKILL.md", SAMPLE);
        put(d.path(), "skills/run-tests/run.sh", "echo ok");
        put(
            d.path(),
            "claude/run-tests/SKILL.md",
            "the user's own skill",
        );
        let (skills, _) = load(&d.path().join("skills"));
        assert!(export(&skills[0], &d.path().join("claude")).is_err());
        assert_eq!(
            std::fs::read_to_string(d.path().join("claude/run-tests/SKILL.md")).unwrap(),
            "the user's own skill"
        );
        // an earlier export of ours is updated
        let out = export(&skills[0], &d.path().join("fresh")).unwrap();
        assert!(export(&skills[0], &d.path().join("fresh")).is_ok());
        assert!(out.join("SKILL.md").exists());
    }

    #[test]
    fn approving_a_broken_draft_keeps_the_skill() {
        let d = tempfile::tempdir().unwrap();
        write_draft(d.path(), &new("greet"), None, &interp()).unwrap();
        approve(d.path(), "greet").unwrap();
        put(
            d.path(),
            ".drafts/greet/SKILL.md",
            "---\nname: greet\n---\nno description",
        );
        assert!(approve(d.path(), "greet").is_err());
        let (skills, _) = load(d.path());
        assert!(skills.iter().any(|s| s.name == "greet" && !s.draft));
    }

    #[test]
    fn run_command_quotes_paths() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("it's here").join("run-tests");
        put(&dir, "run.sh", "echo ok");
        let s = parse(SAMPLE, &dir, false).unwrap();
        let cmd = run_command(&s, &["bash".into()]).unwrap().unwrap();
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&cmd)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok", "{cmd}");
        assert_eq!(
            run_command(&s, &["python3".into()]).unwrap_err(),
            "interpreter bash is not allowed (skills.interpreters)"
        );
        std::fs::remove_file(dir.join("run.sh")).unwrap();
        assert_eq!(
            run_command(&s, &["bash".into()]).unwrap_err(),
            "script run.sh is missing"
        );
    }
}
