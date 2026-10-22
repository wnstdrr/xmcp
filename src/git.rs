//! Git for agent commits: message rules, ticket lookup, push detection, and
//! committing only an agent's own files.

use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;

/// The first match of `pattern` (e.g. `[A-Z]+-\d+`) in a branch name.
pub fn ticket_from_branch(branch: &str, pattern: &str) -> Option<String> {
    let re = regex::Regex::new(pattern).ok()?;
    re.find(branch).map(|m| m.as_str().to_string())
}

/// An agent commit message: `<TICKET> <title>`, a short subject, at most three
/// body lines, and no trailers.
pub fn commit_message(
    ticket: Option<&str>,
    title: &str,
    body: Option<&str>,
    subject_max: usize,
) -> Result<String, String> {
    let title = title.trim();
    if title.is_empty() || title.contains('\n') {
        return Err("commit title must be one non-empty line".into());
    }
    let subject = match ticket {
        Some(t) if !title.starts_with(t) => format!("{t} {title}"),
        _ => title.to_string(),
    };
    let n = subject.chars().count();
    if n > subject_max {
        return Err(format!(
            "commit subject is {n} characters; keep it to {subject_max}"
        ));
    }
    let lines: Vec<&str> = body
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() > 3 {
        return Err("commit body is at most 3 lines".into());
    }
    let trailer = regex::Regex::new(r"(?i)^[a-z][a-z-]*-by:").expect("valid regex");
    if lines.iter().any(|l| trailer.is_match(l)) {
        return Err("no trailers (Co-Authored-By, Signed-off-by, …) in agent commits".into());
    }
    Ok(if lines.is_empty() {
        subject
    } else {
        format!("{subject}\n\n{}", lines.join("\n"))
    })
}

/// Whether a shell command runs `git push`, however git's global options,
/// wrappers (`timeout`, `sudo`, `bash -c`, …) or the command line around it
/// are written. Aimed at accidental pushes, not at a determined bypass.
pub fn is_push(command: &str) -> bool {
    segments(command).iter().any(|w| words_are_push(w))
}

/// Commands split on `;`, `|`, `&` and newlines, each into words, honoring
/// quotes (removed from the words).
fn segments(command: &str) -> Vec<Vec<String>> {
    let (mut segs, mut words, mut word) = (vec![], vec![], String::new());
    let (mut in_word, mut quote) = (false, None);
    for c in command.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    in_word = true;
                }
                ';' | '|' | '&' | '\n' => {
                    if in_word {
                        words.push(std::mem::take(&mut word));
                        in_word = false;
                    }
                    if !words.is_empty() {
                        segs.push(std::mem::take(&mut words));
                    }
                }
                c if c.is_whitespace() => {
                    if in_word {
                        words.push(std::mem::take(&mut word));
                        in_word = false;
                    }
                }
                c => {
                    word.push(c);
                    in_word = true;
                }
            },
        }
    }
    if in_word {
        words.push(word);
    }
    if !words.is_empty() {
        segs.push(words);
    }
    segs
}

const WRAPPERS: [&str; 8] = [
    "env", "sudo", "command", "nohup", "time", "exec", "nice", "timeout",
];
const SHELLS: [&str; 4] = ["sh", "bash", "zsh", "dash"];
/// git global options whose value may be the next word.
const GIT_VALUE_OPTS: [&str; 5] = ["-C", "-c", "--git-dir", "--work-tree", "--namespace"];

fn words_are_push(words: &[String]) -> bool {
    let mut it = words.iter().map(String::as_str).peekable();
    // `VAR=x`, wrappers and their options, `timeout`'s duration
    while let Some(&w) = it.peek() {
        if WRAPPERS.contains(&w) {
            it.next();
            while it.peek().is_some_and(|o| o.starts_with('-')) {
                it.next();
            }
            if w == "timeout" {
                it.next();
            }
        } else if w.contains('=') && !w.starts_with('-') {
            it.next();
        } else {
            break;
        }
    }
    let Some(cmd) = it.next() else {
        return false;
    };
    let base = cmd.rsplit('/').next().unwrap_or(cmd);
    if SHELLS.contains(&base) {
        while let Some(w) = it.next() {
            if w == "-c" {
                return it.next().is_some_and(is_push);
            }
        }
        return false;
    }
    if base != "git" {
        return false;
    }
    while let Some(w) = it.next() {
        if GIT_VALUE_OPTS.contains(&w) {
            it.next();
        } else if !w.starts_with('-') {
            return w == "push";
        }
    }
    false
}

