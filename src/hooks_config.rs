//! `xmcp hooks install|uninstall`: merge xmcp's hook entries into Claude Code's
//! settings.json without disturbing anything else.

use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const EVENTS: [&str; 6] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "Notification",
    "Stop",
    "SessionEnd",
];
/// Overrides the settings file path (tests use it).
pub const SETTINGS_ENV: &str = "CLAUDE_SETTINGS";

/// `~/.claude/settings.json`, or `$CLAUDE_SETTINGS`.
pub fn settings_path() -> Option<PathBuf> {
    std::env::var_os(SETTINGS_ENV)
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude/settings.json"))
        })
}

/// The hook command for this binary: always single-quoted, and `|| true` so a
/// missing or older binary can never exit 2, which Claude Code treats as "block".
pub fn hook_command(exe: &Path) -> String {
    format!(
        "'{}' hook || true",
        exe.to_string_lossy().replace('\'', r"'\''")
    )
}

/// Whether `cmd` runs xmcp's hook: `<path ending in /xmcp> hook`, optionally
/// single-quoted and/or followed by `|| true`.
fn is_xmcp_command(cmd: &str) -> bool {
    let cmd = cmd.trim();
    let cmd = cmd.strip_suffix("|| true").map_or(cmd, str::trim_end);
    let Some(exe) = cmd.strip_suffix(" hook") else {
        return false;
    };
    let exe = exe.trim();
    let exe = match exe.strip_prefix('\'').and_then(|e| e.strip_suffix('\'')) {
        Some(inner) => inner.replace(r"'\''", "'"),
        None => exe.to_string(),
    };
    Path::new(&exe).file_name().is_some_and(|n| n == "xmcp")
}

/// Add an xmcp entry under each event that lacks one, and point existing xmcp
/// entries at `command`. Returns whether anything changed.
pub fn install(settings: &mut Value, command: &str) -> anyhow::Result<bool> {
    let Some(root) = settings.as_object_mut() else {
        bail!("settings is not a JSON object")
    };
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else {
        bail!("\"hooks\" is not a JSON object")
    };
    let mut changed = false;
    for ev in EVENTS {
        let list = hooks.entry(ev).or_insert_with(|| json!([]));
        let Some(list) = list.as_array_mut() else {
            bail!("hooks.{ev} is not an array")
        };
        let mut found = false;
        for h in list
            .iter_mut()
            .filter_map(|e| e["hooks"].as_array_mut())
            .flatten()
        {
            if h["command"].as_str().is_some_and(is_xmcp_command) {
                found = true;
                if h["command"] != command {
                    h["command"] = json!(command);
                    changed = true;
                }
            }
        }
        if found {
            continue;
        }
        let mut entry = json!({ "hooks": [{ "type": "command", "command": command }] });
        if ev == "PreToolUse" {
            entry["matcher"] = json!("*");
        }
        list.push(entry);
        changed = true;
    }
    Ok(changed)
}

/// Remove xmcp entries; drop events left empty. Returns whether anything changed.
pub fn uninstall(settings: &mut Value) -> bool {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return false;
    };
    let mut changed = false;
    for ev in EVENTS {
        if let Some(list) = hooks.get_mut(ev).and_then(Value::as_array_mut) {
            // Remove only xmcp's hook objects; drop an entry only once it's empty.
            for hs in list.iter_mut().filter_map(|e| e["hooks"].as_array_mut()) {
                let before = hs.len();
                hs.retain(|h| !h["command"].as_str().is_some_and(is_xmcp_command));
                changed |= hs.len() != before;
            }
            let before = list.len();
            list.retain(|e| e["hooks"].as_array().is_none_or(|hs| !hs.is_empty()));
            if list.is_empty() && before > 0 {
                hooks.remove(ev);
            }
        }
    }
    changed
}

