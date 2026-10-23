//! Dashboard UI state: selection, focus, input line, filter, footer message.

use crate::tui::data::Snapshot;

/// Which list `j`/`k` and `a`/`d` act on.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Focus {
    #[default]
    Stack,
    Needs,
}

/// Something that needs a `y` first.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Kill(String),
}

/// The line at the bottom, while you type into it.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Chat(String),
    NewTask(String),
    DenyReason(i64, String),
    Confirm(Action),
    Filter(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ui {
    /// Index into the (filtered) cards.
    pub selected: usize,
    /// Index into the needs-you list.
    pub need: usize,
    pub focus: Focus,
    pub input: Option<Input>,
    /// Words every shown card and feed line must contain.
    pub filter: String,
    /// The footer's message (an action's result or error) instead of the key hints.
    pub status_line: Option<String>,
    /// Conversation lines in the selected card.
    pub card_lines: u32,
    /// The settings form, while it is open.
    pub settings: Option<crate::tui::settings::SettingsUi>,
}

impl Default for Ui {
    fn default() -> Self {
        Ui {
            selected: 0,
            need: 0,
            focus: Focus::Stack,
            input: None,
            filter: String::new(),
            status_line: None,
            card_lines: 8,
            settings: None,
        }
    }
}

impl Ui {
    pub fn select_next(&mut self, n: usize) {
        self.selected = if n == 0 { 0 } else { (self.selected + 1) % n };
    }

    pub fn select_prev(&mut self, n: usize) {
        self.selected = if n == 0 {
            0
        } else {
            (self.selected + n - 1) % n
        };
    }

    /// Keep the same agent selected when a new snapshot reorders the stack.
    pub fn keep_selection(&mut self, prev: &Snapshot, next: &Snapshot) {
        let handle = prev.cards.get(self.selected).map(|c| &c.member.handle);
        self.selected = handle
            .and_then(|h| next.cards.iter().position(|c| &c.member.handle == h))
            .unwrap_or(self.selected)
            .min(next.cards.len().saturating_sub(1));
        self.need = self.need.min(next.needs.len().saturating_sub(1));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::{AgentStatus, CrewMember};
    use crate::tui::data::{Card, Line, Snapshot, Who};

    pub fn member(
        handle: &str,
        status: AgentStatus,
        task: &str,
        reason: Option<&str>,
    ) -> CrewMember {
        CrewMember {
            session_id: format!("{handle}11"),
            handle: handle.into(),
            project: "/r/p".into(),
            ticket: None,
            spawned: true,
            parent: None,
            depth: 1,
            claude_pid: None,
            status,
            status_reason: reason.map(String::from),
            task: Some(task.into()),
            started_at: "2026-10-22T10:00:00.000Z".into(),
            last_seen: "2026-10-22T10:00:00.000Z".into(),
            ended_at: None,
        }
    }

    pub fn line(who: Who, text: &str) -> Line {
        Line {
            ts: "2026-10-22T10:00:00.000Z".into(),
            who,
            text: text.into(),
        }
    }

    /// @aaaaaa working with 3 lines, @bbbbbb blocked, @cccccc idle.
    pub fn three_cards() -> Snapshot {
        Snapshot {
            cards: vec![
                Card {
                    member: member("aaaaaa", AgentStatus::Working, "fix auth", None),
                    lines: vec![
                        line(Who::You, "fix the refresh token bug"),
                        line(Who::Tool, "Edit src/auth.rs"),
                        line(Who::Agent, "Fixed; tests pass."),
                    ],
                    ctx_tokens: Some(471_000),
                },
                Card {
                    member: member(
                        "bbbbbb",
                        AgentStatus::Blocked,
                        "add locks",
                        Some("lock on src/mcp.rs"),
                    ),
                    lines: vec![line(Who::Agent, "bb reply")],
                    ctx_tokens: None,
                },
                Card {
                    member: member("cccccc", AgentStatus::Idle, "add /health", None),
                    lines: vec![line(Who::Agent, "cc reply")],
                    ctx_tokens: None,
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn selection_wraps_and_follows_the_handle_across_snapshots() {
        let a = three_cards();
        let mut ui = Ui::default();
        ui.select_prev(3);
        assert_eq!(ui.selected, 2); // wraps
        ui.select_next(3);
        ui.select_next(3);
        assert_eq!(ui.selected, 1); // @bbbbbb
        let mut b = three_cards();
        b.cards.swap(0, 1);
        ui.keep_selection(&a, &b);
        assert_eq!(b.cards[ui.selected].member.handle, "bbbbbb");
        b.cards.clear();
        ui.keep_selection(&a, &b);
        assert_eq!(ui.selected, 0);
    }
}
