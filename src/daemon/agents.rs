//! The agents the daemon owns: starting them within the caps, following their
//! streams into the global DB, and closing, killing or reaping them.

use super::Shared;
use crate::claude::{self, AgentProc, SpawnOpts, StreamEvent};
use crate::store::{AgentStatus, Store};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, mpsc};

/// A running agent's session id and process.
type ProcRef = (String, Arc<Mutex<AgentProc>>);

/// How long a new agent has to say `init`.
const START_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct Running {
    pub handle: String,
    pub project: String,
    pub proc: Arc<Mutex<AgentProc>>,
    /// Since its last `result`, while nothing has been sent to it.
    pub idle_since: Option<Instant>,
    pub closed: bool,
    pub killed: bool,
}

fn global() -> Result<Store, String> {
    let path = crate::root::global_db_from_env()
        .ok_or("agents need the global DB (XMCP_GLOBAL=0 turns it off)")?;
    Store::open_path(&path).map_err(|e| e.to_string())
}

fn preamble(parent: &str, task: &str, project: &str, ticket: &str) -> String {
    format!(
        "You are an xmcp agent started by {parent} for: {task}\n\
         Work in {project} on the checked-out branch. Edits lock files automatically; lock_acquire before editing through Bash. Never git push.\n\
         When the task is done, call agent_finish (summary, commit_title) — it commits only your locked files as \"{ticket} <title>\" and reports to {parent}.\n\
         Use msg_send to talk to other agents and agent_list to see them. Messages to you arrive as new turns."
    )
}

/// Start an agent; `{handle, session_id}` once it has started.
pub(super) async fn spawn(
    shared: &Shared,
    project: String,
    task: String,
    parent: Option<String>,
    ticket: Option<String>,
) -> Result<Value, String> {
    let cfg = {
        let mut d = shared.lock().await;
        let running = d.children.len() + d.starting;
        if running >= d.cfg.agents.max_running as usize {
            return Err(format!(
                "agent cap reached: {running} running (agents.max_running)"
            ));
        }
        d.starting += 1;
        d.cfg.clone()
    };
    let started = start(shared, &cfg, project, task, parent, ticket).await;
    shared.lock().await.starting -= 1;
    started
}

async fn start(
    shared: &Shared,
    cfg: &crate::config::Config,
    project: String,
    task: String,
    parent: Option<String>,
    ticket: Option<String>,
) -> Result<Value, String> {
    let mut g = global()?;
    let parent_m = match &parent {
        Some(p) => Some(
            g.crew_get(p)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("no agent {p}"))?,
        ),
        None => None,
    };
    let depth = parent_m.as_ref().map_or(1, |m| m.depth + 1);
    let max = cfg.agents.max_depth as i64;
    if depth > max {
        return Err(format!(
            "spawn depth {depth} is over agents.max_depth ({max})"
        ));
    }
    let parent_label = parent_m
        .as_ref()
        .map_or("the user".to_string(), |m| format!("@{}", m.handle));
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mcp = json!({ "mcpServers": { "xmcp": {
        "command": exe, "args": ["serve", "-p", &project],
    }}});
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
    ]
    .map(String::from)
    .to_vec();
    if cfg.stream.partial {
        args.push("--include-partial-messages".into());
    }
    if !cfg.agents.model.is_empty() {
        args.extend(["--model".into(), cfg.agents.model.clone()]);
    }
    args.extend([
        "--mcp-config".into(),
        mcp.to_string(),
        "--permission-prompt-tool".into(),
        "mcp__xmcp__approve".into(),
        "--append-system-prompt".into(),
        preamble(
            &parent_label,
            &task,
            &project,
            ticket.as_deref().unwrap_or("<TICKET>"),
        ),
    ]);
    let opts = SpawnOpts {
        claude_bin: cfg.agents.claude_bin.clone(),
        cwd: project.clone().into(),
        args,
        log_dir: claude::logs_dir(),
    };
    let (mut proc, mut rx) = claude::spawn(&opts, &task)
        .await
        .map_err(|e| format!("couldn't start {}: {e}", cfg.agents.claude_bin))?;
    let init = tokio::time::timeout(START_TIMEOUT, async {
        while let Some(e) = rx.recv().await {
            if let StreamEvent::Init { session_id, .. } = e {
                return Some(session_id);
            }
        }
        None
    })
    .await;
    let session = match init {
        Ok(Some(s)) => s,
        Ok(None) => {
            proc.kill();
            let _ = proc.wait().await;
            let why = proc.last_stderr().unwrap_or_else(|| "no output".into());
            return Err(format!("claude exited before starting: {why}"));
        }
        Err(_) => {
            proc.kill();
            let _ = proc.wait().await;
            return Err("claude didn't start within 30s".into());
        }
    };
    let pid = proc.pid().map(i64::from);
    let record = |g: &mut Store| -> crate::store::Result<String> {
        g.crew_ensure(&session, &project, pid)?;
        g.crew_mark_spawned(&session, parent.as_deref(), ticket.as_deref())?;
        g.crew_set_status(&session, AgentStatus::Working, None)?;
        g.agent_event(&session, "you", &task)?;
        Ok(g.crew_get(&session)?.expect("just ensured").handle)
    };
    let handle = match record(&mut g) {
        Ok(h) => h,
        Err(e) => {
            proc.kill();
            return Err(e.to_string());
        }
    };
    shared.lock().await.children.insert(
        session.clone(),
        Running {
            handle: handle.clone(),
            project,
            proc: Arc::new(Mutex::new(proc)),
            idle_since: None,
            closed: false,
            killed: false,
        },
    );
    tokio::spawn(follow(shared.clone(), session.clone(), rx));
    Ok(json!({ "handle": handle, "session_id": session }))
}

