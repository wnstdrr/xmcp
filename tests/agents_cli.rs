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
