//! The settings form: every `~/.xmcp/config.toml` key, validated and saved on
//! each change.

use crate::config::{self, Config};
use crate::tui::view::fit;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Int,
    Bool,
    Text,
    List,
}

pub struct Field {
    pub section: &'static str,
    pub key: &'static str,
    pub kind: Kind,
    pub help: &'static str,
    pub get: fn(&Config) -> String,
    pub set: fn(&mut Config, &str) -> Result<(), String>,
}

fn whole<T: std::str::FromStr>(key: &str, v: &str) -> Result<T, String> {
    v.trim()
        .parse()
        .map_err(|_| format!("{key} must be a whole number"))
}

fn at_least_one(key: &str, v: &str) -> Result<u32, String> {
    match whole::<u32>(key, v)? {
        0 => Err(format!("{key} must be at least 1")),
        n => Ok(n),
    }
}

fn boolean(key: &str, v: &str) -> Result<bool, String> {
    match v.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("{key} must be true or false")),
    }
}

fn list(v: &str) -> Result<Vec<String>, String> {
    let items: Vec<String> = v
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if items.is_empty() {
        return Err("give at least one item, separated by commas".into());
    }
    Ok(items)
}

/// One field per config key, in file order.
pub fn fields() -> Vec<Field> {
    vec![
        Field {
            section: "agents",
            key: "max_running",
            kind: Kind::Int,
            help: "Agents xmcp starts that may run at once, across all projects.",
            get: |c| c.agents.max_running.to_string(),
            set: |c, v| {
                c.agents.max_running = at_least_one("max_running", v)?;
                Ok(())
            },
        },
        Field {
            section: "agents",
            key: "max_depth",
            kind: Kind::Int,
            help: "How many levels deep agents may start agents (agents you start are 1).",
            get: |c| c.agents.max_depth.to_string(),
            set: |c, v| {
                c.agents.max_depth = at_least_one("max_depth", v)?;
                Ok(())
            },
        },
        Field {
            section: "agents",
            key: "claude_bin",
            kind: Kind::Text,
            help: "The claude command agents run.",
            get: |c| c.agents.claude_bin.clone(),
            set: |c, v| {
                if v.trim().is_empty() {
                    return Err("claude_bin must not be empty".into());
                }
                c.agents.claude_bin = v.trim().to_string();
                Ok(())
            },
        },
        Field {
            section: "agents",
            key: "model",
            kind: Kind::Text,
            help: "Model for agents xmcp starts; empty uses Claude Code's default.",
            get: |c| c.agents.model.clone(),
            set: |c, v| {
                c.agents.model = v.trim().to_string();
                Ok(())
            },
        },
        Field {
            section: "agents",
            key: "idle_close_secs",
            kind: Kind::Int,
            help: "An idle agent xmcp started is closed after this many seconds.",
            get: |c| c.agents.idle_close_secs.to_string(),
            set: |c, v| {
                c.agents.idle_close_secs = whole("idle_close_secs", v)?;
                Ok(())
            },
        },
        Field {
            section: "commits",
            key: "subject_max",
            kind: Kind::Int,
            help: "Longest commit subject agent_finish accepts.",
            get: |c| c.commits.subject_max.to_string(),
            set: |c, v| {
                c.commits.subject_max = at_least_one("subject_max", v)? as usize;
                Ok(())
            },
        },
        Field {
            section: "commits",
            key: "ticket_pattern",
            kind: Kind::Text,
            help: "Regex for ticket keys in branch names, e.g. [A-Z]+-\\d+.",
            get: |c| c.commits.ticket_pattern.clone(),
            set: |c, v| {
                regex::Regex::new(v.trim())
                    .map_err(|e| format!("ticket_pattern is not a valid regex: {e}"))?;
                c.commits.ticket_pattern = v.trim().to_string();
                Ok(())
            },
        },
        Field {
            section: "locks",
            key: "stale_secs",
            kind: Kind::Int,
            help: "A file lock is dropped this long after its holder was last active.",
            get: |c| c.locks.stale_secs.to_string(),
            set: |c, v| {
                c.locks.stale_secs = whole("stale_secs", v)?;
                Ok(())
            },
        },
        Field {
            section: "messages",
            key: "inject_max_chars",
            kind: Kind::Int,
            help: "Most characters of messages added to Claude's context per prompt (0: off).",
            get: |c| c.messages.inject_max_chars.to_string(),
            set: |c, v| {
                c.messages.inject_max_chars = whole("inject_max_chars", v)?;
                Ok(())
            },
        },
        Field {
            section: "messages",
            key: "broadcast_wakes",
            kind: Kind::Bool,
            help: "Broadcasts also wake idle agents xmcp started (not just direct messages).",
            get: |c| c.messages.broadcast_wakes.to_string(),
            set: |c, v| {
                c.messages.broadcast_wakes = boolean("broadcast_wakes", v)?;
                Ok(())
            },
        },
        Field {
            section: "approval",
            key: "timeout_secs",
            kind: Kind::Int,
            help: "An unanswered permission prompt is denied after this many seconds.",
            get: |c| c.approval.timeout_secs.to_string(),
            set: |c, v| {
                c.approval.timeout_secs = whole("timeout_secs", v)?;
                Ok(())
            },
        },
        Field {
            section: "skills",
            key: "dir",
            kind: Kind::Text,
            help: "Where skills live (~/ is your home).",
            get: |c| c.skills.dir.clone(),
            set: |c, v| {
                if v.trim().is_empty() {
                    return Err("dir must not be empty".into());
                }
                c.skills.dir = v.trim().to_string();
                Ok(())
            },
        },
        Field {
            section: "skills",
            key: "interpreters",
            kind: Kind::List,
            help: "Interpreters skill scripts may use, separated by commas.",
            get: |c| c.skills.interpreters.join(", "),
            set: |c, v| {
                c.skills.interpreters = list(v)?;
                Ok(())
            },
        },
        Field {
            section: "daemon",
            key: "idle_exit_secs",
            kind: Kind::Int,
            help: "The daemon exits after this long with no agents and no requests.",
            get: |c| c.daemon.idle_exit_secs.to_string(),
            set: |c, v| {
                c.daemon.idle_exit_secs = whole("idle_exit_secs", v)?;
                Ok(())
            },
        },
        Field {
            section: "stream",
            key: "partial",
            kind: Kind::Bool,
            help: "Stream partial tokens from agents xmcp starts.",
            get: |c| c.stream.partial.to_string(),
            set: |c, v| {
                c.stream.partial = boolean("partial", v)?;
                Ok(())
            },
        },
    ]
}

