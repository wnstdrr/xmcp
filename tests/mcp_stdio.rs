use rmcp::{
    RoleClient, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation,
    },
    service::RunningService,
    transport::{ConfigureCommandExt, TokioChildProcess},
};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use xmcp::store::{AgentStatus, EventKind, Store};

type Client = RunningService<RoleClient, ClientConfig>;

async fn connect(root: &Path, name: &str) -> Client {
    connect_env(root, &root.join(".xmcp/global.db"), name, &[]).await
}

/// Spawn `xmcp serve` with its own global DB and no inherited Claude Code identity;
/// `env` is applied last (`None` removes the variable).
async fn connect_env(
    root: &Path,
    global: &Path,
    name: &str,
    env: &[(&str, Option<&str>)],
) -> Client {
    // Skills go under the test dir, never ~/.xmcp/skills.
    let cfg = global.with_extension("toml");
    if !cfg.exists() {
        let skills = global.parent().unwrap().join("skills");
        std::fs::create_dir_all(global.parent().unwrap()).unwrap();
        let fake = format!(
            "{}/tests/fixtures/fake_claude.py",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::write(
            &cfg,
            format!(
                "[skills]\ndir = \"{}\"\n[agents]\nclaude_bin = \"{fake}\"\nidle_close_secs = 2\n[daemon]\nidle_exit_secs = 2\n",
                skills.display()
            ),
        )
        .unwrap();
    }
    let cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_xmcp")).configure(|c| {
        c.arg("serve")
            .arg("--project")
            .arg(root)
            .env("XMCP_GLOBAL_DB", global)
            .env("XMCP_CONFIG", global.with_extension("toml"))
            .env("XMCP_DAEMON_SOCK", global.with_file_name("daemon.sock"))
            .env("XMCP_AGENT_LOGS", global.with_file_name("agent-logs"))
            .env_remove("XMCP_PROJECT")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("CLAUDE_PID")
            .env_remove("XMCP_GLOBAL");
        for (k, v) in env {
            match v {
                Some(v) => c.env(k, v),
                None => c.env_remove(k),
            };
        }
    });
    let transport = TokioChildProcess::new(cmd).unwrap();
    let info = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new(name, "0.0.0"),
    );
    info.serve(transport).await.unwrap()
}

/// A tempdir with an empty project at `proj` and the global DB at `global.db`.
fn proj_dir() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let g = dir.path().join("global.db");
    (dir, proj, g)
}

async fn call(c: &Client, tool: &'static str, args: Value) -> CallToolResult {
    let mut p = CallToolRequestParams::new(tool);
    if let Value::Object(m) = args {
        p = p.with_arguments(m);
    }
    c.call_tool(p).await.unwrap()
}

fn text(r: &CallToolResult) -> String {
    r.content[0].as_text().unwrap().text.clone()
}

fn json_of(r: &CallToolResult) -> Value {
    assert_eq!(r.is_error, Some(false), "tool errored: {}", text(r));
    serde_json::from_str(&text(r)).unwrap()
}

fn kinds(root: &Path) -> Vec<EventKind> {
    let s = Store::open(root).unwrap();
    s.events_since(0, 1000)
        .unwrap()
        .into_iter()
        .filter_map(|e| e.kind)
        .collect()
}

