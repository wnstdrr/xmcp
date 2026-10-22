//! `xmcp -d`: the daemon that owns agents started by xmcp. Runs the fake
//! `claude` (tests/fixtures/fake_claude.py); never the real one, never ~/.xmcp.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn fake_claude() -> String {
    format!(
        "{}/tests/fixtures/fake_claude.py",
        env!("CARGO_MANIFEST_DIR")
    )
}

/// Config for a test daemon: quick idle exit, the fake claude, skills in `dir`.
fn write_config(dir: &Path, extra: &str) {
    let cfg = format!(
        "[daemon]\nidle_exit_secs = 2\n[agents]\nclaude_bin = \"{}\"\n{extra}\n[skills]\ndir = \"{}\"\n",
        fake_claude(),
        dir.join("skills").display()
    );
    std::fs::write(dir.join("config.toml"), cfg).unwrap();
}

fn xmcp(d: &TempDir) -> Command {
    let p = d.path();
    if !p.join("config.toml").exists() {
        write_config(p, "");
    }
    let mut c = Command::new(env!("CARGO_BIN_EXE_xmcp"));
    c.env("XMCP_DAEMON_SOCK", p.join("daemon.sock"))
        .env("XMCP_GLOBAL_DB", p.join("global.db"))
        .env("XMCP_CONFIG", p.join("config.toml"))
        .env("XMCP_AGENT_LOGS", p.join("logs"))
        .env_remove("XMCP_GLOBAL")
        .env_remove("XMCP_PROJECT")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("CLAUDE_PID")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    c
}

fn wait_for(mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_exit(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Some(st) = child.try_wait().unwrap() {
            return Some(st);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Send one request line to the daemon; return its reply line.
fn raw_at(dir: &Path, line: &str) -> String {
    let mut s = UnixStream::connect(dir.join("daemon.sock")).unwrap();
    writeln!(s, "{line}").unwrap();
    let mut reply = String::new();
    BufReader::new(s).read_line(&mut reply).unwrap();
    reply
}

fn raw(d: &TempDir, line: &str) -> String {
    raw_at(d.path(), line)
}

#[test]
fn daemon_answers_ping_and_exits_when_idle() {
    let d = tempfile::tempdir().unwrap();
    let mut child = xmcp(&d).arg("-d").spawn().unwrap();
    wait_for(|| d.path().join("daemon.sock").exists());
    assert!(raw(&d, r#"{"op":"ping"}"#).contains("\"ok\":true"));
    assert!(raw(&d, r#"{"op":"nope"}"#).contains("\"ok\":false"));
    let st = wait_exit(&mut child, Duration::from_secs(8)); // idle_exit_secs = 2
    assert!(st.expect("daemon exited").success());
    assert!(!d.path().join("daemon.sock").exists());
}

#[test]
fn second_daemon_exits() {
    let d = tempfile::tempdir().unwrap();
    let mut first = xmcp(&d).arg("-d").spawn().unwrap();
    wait_for(|| d.path().join("daemon.sock").exists());
    let out = xmcp(&d).arg("--daemon").output().unwrap();
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).starts_with("daemon already running (pid "),
        "{out:?}"
    );
    first.kill().unwrap();
}
