//! Drawing the dashboard from a snapshot and the UI state (pure; tested
//! against ratatui's TestBackend).

use crate::store::AgentStatus;
use crate::store::Message;
use crate::tui::context::format_tokens;
use crate::tui::data::{Card, Need, Snapshot, Who};
use crate::tui::state::{Focus, Input, Ui};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use unicode_width::UnicodeWidthChar;

pub const KEYS: &str = "j/k select · Tab needs you · i chat · n new agent · x stop · a/d decide · s settings · / filter · q quit";

const WAITING: &str =
    "waiting for agents… (start one with n, or use Claude Code with xmcp hooks installed)";

/// `text` cut to `width` columns, ending in `…` when cut.
pub fn fit(text: &str, width: usize) -> String {
    let text: String = text
        .chars()
        .map(|c| if c == '\n' { ' ' } else { c })
        .collect();
    let total: usize = text.chars().map(|c| c.width().unwrap_or(0)).sum();
    if total <= width {
        return text;
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    if width > 0 {
        out.push('…');
    }
    out
}

pub fn status_color(s: AgentStatus) -> Color {
    match s {
        AgentStatus::Working | AgentStatus::Starting => Color::Green,
        AgentStatus::Idle | AgentStatus::Waiting => Color::Blue,
        AgentStatus::Blocked | AgentStatus::NeedsApproval => Color::Yellow,
        AgentStatus::Failed => Color::Red,
        AgentStatus::Done | AgentStatus::Ended => Color::DarkGray,
    }
}

/// The cards the filter lets through.
pub fn visible<'a>(snap: &'a Snapshot, ui: &Ui) -> Vec<&'a Card> {
    snap.cards
        .iter()
        .filter(|c| {
            ui.filter.is_empty() || {
                let m = &c.member;
                let hay = format!(
                    "@{} {} {} {}",
                    m.handle,
                    m.status.as_str(),
                    m.task.as_deref().unwrap_or(""),
                    c.lines
                        .iter()
                        .map(|l| l.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                );
                crate::tui::text::matches(&ui.filter, &hay)
            }
        })
        .collect()
}

fn summary(c: &Card) -> String {
    let m = &c.member;
    let mut s = format!("{} {}", m.status.as_str(), m.task.as_deref().unwrap_or("-"));
    if let Some(r) = &m.status_reason {
        s.push_str(&format!(" — {r}"));
    }
    if let Some(t) = c.ctx_tokens {
        s.push_str(&format!("  ctx {}", format_tokens(t)));
    }
    s
}

fn one_line(c: &Card, width: u16) -> Line<'static> {
    let m = &c.member;
    let rest = {
        let mut s = format!(
            "{:<14} {}",
            m.status.as_str(),
            m.task.as_deref().unwrap_or("-")
        );
        if let Some(r) = &m.status_reason {
            s.push_str(&format!("  — {r}"));
        }
        if let Some(t) = c.ctx_tokens {
            s.push_str(&format!("  ctx {}", format_tokens(t)));
        }
        s
    };
    let text = fit(&format!("▸ @{} {rest}", m.handle), width as usize);
    Line::styled(text, Style::default().fg(status_color(m.status)))
}

fn card_height(c: &Card, selected: bool, ui: &Ui) -> u16 {
    if selected {
        (c.lines.len().min(ui.card_lines as usize) as u16).max(1) + 2
    } else {
        1
    }
}

fn draw_stack(f: &mut Frame, area: Rect, snap: &Snapshot, ui: &Ui) {
    let cards = visible(snap, ui);
    if snap.waiting || cards.is_empty() {
        let msg = if snap.waiting {
            WAITING
        } else {
            "no agents match the filter"
        };
        f.render_widget(Paragraph::new(fit(msg, area.width as usize)), area);
        return;
    }
    let selected = ui.selected.min(cards.len() - 1);
    let heights: Vec<u16> = cards
        .iter()
        .enumerate()
        .map(|(i, c)| card_height(c, i == selected, ui))
        .collect();
    // Scroll so the selected card fits.
    let mut start = 0;
    while start < selected && heights[start..=selected].iter().sum::<u16>() > area.height {
        start += 1;
    }
    let mut y = area.y;
    for (i, c) in cards.iter().enumerate().skip(start) {
        let h = heights[i];
        if y >= area.y + area.height {
            break;
        }
        let h = h.min(area.y + area.height - y);
        let rect = Rect::new(area.x, y, area.width, h);
        if i == selected {
            let color = status_color(c.member.status);
            let inner_w = area.width.saturating_sub(2) as usize;
            let title = fit(&format!(" @{} {} ", c.member.handle, summary(c)), inner_w);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(color))
                .title(Span::styled(
                    title,
                    Style::default().add_modifier(Modifier::BOLD),
                ));
            let skip = c.lines.len().saturating_sub(ui.card_lines as usize);
            let body: Vec<Line> = c.lines[skip..]
                .iter()
                .map(|l| {
                    let p = match l.who {
                        Who::You => "> ",
                        Who::Tool => "- ",
                        Who::Agent => "< ",
                    };
                    Line::raw(fit(&format!("{p}{}", l.text), inner_w))
                })
                .collect();
            f.render_widget(Paragraph::new(body).block(block), rect);
        } else {
            f.render_widget(Paragraph::new(one_line(c, area.width)), rect);
        }
        y += h;
    }
}