#[tokio::test]
async fn tools_roundtrip_and_log_events() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path(), "agent-a").await;

    let names: Vec<String> = c
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    for n in [
        "memory_write",
        "memory_get",
        "memory_list",
        "memory_search",
        "agent_list",
        "agent_status",
        "msg_send",
        "msg_inbox",
        "lock_acquire",
        "lock_release",
        "lock_list",
        "agent_finish",
        "skill_list",
        "skill_get",
        "skill_write",
        "skill_export",
        "agent_spawn",
        "approve",
    ] {
        assert!(names.contains(&n.to_string()), "missing {n}");
    }

    let w = json_of(
        &call(
            &c,
            "memory_write",
            json!({"kind":"decision","title":"Use SQLite","body":"WAL mode, FTS5","tags":["db"]}),
        )
        .await,
    );
    let id = w["id"].as_i64().unwrap();
    let got = json_of(&call(&c, "memory_get", json!({"id": id})).await);
    assert_eq!(got["title"], "Use SQLite");
    assert_eq!(got["tags"], json!(["db"]));
    let list = json_of(&call(&c, "memory_list", json!({})).await);
    assert_eq!(list.as_array().unwrap().len(), 1);
    let hits = json_of(&call(&c, "memory_search", json!({"query":"fts5"})).await);
    assert_eq!(hits[0]["id"], id);

    let s = Store::open(dir.path()).unwrap();
    let agents = s.connected_agents().unwrap();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].name, "agent-a");
    assert_eq!(got["agent_id"], agents[0].id);
    drop(s);

    c.cancel().await.unwrap();
    // server notices EOF and records the disconnect
    for _ in 0..50 {
        if kinds(dir.path()).last() == Some(&EventKind::Disconnect) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        kinds(dir.path()),
        vec![
            EventKind::Connect,
            EventKind::Write,
            EventKind::Read,
            EventKind::List,
            EventKind::Search,
            EventKind::Disconnect
        ]
    );
}

#[tokio::test]
async fn bad_input_is_tool_error_not_protocol_error() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path(), "agent-b").await;
    let cases = [
        (
            "memory_write",
            json!({"kind":"todo","title":"t","body":"b"}),
            "unknown variant `todo`",
        ),
        (
            "memory_write",
            json!({"kind":"note","title":"t","body":"b","id":42}),
            "not found",
        ),
        ("memory_get", json!({"id": 42}), "not found"),
        ("memory_search", json!({"query":"  "}), "must not be empty"),
        (
            "memory_list",
            json!({"kind":"todo"}),
            "unknown variant `todo`",
        ),
        (
            "memory_write",
            json!({"kind":"note"}),
            "missing field `title`",
        ),
        ("memory_get", json!({}), "missing field `id`"),
    ];
    for (tool, args, needle) in cases {
        let r = call(&c, tool, args.clone()).await;
        assert_eq!(r.is_error, Some(true), "{tool} {args}");
        assert!(text(&r).contains(needle), "{tool}: {}", text(&r));
    }
    c.cancel().await.unwrap();
}

#[tokio::test]
async fn tool_schemas_describe_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path(), "agent-s").await;
    let tools = c.list_all_tools().await.unwrap();
    let schema = |name: &str| {
        let t = tools.iter().find(|t| t.name == name).unwrap();
        Value::Object(t.input_schema.as_ref().clone())
    };
    let w = schema("memory_write");
    assert_eq!(w["type"], "object");
    let mut required: Vec<&str> = w["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    required.sort();
    assert_eq!(required, ["body", "kind", "title"]);
    let props = w["properties"].as_object().unwrap();
    let mut names: Vec<&str> = props.keys().map(String::as_str).collect();
    names.sort();
    assert_eq!(
        names,
        ["body", "id", "kind", "scope", "tags", "title", "to"]
    );
    let all = w.to_string();
    for needle in [
        "decision",
        "spec",
        "note",
        "handoff",
        "Existing memory id to update",
        "only you, until your session ends",
        "Handoff recipient handle",
    ] {
        assert!(all.contains(needle), "{needle} missing from {all}");
    }
    let l = schema("memory_list").to_string();
    for needle in ["Only entries carrying this exact tag", "decision"] {
        assert!(l.contains(needle), "{needle} missing from {l}");
    }
    c.cancel().await.unwrap();
}

#[tokio::test]
async fn list_accepts_missing_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let c = connect(dir.path(), "agent-c").await;
    let r = c
        .call_tool(CallToolRequestParams::new("memory_list"))
        .await
        .unwrap();
    assert_eq!(r.is_error, Some(false), "{}", text(&r));
    c.cancel().await.unwrap();
}

