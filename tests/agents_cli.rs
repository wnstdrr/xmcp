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