/// Set `to` unless the agent is in a status that something else owns
/// (finished, blocked, waiting for approval).
fn advance(g: &mut Store, session: &str, to: AgentStatus) {
    let Ok(Some(m)) = g.crew_get(session) else {
        return;
    };
    let owned_elsewhere = matches!(
        m.status,
        AgentStatus::Done | AgentStatus::Failed | AgentStatus::Blocked | AgentStatus::NeedsApproval
    );
    if !owned_elsewhere && m.status != to {
        let _ = g.crew_set_status(session, to, None);
    }
}

fn short(v: &Value) -> String {
    let s = match v {
        Value::Object(m) => m
            .get("command")
            .or_else(|| m.get("file_path"))
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| v.to_string()),
        _ => v.to_string(),
    };
    s.chars().take(80).collect()
}

/// Record an agent's events until its stream ends, then settle its status.
async fn follow(shared: Shared, session: String, mut rx: mpsc::Receiver<StreamEvent>) {
    let Ok(mut g) = global() else {
        return;
    };
    while let Some(e) = rx.recv().await {
        match e {
            StreamEvent::Assistant { text, tool_uses } => {
                if !text.trim().is_empty() {
                    let _ = g.agent_event(&session, "assistant", &text);
                }
                for t in tool_uses {
                    let _ =
                        g.agent_event(&session, "tool", &format!("{} {}", t.name, short(&t.input)));
                }
                advance(&mut g, &session, AgentStatus::Working);
                if let Some(r) = shared.lock().await.children.get_mut(&session) {
                    r.idle_since = None;
                }
            }
            StreamEvent::Result { text, .. } => {
                let _ = g.agent_event(&session, "result", text.as_deref().unwrap_or(""));
                advance(&mut g, &session, AgentStatus::Idle);
                if let Some(r) = shared.lock().await.children.get_mut(&session) {
                    r.idle_since = Some(Instant::now());
                }
            }
            _ => {}
        }
    }
    let Some(running) = shared.lock().await.children.remove(&session) else {
        return;
    };
    let status = {
        let mut p = running.proc.lock().await;
        let status = p.wait().await;
        p.reap_group();
        status
    };
    let _ = g.approvals_expire_for(&session);
    if shared.lock().await.shutting_down {
        return;
    }
    let Ok(Some(m)) = g.crew_get(&session) else {
        return;
    };
    if m.status == AgentStatus::Done {
        return;
    }
    let (to, reason) = match status {
        _ if running.killed => (AgentStatus::Ended, Some("killed")),
        Ok(s) if s.success() => (AgentStatus::Ended, None),
        _ => (AgentStatus::Failed, Some("claude exited with an error")),
    };
    let _ = g.crew_set_status(&session, to, reason);
}

/// A user message to a running agent, which starts (or queues) a turn.
pub(super) async fn send(shared: &Shared, handle: &str, text: &str) -> Result<Value, String> {
    let handle = handle.trim_start_matches('@');
    let (session, proc) = {
        let mut d = shared.lock().await;
        let (session, r) = d
            .children
            .iter_mut()
            .find(|(_, r)| r.handle == handle && !r.closed)
            .ok_or_else(|| format!("no running agent @{handle}"))?;
        r.idle_since = None;
        (session.clone(), r.proc.clone())
    };
    proc.lock()
        .await
        .send(text)
        .await
        .map_err(|e| e.to_string())?;
    global()?
        .agent_event(&session, "you", text)
        .map_err(|e| e.to_string())?;
    Ok(json!({ "sent": true }))
}

pub(super) async fn kill(shared: &Shared, handle: &str) -> Result<Value, String> {
    let handle = handle.trim_start_matches('@');
    let proc = {
        let mut d = shared.lock().await;
        let r = d
            .children
            .values_mut()
            .find(|r| r.handle == handle)
            .ok_or_else(|| format!("no running agent @{handle}"))?;
        r.killed = true;
        r.proc.clone()
    };
    proc.lock().await.kill();
    Ok(json!({ "killed": handle }))
}

