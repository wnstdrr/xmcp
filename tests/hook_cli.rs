use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use xmcp::store::{AgentStatus, SessionKind, SessionState, Store};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/hooks/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// Run `xmcp hook` with `input` on stdin; returns (exit code, stdout).
fn hook(global: &Path, input: &str, extra_env: &[(&str, &str)]) -> (i32, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_xmcp"));
    cmd.arg("hook")
        .env("XMCP_GLOBAL_DB", global)
        .env("XMCP_CONFIG", global.with_file_name("no-config.toml"))
        .env_remove("XMCP_GLOBAL")
        .env_remove("XMCP_PROJECT")
        .env_remove("CLAUDE_PID");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
    )
}

#[test]
fn hook_records_a_session_silently() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    for f in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse-Bash",
        "PreToolUse-mcp__xmcp__memory_list",
        "Stop",
    ] {
        assert_eq!(hook(&g, &fixture(f), &[]), (0, String::new()), "{f}");
    }
    let s = Store::open_path(&g).unwrap();
    let sess = s.session("s-1").unwrap().unwrap();
    assert_eq!(sess.state, SessionState::Idle);
    assert_eq!(sess.action.as_deref(), Some("xmcp memory_list"));
    assert!(
        sess.task
            .unwrap()
            .starts_with("First run the shell command")
    );
    let kinds: Vec<_> = s
        .session_events_since(0, 50)
        .unwrap()
        .into_iter()
        .filter_map(|e| e.kind)
        .collect();
    use SessionKind::*;
    assert_eq!(kinds, vec![Start, Prompt, Tool, Tool, Read, Stop]);
}

#[test]
fn hook_records_crew_at_project_root_from_subdir() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("a/b")).unwrap();
    let g = dir.path().join("global.db");
    let input = fixture("SessionStart").replace("/r/proj", repo.join("a/b").to_str().unwrap());
    let (code, out) = hook(&g, &input, &[("CLAUDE_PID", "4242")]);
    assert_eq!((code, out.as_str()), (0, ""));
    let m = Store::open_path(&g)
        .unwrap()
        .crew_get("s-1")
        .unwrap()
        .unwrap();
    assert_eq!(
        m.project,
        std::fs::canonicalize(&repo).unwrap().to_string_lossy()
    );
    assert_eq!(m.claude_pid, Some(4242));
}

#[test]
fn hook_project_honors_xmcp_project() {
    let dir = tempfile::tempdir().unwrap();
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let g = dir.path().join("global.db");
    let (code, _) = hook(
        &g,
        &fixture("SessionStart"),
        &[("XMCP_PROJECT", other.to_str().unwrap())],
    );
    assert_eq!(code, 0);
    let m = Store::open_path(&g)
        .unwrap()
        .crew_get("s-1")
        .unwrap()
        .unwrap();
    assert_eq!(
        m.project,
        std::fs::canonicalize(&other).unwrap().to_string_lossy()
    );
}

#[test]
fn hook_survives_garbage_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    assert_eq!(hook(&g, "{ not json", &[]), (0, String::new()));
    assert!(!g.exists(), "junk input must not even create the DB");
}

#[test]
fn hook_respects_global_off() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    assert_eq!(
        hook(&g, &fixture("SessionStart"), &[("XMCP_GLOBAL", "0")]),
        (0, String::new())
    );
    assert!(!g.exists());
}

#[test]
fn hook_survives_unwritable_db() {
    assert_eq!(
        hook(
            Path::new("/dev/null/x/global.db"),
            &fixture("SessionStart"),
            &[]
        ),
        (0, String::new())
    );
}

#[test]
fn hooks_install_and_uninstall_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    let original =
        r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"other start"}]}]}}"#;
    std::fs::write(&settings, original).unwrap();
    let run = |action: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_xmcp"))
            .args(["hooks", action])
            .env("CLAUDE_SETTINGS", &settings)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(run("install").contains("updated"));
    assert!(run("install").contains("already up to date"));
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    let cmd = v["hooks"]["Stop"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(cmd.ends_with("/xmcp' hook || true"), "{cmd}");
    assert_eq!(v["hooks"]["SessionStart"].as_array().unwrap().len(), 2);
    assert!(run("uninstall").contains("updated"));
    let back: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(
        back,
        serde_json::from_str::<serde_json::Value>(original).unwrap()
    );
}

#[test]
fn hook_delivers_unread_once_on_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    // s-1 exists (cwd /r/proj); another agent broadcasts to its project
    assert_eq!(hook(&g, &fixture("SessionStart"), &[]).1, "");
    {
        let mut s = Store::open_path(&g).unwrap();
        let key = s.crew_get("s-1").unwrap().unwrap().project;
        s.crew_ensure("other111", &key, None).unwrap();
        s.msg_send(&key, Some("other111"), None, "deploy is frozen")
            .unwrap();
    }
    // tool calls don't deliver
    assert_eq!(hook(&g, &fixture("PreToolUse-Bash"), &[]).1, "");
    let (code, out) = hook(&g, &fixture("UserPromptSubmit"), &[]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
    assert!(
        v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("@other1 → all: deploy is frozen"),
        "{out}"
    );
    // delivered once
    assert_eq!(hook(&g, &fixture("UserPromptSubmit"), &[]).1, "");
}

#[test]
fn hook_honors_inject_budget_from_config() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, "[messages]\ninject_max_chars = 60\n").unwrap();
    hook(&g, &fixture("SessionStart"), &[]);
    Store::open_path(&g)
        .unwrap()
        .msg_send("/r/proj", None, Some("s1"), &"y".repeat(500))
        .unwrap();
    let (_, out) = hook(
        &g,
        &fixture("UserPromptSubmit"),
        &[("XMCP_CONFIG", cfg.to_str().unwrap())],
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let ctx = v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(ctx.chars().count() <= 60, "{ctx}");
}

#[test]
fn second_editor_is_denied_and_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let g = dir.path().join("global.db");
    let as_session = |f: &str, sid: &str| {
        fixture(f)
            .replace("/r/proj", repo.to_str().unwrap())
            .replace("\"s-1\"", &format!("\"{sid}\""))
    };
    hook(&g, &as_session("SessionStart", "aaaaaa11"), &[]);
    hook(&g, &as_session("SessionStart", "bbbbbb11"), &[]);
    assert_eq!(
        hook(&g, &as_session("PreToolUse-Edit", "aaaaaa11"), &[]).1,
        ""
    ); // a takes the lock
    let (code, out) = hook(&g, &as_session("PreToolUse-Edit", "bbbbbb11"), &[]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(
        v["hookSpecificOutput"]["permissionDecisionReason"],
        "src/a.rs locked by @aaaaaa; message them or work elsewhere"
    );
    let b = Store::open_path(&g)
        .unwrap()
        .crew_get("bbbbbb11")
        .unwrap()
        .unwrap();
    assert_eq!(b.status, AgentStatus::Blocked);
}

#[test]
fn spawned_agents_cannot_push_but_you_can() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    let push = fixture("PreToolUse-Bash").replace("echo hi", "git push origin main");
    hook(&g, &fixture("SessionStart"), &[]);
    assert_eq!(hook(&g, &push, &[]).1, ""); // hand-started session: allowed
    Store::open_path(&g)
        .unwrap()
        .crew_mark_spawned("s-1", None, None)
        .unwrap();
    let (_, out) = hook(&g, &push, &[]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["hookSpecificOutput"]["permissionDecisionReason"],
        "agents started by xmcp never push; commit with agent_finish and leave pushing to the user"
    );
}
