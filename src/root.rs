use std::path::{Path, PathBuf};

pub const ENV_VAR: &str = "XMCP_PROJECT";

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
    fn falls_back_to_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("x");
        fs::create_dir_all(&sub).unwrap();
        // tempdir lives under the system temp dir, which has no .git/.xmcp ancestors
        assert_eq!(resolve(None, None, &sub), sub);
    }
}
