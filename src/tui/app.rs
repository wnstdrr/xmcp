//! Keys become effects; effects run against the store, the daemon and the
//! skills directory, and come back as a footer message.

use crate::store::Store;
pub use crate::tui::data::{Need, Snapshot};
pub use crate::tui::state::{Action, Focus, Input, Ui};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::Path;

/// Something to do outside the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// A message from you: to one agent, or to all in `project`.
    Send {
        to: Option<String>,
        project: String,
        body: String,
    },
    Spawn {
        project: String,
        task: String,
    },
    Kill(String),
    /// Allow or deny an approval, with an optional reason.
    Approve(i64, bool, Option<String>),
    /// Approve or reject a skill draft.
    Draft(String, bool),
    Settings,
    Quit,
}

pub struct App {
    pub ui: Ui,
    pub snap: Snapshot,
    /// `-p`: only this project (also where new agents go when none is selected).
    pub project: Option<String>,
    /// The project of the directory `xmcp tui` runs in: the last fallback.
    pub home: Option<String>,
}

impl App {
    /// The project the selected agent works in, else `-p`.
    pub fn selected_project(&self) -> Option<String> {
        let cards = crate::tui::view::visible(&self.snap, &self.ui);
        cards
            .get(self.ui.selected)
            .map(|c| c.member.project.clone())
            .or_else(|| self.project.clone())
            .or_else(|| self.home.clone())
    }
}

/// `@handle text` → (Some(handle), text); anything else → (None, text).
pub(crate) fn parse_chat(line: &str) -> (Option<String>, String) {
    let line = line.trim();
    match line.strip_prefix('@') {
        Some(rest) => {
            let (h, body) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            (Some(h.to_string()), body.trim().to_string())
        }
        None => (None, line.to_string()),
    }
}

/// Typing into the input line: `Some(text)` once Enter is pressed.
fn edit(buf: &mut String, key: &KeyEvent) -> Option<Option<String>> {
    match key.code {
        KeyCode::Char(c) => buf.push(c),
        KeyCode::Backspace => {
            buf.pop();
        }
        KeyCode::Enter => return Some(Some(std::mem::take(buf))),
        KeyCode::Esc => return Some(None),
        _ => {}
    }
    None
}

/// Handle one key: update the UI, and say what else to do.
pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Effect> {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Some(Effect::Quit);
    }
    if let Some(mut form) = app.ui.settings.take() {
        if form.on_key(key) {
            app.ui.settings = Some(form);
        }
        return None;
    }
    if let Some(input) = app.ui.input.take() {
        return on_input(app, input, key);
    }
    app.ui.status_line = None;
    let n = crate::tui::view::visible(&app.snap, &app.ui).len();
    match (app.ui.focus, key.code) {
        (_, KeyCode::Char('q')) => return Some(Effect::Quit),
        (_, KeyCode::Tab) => {
            app.ui.focus = match app.ui.focus {
                Focus::Stack => Focus::Needs,
                Focus::Needs => Focus::Stack,
            }
        }
        (_, KeyCode::Char('i')) => app.ui.input = Some(Input::Chat(String::new())),
        (_, KeyCode::Char('n')) => app.ui.input = Some(Input::NewTask(String::new())),
        (_, KeyCode::Char('s')) => return Some(Effect::Settings),
        (_, KeyCode::Char('/')) => app.ui.input = Some(Input::Filter(app.ui.filter.clone())),
        (Focus::Stack, KeyCode::Char('x')) => {
            let cards = crate::tui::view::visible(&app.snap, &app.ui);
            match cards.get(app.ui.selected) {
                Some(c) if c.member.spawned && c.member.status.is_live() => {
                    app.ui.input = Some(Input::Confirm(Action::Kill(c.member.handle.clone())))
                }
                Some(_) => {
                    app.ui.status_line =
                        Some("only running agents xmcp started can be stopped here".into())
                }
                None => {}
            }
        }
        (Focus::Needs, KeyCode::Char('a' | 'd')) if app.ui.need_gone => {
            app.ui.status_line =
                Some("that request was answered elsewhere; pick one with j/k".into());
        }
        (Focus::Needs, KeyCode::Char(c @ ('a' | 'd'))) => {
            let allow = c == 'a';
            match app.snap.needs.get(app.ui.need) {
                Some(Need::Approval(a)) if allow => return Some(Effect::Approve(a.id, true, None)),
                Some(Need::Approval(a)) => {
                    app.ui.input = Some(Input::DenyReason(a.id, String::new()))
                }
                Some(Need::Draft(s)) => return Some(Effect::Draft(s.name.clone(), allow)),
                None => {}
            }
        }
        (Focus::Stack, KeyCode::Char('j') | KeyCode::Down) => app.ui.select_next(n),
        (Focus::Stack, KeyCode::Char('k') | KeyCode::Up) => app.ui.select_prev(n),
        (Focus::Needs, KeyCode::Char('j') | KeyCode::Down) => {
            app.ui.need_gone = false;
            let m = app.snap.needs.len();
            app.ui.need = if m == 0 { 0 } else { (app.ui.need + 1) % m };
        }
        (Focus::Needs, KeyCode::Char('k') | KeyCode::Up) => {
            app.ui.need_gone = false;
            let m = app.snap.needs.len();
            app.ui.need = if m == 0 { 0 } else { (app.ui.need + m - 1) % m };
        }
        _ => {}
    }
    None
}

