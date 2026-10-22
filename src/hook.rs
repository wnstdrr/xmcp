//! `xmcp hook`: turn Claude Code hook payloads into session updates in the global DB.
//! Never fails. Writes stdout (which reaches Claude) only as one JSON object:
//! unread messages on `UserPromptSubmit`, or a `PreToolUse` deny (a file another
//! agent holds, or a push by an agent xmcp started).

use crate::store::{AgentStatus, SessionKind, SessionUpdate, Store};
use crate::text::truncate;
use serde::Deserialize;
use serde_json::Value;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

/// Set to `0` to store `(prompt hidden)` / `(reply hidden)` instead of text.
pub const PROMPTS_ENV: &str = "XMCP_HOOK_PROMPTS";
const TASK_MAX: usize = 120;
const REPLY_MAX: usize = 200;
const ACTION_MAX: usize = 60;
/// The whole hook gives up after this long.
const BUDGET: Duration = Duration::from_secs(2);
/// How Claude Code names xmcp's tools: `mcp__<server>__<tool>`, server `xmcp`.
const XMCP_TOOL_PREFIX: &str = "mcp__xmcp__";

/// A Claude Code hook event `xmcp hook` handles.
#[derive(Debug, Clone, Copy)]
pub struct HookEvent {
    /// `hook_event_name` in the payload and the key in settings.json.
    pub name: &'static str,
    /// Settings `matcher`, for events that take one.
    pub matcher: Option<&'static str>,
    /// What the event records.
    pub kind: SessionKind,
    /// Delivers unread messages into Claude's context.
    pub inject: bool,
}

/// Every event `xmcp hooks install` registers and `parse` understands.
pub const EVENTS: [HookEvent; 6] = [
    HookEvent {
        name: "SessionStart",
        matcher: None,
        kind: SessionKind::Start,
        inject: false,
    },
    HookEvent {
        name: "UserPromptSubmit",
        matcher: None,
        kind: SessionKind::Prompt,
        inject: true,
    },
    HookEvent {
        name: "PreToolUse",
        matcher: Some("*"),
        kind: SessionKind::Tool,
        inject: false,
    },
    // Esc-interrupts and permission prompts: Claude is waiting for the user.
    HookEvent {
        name: "Notification",
        matcher: None,
        kind: SessionKind::Stop,
        inject: false,
    },
    HookEvent {
        name: "Stop",
        matcher: None,
        kind: SessionKind::Stop,
        inject: false,
    },
    HookEvent {
        name: "SessionEnd",
        matcher: None,
        kind: SessionKind::End,
        inject: false,
    },
];

#[derive(Debug, Default, Deserialize)]
struct HookInput {
    #[serde(default)]
    hook_event_name: String,
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    cwd: String,
    prompt: Option<String>,
    /// Claude's final message for the turn (`Stop`).
    last_assistant_message: Option<String>,
    tool_name: Option<String>,
    tool_input: Option<Value>,
}

pub fn task_summary(prompt: &str, hide: bool) -> String {
    if hide {
        "(prompt hidden)".into()
    } else {
        truncate(prompt, TASK_MAX)
    }
}

pub fn reply_summary(reply: &str, hide: bool) -> String {
    if hide {
        "(reply hidden)".into()
    } else {
        truncate(reply, REPLY_MAX)
    }
}

/// `<Tool> <key arg>`, e.g. `Edit src/mcp.rs`, `Bash cargo test`, `xmcp memory_write`.
pub fn action_summary(tool: &str, input: &Value, cwd: &str) -> String {
    let arg = |k: &str| input.get(k).and_then(Value::as_str);
    let s = if let Some(rest) = tool.strip_prefix("mcp__") {
        rest.replacen("__", " ", 1)
    } else {
        let detail = match tool {
            "Edit" | "Write" | "Read" | "NotebookEdit" => {
                arg("file_path").or(arg("notebook_path")).map(|p| {
                    Path::new(p)
                        .strip_prefix(cwd)
                        .map(|r| r.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| p.to_string())
                })
            }
            "Bash" => arg("command").map(String::from),
            "Grep" | "Glob" => arg("pattern").map(String::from),
            "WebFetch" => arg("url").map(String::from),
            "WebSearch" => arg("query").map(String::from),
            "Task" | "Agent" => arg("description").map(String::from),
            _ => None,
        };
        match detail {
            Some(d) => format!("{tool} {}", truncate(&d, ACTION_MAX)),
            None => tool.to_string(),
        }
    };
    truncate(&s, ACTION_MAX)
}

