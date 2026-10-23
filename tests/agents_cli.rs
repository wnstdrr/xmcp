use std::process::Command;
use xmcp::store::{AgentStatus, Store};

#[test]
fn agents_list_prints_handles_status_and_reason() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    {
        let mut s = Store::open_path(&g).unwrap();
        s.crew_ensure("abcdef12", "/r/alpha", None).unwrap();
        s.crew_set_status("abcdef12", AgentStatus::Blocked, Some("lock on src/a.rs"))
            .unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_xmcp"))
        .args(["agents", "-l", "-a"])
        .env("XMCP_GLOBAL_DB", &g)
        .env_remove("XMCP_GLOBAL")
        .output()
        .unwrap();
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success());
    assert!(
        s.contains("@abcdef")
            && s.contains("blocked")
            && s.contains("alpha")
            && s.contains("lock on src/a.rs"),
        "{s}"
    );
}

#[test]
fn short_project_flag_works_for_serve() {
    let out = Command::new(env!("CARGO_BIN_EXE_xmcp"))
        .args(["serve", "--help"])
        .output()
        .unwrap();
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("-p, --project"), "{s}");
}

#[test]
fn say_sends_direct_and_broadcast_as_user() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    let proj = dir.path().join("p");
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    let key = std::fs::canonicalize(&proj)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    Store::open_path(&g)
        .unwrap()
        .crew_ensure("abcdef12", &key, None)
        .unwrap();
    let say = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_xmcp"))
            .arg("say")
            .args(args)
            .env("XMCP_GLOBAL_DB", &g)
            .env_remove("XMCP_GLOBAL")
            .env_remove("XMCP_PROJECT")
            .output()
            .unwrap()
    };
    let o = say(&["@abcdef", "please", "rebase"]);
    assert!(
        String::from_utf8_lossy(&o.stdout).starts_with("sent #1 to @abcdef"),
        "{o:?}"
    );
    let o = say(&["-p", proj.to_str().unwrap(), "standup", "in", "5"]);
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("to all agents in p"),
        "{o:?}"
    );
    let unread = Store::open_path(&g)
        .unwrap()
        .msg_unread("abcdef12", 10)
        .unwrap();
    assert_eq!(
        unread
            .iter()
            .map(|m| (m.sender.clone(), m.body.as_str()))
            .collect::<Vec<_>>(),
        [(None, "please rebase"), (None, "standup in 5")]
    );
    let o = say(&["@nobody", "hi"]);
    assert!(!o.status.success());
}

#[test]
fn skills_cli_lists_reviews_and_approves() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let skills = dir.path().join("skills");
    std::fs::write(&cfg, format!("[skills]\ndir = \"{}\"\n", skills.display())).unwrap();
    xmcp::skills::write_draft(
        &skills,
        &xmcp::skills::NewSkill {
            name: "greet".into(),
            description: "say hi".into(),
            instructions: "go".into(),
            script: Some("echo hi".into()),
            interpreter: None,
            args: None,
        },
        Some("@abcdef"),
        &["bash".into()],
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_xmcp"))
            .arg("skills")
            .args(args)
            .env("XMCP_CONFIG", &cfg)
            .output()
            .unwrap()
    };
    let l = String::from_utf8(run(&[]).stdout).unwrap();
    assert!(
        l.contains("postgresql")
            && l.contains("drafts:")
            && l.contains("greet")
            && l.contains("by @abcdef"),
        "{l}"
    );
    let s = String::from_utf8(run(&["-s", "greet"]).stdout).unwrap();
    assert!(
        s.contains("name: greet") && s.contains("--- run.sh ---\necho hi"),
        "{s}"
    );
    assert_eq!(
        String::from_utf8(run(&["-a", "greet"]).stdout)
            .unwrap()
            .trim(),
        "approved greet"
    );
    assert!(!run(&["-a", "greet"]).status.success()); // no draft left
    let p = dir.path().join("proj");
    std::fs::create_dir_all(p.join(".git")).unwrap();
    let e = String::from_utf8(run(&["-e", "greet", "-p", p.to_str().unwrap()]).stdout).unwrap();
    assert!(
        e.starts_with("exported to ") && p.join(".claude/skills/greet/SKILL.md").exists(),
        "{e}"
    );
}