/// Apply `edit` to the settings file: refuses invalid JSON, backs up before writing.
pub fn edit_file(
    path: &Path,
    edit: impl FnOnce(&mut Value) -> anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    let mut settings = if path.exists() {
        let raw =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&raw)
            .with_context(|| format!("{} is not valid JSON; left untouched", path.display()))?
    } else {
        json!({})
    };
    if !edit(&mut settings)? {
        return Ok(false);
    }
    if path.exists() {
        std::fs::copy(path, path.with_extension("json.bak"))?;
    } else if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(&settings)? + "\n")?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: &str = "'/Users/cc/.cargo/bin/xmcp' hook || true";

    fn existing() -> Value {
        json!({
            "model": "opus",
            "hooks": {
                "SessionStart": [{ "hooks": [{ "type": "command", "command": "superpowers start" }] }],
                "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "other prompt-hook" }] }]
            }
        })
    }

    fn commands(v: &Value, ev: &str) -> Vec<String> {
        v["hooks"][ev]
            .as_array()
            .map(|l| {
                l.iter()
                    .flat_map(|e| {
                        e["hooks"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|h| h["command"].as_str().unwrap().to_string())
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn install_merges_alongside_existing_hooks() {
        let mut s = existing();
        assert!(install(&mut s, CMD).unwrap());
        assert_eq!(commands(&s, "SessionStart"), vec!["superpowers start", CMD]);
        assert_eq!(
            commands(&s, "UserPromptSubmit"),
            vec!["other prompt-hook", CMD]
        );
        for ev in ["PreToolUse", "Stop", "SessionEnd"] {
            assert_eq!(commands(&s, ev), vec![CMD], "{ev}");
        }
        assert_eq!(s["hooks"]["PreToolUse"][0]["matcher"], "*");
        assert!(s["hooks"]["Stop"][0].get("matcher").is_none());
        assert_eq!(s["model"], "opus");
    }

    #[test]
    fn install_covers_notification() {
        let mut s = existing();
        install(&mut s, CMD).unwrap();
        assert_eq!(commands(&s, "Notification"), vec![CMD]);
    }

    #[test]
    fn install_twice_is_a_no_op() {
        let mut s = existing();
        install(&mut s, CMD).unwrap();
        let once = s.clone();
        assert!(!install(&mut s, CMD).unwrap());
        assert_eq!(s, once);
    }

    #[test]
    fn uninstall_removes_only_xmcp_entries() {
        let mut s = existing();
        install(&mut s, CMD).unwrap();
        assert!(uninstall(&mut s));
        assert_eq!(s, existing());
        assert!(!uninstall(&mut s));
    }

    #[test]
    fn uninstall_keeps_other_hooks_sharing_an_entry() {
        let mut s = json!({"hooks": {"Stop": [{"hooks": [
            {"type": "command", "command": "my-notify"},
            {"type": "command", "command": CMD}
        ]}]}});
        assert!(uninstall(&mut s));
        assert_eq!(commands(&s, "Stop"), vec!["my-notify"]);
    }

    #[test]
    fn lookalike_commands_are_not_xmcp() {
        let mut s = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "~/xmcp-tools/notify hook"}]}]}});
        install(&mut s, CMD).unwrap();
        assert_eq!(commands(&s, "Stop"), vec!["~/xmcp-tools/notify hook", CMD]);
        uninstall(&mut s);
        assert_eq!(commands(&s, "Stop"), vec!["~/xmcp-tools/notify hook"]);
    }

    #[test]
    fn rejects_non_object_shapes() {
        assert!(install(&mut json!([]), CMD).is_err());
        assert!(install(&mut json!({"hooks": []}), CMD).is_err());
        assert!(install(&mut json!({"hooks": {"Stop": {}}}), CMD).is_err());
    }

    #[test]
    fn hook_command_is_quoted_and_never_fails() {
        assert_eq!(
            hook_command(Path::new("/usr/local/bin/xmcp")),
            "'/usr/local/bin/xmcp' hook || true"
        );
        assert_eq!(
            hook_command(Path::new("/it's/xmcp")),
            r"'/it'\''s/xmcp' hook || true"
        );
        // An older binary without `hook`, or a missing one, must not exit 2 (= "block").
        for exe in ["/nonexistent/xmcp", "/(odd);path|/xmcp"] {
            let st = std::process::Command::new("sh")
                .arg("-c")
                .arg(hook_command(Path::new(exe)))
                .status()
                .unwrap();
            assert_eq!(st.code(), Some(0), "{exe}");
        }
    }

    #[test]
    fn install_upgrades_an_older_xmcp_command() {
        let mut s = existing();
        install(&mut s, "/old/bin/xmcp hook").unwrap();
        assert!(install(&mut s, CMD).unwrap());
        for ev in EVENTS {
            assert_eq!(
                commands(&s, ev)
                    .iter()
                    .filter(|c| c.contains("xmcp"))
                    .collect::<Vec<_>>(),
                vec![CMD],
                "{ev}"
            );
        }
    }

    #[test]
    fn edit_file_backs_up_and_refuses_bad_json() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(&p, existing().to_string()).unwrap();
        assert!(edit_file(&p, |s| install(s, CMD)).unwrap());
        let bak: Value =
            serde_json::from_str(&std::fs::read_to_string(p.with_extension("json.bak")).unwrap())
                .unwrap();
        assert_eq!(bak, existing());
        assert!(!edit_file(&p, |s| install(s, CMD)).unwrap());

        std::fs::write(&p, "{ nope").unwrap();
        assert!(edit_file(&p, |s| install(s, CMD)).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{ nope");
    }

    #[test]
    fn edit_file_creates_missing_settings() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join(".claude/settings.json");
        assert!(edit_file(&p, |s| install(s, CMD)).unwrap());
        let s: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(commands(&s, "Stop"), vec![CMD]);
    }
}
