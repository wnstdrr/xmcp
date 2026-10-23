//! `xmcp tui -H`: the dashboard's activity as plain lines on stdout, and
//! commands on stdin (chat, `/approve`, `/deny`, `/spawn`, `/stop`).

use crate::store::{SessionKind, Store};
use crate::tui::app::{self, Effect};
use crate::tui::data::{Need, Who};
use crate::tui::view::{message_text, need_line};
use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

/// `HH:MM:SS` of an RFC 3339 timestamp.
fn hhmmss(ts: &str) -> &str {
    ts.get(11..19).unwrap_or(ts)
}

pub fn conversation_line(ts: &str, handle: &str, who: &Who, text: &str) -> String {
    let mark = match who {
        Who::You => '>',
        Who::Tool => '-',
        Who::Agent => '<',
    };
    format!(
        "{} @{handle} {mark} {}",
        hhmmss(ts),
        text.replace('\n', " ")
    )
}

/// A stdin line as an effect; `project` is where broadcasts and new agents go.
pub fn command(line: &str, project: &str) -> Result<Effect, String> {
    let line = line.trim();
    let id = |s: Option<&str>| {
        s.and_then(|s| s.trim_start_matches('#').parse::<i64>().ok())
            .ok_or_else(|| format!("{line}: give an approval number"))
    };
    let Some(rest) = line.strip_prefix('/') else {
        let (to, body) = app::parse_chat(line);
        return Ok(Effect::Send {
            to,
            project: project.to_string(),
            body,
        });
    };
    let (cmd, arg) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let arg = arg.trim();
    match cmd {
        "approve" => Ok(Effect::Approve(id(Some(arg))?, true, None)),
        "deny" => {
            let (n, reason) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
            let reason = reason.trim();
            Ok(Effect::Approve(
                id(Some(n))?,
                false,
                (!reason.is_empty()).then(|| reason.to_string()),
            ))
        }
        "spawn" if !arg.is_empty() => Ok(Effect::Spawn {
            project: project.to_string(),
            task: arg.to_string(),
        }),
        "stop" if !arg.is_empty() => Ok(Effect::Kill(arg.trim_start_matches('@').to_string())),
        _ => Err(format!(
            "unknown command {line}: use /approve ID, /deny ID [reason], /spawn TASK, /stop HANDLE, or chat"
        )),
    }
}

/// Where the feed has got to.
struct Cursor {
    session_event: i64,
    agent_event: i64,
    message: i64,
    needs: HashSet<String>,
}

fn current_needs(g: &Store, skills_dir: &Path) -> Vec<Need> {
    let mut needs: Vec<Need> = g
        .approvals_pending()
        .unwrap_or_default()
        .into_iter()
        .map(Need::Approval)
        .collect();
    needs.extend(
        crate::skills::load(skills_dir)
            .0
            .into_iter()
            .filter(|s| s.draft)
            .map(Need::Draft),
    );
    needs
}

/// Print everything new since `c`, and move `c` past it.
fn print_new(
    g: &Store,
    skills_dir: &Path,
    project: Option<&str>,
    c: &mut Cursor,
    out: &mut impl Write,
) {
    let in_project = |session: &str| -> Option<String> {
        let m = g.crew_get(session).ok().flatten()?;
        (project.is_none() || project == Some(m.project.as_str())).then_some(m.handle)
    };
    for e in g
        .session_events_since(c.session_event, 500)
        .unwrap_or_default()
    {
        c.session_event = e.id;
        let who = match e.kind {
            Some(SessionKind::Prompt) => Who::You,
            Some(SessionKind::Tool) => Who::Tool,
            Some(SessionKind::Stop) if e.text.is_some() => Who::Agent,
            _ => continue,
        };
        if let Some(h) = in_project(&e.session_id) {
            let _ = writeln!(
                out,
                "{}",
                conversation_line(&e.ts, &h, &who, e.text.as_deref().unwrap_or(""))
            );
        }
    }
    for (id, ts, session, kind, text) in
        g.agent_events_since(c.agent_event, 500).unwrap_or_default()
    {
        c.agent_event = id;
        let who = match kind.as_str() {
            "you" => Who::You,
            "tool" => Who::Tool,
            "assistant" => Who::Agent,
            _ => continue,
        };
        if let Some(h) = in_project(&session) {
            let _ = writeln!(
                out,
                "{}",
                conversation_line(&ts, &h, &who, text.as_deref().unwrap_or(""))
            );
        }
    }
    for m in g.msg_since(c.message, 500).unwrap_or_default() {
        c.message = m.id;
        if project.is_none() || project == Some(m.project.as_str()) {
            let _ = writeln!(out, "{} {}", hhmmss(&m.ts), message_text(&m));
        }
    }
    for n in current_needs(g, skills_dir) {
        if c.needs.insert(n.key()) {
            let when = g.ts_ago(0).unwrap_or_default();
            let what = match &n {
                Need::Approval(_) => format!("needs you: {}", need_line(&n)),
                Need::Draft(s) => format!(
                    "draft {} by {}",
                    s.name,
                    s.author.as_deref().unwrap_or("the user")
                ),
            };
            let _ = writeln!(out, "{} {what}", hhmmss(&when));
        }
    }
    let _ = out.flush();
}