/// `HH:MM` of an RFC 3339 timestamp.
fn hhmm(ts: &str) -> &str {
    ts.get(11..16).unwrap_or(ts)
}

/// A message without its time: `from → to: body`.
pub fn message_text(m: &Message) -> String {
    let from = match (&m.sender, &m.sender_handle) {
        (None, _) => "user".to_string(),
        (Some(_), Some(h)) => format!("@{h}"),
        (Some(id), None) => format!("@{id}"),
    };
    let to = match (&m.recipient, &m.recipient_handle) {
        (None, _) => "all".to_string(),
        (Some(_), Some(h)) => format!("@{h}"),
        (Some(id), None) => format!("@{id}"),
    };
    format!("{from} → {to}: {}", m.body.replace('\n', " "))
}

pub fn feed_line(m: &Message) -> String {
    format!("{} {}", hhmm(&m.ts), message_text(m))
}

pub fn need_line(n: &Need) -> String {
    match n {
        Need::Approval(a) => format!(
            "#{} @{} {} {}",
            a.id,
            a.handle.as_deref().unwrap_or(&a.session_id),
            a.tool,
            a.input
        ),
        Need::Draft(s) => format!(
            "draft {} — {} (by {})",
            s.name,
            s.description,
            s.author.as_deref().unwrap_or("the user")
        ),
    }
}

fn draw_right(f: &mut Frame, area: Rect, snap: &Snapshot, ui: &Ui) {
    let needs_h = if snap.needs.is_empty() {
        0
    } else {
        (snap.needs.len() as u16 + 2).min(area.height / 3).max(3)
    };
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(needs_h), Constraint::Min(0)])
        .split(area);
    if needs_h > 0 {
        let w = parts[0].width.saturating_sub(2) as usize;
        let rows = needs_h.saturating_sub(2) as usize;
        // Keep the selected request in view.
        let skip = (ui.need + 1).saturating_sub(rows);
        let lines: Vec<Line> = snap
            .needs
            .iter()
            .enumerate()
            .skip(skip)
            .map(|(i, n)| {
                let style = if ui.focus == Focus::Needs && i == ui.need {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    Style::default().fg(Color::Yellow)
                };
                Line::styled(fit(&need_line(n), w), style)
            })
            .collect();
        f.render_widget(
            Paragraph::new(lines)
                .block(Block::default().borders(Borders::ALL).title(" needs you ")),
            parts[0],
        );
    }
    let block = Block::default().borders(Borders::ALL).title(" feed ");
    let inner = block.inner(parts[1]);
    let w = inner.width as usize;
    let feed: Vec<String> = snap
        .feed
        .iter()
        .map(feed_line)
        .filter(|l| ui.filter.is_empty() || crate::tui::text::matches(&ui.filter, l))
        .collect();
    let skip = feed.len().saturating_sub(inner.height as usize);
    let lines: Vec<Line> = feed[skip..].iter().map(|l| Line::raw(fit(l, w))).collect();
    f.render_widget(Paragraph::new(lines).block(block), parts[1]);
}

/// The footer: what you're typing, else the last result, else the keys.
fn footer(ui: &Ui) -> String {
    match &ui.input {
        Some(Input::Chat(b)) => {
            format!("chat> {b}▏  (Enter send · Esc cancel · @handle for one agent)")
        }
        Some(Input::NewTask(b)) => format!("new agent task> {b}▏"),
        Some(Input::DenyReason(id, b)) => format!("deny #{id}, reason (optional)> {b}▏"),
        Some(Input::Confirm(crate::tui::state::Action::Kill(h))) => format!("stop @{h}? y/n"),
        Some(Input::Filter(b)) => format!("filter> {b}▏"),
        None => ui.status_line.clone().unwrap_or_else(|| KEYS.to_string()),
    }
}

