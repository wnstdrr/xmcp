use std::path::{Path, PathBuf};

pub const ENV_VAR: &str = "XMCP_PROJECT";
/// Set to `0` to turn off global activity (hook recording, agents, the dashboard).
pub const GLOBAL_ENV: &str = "XMCP_GLOBAL";
/// Overrides the global activity DB path.
pub const GLOBAL_DB_ENV: &str = "XMCP_GLOBAL_DB";

/// Path of the cross-project activity DB: `$XMCP_GLOBAL_DB`, else
/// `~/.xmcp/global.db`. `None` when disabled (`XMCP_GLOBAL=0`) or there's no home.
pub fn global_db(
    disable: Option<&str>,
    env_path: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if disable == Some("0") {
        return None;
    }
    env_path
        .map(Path::to_path_buf)
        .or_else(|| home.map(|h| h.join(".xmcp").join("global.db")))
}

/// [`global_db`] read from the process environment.
pub fn global_db_from_env() -> Option<PathBuf> {
    let disable = std::env::var(GLOBAL_ENV).ok();
    let path = std::env::var_os(GLOBAL_DB_ENV).map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    global_db(disable.as_deref(), path.as_deref(), home.as_deref())
}

/// Resolve the project root: `--project` > `$XMCP_PROJECT` > nearest
/// ancestor of `cwd` containing `.xmcp/` or `.git` > `cwd`.
pub fn resolve(flag: Option<&Path>, env: Option<&Path>, cwd: &Path) -> PathBuf {
    if let Some(p) = flag.or(env) {
        return p.to_path_buf();
    }
    cwd.ancestors()
        .find(|dir| dir.join(".xmcp").is_dir() || dir.join(".git").exists())
        .unwrap_or(cwd)
        .to_path_buf()
}

/// `p` with symlinks resolved, or as given if that fails.
pub fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// The key agents of one project share: the canonical project root
/// (`env` is `$XMCP_PROJECT`, honored as `serve` does).
pub fn project_key(env: Option<&Path>, cwd: &Path) -> String {
    canonical(&resolve(None, env, cwd))
        .to_string_lossy()
        .into_owned()
}

/// `file` (absolute, or relative to `cwd`) relative to the project `root`,
/// with `/` separators; `None` outside the root. Files that don't exist yet
/// resolve through their nearest existing directory.
pub fn rel_path(root: &Path, cwd: &Path, file: &str) -> Option<String> {
    use std::path::Component;
    let joined = cwd.join(file);
    let mut abs = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                abs.pop();
            }
            Component::CurDir => {}
            c => abs.push(c),
        }
    }
    let mut existing = abs.as_path();
    let mut rest = vec![];
    while !existing.exists() {
        rest.push(existing.file_name()?.to_owned());
        existing = existing.parent()?;
    }
    let mut full = std::fs::canonicalize(existing).ok()?;
    full.extend(rest.iter().rev());
    let rel = full.strip_prefix(canonical(root)).ok()?;
    let parts: Vec<_> = rel.iter().map(|p| p.to_string_lossy()).collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn global_db_defaults_under_home() {
        let got = global_db(None, None, Some(Path::new("/h")));
        assert_eq!(got, Some(PathBuf::from("/h/.xmcp/global.db")));
    }

    #[test]
    fn global_db_env_path_overrides_home() {
        let got = global_db(None, Some(Path::new("/t/g.db")), Some(Path::new("/h")));
        assert_eq!(got, Some(PathBuf::from("/t/g.db")));
    }

    #[test]
    fn global_db_disabled_or_homeless_is_none() {
        assert_eq!(
            global_db(Some("0"), Some(Path::new("/t/g.db")), Some(Path::new("/h"))),
            None
        );
        assert_eq!(global_db(None, None, None), None);
        assert!(global_db(Some("1"), None, Some(Path::new("/h"))).is_some());
    }

    #[test]
    fn flag_wins_over_env_and_cwd() {
        let got = resolve(
            Some(Path::new("/a")),
            Some(Path::new("/b")),
            Path::new("/c"),
        );
        assert_eq!(got, PathBuf::from("/a"));
    }

    #[test]
    fn env_wins_over_cwd() {
        let got = resolve(None, Some(Path::new("/b")), Path::new("/c"));
        assert_eq!(got, PathBuf::from("/b"));
    }

    #[test]
    fn finds_nearest_git_ancestor() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join(".git")).unwrap();
        let sub = tmp.path().join("a/b");
        fs::create_dir_all(&sub).unwrap();
        assert_eq!(resolve(None, None, &sub), tmp.path());
    }

    #[test]
    fn xmcp_dir_closer_than_git_wins() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join(".git")).unwrap();
        let inner = tmp.path().join("pkg");
        fs::create_dir_all(inner.join(".xmcp")).unwrap();
        let sub = inner.join("src");
        fs::create_dir_all(&sub).unwrap();
        assert_eq!(resolve(None, None, &sub), inner);
    }

    #[test]
    fn project_key_is_canonical_root_of_subdir() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(repo.join("a/b")).unwrap();
        assert_eq!(
            project_key(None, &repo.join("a/b")),
            canonical(&repo).to_string_lossy()
        );
        // $XMCP_PROJECT wins, as it does for `serve`
        let other = tmp.path().join("other");
        fs::create_dir_all(&other).unwrap();
        assert_eq!(
            project_key(Some(&other), &repo.join("a/b")),
            canonical(&other).to_string_lossy()
        );
        assert_eq!(
            canonical(Path::new("/no/such/dir")),
            Path::new("/no/such/dir")
        );
    }

    #[test]
    fn edit_paths_normalize_and_outside_is_unlocked() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/a.rs"), "").unwrap();
        let abs = repo.join("src/a.rs");
        assert_eq!(
            rel_path(&repo, &repo, abs.to_str().unwrap()).as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            rel_path(&repo, &repo.join("src"), "a.rs").as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            rel_path(&repo, &repo, "src/new/dir/b.rs").as_deref(),
            Some("src/new/dir/b.rs")
        ); // not created yet
        assert_eq!(
            rel_path(&repo, &repo, tmp.path().join("other.rs").to_str().unwrap()),
            None
        );
        assert_eq!(rel_path(&repo, &repo, "../escape.rs"), None);
    }

    #[test]
    fn falls_back_to_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("x");
        fs::create_dir_all(&sub).unwrap();
        // tempdir lives under the system temp dir, which has no .git/.xmcp ancestors
        assert_eq!(resolve(None, None, &sub), sub);
    }
}