/// The open form.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsUi {
    pub selected: usize,
    /// The value being typed, while editing.
    pub editing: Option<String>,
    pub cfg: Config,
    pub path: PathBuf,
    pub notice: Option<String>,
    /// The file didn't parse: saving would replace it with defaults.
    pub broken: Option<String>,
}

const DAEMON_NOTE: &str = "the daemon uses new values after it restarts (it exits when idle)";

impl SettingsUi {
    pub fn open(path: &Path) -> Self {
        let (cfg, problem) = config::load(path);
        SettingsUi {
            selected: 0,
            editing: None,
            cfg,
            path: path.to_path_buf(),
            notice: problem.as_ref().map(|p| {
                format!(
                    "config doesn't parse — fix it first; nothing is saved: {}",
                    p.replace('\n', " ")
                )
            }),
            broken: problem,
        }
    }

    fn save_with(&mut self, value: &str) -> bool {
        if let Some(p) = &self.broken {
            self.notice = Some(format!(
                "config doesn't parse — fix it first; nothing is saved: {}",
                p.replace('\n', " ")
            ));
            return false;
        }
        let fields = fields();
        let f = &fields[self.selected];
        let mut next = self.cfg.clone();
        match (f.set)(&mut next, value).and_then(|_| {
            config::save(&self.path, &next)
                .map_err(|e| format!("saving {}: {e}", self.path.display()))
        }) {
            Ok(()) => {
                self.cfg = next;
                self.notice = Some(format!("saved · {DAEMON_NOTE}"));
                true
            }
            Err(e) => {
                self.notice = Some(e);
                false
            }
        }
    }

    /// Handle a key; `false` closes the form.
    pub fn on_key(&mut self, key: KeyEvent) -> bool {
        let n = fields().len();
        if let Some(mut buf) = self.editing.take() {
            match key.code {
                KeyCode::Char(c) => {
                    buf.push(c);
                    self.editing = Some(buf);
                }
                KeyCode::Backspace => {
                    buf.pop();
                    self.editing = Some(buf);
                }
                KeyCode::Enter => {
                    if !self.save_with(&buf) {
                        self.editing = Some(buf);
                    }
                }
                KeyCode::Esc => self.notice = None,
                _ => self.editing = Some(buf),
            }
            return true;
        }
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => self.selected = (self.selected + 1) % n,
            KeyCode::Char('k') | KeyCode::Up => self.selected = (self.selected + n - 1) % n,
            KeyCode::Enter => {
                let f = &fields()[self.selected];
                if f.kind == Kind::Bool {
                    let flipped = ((f.get)(&self.cfg) != "true").to_string();
                    self.save_with(&flipped);
                } else {
                    self.editing = Some((f.get)(&self.cfg));
                }
            }
            KeyCode::Char(' ') if fields()[self.selected].kind == Kind::Bool => {
                let f = &fields()[self.selected];
                let flipped = ((f.get)(&self.cfg) != "true").to_string();
                self.save_with(&flipped);
            }
            KeyCode::Char('s') | KeyCode::Esc | KeyCode::Char('q') => return false,
            _ => {}
        }
        true
    }
}

