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
use xmcp::store::{EventKind, Store};

type Client = RunningService<RoleClient, ClientConfig>;

async fn connect(root: &Path, name: &str) -> Client {
    let cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_xmcp")).configure(|c| {
        c.arg("serve").arg("--project").arg(root);
    });
    let transport = TokioChildProcess::new(cmd).unwrap();
    let info = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new(name, "0.0.0"),
    );
    info.serve(transport).await.unwrap()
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
    for n in ["memory_write", "memory_get", "memory_list", "memory_search"] {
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
    assert_eq!(names, ["body", "id", "kind", "tags", "title"]);
    let all = w.to_string();
    for needle in ["decision", "spec", "note", "Existing memory id to update"] {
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