fn git(root: &Path, args: &[&str]) -> io::Result<String> {
    // Paths are file names, never patterns: `app/[id]/page.tsx` must not match `app/i/…`.
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_LITERAL_PATHSPECS", "1")
        .output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(io::Error::other(if err.is_empty() {
            format!("git {} failed", args.join(" "))
        } else {
            err
        }));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The checked-out branch, if any.
pub fn current_branch(root: &Path) -> Option<String> {
    let b = git(root, &["rev-parse", "--abbrev-ref", "HEAD"]).ok()?;
    Some(b.trim().to_string()).filter(|b| !b.is_empty())
}

/// Commit the changed ones of `paths` (relative to `root`) and nothing else:
/// other staged or modified files are left as they are. One commit at a time
/// per project (an `flock` on `.xmcp/commit.lock`). `None` if nothing changed.
pub fn commit_paths(root: &Path, paths: &[String], message: &str) -> io::Result<Option<String>> {
    let dir = root.join(".xmcp");
    std::fs::create_dir_all(&dir)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("commit.lock"))?;
    // SAFETY: flock on an open fd; released when `lock` is dropped.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if paths.is_empty() {
        return Ok(None);
    }
    let mut args = vec![
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--",
    ];
    args.extend(paths.iter().map(String::as_str));
    let status = git(root, &args)?;
    let mut listed = std::collections::HashSet::new();
    let mut entries = status.split('\0');
    while let Some(e) = entries.next() {
        if e.len() < 4 {
            continue;
        }
        if e.starts_with('R') || e.starts_with('C') {
            entries.next(); // the original path of a rename/copy
        }
        listed.insert(e[3..].to_string());
    }
    // Status lists paths from the repo top; `root` may be a subdirectory.
    let prefix = git(root, &["rev-parse", "--show-prefix"])?;
    let prefix = prefix.trim();
    let changed: Vec<&str> = paths
        .iter()
        .map(String::as_str)
        .filter(|p| listed.contains(&format!("{prefix}{p}")))
        .collect();
    if changed.is_empty() {
        return Ok(None);
    }
    let mut add = vec!["add", "-A", "--"];
    add.extend(&changed);
    git(root, &add)?;
    let (subject, body) = match message.split_once("\n\n") {
        Some((s, b)) => (s, Some(b)),
        None => (message, None),
    };
    let mut commit = vec!["commit", "-q", "-m", subject];
    if let Some(b) = body {
        commit.extend(["-m", b]);
    }
    commit.push("--");
    commit.extend(&changed);
    if let Err(e) = git(root, &commit) {
        // Leave the index as it was, so the user's next commit doesn't take these.
        let mut reset = vec!["reset", "-q", "--"];
        reset.extend(&changed);
        let _ = git(root, &reset);
        return Err(e);
    }
    let sha = git(root, &["rev-parse", "--short", "HEAD"])?;
    Ok(Some(sha.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    fn git(r: &TempDir, args: &[&str]) {
        let st = Command::new("git")
            .arg("-C")
            .arg(r.path())
            .args(args)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    fn git_out(r: &TempDir, args: &[&str]) -> String {
        let o = Command::new("git")
            .arg("-C")
            .arg(r.path())
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(o.stdout).unwrap()
    }

    fn repo() -> TempDir {
        let r = tempfile::tempdir().unwrap();
        git(&r, &["init", "-q"]);
        git(&r, &["config", "user.name", "T"]);
        git(&r, &["config", "user.email", "t@example.com"]);
        git(&r, &["config", "commit.gpgsign", "false"]);
        std::fs::write(r.path().join("README"), "x").unwrap();
        git(&r, &["add", "README"]);
        git(&r, &["commit", "-q", "-m", "init"]);
        r
    }

    #[test]
    fn messages_get_ticket_and_stay_short_without_trailers() {
        assert_eq!(
            commit_message(Some("PREF-322"), "Add lock table", None, 72).unwrap(),
            "PREF-322 Add lock table"
        );
        assert_eq!(
            commit_message(Some("PREF-322"), "PREF-322 Add lock table", None, 72).unwrap(),
            "PREF-322 Add lock table"
        );
        assert_eq!(
            commit_message(None, "Add x", Some("why\n\n because "), 72).unwrap(),
            "Add x\n\nwhy\nbecause"
        );
        assert!(commit_message(None, "a\nb", None, 72).is_err());
        assert!(commit_message(None, " ", None, 72).is_err());
        assert_eq!(
            commit_message(None, &"x".repeat(73), None, 72).unwrap_err(),
            "commit subject is 73 characters; keep it to 72"
        );
        assert!(commit_message(None, "t", Some("a\nb\nc\nd"), 72).is_err());
        assert!(commit_message(None, "t", Some("Co-Authored-By: Claude <x@y>"), 72).is_err());
        assert!(commit_message(None, "t", Some("signed-off-by: me"), 72).is_err());
    }

    #[test]
    fn ticket_comes_from_branch_name() {
        assert_eq!(
            ticket_from_branch("feat/PREF-322-locks", "[A-Z]+-\\d+").as_deref(),
            Some("PREF-322")
        );
        assert_eq!(ticket_from_branch("feat/agents", "[A-Z]+-\\d+"), None);
        assert_eq!(ticket_from_branch("x", "(["), None); // bad pattern
    }

    #[test]
    fn push_detection() {
        for yes in [
            "git push",
            "git push origin main",
            "cd x && git push",
            "git -C dir push",
            "git -c a=b push --force",
            "FOO=1 git push",
            "make; git  push",
            "timeout 60 git push",
            "nohup git push &",
            "sudo git push",
            "command git push",
            "time git push",
            "bash -c \"git push\"",
            "sh -c 'cd x && git push origin'",
            "git --git-dir .git push",
            "git -C \"dir with space\" push",
        ] {
            assert!(is_push(yes), "{yes}");
        }
        for no in [
            "git log --grep push",
            "echo git push",
            "git status",
            "gitpush",
            "grep push file",
            "git commit -m \"wip; git push later\"",
            "bash -c 'git status'",
        ] {
            assert!(!is_push(no), "{no}");
        }
    }

    #[test]
    fn commit_paths_commits_only_given_paths() {
        let r = repo();
        let w = |f: &str, t: &str| std::fs::write(r.path().join(f), t).unwrap();
        w("mine.rs", "new");
        w("yours.rs", "user work");
        git(&r, &["add", "yours.rs"]); // the user's staged change
        let sha = commit_paths(r.path(), &["mine.rs".into()], "PREF-1 Mine")
            .unwrap()
            .unwrap();
        assert_eq!(
            git_out(&r, &["show", "--name-only", "--format=%s", &sha]).trim(),
            "PREF-1 Mine\n\nmine.rs"
        );
        assert!(git_out(&r, &["status", "--porcelain"]).contains("A  yours.rs")); // still staged, not committed
        assert_eq!(
            commit_paths(r.path(), &["mine.rs".into()], "again").unwrap(),
            None
        ); // nothing changed
        assert!(current_branch(r.path()).is_some());
    }

    #[test]
    fn commit_paths_takes_names_literally() {
        let r = repo();
        std::fs::create_dir_all(r.path().join("app/i")).unwrap();
        std::fs::create_dir_all(r.path().join("app/[id]")).unwrap();
        std::fs::write(r.path().join("app/i/page.tsx"), "v1").unwrap();
        git(&r, &["add", "app/i/page.tsx"]);
        git(&r, &["commit", "-q", "-m", "user file"]);
        std::fs::write(r.path().join("app/i/page.tsx"), "user edit").unwrap();
        std::fs::write(r.path().join("app/[id]/page.tsx"), "agent").unwrap();
        let sha = commit_paths(r.path(), &["app/[id]/page.tsx".into()], "Route")
            .unwrap()
            .unwrap();
        assert_eq!(
            git_out(&r, &["show", "--name-only", "--format=", &sha]).trim(),
            "app/[id]/page.tsx"
        );
        assert!(git_out(&r, &["status", "--porcelain"]).contains(" M app/i/page.tsx"));
    }

    #[test]
    fn commit_paths_from_a_subdirectory_root() {
        let r = repo();
        let sub = r.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("mine.rs"), "x").unwrap();
        let sha = commit_paths(&sub, &["mine.rs".into()], "Sub").unwrap();
        let sha = sha.expect("committed");
        assert_eq!(
            git_out(&r, &["show", "--name-only", "--format=", &sha]).trim(),
            "sub/mine.rs"
        );
    }

    #[test]
    fn rejected_commit_leaves_nothing_staged() {
        let r = repo();
        let hook = r.path().join(".git/hooks/pre-commit");
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(r.path().join("mine.rs"), "x").unwrap();
        std::fs::write(r.path().join("README"), "changed").unwrap();
        assert!(commit_paths(r.path(), &["mine.rs".into(), "README".into()], "T").is_err());
        let st = git_out(&r, &["status", "--porcelain"]);
        assert!(
            st.contains("?? mine.rs") && st.contains(" M README"),
            "{st}"
        );
    }

    #[test]
    fn commit_paths_reports_git_errors() {
        let d = tempfile::tempdir().unwrap(); // not a repo
        std::fs::write(d.path().join("a"), "x").unwrap();
        assert!(commit_paths(d.path(), &["a".into()], "t").is_err());
    }
}