pub fn draw(f: &mut Frame, s: &SettingsUi) {
    let area = f.area();
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(0),
            Constraint::Length(2),
            Constraint::Length(1),
        ])
        .split(area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" settings — {} ", s.path.display()));
    let w = block.inner(rows[0]).width as usize;
    let fields = fields();
    let lines: Vec<Line> = fields
        .iter()
        .enumerate()
        .map(|(i, fl)| {
            let value = match (&s.editing, i == s.selected) {
                (Some(buf), true) => format!("{buf}▏"),
                _ => (fl.get)(&s.cfg),
            };
            let text = fit(&format!("[{}] {:<18} {value}", fl.section, fl.key), w);
            if i == s.selected {
                Line::styled(text, Style::default().add_modifier(Modifier::REVERSED))
            } else {
                Line::raw(text)
            }
        })
        .collect();
    let height = block.inner(rows[0]).height as usize;
    let skip = (s.selected + 1).saturating_sub(height);
    f.render_widget(
        Paragraph::new(lines[skip.min(lines.len())..].to_vec()).block(block),
        rows[0],
    );
    let help = fields.get(s.selected).map_or("", |fl| fl.help);
    f.render_widget(Paragraph::new(fit(help, area.width as usize)), rows[1]);
    let footer = s.notice.clone().unwrap_or_else(|| {
        "j/k move · Enter edit/save · Space toggle · Esc cancel/close".to_string()
    });
    f.render_widget(
        Paragraph::new(fit(&footer, area.width as usize))
            .style(Style::default().fg(Color::DarkGray)),
        rows[2],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{self, Config};
    use crate::tui::app::on_key;
    use crate::tui::app::tests::{app_with, backspace, enter, key};
    use crate::tui::data::Snapshot;
    use crate::tui::view::tests::render;

    #[test]
    fn every_config_key_has_a_field() {
        let leaves: usize = toml::Value::try_from(Config::default())
            .unwrap()
            .as_table()
            .unwrap()
            .values()
            .map(|t| t.as_table().unwrap().len())
            .sum();
        assert_eq!(fields().len(), leaves);
    }

    #[test]
    fn set_validates_and_get_reads_back() {
        let mut c = Config::default();
        let f = |k: &str| fields().into_iter().find(|f| f.key == k).unwrap();
        assert_eq!(
            (f("max_running").set)(&mut c, "x").unwrap_err(),
            "max_running must be a whole number"
        );
        assert_eq!(
            (f("max_running").set)(&mut c, "0").unwrap_err(),
            "max_running must be at least 1"
        );
        (f("max_running").set)(&mut c, "4").unwrap();
        assert_eq!((f("max_running").get)(&c), "4");
        (f("interpreters").set)(&mut c, "bash, python3 ,node").unwrap();
        assert_eq!(c.skills.interpreters, ["bash", "python3", "node"]);
        assert!(
            (f("ticket_pattern").set)(&mut c, "([")
                .unwrap_err()
                .starts_with("ticket_pattern is not a valid regex")
        );
        (f("inject_max_chars").set)(&mut c, "0").unwrap(); // 0 = off
        assert_eq!(c.messages.inject_max_chars, 0);
    }

    #[test]
    fn a_broken_config_is_never_overwritten() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("config.toml");
        let broken = "# mine\n[agents]\nmax_running = \"two\"\nclaude_bin = \"/opt/claude\"\n";
        std::fs::write(&path, broken).unwrap();
        let mut app = app_with(Snapshot::default());
        app.ui.settings = Some(SettingsUi::open(&path));
        for _ in 0..9 {
            on_key(&mut app, key('j')); // to messages.broadcast_wakes (a bool)
        }
        on_key(&mut app, key(' '));
        on_key(&mut app, enter());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        let out = render(&app.snap, &app.ui, 100, 30);
        assert!(out.contains("fix it first"), "{out}");
    }

    #[test]
    fn form_edits_save_to_the_file() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("config.toml");
        let mut app = app_with(Snapshot::default());
        app.ui.settings = Some(SettingsUi::open(&path));
        // the first field is agents.max_running (8): Enter, Backspace, 3, Enter
        on_key(&mut app, enter());
        on_key(&mut app, backspace());
        on_key(&mut app, key('3'));
        on_key(&mut app, enter());
        assert_eq!(config::load(&path).0.agents.max_running, 3);
        let out = render(&app.snap, &app.ui, 100, 30);
        assert!(
            out.contains("[agents] max_running") && out.contains("saved"),
            "{out}"
        );
        // a bad value keeps you editing and says why
        on_key(&mut app, enter());
        on_key(&mut app, key('x'));
        on_key(&mut app, enter());
        let out = render(&app.snap, &app.ui, 100, 30);
        assert!(out.contains("must be a whole number"), "{out}");
        assert_eq!(config::load(&path).0.agents.max_running, 3);
        // Esc cancels the edit, then closes the form
        on_key(
            &mut app,
            crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Esc),
        );
        on_key(
            &mut app,
            crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Esc),
        );
        assert!(app.ui.settings.is_none());
    }
}