fn on_input(app: &mut App, input: Input, key: KeyEvent) -> Option<Effect> {
    match input {
        Input::Chat(mut buf) => match edit(&mut buf, &key) {
            None => {
                app.ui.input = Some(Input::Chat(buf));
                None
            }
            Some(None) => None,
            Some(Some(line)) => {
                let (to, body) = parse_chat(&line);
                if body.is_empty() {
                    return None;
                }
                let Some(project) = app.selected_project() else {
                    app.ui.status_line =
                        Some("no project: select an agent or start with -p".into());
                    return None;
                };
                Some(Effect::Send { to, project, body })
            }
        },
        Input::NewTask(mut buf) => match edit(&mut buf, &key) {
            None => {
                app.ui.input = Some(Input::NewTask(buf));
                None
            }
            Some(None) => None,
            Some(Some(task)) if task.trim().is_empty() => None,
            Some(Some(task)) => {
                let Some(project) = app.selected_project() else {
                    app.ui.status_line =
                        Some("no project: select an agent or start with -p".into());
                    return None;
                };
                Some(Effect::Spawn {
                    project,
                    task: task.trim().to_string(),
                })
            }
        },
        Input::DenyReason(id, mut buf) => match edit(&mut buf, &key) {
            None => {
                app.ui.input = Some(Input::DenyReason(id, buf));
                None
            }
            Some(None) => None,
            Some(Some(r)) => {
                let r = r.trim().to_string();
                Some(Effect::Approve(id, false, (!r.is_empty()).then_some(r)))
            }
        },
        Input::Confirm(Action::Kill(h)) => {
            (key.code == KeyCode::Char('y')).then_some(Effect::Kill(h))
        }
        Input::Filter(mut buf) => {
            match key.code {
                KeyCode::Enter => {}
                KeyCode::Esc => app.ui.filter.clear(),
                _ => {
                    edit(&mut buf, &key);
                    app.ui.filter = buf.clone();
                    app.ui.selected = 0;
                    app.ui.input = Some(Input::Filter(buf));
                }
            }
            None
        }
    }
}

/// [`apply_with_socket`] with the daemon's usual socket.
pub fn apply(effect: &Effect, db: &Path, skills_dir: &Path) -> Result<String, String> {
    apply_with_socket(effect, db, skills_dir, &crate::daemon::socket_path())
}

