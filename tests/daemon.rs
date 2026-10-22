//! `xmcp -d`: the daemon that owns agents started by xmcp. Runs the fake
//! `claude` (tests/fixtures/fake_claude.py); never the real one, never ~/.xmcp.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use xmcp::store::{AgentStatus, CrewFilter, CrewMember, Store};

fn fake_claude() -> String {
    format!(
        "{}/tests/fixtures/fake_claude.py",
        env!("CARGO_MANIFEST_DIR")
    )
}

/// Config for a test daemon: quick idle exit, the fake claude, skills in `dir`;
/// `extra` holds more `[agents]` lines.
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
    let first = start_daemon(&d);
    let out = xmcp(&d).arg("--daemon").output().unwrap();
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).starts_with("daemon already running (pid "),
        "{out:?}"
    );
    drop(first);
}

/// A test daemon, killed when the test ends even if it panics (a leaked one
/// would keep its fake agents alive for `idle_close_secs`).
struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl std::ops::Deref for Daemon {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for Daemon {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

fn start_daemon_env(d: &TempDir, extra: &str, env: &[(&str, &str)]) -> Daemon {
    write_config(d.path(), extra);
    let mut c = xmcp(d);
    c.arg("-d");
    for (k, v) in env {
        c.env(k, v);
    }
    let child = Daemon(c.spawn().unwrap());
    wait_for(|| d.path().join("daemon.sock").exists());
    child
}

fn start_daemon_with(d: &TempDir, extra: &str) -> Daemon {
    start_daemon_env(d, extra, &[])
}

fn start_daemon(d: &TempDir) -> Daemon {
    start_daemon_with(d, "")
}

fn req_at(dir: &Path, v: Value) -> Value {
    serde_json::from_str(&raw_at(dir, &v.to_string())).unwrap()
}

fn req(d: &TempDir, v: Value) -> Value {
    req_at(d.path(), v)
}

fn store(d: &TempDir) -> Store {
    Store::open_path(&d.path().join("global.db")).unwrap()
}

fn crew(d: &TempDir, handle: &str) -> CrewMember {
    store(d).crew_by_handle(handle).unwrap().unwrap()
}

fn status(d: &TempDir, handle: &str) -> String {
    store(d)
        .crew_by_handle(handle)
        .unwrap()
        .map(|m| m.status.as_str().to_string())
        .unwrap_or_default()
}

fn crew_all(d: &TempDir) -> Vec<CrewMember> {
    store(d)
        .crew_list(&CrewFilter {
            all: true,
            ..Default::default()
        })
        .unwrap()
}

fn set_status(d: &TempDir, handle: &str, s: AgentStatus) {
    let id = crew(d, handle).session_id;
    store(d).crew_set_status(&id, s, None).unwrap();
}

/// (kind, text) of every recorded agent event, oldest first.
fn events(d: &TempDir) -> Vec<(String, String)> {
    store(d)
        .agent_events_since(0, 1000)
        .unwrap()
        .into_iter()
        .map(|(_, _, _, kind, text)| (kind, text.unwrap_or_default()))
        .collect()
}

fn list(d: &TempDir) -> Vec<Value> {
    req(d, json!({"op":"list"}))["data"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// A project directory for spawned agents (they run in it).
fn proj(d: &TempDir) -> String {
    let p = d.path().join("proj");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::canonicalize(&p)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn spawn_handle(d: &TempDir, task: &str) -> String {
    let r = req(
        d,
        json!({"op":"spawn","project":proj(d),"task":task,"parent":null,"ticket":null}),
    );
    r["data"]["handle"].as_str().expect("spawned").to_string()
}

fn daemon_term(child: &mut Child) {
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    wait_exit(child, Duration::from_secs(10)).expect("daemon stopped");
}

#[test]
fn spawn_send_and_status() {
    let d = tempfile::tempdir().unwrap();
    let _daemon = start_daemon(&d);
    let r = req(
        &d,
        json!({"op":"spawn","project":proj(&d),"task":"hello","parent":null,"ticket":"PREF-1"}),
    );
    let handle = r["data"]["handle"].as_str().unwrap().to_string();
    wait_for(|| status(&d, &handle) == "idle");
    req(&d, json!({"op":"send","handle":handle,"text":"again"}));
    wait_for(|| events(&d).iter().filter(|e| e.0 == "assistant").count() == 2);
    let m = crew(&d, &handle);
    assert!(
        m.spawned && m.ticket.as_deref() == Some("PREF-1") && m.depth == 1,
        "{m:?}"
    );
    assert_eq!(events(&d)[0], ("you".into(), "hello".into()));
}

#[test]
fn cap_holds_under_concurrent_spawns() {
    let d = tempfile::tempdir().unwrap();
    let _daemon = start_daemon_with(&d, "max_running = 2");
    let project = proj(&d);
    let replies: Vec<Value> = (0..4)
        .map(|i| {
            let (dir, project) = (d.path().to_path_buf(), project.clone());
            std::thread::spawn(move || {
                req_at(
                    &dir,
                    json!({"op":"spawn","project":project,"task":format!("t{i}"),"parent":null,"ticket":null}),
                )
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect();
    assert_eq!(
        replies.iter().filter(|r| r["ok"] == true).count(),
        2,
        "{replies:?}"
    );
    assert!(replies.iter().any(|r| {
        r["error"]
            .as_str()
            .unwrap_or("")
            .starts_with("agent cap reached: 2 running")
    }));
}

#[test]
fn spawn_fails_cleanly_when_claude_dies() {
    let d = tempfile::tempdir().unwrap();
    let _daemon = start_daemon_env(&d, "", &[("FAKE_MODE", "die")]);
    let r = req(
        &d,
        json!({"op":"spawn","project":proj(&d),"task":"x","parent":null,"ticket":null}),
    );
    assert_eq!(r["ok"], false);
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .starts_with("claude exited before starting"),
        "{r}"
    );
    assert!(
        crew_all(&d)
            .iter()
            .all(|m| m.status != AgentStatus::Starting)
    );
}

#[test]
fn done_and_idle_agents_are_closed_and_shutdown_ends_children() {
    let d = tempfile::tempdir().unwrap();
    let mut daemon = start_daemon_with(&d, "idle_close_secs = 2");
    let a = spawn_handle(&d, "a");
    let b = spawn_handle(&d, "b");
    wait_for(|| status(&d, &a) == "idle");
    set_status(&d, &a, AgentStatus::Done); // as agent_finish would
    wait_for(|| list(&d).iter().all(|x| x["handle"] != a.as_str())); // closed and reaped
    assert_eq!(status(&d, &a), "done");
    wait_for(|| status(&d, &b) == "ended"); // idle close after 2 s
    let c = spawn_handle(&d, "c");
    daemon_term(&mut daemon); // daemon_shutdown_ends_children
    assert_eq!(status(&d, &c), "ended");
}

#[test]
fn direct_message_wakes_an_idle_agent() {
    let d = tempfile::tempdir().unwrap();
    let _daemon = start_daemon(&d);
    let h = spawn_handle(&d, "first");
    wait_for(|| status(&d, &h) == "idle");
    let project = crew(&d, &h).project;
    let mut g = store(&d);
    g.msg_send(&project, None, Some(&h), "please rebase")
        .unwrap();
    g.msg_send(&project, None, None, "fyi broadcast").unwrap();
    wait_for(|| {
        events(&d)
            .iter()
            .any(|e| e.0 == "assistant" && e.1.contains("please rebase"))
    });
    assert!(!events(&d).iter().any(|e| e.1.contains("fyi broadcast"))); // broadcasts don't wake
}

#[test]
fn cli_spawn_starts_the_daemon_and_kill_stops_the_agent() {
    let d = tempfile::tempdir().unwrap(); // no daemon running yet
    let p = d.path().join("proj");
    std::fs::create_dir_all(p.join(".git")).unwrap();
    let out = xmcp(&d)
        .args([
            "agents",
            "-s",
            "say hi",
            "-t",
            "PREF-7",
            "-p",
            p.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(s.starts_with("started @"), "{s} {out:?}");
    let h = s.trim().trim_start_matches("started @").to_string();
    wait_for(|| status(&d, &h) == "idle");
    assert_eq!(crew(&d, &h).ticket.as_deref(), Some("PREF-7"));
    let out = xmcp(&d).args(["agents", "-k", &h]).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("killed @{h}")
    );
    wait_for(|| status(&d, &h) == "ended");
    assert_eq!(req(&d, json!({"op":"ping"}))["ok"], true); // daemon still up for others
}

#[test]
fn agents_run_in_their_own_project_whatever_the_daemon_had() {
    let d = tempfile::tempdir().unwrap();
    let _daemon = start_daemon_env(&d, "", &[("XMCP_PROJECT", "/somewhere/else")]);
    let h = spawn_handle(&d, "env?");
    wait_for(|| events(&d).iter().any(|e| e.0 == "assistant"));
    let said = events(&d)
        .into_iter()
        .find(|e| e.0 == "assistant")
        .unwrap()
        .1;
    assert_eq!(said, format!("echo: XMCP_PROJECT={}", proj(&d)));
    assert_eq!(crew(&d, &h).project, proj(&d));
}

#[test]
fn a_new_daemon_ends_the_agents_of_one_that_died() {
    let d = tempfile::tempdir().unwrap();
    let mut first = start_daemon(&d);
    let h = spawn_handle(&d, "hi");
    wait_for(|| status(&d, &h) == "idle");
    unsafe { libc::kill(first.id() as i32, libc::SIGKILL) };
    first.wait().unwrap();
    assert_eq!(status(&d, &h), "idle"); // nobody noticed yet
    let _second = start_daemon(&d);
    wait_for(|| status(&d, &h) == "ended");
    assert_eq!(crew(&d, &h).status_reason.as_deref(), Some("daemon died"));
}