/// Parse one hook payload. A tool call to an xmcp memory tool yields a second
/// update (`Write`/`Read`) that records xmcp memory activity. Bad input yields nothing.
pub fn parse(json: &str, hide_prompts: bool) -> Vec<SessionUpdate> {
    let Ok(h) = serde_json::from_str::<HookInput>(json) else {
        return vec![];
    };
    if h.session_id.is_empty() {
        return vec![];
    }
    let up = |kind, text: Option<String>, created| SessionUpdate {
        session_id: h.session_id.clone(),
        project: h.cwd.clone(),
        kind,
        text,
        created,
        root: None,
        claude_pid: None,
    };
    let Some(ev) = EVENTS.iter().find(|e| e.name == h.hook_event_name) else {
        return vec![];
    };
    match ev.kind {
        SessionKind::Prompt => {
            let task = task_summary(h.prompt.as_deref().unwrap_or(""), hide_prompts);
            vec![up(SessionKind::Prompt, Some(task), None)]
        }
        SessionKind::Tool => {
            let Some(tool) = h.tool_name.as_deref() else {
                return vec![];
            };
            let input = h.tool_input.clone().unwrap_or(Value::Null);
            let mut out = vec![up(
                SessionKind::Tool,
                Some(action_summary(tool, &input, &h.cwd)),
                None,
            )];
            match tool.strip_prefix(XMCP_TOOL_PREFIX) {
                Some("memory_write") => out.push(up(
                    SessionKind::Write,
                    None,
                    Some(input.get("id").is_none_or(Value::is_null)),
                )),
                Some("memory_get" | "memory_list" | "memory_search") => {
                    out.push(up(SessionKind::Read, None, None))
                }
                _ => {}
            }
            out
        }
        SessionKind::Stop => {
            let reply = h.last_assistant_message.as_deref();
            let reply = reply.map(|r| reply_summary(r, hide_prompts));
            vec![up(SessionKind::Stop, reply, None)]
        }
        kind => vec![up(kind, None, None)],
    }
}

/// Entry point for `xmcp hook`: read stdin, record, swallow every error.
pub fn run() {
    // A slow or locked DB must never hold up the session.
    std::thread::spawn(|| {
        std::thread::sleep(BUDGET);
        eprintln!("xmcp hook: gave up after {BUDGET:?}");
        std::process::exit(0);
    });
    let Some(db) = crate::root::global_db_from_env() else {
        return;
    };
    let mut input = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut input) {
        eprintln!("xmcp hook: reading stdin: {e}");
        return;
    }
    let hide = std::env::var(PROMPTS_ENV).as_deref() == Ok("0");
    let mut updates = parse(&input, hide);
    let Some(first) = updates.first() else {
        return;
    };
    // Same root as `serve`: $XMCP_PROJECT wins over the cwd's repo.
    let env = std::env::var_os(crate::root::ENV_VAR).map(std::path::PathBuf::from);
    let root = (!first.project.is_empty())
        .then(|| crate::root::project_key(env.as_deref(), Path::new(&first.project)));
    let claude_pid = crate::pid::claude_pid();
    for u in &mut updates {
        u.root = root.clone();
        u.claude_pid = claude_pid;
    }
    let mut store = match Store::open_path(&db) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("xmcp hook: {}: {e}", db.display());
            return;
        }
    };
    for u in &updates {
        if let Err(e) = store.record_session_event(u) {
            eprintln!("xmcp hook: {e}");
        }
    }
    let Ok(h) = serde_json::from_str::<HookInput>(&input) else {
        return;
    };
    if h.hook_event_name == "PreToolUse"
        && let (Some(key), Some(tool)) = (&root, &h.tool_name)
    {
        let cfg = crate::config::load_default();
        let input = h.tool_input.clone().unwrap_or(Value::Null);
        let (root, cwd) = (Path::new(key), Path::new(&h.cwd));
        if let Some(reason) = guard(&mut store, &h.session_id, root, cwd, tool, &input, &cfg) {
            let out = serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": reason,
                }
            });
            println!("{out}");
        }
    }
    let inject = EVENTS
        .iter()
        .any(|e| e.name == h.hook_event_name && e.inject);
    if inject && let Err(e) = deliver(&mut store, &h.session_id) {
        eprintln!("xmcp hook: delivering messages: {e}");
    }
}