pub(super) async fn list(shared: &Shared) -> Result<Value, String> {
    let g = global()?;
    let d = shared.lock().await;
    let mut out = vec![];
    for (session, r) in &d.children {
        let status = g
            .crew_get(session)
            .ok()
            .flatten()
            .map(|m| m.status.as_str().to_string());
        let pid = r.proc.try_lock().ok().and_then(|p| p.pid());
        out.push(json!({
            "handle": r.handle, "session_id": session, "project": r.project,
            "status": status, "pid": pid,
        }));
    }
    Ok(Value::Array(out))
}

/// Close agents that are done, or idle for longer than `idle_close_secs`.
pub(super) async fn close_finished(shared: &Shared) {
    let Ok(g) = global() else {
        return;
    };
    let idle_close = Duration::from_secs(shared.lock().await.cfg.agents.idle_close_secs);
    let mut to_close = vec![];
    {
        let mut d = shared.lock().await;
        for (session, r) in d.children.iter_mut() {
            if r.closed {
                continue;
            }
            let done = matches!(
                g.crew_get(session).ok().flatten().map(|m| m.status),
                Some(AgentStatus::Done)
            );
            let idle_too_long = r.idle_since.is_some_and(|t| t.elapsed() >= idle_close);
            if done || idle_too_long {
                r.closed = true;
                to_close.push(r.proc.clone());
            }
        }
    }
    for p in to_close {
        p.lock().await.close();
    }
}

/// Send idle agents their unread direct messages (and broadcasts, with
/// `messages.broadcast_wakes`) as a new turn. Marked read first, so the
/// agent's own prompt hook doesn't deliver them again.
pub(super) async fn wake_idle(shared: &Shared) {
    let Ok(mut g) = global() else {
        return;
    };
    let (cfg, idle): (crate::config::Config, Vec<ProcRef>) = {
        let d = shared.lock().await;
        let idle = d
            .children
            .iter()
            .filter(|(_, r)| r.idle_since.is_some() && !r.closed)
            .map(|(s, r)| (s.clone(), r.proc.clone()))
            .collect();
        (d.cfg.clone(), idle)
    };
    for (session, proc) in idle {
        let Ok(unread) = g.msg_unread(&session, 50) else {
            continue;
        };
        let wake: Vec<_> = unread
            .into_iter()
            .filter(|m| cfg.messages.broadcast_wakes || m.recipient.is_some())
            .collect();
        let Some((text, ids)) = crate::inject::render(&wake, cfg.messages.inject_max_chars) else {
            continue;
        };
        if g.msg_mark_read(&session, &ids).is_err() {
            continue;
        }
        if proc.lock().await.send(&text).await.is_ok() {
            let _ = g.agent_event(&session, "you", &text);
            if let Some(r) = shared.lock().await.children.get_mut(&session) {
                r.idle_since = None;
            }
        }
    }
}

/// Kill every agent and mark the running ones ended.
pub(super) async fn shutdown(shared: &Shared) {
    let children: Vec<ProcRef> = {
        let mut d = shared.lock().await;
        d.shutting_down = true;
        d.children
            .iter()
            .map(|(s, r)| (s.clone(), r.proc.clone()))
            .collect()
    };
    let mut g = global().ok();
    for (session, proc) in children {
        proc.lock().await.kill();
        if let Some(g) = g.as_mut() {
            let _ = g.approvals_expire_for(&session);
            if let Ok(Some(m)) = g.crew_get(&session)
                && m.status.is_live()
            {
                let _ = g.crew_set_status(&session, AgentStatus::Ended, Some("daemon stopped"));
            }
        }
    }
}

/// Agents a dead daemon left behind: there is only ever one daemon, so any
/// running agent xmcp started is an orphan. Stop its process group and end it.
pub(super) fn end_orphans() {
    let Ok(mut g) = global() else {
        return;
    };
    let Ok(live) = g.crew_list(&crate::store::CrewFilter {
        all: false,
        ..Default::default()
    }) else {
        return;
    };
    for m in live.into_iter().filter(|m| m.spawned) {
        if let Some(pid) = m.claude_pid.and_then(|p| i32::try_from(p).ok())
            && crate::pid::pid_alive(pid as i64)
        {
            // SAFETY: claude leads its own process group (pgid == pid).
            unsafe { libc::killpg(pid, libc::SIGTERM) };
        }
        let _ = g.approvals_expire_for(&m.session_id);
        let _ = g.crew_set_status(&m.session_id, AgentStatus::Ended, Some("daemon died"));
    }
}
