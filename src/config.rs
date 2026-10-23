//! `~/.xmcp/config.toml`: agent, message, lock and skill settings.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Overrides the config file path.
pub const CONFIG_ENV: &str = "XMCP_CONFIG";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub agents: Agents,
    pub commits: Commits,
    pub locks: Locks,
    pub messages: Messages,
    pub approval: Approval,
    pub skills: Skills,
    pub daemon: Daemon,
    pub stream: Stream,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Agents {
    /// Spawned agents running at once, across all projects.
    pub max_running: u32,
    /// How deep agents may spawn agents.
    pub max_depth: u32,
    pub claude_bin: String,
    /// Empty: Claude Code's default.
    pub model: String,
    /// An idle spawned agent is closed after this long without input.
    pub idle_close_secs: u64,
}

impl Default for Agents {
    fn default() -> Self {
        Agents {
            max_running: 8,
            max_depth: 2,
            claude_bin: "claude".into(),
            model: String::new(),
            idle_close_secs: 1800,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Commits {
    pub subject_max: usize,
    /// Ticket keys like `PREF-322`.
    pub ticket_pattern: String,
}

impl Default for Commits {
    fn default() -> Self {
        Commits {
            subject_max: 72,
            ticket_pattern: "[A-Z]+-\\d+".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Locks {
    /// A lock is dropped this long after its holder's last activity.
    pub stale_secs: u64,
}

impl Default for Locks {
    fn default() -> Self {
        Locks { stale_secs: 900 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Messages {
    /// Most characters the hook adds to Claude's context per prompt.
    pub inject_max_chars: usize,
    /// Broadcasts wake idle spawned agents too (not just direct messages).
    pub broadcast_wakes: bool,
}

impl Default for Messages {
    fn default() -> Self {
        Messages {
            inject_max_chars: 4000,
            broadcast_wakes: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Approval {
    /// An unanswered permission prompt is denied after this long.
    pub timeout_secs: u64,
}

impl Default for Approval {
    fn default() -> Self {
        Approval { timeout_secs: 600 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Skills {
    pub dir: String,
    pub interpreters: Vec<String>,
}

impl Default for Skills {
    fn default() -> Self {
        Skills {
            dir: "~/.xmcp/skills".into(),
            interpreters: vec!["bash".into(), "python3".into()],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Daemon {
    /// Exit after this long with no agents and no requests.
    pub idle_exit_secs: u64,
}

impl Default for Daemon {
    fn default() -> Self {
        Daemon {
            idle_exit_secs: 300,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stream {
    /// Stream partial tokens from spawned agents.
    pub partial: bool,
}

impl Default for Stream {
    fn default() -> Self {
        Stream { partial: true }
    }
}

/// `$XMCP_CONFIG`, else `~/.xmcp/config.toml`.
pub fn config_path() -> Option<PathBuf> {
    std::env::var_os(CONFIG_ENV).map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".xmcp").join("config.toml"))
    })
}

/// Settings from `path`. A missing file gives defaults; an unreadable or
/// malformed one gives defaults plus a warning to show.
pub fn load(path: &Path) -> (Config, Option<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Config::default(), None),
        Err(e) => return (Config::default(), Some(format!("{}: {e}", path.display()))),
    };
    match toml::from_str(&text) {
        Ok(c) => (c, None),
        Err(e) => (Config::default(), Some(format!("{}: {e}", path.display()))),
    }
}

/// Write `cfg` to `path` (atomically: a temp file, then a rename). Comments in
/// a hand-written file are not kept.
pub fn save(path: &Path, cfg: &Config) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = toml::to_string_pretty(cfg).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// [`load`] from [`config_path`]; a warning goes to stderr.
pub fn load_default() -> Config {
    let Some(path) = config_path() else {
        return Config::default();
    };
    let (c, problem) = load(&path);
    if let Some(p) = problem {
        eprintln!("xmcp: {p}");
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_then_load_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub/config.toml");
        let mut c = Config::default();
        c.agents.max_running = 3;
        c.skills.interpreters.push("node".into());
        save(&p, &c).unwrap();
        assert_eq!(load(&p), (c, None));
    }

    #[test]
    fn defaults_match_spec() {
        let c = Config::default();
        assert_eq!(
            (
                c.agents.max_running,
                c.agents.max_depth,
                c.agents.idle_close_secs
            ),
            (8, 2, 1800)
        );
        assert_eq!(
            (c.messages.inject_max_chars, c.messages.broadcast_wakes),
            (4000, false)
        );
        assert_eq!(
            (
                c.locks.stale_secs,
                c.approval.timeout_secs,
                c.daemon.idle_exit_secs
            ),
            (900, 600, 300)
        );
        assert_eq!(c.skills.interpreters, ["bash", "python3"]);
        assert_eq!(
            (c.commits.subject_max, c.commits.ticket_pattern.as_str()),
            (72, "[A-Z]+-\\d+")
        );
    }

    #[test]
    fn partial_file_overrides_only_its_keys() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(
            &p,
            "[messages]\ninject_max_chars = 100\n[agents]\nmax_running = 3\n",
        )
        .unwrap();
        let (c, problem) = load(&p);
        assert_eq!(problem, None);
        assert_eq!(
            (
                c.messages.inject_max_chars,
                c.agents.max_running,
                c.agents.max_depth
            ),
            (100, 3, 2)
        );
    }

    #[test]
    fn missing_file_is_defaults_and_bad_file_warns() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load(&d.path().join("nope.toml")), (Config::default(), None));
        let p = d.path().join("bad.toml");
        std::fs::write(&p, "[messages\n").unwrap();
        let (c, problem) = load(&p);
        assert_eq!(c, Config::default());
        assert!(problem.unwrap().contains("bad.toml"));
    }
}
