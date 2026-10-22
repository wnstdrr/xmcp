//! What the hook adds to Claude's context: unread messages, within a budget.

use crate::store::Message;

const HEADER: &str = "xmcp messages:";

fn line(m: &Message) -> String {
    let from = match (&m.sender, &m.sender_handle) {
        (None, _) => "user".to_string(),
        (Some(_), Some(h)) => format!("@{h}"),
        (Some(id), None) => format!("@{id}"),
    };
    let to = if m.recipient.is_some() { "you" } else { "all" };
    format!("- {from} → {to}: {}", m.body)
}

fn footer(more: usize) -> String {
    format!("… {more} more unread: call msg_inbox")
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

/// `msgs` as context text of at most `max_chars`, and the ids of the messages
/// included in full (to mark read). Messages that don't fit stay unread and a
/// footer points to `msg_inbox`; if even the first doesn't fit, it is cut.
pub fn render(msgs: &[Message], max_chars: usize) -> Option<(String, Vec<i64>)> {
    if msgs.is_empty() {
        return None;
    }
    let mut text = HEADER.to_string();
    let mut ids = vec![];
    for (i, m) in msgs.iter().enumerate() {
        let l = line(m);
        let rest = msgs.len() - i - 1;
        let reserve = if rest > 0 {
            1 + chars(&footer(rest))
        } else {
            0
        };
        if chars(&text) + 1 + chars(&l) + reserve <= max_chars {
            text.push('\n');
            text.push_str(&l);
            ids.push(m.id);
            continue;
        }
        let more = msgs.len() - i;
        let foot = footer(more);
        if ids.is_empty() {
            // Show what fits of the first message; it stays unread.
            let room = max_chars.saturating_sub(chars(&text) + 2 + chars(&foot) + 1);
            if room > 0 {
                text.push('\n');
                text.extend(l.chars().take(room));
                text.push('…');
            }
        }
        text.push('\n');
        text.push_str(&foot);
        break;
    }
    if chars(&text) > max_chars {
        text = text.chars().take(max_chars).collect();
    }
    Some((text, ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: i64, from: Option<&str>, to_me: bool, body: &str) -> Message {
        Message {
            id,
            ts: "t".into(),
            project: "/r/p".into(),
            sender: from.map(|h| format!("{h}-session")),
            sender_handle: from.map(String::from),
            recipient: to_me.then(|| "me-session".into()),
            recipient_handle: to_me.then(|| "me".into()),
            body: body.into(),
        }
    }

    #[test]
    fn render_lists_messages_from_agents_and_user() {
        let (text, ids) = render(
            &[
                msg(1, Some("abc123"), false, "hi all"),
                msg(2, None, true, "do x"),
            ],
            4000,
        )
        .unwrap();
        assert!(text.starts_with("xmcp messages:\n"), "{text}");
        assert!(text.contains("- @abc123 → all: hi all"), "{text}");
        assert!(text.contains("- user → you: do x"), "{text}");
        assert_eq!(ids, [1, 2]);
        assert_eq!(render(&[], 4000), None);
    }

    #[test]
    fn render_respects_budget_and_reports_rest() {
        let long = "x".repeat(300);
        let msgs: Vec<_> = (1..=5)
            .map(|i| msg(i, Some("abc123"), true, &long))
            .collect();
        let (text, ids) = render(&msgs, 700).unwrap();
        assert!(text.chars().count() <= 700);
        assert_eq!(ids, [1, 2]);
        assert!(text.ends_with("3 more unread: call msg_inbox"), "{text}");
        let (text, ids) = render(&msgs[..1], 100).unwrap();
        assert!(text.chars().count() <= 100 && text.contains('…'), "{text}");
        assert!(ids.is_empty());
    }
}