const EDIT_TOOLS: [&str; 4] = ["Edit", "MultiEdit", "Write", "NotebookEdit"];
const NO_PUSH: &str =
    "agents started by xmcp never push; commit with agent_finish and leave pushing to the user";

/// Why a tool call must not run, if it mustn't: an edit to a file another
/// running agent holds (the editor is marked blocked), or a push by an agent
/// xmcp started. Edits take the file's lock. Errors allow the call.
pub(crate) fn guard(
    store: &mut Store,
    session: &str,
    root: &Path,
    cwd: &Path,
    tool: &str,
    input: &Value,
    cfg: &crate::config::Config,
) -> Option<String> {
    if tool == "Bash" {
        let command = input.get("command").and_then(Value::as_str)?;
        let me = store.crew_get(session).ok()??;
        return (me.spawned && crate::git::is_push(command)).then(|| NO_PUSH.to_string());
    }
    if !EDIT_TOOLS.contains(&tool) {
        return None;
    }
    let file = input
        .get("file_path")
        .or_else(|| input.get("notebook_path"))
        .and_then(Value::as_str)?;
    let rel = crate::root::rel_path(root, cwd, file)?;
    let key = root.to_string_lossy();
    match store.lock_acquire(&key, session, &[rel], cfg.locks.stale_secs) {
        Ok(_) => None,
        Err(e @ crate::store::StoreError::Locked { .. }) => {
            let reason = e.to_string();
            if let Err(e) = store.crew_set_status(session, AgentStatus::Blocked, Some(&reason)) {
                eprintln!("xmcp hook: {e}");
            }
            Some(reason)
        }
        Err(e) => {
            eprintln!("xmcp hook: locking {file}: {e}");
            None
        }
    }
}