/// Do `effect`; a one-line result or error for the footer.
pub fn apply_with_socket(
    effect: &Effect,
    db: &Path,
    skills_dir: &Path,
    sock: &Path,
) -> Result<String, String> {
    use crate::daemon::{client, proto::Request};
    let daemon = |e: anyhow::Error| format!("{e:#}");
    let store = || Store::open_path(db).map_err(|e| e.to_string());
    match effect {
        Effect::Send { to, project, body } => {
            let m = store()?
                .msg_send(project, None, to.as_deref(), body)
                .map_err(|e| e.to_string())?;
            Ok(match m.recipient_handle {
                Some(h) => format!("sent to @{h}"),
                None => {
                    let name = Path::new(project)
                        .file_name()
                        .map_or(project.clone(), |n| n.to_string_lossy().into_owned());
                    format!("sent to all in {name}")
                }
            })
        }
        Effect::Spawn { project, task } => {
            client::ensure_running_sync(sock).map_err(daemon)?;
            let v = client::call_sync_at(
                sock,
                &Request::Spawn {
                    project: project.clone(),
                    task: task.clone(),
                    parent: None,
                    ticket: None,
                },
            )
            .map_err(daemon)?;
            Ok(format!("started @{}", v["handle"].as_str().unwrap_or("?")))
        }
        Effect::Kill(h) => {
            client::call_sync_at(sock, &Request::Kill { handle: h.clone() }).map_err(daemon)?;
            Ok(format!("stopped @{h}"))
        }
        Effect::Approve(id, allow, reason) => {
            store()?
                .approval_decide(*id, *allow, reason.as_deref())
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "{} #{id}",
                if *allow { "allowed" } else { "denied" }
            ))
        }
        Effect::Draft(name, ok) => {
            if *ok {
                crate::skills::approve(skills_dir, name)?;
                Ok(format!("approved {name}"))
            } else {
                crate::skills::reject(skills_dir, name)?;
                Ok(format!("rejected {name}"))
            }
        }
        Effect::Settings | Effect::Quit => Ok(String::new()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::{Approval, Message, Store};
    use crate::tui::state::tests::three_cards;
    use crate::tui::view::tests::render;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    pub fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }
    pub fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }
    pub fn tab() -> KeyEvent {
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)
    }
    pub fn backspace() -> KeyEvent {
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)
    }
    pub fn app_with(snap: Snapshot) -> App {
        App {
            ui: Ui::default(),
            snap,
            project: None,
            home: None,
        }
    }
    pub fn typed(app: &mut App, s: &str) {
        for c in s.chars() {
            on_key(app, key(c));
        }
    }

    pub fn with_feed_and_needs() -> Snapshot {
        let mut s = three_cards();
        let msg = |id, from: Option<&str>, to: Option<&str>, body: &str| Message {
            id,
            ts: "2026-10-22T10:42:00.000Z".into(),
            project: "/r/p".into(),
            sender: from.map(|h| format!("{h}11")),
            sender_handle: from.map(String::from),
            recipient: to.map(|h| format!("{h}11")),
            recipient_handle: to.map(String::from),
            body: body.into(),
        };
        s.feed = vec![
            msg(1, Some("aaaaaa"), None, "deploy is frozen"),
            msg(2, None, Some("bbbbbb"), "rebase"),
        ];
        s.needs = vec![
            Need::Approval(Approval {
                id: 3,
                ts: "t".into(),
                session_id: "bbbbbb11".into(),
                handle: Some("bbbbbb".into()),
                tool: "Write".into(),
                input: serde_json::json!({"file_path": "a.txt"}),
                status: "pending".into(),
                reason: None,
            }),
            Need::Draft(crate::skills::Skill {
                name: "greet".into(),
                description: "say hi".into(),
                instructions: String::new(),
                run: None,
                args: None,
                author: Some("@aaaaaa".into()),
                draft: true,
                dir: Default::default(),
            }),
        ];
        s
    }

    /// A DB with agent work1111 (spawned, /r/p), its pending approval #1, and
    /// a skill draft `greet` under `<dir>/skills`.
    fn seeded_mix() -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("global.db");
        let mut s = Store::open_path(&db).unwrap();
        s.crew_ensure("work1111", "/r/p", None).unwrap();
        s.crew_mark_spawned("work1111", None, None).unwrap();
        s.approval_request("work1111", "Write", &serde_json::json!({"file_path": "a"}))
            .unwrap();
        crate::skills::write_draft(
            &d.path().join("skills"),
            &crate::skills::NewSkill {
                name: "greet".into(),
                description: "say hi".into(),
                instructions: "go".into(),
                ..Default::default()
            },
            Some("@work11"),
            &["bash".into()],
        )
        .unwrap();
        (d, db)
    }

    #[test]
    fn failed_actions_show_in_the_footer() {
        let (d, db) = seeded_mix();
        let mut app = app_with(
            crate::tui::data::snapshot(Some(&db), &d.path().join("skills"), None, 8).unwrap(),
        );
        let r = apply_with_socket(
            &Effect::Kill("work11".into()),
            &db,
            d.path(),
            &d.path().join("no-daemon.sock"),
        );
        app.ui.status_line = r.err();
        let out = render(&app.snap, &app.ui, 100, 20);
        assert!(
            out.lines().last().unwrap().contains("not reachable"),
            "{out}"
        );
    }

    #[test]
    fn approvals_and_drafts_from_the_needs_list() {
        let (d, db) = seeded_mix();
        let skills = d.path().join("skills");
        let mut app = app_with(crate::tui::data::snapshot(Some(&db), &skills, None, 8).unwrap());
        on_key(&mut app, tab()); // focus needs: approval #1 first
        assert_eq!(
            on_key(&mut app, key('a')),
            Some(Effect::Approve(1, true, None))
        );
        assert_eq!(on_key(&mut app, key('d')), None); // asks for a reason
        typed(&mut app, "no");
        assert_eq!(
            on_key(&mut app, enter()),
            Some(Effect::Approve(1, false, Some("no".into())))
        );
        on_key(&mut app, key('j')); // the draft
        assert_eq!(
            on_key(&mut app, key('a')),
            Some(Effect::Draft("greet".into(), true))
        );
        let sock = d.path().join("no.sock");
        assert_eq!(
            apply_with_socket(&Effect::Approve(1, true, None), &db, &skills, &sock).unwrap(),
            "allowed #1"
        );
        assert_eq!(
            apply_with_socket(&Effect::Draft("greet".into(), true), &db, &skills, &sock).unwrap(),
            "approved greet"
        );
    }

    #[test]
    fn stop_asks_first_new_task_spawns_and_filter_narrows() {
        let mut app = app_with(three_cards()); // @aaaaaa is spawned, in /r/p
        assert_eq!(on_key(&mut app, key('x')), None); // asks y/n
        assert_eq!(
            on_key(&mut app, key('y')),
            Some(Effect::Kill("aaaaaa".into()))
        );
        on_key(&mut app, key('x'));
        assert_eq!(on_key(&mut app, key('n')), None); // no: cancelled
        assert!(app.ui.input.is_none());
        typed(&mut app, "nadd health");
        assert_eq!(
            on_key(&mut app, enter()),
            Some(Effect::Spawn {
                project: "/r/p".into(),
                task: "add health".into()
            })
        );
        typed(&mut app, "/locks");
        assert_eq!(app.ui.filter, "locks");
        on_key(&mut app, enter());
        let out = render(&app.snap, &app.ui, 100, 20);
        assert!(out.contains("@bbbbbb") && !out.contains("@cccccc"), "{out}");
        assert_eq!(on_key(&mut app, key('s')), Some(Effect::Settings));
    }

    #[test]
    fn new_agent_without_any_agent_goes_to_the_current_project() {
        let mut app = app_with(Snapshot {
            waiting: true,
            ..Default::default()
        });
        app.home = Some("/r/home".into());
        typed(&mut app, "nsay hi");
        assert_eq!(
            on_key(&mut app, enter()),
            Some(Effect::Spawn {
                project: "/r/home".into(),
                task: "say hi".into()
            })
        );
    }

    #[test]
    fn chat_direct_and_broadcast() {
        let mut app = app_with(three_cards()); // selected @aaaaaa in /r/p
        typed(&mut app, "i@bbbbbb please rebase");
        assert_eq!(
            on_key(&mut app, enter()),
            Some(Effect::Send {
                to: Some("bbbbbb".into()),
                project: "/r/p".into(),
                body: "please rebase".into()
            })
        );
        typed(&mut app, "istandupx");
        on_key(&mut app, backspace());
        assert_eq!(
            on_key(&mut app, enter()),
            Some(Effect::Send {
                to: None,
                project: "/r/p".into(),
                body: "standup".into()
            })
        );
        on_key(&mut app, key('i'));
        assert_eq!(on_key(&mut app, enter()), None); // empty line: nothing
        assert!(app.ui.input.is_none());
    }

    #[test]
    fn feed_and_needs_render() {
        let snap = with_feed_and_needs();
        let out = render(&snap, &Ui::default(), 120, 30);
        assert!(
            out.contains("10:42 @aaaaaa → all: deploy is frozen")
                && out.contains("user → @bbbbbb: rebase"),
            "{out}"
        );
        assert!(
            out.contains("#3 @bbbbbb Write") && out.contains("draft greet — say hi (by @aaaaaa)"),
            "{out}"
        );
        let mut app = app_with(snap);
        typed(&mut app, "ihello");
        let out = render(&app.snap, &app.ui, 120, 30);
        assert!(out.lines().last().unwrap().contains("chat> hello"), "{out}");
    }

    #[test]
    fn apply_send_writes_the_message() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("global.db");
        Store::open_path(&db)
            .unwrap()
            .crew_ensure("aaaaaa11", "/r/p", None)
            .unwrap();
        let sock = d.path().join("no.sock");
        let r = apply_with_socket(
            &Effect::Send {
                to: Some("aaaaaa".into()),
                project: "/r/p".into(),
                body: "hi".into(),
            },
            &db,
            d.path(),
            &sock,
        );
        assert_eq!(r.unwrap(), "sent to @aaaaaa");
        assert_eq!(
            Store::open_path(&db)
                .unwrap()
                .msg_unread("aaaaaa11", 5)
                .unwrap()[0]
                .body,
            "hi"
        );
        let r = apply_with_socket(
            &Effect::Send {
                to: None,
                project: "/r/p".into(),
                body: "all".into(),
            },
            &db,
            d.path(),
            &sock,
        );
        assert_eq!(r.unwrap(), "sent to all in p");
        let r = apply_with_socket(
            &Effect::Send {
                to: Some("nobody".into()),
                project: "/r/p".into(),
                body: "x".into(),
            },
            &db,
            d.path(),
            &sock,
        );
        assert_eq!(r.unwrap_err(), "no agent nobody");
    }
}
