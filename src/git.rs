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

/// Whether a shell command runs `git push`, however git's global options or
/// the surrounding command line are written.
pub fn is_push(command: &str) -> bool {
    command
        .replace("&&", "\n")
        .replace("||", "\n")
        .split(['\n', ';', '|', '&'])
        .any(segment_is_push)
}

fn segment_is_push(segment: &str) -> bool {
    let mut words = segment.split_whitespace().peekable();
    // `VAR=x git …`, `env VAR=x git …`
    while let Some(w) = words.peek() {
        if *w == "env" || (w.contains('=') && !w.starts_with('-')) {
            words.next();
        } else {
            break;
        }
    }
    let Some(cmd) = words.next() else {
        return false;
    };
    if cmd != "git" && !cmd.ends_with("/git") {
        return false;
    }
    while let Some(w) = words.next() {
        match w {
            "-C" | "-c" => {
                words.next();
            }
            _ if w.starts_with('-') => {}
            sub => return sub == "push",
        }
    }
    false
}

fn git(root: &Path, args: &[&str]) -> io::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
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
    let changed: Vec<&str> = paths
        .iter()
        .map(String::as_str)
        .filter(|p| listed.contains(*p))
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
    git(root, &commit)?;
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
        ] {
            assert!(is_push(yes), "{yes}");
        }
        for no in [
            "git log --grep push",
            "echo git push",
            "git status",
            "gitpush",
            "grep push file",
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
    fn commit_paths_reports_git_errors() {
        let d = tempfile::tempdir().unwrap(); // not a repo
        std::fs::write(d.path().join("a"), "x").unwrap();
        assert!(commit_paths(d.path(), &["a".into()], "t").is_err());
    }
}