#[tokio::test]
async fn two_agents_share_memory() {
    let dir = tempfile::tempdir().unwrap();
    let a = connect(dir.path(), "a").await;
    let b = connect(dir.path(), "b").await;
    let id = json_of(
        &call(
            &a,
            "memory_write",
            json!({"kind":"note","title":"shared","body":"hello from a"}),
        )
        .await,
    )["id"]
        .clone();
    let got = json_of(&call(&b, "memory_get", json!({"id": id})).await);
    assert_eq!(got["body"], "hello from a");
    assert_eq!(
        Store::open(dir.path())
            .unwrap()
            .connected_agents()
            .unwrap()
            .len(),
        2
    );
    a.cancel().await.unwrap();
    b.cancel().await.unwrap();
}

/// Spawn `xmcp serve` with raw pipes and complete the `initialize` request.
fn raw_initialized(root: &Path) -> (std::process::Child, std::process::ChildStdin) {
    use std::io::{BufRead, BufReader, Write};
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_xmcp"))
        .arg("serve")
        .arg("--project")
        .arg(root)
        .env("XMCP_GLOBAL_DB", root.join(".xmcp/global.db"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"raw","version":"0"}}}}}}"#
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.contains("\"result\""), "{line}");
    (child, stdin)
}

fn wait_for_disconnect(root: &Path) -> Vec<EventKind> {
    for _ in 0..50 {
        if kinds(root).last() == Some(&EventKind::Disconnect) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    kinds(root)
}

fn hup_and_wait(child: &mut std::process::Child) {
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGHUP) };
    for _ in 0..100 {
        if child.try_wait().unwrap().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child.kill().unwrap();
    panic!("serve ignored SIGHUP");
}

#[test]
fn sighup_after_handshake_records_disconnect() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let (mut child, mut stdin) = raw_initialized(dir.path());
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    hup_and_wait(&mut child);
    assert_eq!(
        wait_for_disconnect(dir.path()),
        vec![EventKind::Connect, EventKind::Disconnect]
    );
}

#[test]
fn sighup_during_handshake_records_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let (mut child, _stdin) = raw_initialized(dir.path()); // never sends notifications/initialized
    hup_and_wait(&mut child);
    assert_eq!(
        wait_for_disconnect(dir.path()),
        vec![EventKind::Connect, EventKind::Disconnect]
    );
}

#[test]
fn eof_during_handshake_records_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let (mut child, stdin) = raw_initialized(dir.path());
    drop(stdin); // never send notifications/initialized
    child.wait().unwrap();
    assert_eq!(
        wait_for_disconnect(dir.path()),
        vec![EventKind::Connect, EventKind::Disconnect]
    );
}

/// 2026-07-28 clients (e.g. Claude Code) skip `initialize` and send their
/// identity in each request's `_meta`.
#[test]
fn handshakeless_client_is_registered_from_request_meta() {
    use std::io::{BufRead, BufReader, Write};
    let dir = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_xmcp"))
        .arg("serve")
        .arg("--project")
        .arg(dir.path())
        .env("XMCP_GLOBAL_DB", dir.path().join(".xmcp/global.db"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let meta = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"claude-code","version":"9"},"io.modelcontextprotocol/clientCapabilities":{}}"#;
    for (id, call) in [
        (
            1,
            r#""name":"memory_write","arguments":{"kind":"note","title":"t","body":"b"}"#,
        ),
        (2, r#""name":"memory_search","arguments":{"query":"b"}"#),
    ] {
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{{call},{meta}}}}}"#
        )
        .unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert!(line.contains(r#""isError":false"#), "{line}");
    }
    drop(stdin);
    child.wait().unwrap();

    let s = Store::open(dir.path()).unwrap();
    let evs = s.events_since(0, 100).unwrap();
    assert_eq!(
        evs.iter().filter_map(|e| e.kind).collect::<Vec<_>>(),
        vec![
            EventKind::Connect,
            EventKind::Write,
            EventKind::Search,
            EventKind::Disconnect
        ]
    );
    let agent = evs[0].agent_id.expect("connect has an agent");
    assert!(evs.iter().all(|e| e.agent_id == Some(agent)), "{evs:?}");
    assert_eq!(s.agent(agent).unwrap().unwrap().name, "claude-code");
}