/// Print `session`'s unread messages as `UserPromptSubmit` context, then mark
/// the ones shown as read. Prints nothing when there are none.
fn deliver(store: &mut Store, session: &str) -> crate::store::Result<()> {
    let config = crate::config::load_default();
    let unread = store.msg_unread(session, 50)?;
    let Some((text, ids)) = crate::inject::render(&unread, config.messages.inject_max_chars) else {
        return Ok(());
    };
    let out = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "UserPromptSubmit",
            "additionalContext": text,
        }
    });
    println!("{out}");
    store.msg_mark_read(session, &ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/hooks/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn kinds(v: &[SessionUpdate]) -> Vec<SessionKind> {
        v.iter().map(|u| u.kind).collect()
    }

    #[test]
    fn parses_each_captured_event() {
        assert_eq!(
            kinds(&parse(&fixture("SessionStart"), false)),
            vec![SessionKind::Start]
        );
        assert_eq!(
            kinds(&parse(&fixture("Stop"), false)),
            vec![SessionKind::Stop]
        );
        assert_eq!(
            kinds(&parse(&fixture("SessionEnd"), false)),
            vec![SessionKind::End]
        );
        let p = parse(&fixture("UserPromptSubmit"), false);
        assert_eq!(kinds(&p), vec![SessionKind::Prompt]);
        assert_eq!(
            (p[0].session_id.as_str(), p[0].project.as_str()),
            ("s-1", "/r/proj")
        );
        assert!(
            p[0].text
                .as_deref()
                .unwrap()
                .starts_with("First run the shell command")
        );
        let b = parse(&fixture("PreToolUse-Bash"), false);
        assert_eq!(b[0].text.as_deref(), Some("Bash echo hi"));
    }

    #[test]
    fn xmcp_memory_tools_add_memory_events() {
        let l = parse(&fixture("PreToolUse-mcp__xmcp__memory_list"), false);
        assert_eq!(kinds(&l), vec![SessionKind::Tool, SessionKind::Read]);
        assert_eq!(l[0].text.as_deref(), Some("xmcp memory_list"));
        let w = |input: Value| {
            let j = json!({"hook_event_name":"PreToolUse","session_id":"s","cwd":"/r","tool_name":"mcp__xmcp__memory_write","tool_input":input});
            parse(&j.to_string(), false)
        };
        let created = w(json!({"kind":"note","title":"t","body":"b"}));
        assert_eq!(
            (created[1].kind, created[1].created),
            (SessionKind::Write, Some(true))
        );
        assert_eq!(
            w(json!({"id":3,"kind":"note","title":"t","body":"b"}))[1].created,
            Some(false)
        );
    }

    #[test]
    fn action_summaries_per_tool() {
        let cases = [
            (
                "Edit",
                json!({"file_path":"/r/proj/src/mcp.rs"}),
                "Edit src/mcp.rs",
            ),
            (
                "Write",
                json!({"file_path":"/other/x.md"}),
                "Write /other/x.md",
            ),
            (
                "Read",
                json!({"file_path":"/r/proj/README.md"}),
                "Read README.md",
            ),
            (
                "Bash",
                json!({"command":"cargo test\n&& echo ok"}),
                "Bash cargo test",
            ),
            ("Grep", json!({"pattern":"agent_for"}), "Grep agent_for"),
            ("Glob", json!({"pattern":"**/*.rs"}), "Glob **/*.rs"),
            (
                "WebFetch",
                json!({"url":"https://x.dev"}),
                "WebFetch https://x.dev",
            ),
            (
                "WebSearch",
                json!({"query":"bevy text"}),
                "WebSearch bevy text",
            ),
            (
                "Agent",
                json!({"description":"review branch"}),
                "Agent review branch",
            ),
            ("mcp__github__create_pr", json!({}), "github create_pr"),
            ("TodoWrite", json!({"todos":[]}), "TodoWrite"),
            ("Edit", json!({}), "Edit"),
        ];
        for (tool, input, want) in cases {
            assert_eq!(action_summary(tool, &input, "/r/proj"), want, "{tool}");
        }
    }

    #[test]
    fn long_and_multiline_text_is_one_short_line() {
        let long = "x".repeat(300);
        let t = task_summary(&format!("\n\n  {long}\nsecond"), false);
        assert_eq!(t.chars().count(), TASK_MAX);
        assert!(t.ends_with("..."));
        let a = action_summary("Bash", &json!({"command": long}), "/");
        assert_eq!(a.chars().count(), ACTION_MAX);
    }

    #[test]
    fn notification_means_waiting_for_the_user() {
        // Esc-interrupts and permission prompts fire Notification, not Stop.
        let j = r#"{"hook_event_name":"Notification","session_id":"s","cwd":"/r","message":"Claude needs your permission to use Bash"}"#;
        assert_eq!(kinds(&parse(j, false)), vec![SessionKind::Stop]);
    }

    #[test]
    fn every_installed_event_is_parsed() {
        for ev in EVENTS {
            let j = json!({"hook_event_name": ev.name, "session_id": "s", "cwd": "/r", "tool_name": "Bash"});
            assert_eq!(
                kinds(&parse(&j.to_string(), false)),
                vec![ev.kind],
                "{}",
                ev.name
            );
        }
    }

    #[test]
    fn hidden_prompts() {
        let p = parse(&fixture("UserPromptSubmit"), true);
        assert_eq!(p[0].text.as_deref(), Some("(prompt hidden)"));
    }

    #[test]
    fn stop_records_claudes_reply() {
        let s = parse(&fixture("Stop"), false);
        assert_eq!(s[0].text.as_deref(), Some("Done."));
        let long = json!({"hook_event_name":"Stop","session_id":"s","cwd":"/r",
            "last_assistant_message": format!("\n{}\nmore", "y".repeat(500))});
        let t = parse(&long.to_string(), false)[0].text.clone().unwrap();
        assert_eq!(t.chars().count(), REPLY_MAX);
        assert!(t.ends_with("..."));
    }

    #[test]
    fn hidden_prompts_hide_replies_too() {
        let s = parse(&fixture("Stop"), true);
        assert_eq!(s[0].text.as_deref(), Some("(reply hidden)"));
    }

    #[test]
    fn stop_without_reply_and_notification_have_no_text() {
        let j = r#"{"hook_event_name":"Notification","session_id":"s","cwd":"/r","message":"needs permission"}"#;
        assert_eq!(parse(j, false)[0].text, None);
        let j = r#"{"hook_event_name":"Stop","session_id":"s","cwd":"/r"}"#;
        assert_eq!(parse(j, false)[0].text, None);
        assert_eq!(parse(j, true)[0].text, None);
    }

    #[test]
    fn junk_and_unknown_events_yield_nothing() {
        for j in [
            "",
            "not json",
            "{}",
            r#"{"hook_event_name":"PostToolUse","session_id":"s"}"#,
            r#"{"hook_event_name":"PreToolUse","session_id":"s"}"#,
            r#"{"hook_event_name":"Stop"}"#,
        ] {
            assert!(parse(j, false).is_empty(), "{j}");
        }
    }
}