#[test]
fn approvals_cli_lists_and_decides() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    {
        let mut s = Store::open_path(&g).unwrap();
        s.crew_ensure("abcdef12", "/r/p", None).unwrap();
        s.approval_request(
            "abcdef12",
            "Write",
            &serde_json::json!({"file_path": "a.txt", "content": "hi"}),
        )
        .unwrap();
    }
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_xmcp"))
            .arg("approvals")
            .args(args)
            .env("XMCP_GLOBAL_DB", &g)
            .env_remove("XMCP_GLOBAL")
            .output()
            .unwrap()
    };
    let l = String::from_utf8(run(&[]).stdout).unwrap();
    assert!(l.starts_with("#1 @abcdef Write "), "{l}");
    assert_eq!(
        String::from_utf8(run(&["-a", "1"]).stdout).unwrap().trim(),
        "allowed #1"
    );
    let again = run(&["-a", "1"]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("approval 1 is already allowed"));
    assert_eq!(
        String::from_utf8(run(&[]).stdout).unwrap().trim(),
        "no pending approvals"
    );
}

#[test]
fn view_subcommand_is_gone_and_help_mentions_no_viewer() {
    let out = Command::new(env!("CARGO_BIN_EXE_xmcp"))
        .arg("view")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let help = String::from_utf8(
        Command::new(env!("CARGO_BIN_EXE_xmcp"))
            .arg("--help")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(
        !help.contains("xmcp-view") && !help.to_lowercase().contains("game of life"),
        "{help}"
    );
}

#[test]
fn tui_help_lists_its_flags() {
    let out = Command::new(env!("CARGO_BIN_EXE_xmcp"))
        .args(["tui", "--help"])
        .output()
        .unwrap();
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(
        s.contains("-H, --headless") && s.contains("-p, --project"),
        "{s}"
    );
}

#[test]
fn headless_prints_new_activity_and_takes_commands() {
    use std::io::Write;
    use std::process::Stdio;
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    Store::open_path(&g)
        .unwrap()
        .crew_ensure("abcdef12", "/r/p", None)
        .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_xmcp"))
        .args(["tui", "-H"])
        .env("XMCP_GLOBAL_DB", &g)
        .env("XMCP_CONFIG", dir.path().join("none.toml"))
        .env("XMCP_DAEMON_SOCK", dir.path().join("d.sock"))
        .env_remove("XMCP_GLOBAL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(700));
    Store::open_path(&g)
        .unwrap()
        .msg_send("/r/p", Some("abcdef12"), None, "deploy is frozen")
        .unwrap();
    writeln!(child.stdin.as_mut().unwrap(), "@abcdef rebase please").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    drop(child.stdin.take());
    let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    assert!(out.contains("@abcdef → all: deploy is frozen"), "{out}");
    assert!(out.contains("sent to @abcdef"), "{out}");
    assert!(out.contains("user → @abcdef: rebase please"), "{out}");
}

#[test]
fn headless_starts_by_listing_what_needs_you() {
    let dir = tempfile::tempdir().unwrap();
    let g = dir.path().join("global.db");
    {
        let mut s = Store::open_path(&g).unwrap();
        s.crew_ensure("abcdef12", "/r/p", None).unwrap();
        s.approval_request("abcdef12", "Write", &serde_json::json!({"file_path": "a"}))
            .unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_xmcp"))
        .args(["tui", "-H"])
        .env("XMCP_GLOBAL_DB", &g)
        .env("XMCP_CONFIG", dir.path().join("none.toml"))
        .env_remove("XMCP_GLOBAL")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("needs you: #1 @abcdef Write"), "{s}");
}