#[tokio::test]
async fn agent_tools_know_who_they_are() {
    let (_d, proj, g) = proj_dir();
    let c = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("abcdef12-0000"))],
    )
    .await;
    let l = json_of(&call(&c, "agent_list", json!({})).await);
    assert_eq!(l["you"], "abcdef");
    assert_eq!(l["agents"][0]["status"], "working");
    let m = json_of(
        &call(
            &c,
            "agent_status",
            json!({"status": "blocked", "reason": "need @x"}),
        )
        .await,
    );
    assert_eq!(
        (m["status"].as_str(), m["status_reason"].as_str()),
        (Some("blocked"), Some("need @x"))
    );
    let bad = call(&c, "agent_status", json!({"status": "done"})).await;
    assert_eq!(bad.is_error, Some(true));
}

#[tokio::test]
async fn symlinked_project_path_is_one_project() {
    let (dir, proj, g) = proj_dir();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&proj, &link).unwrap();
    let a = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let b = connect_env(
        &link,
        &g,
        "b",
        &[("CLAUDE_CODE_SESSION_ID", Some("bbbbbb11"))],
    )
    .await;
    json_of(&call(&a, "agent_list", json!({})).await);
    let l = json_of(&call(&b, "agent_list", json!({})).await);
    assert_eq!(l["agents"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn after_clear_serve_follows_the_new_session() {
    let (_d, proj, g) = proj_dir();
    // the test process is serve's parent, so it plays `claude`
    let me = std::process::id() as i64;
    // hooks key agents by the canonical project root
    let key = std::fs::canonicalize(&proj).unwrap();
    let proj_key = key.to_str().unwrap();
    {
        let mut s = Store::open_path(&g).unwrap();
        s.crew_ensure("old11111", proj_key, Some(me)).unwrap();
        s.crew_set_status("old11111", AgentStatus::Ended, None)
            .unwrap();
        s.crew_ensure("new22222", proj_key, Some(me)).unwrap();
    }
    let c = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("old11111"))],
    )
    .await;
    assert_eq!(
        json_of(&call(&c, "agent_list", json!({})).await)["you"],
        "new222"
    );
}

