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