/// Print new activity every 500 ms and run stdin commands, until stdin ends.
pub fn run(
    db: &Path,
    skills_dir: &Path,
    project: Option<&str>,
    home_project: &str,
) -> anyhow::Result<()> {
    let g = Store::open_path(db)?;
    // Start from now.
    let mut c = Cursor {
        session_event: g.max_session_event_id()?,
        agent_event: g.max_agent_event_id()?,
        message: g.msg_feed(None, 1)?.last().map_or(0, |m| m.id),
        needs: current_needs(&g, skills_dir)
            .iter()
            .map(Need::key)
            .collect(),
    };
    // What already waits for you, so it can be answered.
    let mut out = std::io::stdout();
    let now = g.ts_ago(0).unwrap_or_default();
    for n in current_needs(&g, skills_dir) {
        let line = match &n {
            Need::Approval(_) => format!("needs you: {}", need_line(&n)),
            Need::Draft(s) => format!(
                "draft {} by {}",
                s.name,
                s.author.as_deref().unwrap_or("the user")
            ),
        };
        let _ = writeln!(out, "{} {line}", hhmmss(&now));
    }
    let (tx, rx) = mpsc::channel::<Option<String>>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(Some(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(None);
    });
    loop {
        print_new(&g, skills_dir, project, &mut c, &mut out);
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Some(line)) if line.trim().is_empty() => {}
            Ok(Some(line)) => {
                let reply = command(&line, project.unwrap_or(home_project))
                    .and_then(|e| app::apply(&e, db, skills_dir));
                let _ = writeln!(out, "{}", reply.unwrap_or_else(|e| e));
            }
            Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                print_new(&g, skills_dir, project, &mut c, &mut out);
                return Ok(());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::Effect;
    use crate::tui::data::Who;

    #[test]
    fn lines_are_timestamped_and_marked() {
        assert_eq!(
            conversation_line(
                "2026-10-22T10:42:07.123Z",
                "abcdef",
                &Who::Tool,
                "Edit src/a.rs"
            ),
            "10:42:07 @abcdef - Edit src/a.rs"
        );
        assert_eq!(
            conversation_line(
                "2026-10-22T10:42:07.123Z",
                "abcdef",
                &Who::Agent,
                "two\nlines"
            ),
            "10:42:07 @abcdef < two lines"
        );
    }

    #[test]
    fn commands_parse_to_effects() {
        let p = "/r/p";
        assert_eq!(command("/approve 3", p), Ok(Effect::Approve(3, true, None)));
        assert_eq!(
            command("/deny 3 use staging", p),
            Ok(Effect::Approve(3, false, Some("use staging".into())))
        );
        assert_eq!(
            command("/spawn add health", p),
            Ok(Effect::Spawn {
                project: p.into(),
                task: "add health".into()
            })
        );
        assert_eq!(
            command("/stop @abcdef", p),
            Ok(Effect::Kill("abcdef".into()))
        );
        assert_eq!(
            command("@abcdef rebase", p),
            Ok(Effect::Send {
                to: Some("abcdef".into()),
                project: p.into(),
                body: "rebase".into()
            })
        );
        assert_eq!(
            command("standup", p),
            Ok(Effect::Send {
                to: None,
                project: p.into(),
                body: "standup".into()
            })
        );
        assert!(command("/approve x", p).is_err());
        assert!(command("/nope", p).is_err());
    }
}