#[tokio::test]
async fn without_claude_session_agent_tools_error_but_memory_works() {
    let (_d, proj, g) = proj_dir();
    let c = connect_env(&proj, &g, "codex", &[]).await;
    let r = call(&c, "agent_status", json!({"status": "working"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("CLAUDE_CODE_SESSION_ID"), "{}", text(&r));
    json_of(
        &call(
            &c,
            "memory_write",
            json!({"kind": "note", "title": "t", "body": "b"}),
        )
        .await,
    );
}

#[tokio::test]
async fn global_off_agent_tools_error_but_memory_works() {
    let (_d, proj, g) = proj_dir();
    let c = connect_env(
        &proj,
        &g,
        "a",
        &[
            ("XMCP_GLOBAL", Some("0")),
            ("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11")),
        ],
    )
    .await;
    let r = call(&c, "agent_list", json!({})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("XMCP_GLOBAL=0"), "{}", text(&r));
    json_of(
        &call(
            &c,
            "memory_write",
            json!({"kind": "note", "title": "t", "body": "b"}),
        )
        .await,
    );
}

#[tokio::test]
async fn dead_agents_drop_out_of_agent_list() {
    let (_d, proj, g) = proj_dir();
    let key = std::fs::canonicalize(&proj).unwrap();
    Store::open_path(&g)
        .unwrap()
        .crew_ensure("dead1111", key.to_str().unwrap(), Some(i32::MAX as i64))
        .unwrap();
    let c = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let l = json_of(&call(&c, "agent_list", json!({})).await);
    let handles: Vec<_> = l["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["handle"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(handles, ["aaaaaa"]);
}

#[tokio::test]
async fn pid_fallback_never_adopts_another_projects_agent() {
    let (_d, proj, g) = proj_dir();
    // a live agent elsewhere whose claude pid happens to be serve's parent
    Store::open_path(&g)
        .unwrap()
        .crew_ensure(
            "other111",
            "/some/other/project",
            Some(std::process::id() as i64),
        )
        .unwrap();
    let c = connect_env(&proj, &g, "codex", &[]).await;
    let r = call(&c, "agent_status", json!({"status": "working"})).await;
    assert_eq!(r.is_error, Some(true), "{}", text(&r));
}

#[tokio::test]
async fn agent_list_defaults_to_the_agents_own_project() {
    // hooks keyed the session by its cwd; serve was pinned elsewhere with -p
    let (dir, proj, g) = proj_dir();
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd_key = std::fs::canonicalize(&cwd).unwrap();
    Store::open_path(&g)
        .unwrap()
        .crew_ensure("aaaaaa11", cwd_key.to_str().unwrap(), None)
        .unwrap();
    let c = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let l = json_of(&call(&c, "agent_list", json!({})).await);
    assert_eq!(l["agents"][0]["handle"], "aaaaaa");
}

#[tokio::test]
async fn agents_message_each_other() {
    let (_d, proj, g) = proj_dir();
    let a = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let b = connect_env(
        &proj,
        &g,
        "b",
        &[("CLAUDE_CODE_SESSION_ID", Some("bbbbbb11"))],
    )
    .await;
    json_of(&call(&b, "agent_list", json!({})).await); // registers b
    json_of(&call(&a, "msg_send", json!({"body": "all hands"})).await);
    json_of(&call(&a, "msg_send", json!({"body": "just you", "to": "@bbbbbb"})).await);
    let inbox = json_of(&call(&b, "msg_inbox", json!({})).await);
    let bodies: Vec<_> = inbox
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["body"].as_str().unwrap())
        .collect();
    assert_eq!(bodies, ["all hands", "just you"]);
    assert_eq!(json_of(&call(&b, "msg_inbox", json!({})).await), json!([]));
    assert_eq!(
        json_of(&call(&b, "msg_inbox", json!({"unread_only": false})).await)
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn msg_send_rejects_unknown_handle_and_blank_body() {
    let (_d, proj, g) = proj_dir();
    let a = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let r = call(&a, "msg_send", json!({"body": "x", "to": "@nobody"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("nobody"), "{}", text(&r));
    assert_eq!(
        call(&a, "msg_send", json!({"body": " "})).await.is_error,
        Some(true)
    );
}

#[tokio::test]
async fn private_memory_and_handoff_over_mcp() {
    let (_d, proj, g) = proj_dir();
    let a = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let b = connect_env(
        &proj,
        &g,
        "b",
        &[("CLAUDE_CODE_SESSION_ID", Some("bbbbbb11"))],
    )
    .await;
    json_of(&call(&b, "agent_list", json!({})).await);
    let p = json_of(
        &call(
            &a,
            "memory_write",
            json!({"kind": "note", "title": "mine", "body": "x", "scope": "private"}),
        )
        .await,
    );
    let r = call(&b, "memory_get", json!({"id": p["id"]})).await;
    assert_eq!(r.is_error, Some(true)); // a is live
    let h = json_of(
        &call(
            &a,
            "memory_write",
            json!({"kind": "handoff", "title": "auth next", "body": "do refresh", "to": "@bbbbbb"}),
        )
        .await,
    );
    let inbox = json_of(&call(&b, "msg_inbox", json!({})).await);
    assert!(
        inbox[0]["body"]
            .as_str()
            .unwrap()
            .contains(&format!("#{}", h["id"])),
        "{inbox}"
    );
    let bad = call(
        &a,
        "memory_write",
        json!({"kind": "handoff", "title": "t", "body": "b", "to": "@nobody"}),
    )
    .await;
    assert_eq!(bad.is_error, Some(true));
}

#[tokio::test]
async fn live_private_memory_hidden_across_project_keys() {
    // a's agent was keyed elsewhere by hooks; its serve is pinned to proj
    let (_d, proj, g) = proj_dir();
    Store::open_path(&g)
        .unwrap()
        .crew_ensure("aaaaaa11", "/elsewhere", None)
        .unwrap();
    let a = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let b = connect_env(
        &proj,
        &g,
        "b",
        &[("CLAUDE_CODE_SESSION_ID", Some("bbbbbb11"))],
    )
    .await;
    let p = json_of(
        &call(
            &a,
            "memory_write",
            json!({"kind": "note", "title": "mine", "body": "x", "scope": "private"}),
        )
        .await,
    );
    let r = call(&b, "memory_get", json!({"id": p["id"]})).await;
    assert_eq!(r.is_error, Some(true), "{}", text(&r));
}

#[tokio::test]
async fn lock_tools_roundtrip_and_conflict() {
    let (_d, proj, g) = proj_dir();
    let a = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let b = connect_env(
        &proj,
        &g,
        "b",
        &[("CLAUDE_CODE_SESSION_ID", Some("bbbbbb11"))],
    )
    .await;
    json_of(&call(&a, "lock_acquire", json!({"paths": ["src/a.rs"]})).await);
    let r = call(&b, "lock_acquire", json!({"paths": ["src/a.rs"]})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("locked by @aaaaaa"), "{}", text(&r));
    let l = json_of(&call(&b, "lock_list", json!({})).await);
    assert_eq!(
        (l[0]["path"].as_str(), l[0]["holder_handle"].as_str()),
        (Some("src/a.rs"), Some("aaaaaa"))
    );
    assert_eq!(
        json_of(&call(&a, "lock_release", json!({})).await)["released"],
        1
    );
    json_of(&call(&b, "lock_acquire", json!({"paths": ["src/a.rs"]})).await);
    assert_eq!(
        call(&b, "lock_acquire", json!({"paths": ["/etc/hosts"]}))
            .await
            .is_error,
        Some(true)
    );
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

/// A repo on branch feat/PREF-9-x with one commit.
fn git_repo(dir: &Path) {
    git_in(dir, &["init", "-q"]);
    git_in(dir, &["config", "user.name", "T"]);
    git_in(dir, &["config", "user.email", "t@example.com"]);
    git_in(dir, &["config", "commit.gpgsign", "false"]);
    git_in(dir, &["checkout", "-q", "-b", "feat/PREF-9-x"]);
    std::fs::write(dir.join("README"), "x").unwrap();
    git_in(dir, &["add", "README"]);
    git_in(dir, &["commit", "-q", "-m", "init"]);
}

#[tokio::test]
async fn finish_commits_locked_files_and_reports_to_parent() {
    let (_d, proj, g) = proj_dir();
    git_repo(&proj);
    let key = std::fs::canonicalize(&proj)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    {
        let mut s = Store::open_path(&g).unwrap();
        s.crew_ensure("parent11", &key, None).unwrap();
        s.crew_ensure("child111", &key, None).unwrap();
        s.crew_mark_spawned("child111", Some("parent11"), None)
            .unwrap();
    }
    let c = connect_env(
        &proj,
        &g,
        "c",
        &[("CLAUDE_CODE_SESSION_ID", Some("child111"))],
    )
    .await;
    std::fs::write(proj.join("mine.rs"), "x").unwrap();
    std::fs::write(proj.join("other.rs"), "y").unwrap();
    json_of(&call(&c, "lock_acquire", json!({"paths": ["mine.rs"]})).await);
    let f = json_of(
        &call(
            &c,
            "agent_finish",
            json!({"summary": "added mine", "commit_title": "Add mine"}),
        )
        .await,
    );
    assert_eq!(
        (
            f["message"].as_str(),
            f["released"].as_i64(),
            f["notified"].as_str()
        ),
        (Some("PREF-9 Add mine"), Some(1), Some("parent"))
    );
    let files = git_in(&proj, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(files.trim(), "mine.rs");
    let s = Store::open_path(&g).unwrap();
    assert_eq!(
        s.crew_get("child111").unwrap().unwrap().status,
        AgentStatus::Done
    );
    let inbox = s.msg_unread("parent11", 10).unwrap();
    assert!(
        inbox[0]
            .body
            .starts_with("@child1 finished: added mine (commit "),
        "{}",
        inbox[0].body
    );
    assert!(s.lock_list(&key).unwrap().is_empty());
}

#[tokio::test]
async fn finish_failure_keeps_locks_and_status() {
    let (_d, proj, g) = proj_dir(); // not a git repo
    let c = connect_env(
        &proj,
        &g,
        "c",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    std::fs::write(proj.join("a.rs"), "x").unwrap();
    json_of(&call(&c, "lock_acquire", json!({"paths": ["a.rs"]})).await);
    let r = call(
        &c,
        "agent_finish",
        json!({"summary": "s", "commit_title": "T"}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).starts_with("git commit failed"), "{}", text(&r));
    let l = json_of(&call(&c, "lock_list", json!({})).await);
    assert_eq!(l.as_array().unwrap().len(), 1);
    assert_eq!(
        json_of(&call(&c, "agent_list", json!({})).await)["agents"][0]["status"],
        "working"
    );
    let bad = call(
        &c,
        "agent_finish",
        json!({"summary": "s", "commit_title": "T", "commit_body": "Co-Authored-By: x"}),
    )
    .await;
    assert!(text(&bad).contains("no trailers"), "{}", text(&bad));
    let bad = call(
        &c,
        "agent_finish",
        json!({"summary": "s", "commit_title": "T", "handoff_to": "@nobody"}),
    )
    .await;
    assert!(text(&bad).contains("nobody"), "{}", text(&bad));
}

#[tokio::test]
async fn finish_with_unknown_handoff_changes_nothing() {
    let (_d, proj, g) = proj_dir();
    git_repo(&proj);
    let c = connect_env(
        &proj,
        &g,
        "c",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    std::fs::write(proj.join("a.rs"), "x").unwrap();
    json_of(&call(&c, "lock_acquire", json!({"paths": ["a.rs"]})).await);
    let r = call(
        &c,
        "agent_finish",
        json!({"summary": "s", "commit_title": "T", "handoff_to": "@nobody"}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert_eq!(git_in(&proj, &["log", "--format=%s"]).trim(), "init"); // no commit
    let l = json_of(&call(&c, "lock_list", json!({})).await);
    assert_eq!(l.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn skills_roundtrip_with_approval() {
    let (dir, proj, g) = proj_dir();
    let a = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let l = json_of(&call(&a, "skill_list", json!({"query": "review"})).await);
    assert_eq!(l[0]["name"], "code-review"); // starters installed lazily
    let s = json_of(&call(&a, "skill_get", json!({"name": "code-review"})).await);
    assert!(s["run"].as_str().unwrap().starts_with("bash '"), "{s}");
    let w = json_of(
        &call(
            &a,
            "skill_write",
            json!({"name": "greet", "description": "say hi", "instructions": "run it", "script": "echo hi"}),
        )
        .await,
    );
    assert_eq!(
        (w["status"].as_str(), w["approve"].as_str()),
        (Some("draft"), Some("xmcp skills -a greet"))
    );
    assert_eq!(
        call(&a, "skill_get", json!({"name": "greet"}))
            .await
            .is_error,
        Some(true)
    ); // draft not usable
    xmcp::skills::approve(&dir.path().join("skills"), "greet").unwrap();
    let s = json_of(&call(&a, "skill_get", json!({"name": "greet"})).await);
    assert_eq!(s["description"], "say hi");
    // no way to aim an export elsewhere
    let e = json_of(
        &call(
            &a,
            "skill_export",
            json!({"name": "greet", "dest": "/tmp/elsewhere"}),
        )
        .await,
    );
    let out = e["exported_to"].as_str().unwrap();
    assert!(std::path::Path::new(out).join("SKILL.md").exists());
    assert!(out.ends_with(".claude/skills/greet"), "{out}");
    assert_eq!(
        call(
            &a,
            "skill_write",
            json!({"name": "../x", "description": "d", "instructions": "i"})
        )
        .await
        .is_error,
        Some(true)
    );
}

#[tokio::test]
async fn agent_spawn_counts_depth_from_the_caller() {
    let (_d, proj, g) = proj_dir();
    let key = std::fs::canonicalize(&proj)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    {
        let mut s = Store::open_path(&g).unwrap();
        s.crew_ensure("p0000000", &key, None).unwrap();
        s.crew_ensure("p1111111", &key, None).unwrap();
        s.crew_mark_spawned("p1111111", Some("p0000000"), None)
            .unwrap();
        s.crew_ensure("caller11", &key, None).unwrap();
        s.crew_mark_spawned("caller11", Some("p1111111"), None)
            .unwrap();
    }
    let deep = connect_env(
        &proj,
        &g,
        "deep",
        &[("CLAUDE_CODE_SESSION_ID", Some("caller11"))],
    )
    .await;
    let r = call(&deep, "agent_spawn", json!({"task": "x"})).await;
    assert_eq!(r.is_error, Some(true));
    assert_eq!(text(&r), "spawn depth 3 is over agents.max_depth (2)");
    let top = connect_env(
        &proj,
        &g,
        "top",
        &[("CLAUDE_CODE_SESSION_ID", Some("top11111"))],
    )
    .await;
    let ok = json_of(
        &call(
            &top,
            "agent_spawn",
            json!({"task": "hello", "ticket": "PREF-2"}),
        )
        .await,
    );
    let h = ok["handle"].as_str().unwrap();
    let m = Store::open_path(&g)
        .unwrap()
        .crew_by_handle(h)
        .unwrap()
        .unwrap();
    assert_eq!(
        (m.parent.as_deref(), m.depth, m.ticket.as_deref()),
        (Some("top11111"), 1, Some("PREF-2"))
    );
}

fn approve_params() -> CallToolRequestParams {
    let args = json!({"tool_name": "Write", "input": {"file_path": "a.txt", "content": "hi"}, "tool_use_id": "toolu_1"});
    let Value::Object(m) = args else {
        unreachable!()
    };
    CallToolRequestParams::new("approve").with_arguments(m)
}

#[tokio::test]
async fn approval_round_trip() {
    let (_d, proj, g) = proj_dir();
    let c = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let peer = c.peer().clone();
    let pending = tokio::spawn(async move { peer.call_tool(approve_params()).await.unwrap() });
    let id = loop {
        let p = Store::open_path(&g).unwrap().approvals_pending().unwrap();
        if let Some(a) = p.first() {
            break a.id;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let s = || {
        Store::open_path(&g)
            .unwrap()
            .crew_get("aaaaaa11")
            .unwrap()
            .unwrap()
            .status
    };
    assert_eq!(s(), AgentStatus::NeedsApproval);
    Store::open_path(&g)
        .unwrap()
        .approval_decide(id, true, None)
        .unwrap();
    let r = pending.await.unwrap();
    let v: Value = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(
        v,
        json!({"behavior":"allow","updatedInput":{"file_path":"a.txt","content":"hi"}})
    );
    assert_eq!(s(), AgentStatus::Working);
}

#[tokio::test]
async fn approval_times_out_to_deny() {
    let (dir, proj, g) = proj_dir();
    std::fs::write(
        g.with_extension("toml"),
        format!(
            "[approval]\ntimeout_secs = 1\n[skills]\ndir = \"{}\"\n",
            dir.path().join("skills").display()
        ),
    )
    .unwrap();
    let c = connect_env(
        &proj,
        &g,
        "a",
        &[("CLAUDE_CODE_SESSION_ID", Some("aaaaaa11"))],
    )
    .await;
    let r = c.call_tool(approve_params()).await.unwrap();
    let v: Value = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(
        v,
        json!({"behavior":"deny","message":"no answer from the user in 1s"})
    );
    let s = Store::open_path(&g).unwrap();
    assert!(s.approvals_pending().unwrap().is_empty());
    assert_eq!(s.approval_get(1).unwrap().unwrap().status, "expired");
}