/// The whole dashboard.
pub fn draw(f: &mut Frame, snap: &Snapshot, ui: &Ui) {
    if let Some(form) = &ui.settings {
        crate::tui::settings::draw(f, form);
        return;
    }
    let area = f.area();
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(1)])
        .split(area);
    let wide = area.width >= 100;
    let panes = Layout::default()
        .direction(if wide {
            Direction::Horizontal
        } else {
            Direction::Vertical
        })
        .constraints([Constraint::Percentage(60), Constraint::Percentage(40)])
        .split(rows[0]);
    draw_stack(f, panes[0], snap, ui);
    draw_right(f, panes[1], snap, ui);
    let style = if ui.input.is_some() {
        Style::default()
    } else {
        Style::default().fg(Color::DarkGray)
    };
    f.render_widget(
        Paragraph::new(fit(&footer(ui), rows[1].width as usize)).style(style),
        rows[1],
    );
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::tui::data::Snapshot;
    use crate::tui::state::{Ui, tests::three_cards};
    use ratatui::{Terminal, backend::TestBackend};

    pub fn render(snap: &Snapshot, ui: &Ui, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, snap, ui)).unwrap();
        t.backend()
            .buffer()
            .content()
            .chunks(w as usize)
            .map(|r| r.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn selected_card_expands_others_are_one_line() {
        let snap = three_cards();
        let out = render(&snap, &Ui::default(), 100, 30);
        assert!(out.contains("@aaaaaa working"), "{out}");
        assert!(
            out.contains("> fix the refresh token bug")
                && out.contains("- Edit src/auth.rs")
                && out.contains("< Fixed; tests pass."),
            "{out}"
        );
        assert!(
            out.contains("▸ @bbbbbb blocked") && out.contains("— lock on src/mcp.rs"),
            "{out}"
        );
        assert!(
            !out.contains("cc reply"),
            "unselected card shows no lines: {out}"
        );
        assert!(out.contains("ctx 471k"), "{out}");
        let mut ui = Ui::default();
        ui.select_next(3);
        let out = render(&snap, &ui, 100, 30);
        assert!(
            out.contains("▸ @aaaaaa working")
                && out.contains("lock on src/mcp.rs")
                && out.contains("< bb reply"),
            "{out}"
        );
    }

    #[test]
    fn renders_at_tiny_sizes_without_panicking() {
        let mut snap = three_cards();
        snap.cards[0].member.task = Some("🚀 ".repeat(200));
        snap.cards[0].lines[0].text = "長い".repeat(300);
        for (w, h) in [(40, 10), (20, 5), (1, 1), (200, 60), (100, 3)] {
            let _ = render(&snap, &Ui::default(), w, h);
        }
        let out = render(&snap, &Ui::default(), 40, 10);
        assert!(
            out.contains('…'),
            "long text is cut with an ellipsis: {out}"
        );
    }

    #[test]
    fn selected_card_stays_visible_in_a_short_stack() {
        let mut snap = three_cards();
        for i in 0..30 {
            let mut c = snap.cards[2].clone();
            c.member.handle = format!("x{i:05}");
            snap.cards.push(c);
        }
        let mut ui = Ui::default();
        for _ in 0..32 {
            ui.select_next(snap.cards.len());
        }
        let out = render(&snap, &ui, 100, 12);
        assert!(out.contains("x00029"), "{out}");
    }

    #[test]
    fn selected_need_is_scrolled_into_view() {
        use crate::tui::app::tests::with_feed_and_needs;
        let mut snap = with_feed_and_needs();
        let first = snap.needs[0].clone();
        for i in 0..20 {
            let mut n = first.clone();
            if let Need::Approval(a) = &mut n {
                a.id = 100 + i;
            }
            snap.needs.push(n);
        }
        let ui = Ui {
            focus: crate::tui::state::Focus::Needs,
            need: snap.needs.len() - 1,
            ..Default::default()
        };
        let out = render(&snap, &ui, 120, 30);
        assert!(out.contains("#119"), "{out}");
    }

    #[test]
    fn waiting_message_when_nothing_to_show() {
        let snap = Snapshot {
            waiting: true,
            ..Default::default()
        };
        let out = render(&snap, &Ui::default(), 100, 20);
        assert!(out.contains("waiting for agents…"), "{out}");
    }
}
