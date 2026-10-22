//! One JSON object per line. Parsed tolerantly: anything unknown is kept as
//! `Unknown`, so a newer Claude Code never breaks the reader.

use serde_json::{Value, json};

/// Tool results are cut to this many characters.
const RESULT_MAX: usize = 2000;

#[derive(Debug, Clone, PartialEq)]
pub struct ToolUse {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// `system`/`init`: the session has started.
    Init {
        session_id: String,
        model: Option<String>,
    },
    /// Claude's text and tool calls in one message.
    Assistant {
        text: String,
        tool_uses: Vec<ToolUse>,
    },
    ToolResult {
        tool_use_id: String,
        is_error: bool,
        text: String,
    },
    /// The turn is over.
    Result {
        is_error: bool,
        subtype: String,
        text: Option<String>,
        cost_usd: Option<f64>,
    },
    /// A streamed text delta (`--include-partial-messages`).
    Partial {
        text: String,
    },
    /// Any other `system` message (hooks, compaction, retries, …).
    System {
        subtype: String,
    },
    Unknown(Value),
}

fn str_of(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(String::from)
}

/// Text of a tool result's `content`: a string, or text blocks.
fn content_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// One stdout line as an event; `None` for a blank line.
pub fn parse_line(line: &str) -> Option<StreamEvent> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Some(StreamEvent::Unknown(Value::String(line.to_string())));
    };
    let content = |v: &Value| {
        v.pointer("/message/content")
            .cloned()
            .unwrap_or(Value::Null)
    };
    let event = match v.get("type").and_then(Value::as_str) {
        Some("system") => match v.get("subtype").and_then(Value::as_str) {
            Some("init") => StreamEvent::Init {
                session_id: str_of(&v, "session_id").unwrap_or_default(),
                model: str_of(&v, "model"),
            },
            sub => StreamEvent::System {
                subtype: sub.unwrap_or_default().to_string(),
            },
        },
        Some("assistant") => {
            let blocks = content(&v);
            let blocks = blocks.as_array().map(Vec::as_slice).unwrap_or_default();
            let text = blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            let tool_uses = blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
                .map(|b| ToolUse {
                    id: str_of(b, "id").unwrap_or_default(),
                    name: str_of(b, "name").unwrap_or_default(),
                    input: b.get("input").cloned().unwrap_or(Value::Null),
                })
                .collect();
            StreamEvent::Assistant { text, tool_uses }
        }
        Some("user") => {
            let blocks = content(&v);
            let result = blocks.as_array().and_then(|bs| {
                bs.iter()
                    .find(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
            });
            match result {
                Some(b) => StreamEvent::ToolResult {
                    tool_use_id: str_of(b, "tool_use_id").unwrap_or_default(),
                    is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                    text: content_text(b.get("content").unwrap_or(&Value::Null))
                        .chars()
                        .take(RESULT_MAX)
                        .collect(),
                },
                None => StreamEvent::Unknown(v),
            }
        }
        Some("result") => StreamEvent::Result {
            is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            subtype: str_of(&v, "subtype").unwrap_or_default(),
            text: str_of(&v, "result"),
            cost_usd: v.get("total_cost_usd").and_then(Value::as_f64),
        },
        Some("stream_event") => match v.pointer("/event/delta/text").and_then(Value::as_str) {
            Some(t) => StreamEvent::Partial {
                text: t.to_string(),
            },
            None => StreamEvent::Unknown(v),
        },
        _ => StreamEvent::Unknown(v),
    };
    Some(event)
}

/// A user message line for stdin (no trailing newline).
pub fn user_message(text: &str) -> String {
    json!({
        "type": "user",
        "message": { "role": "user", "content": text },
        "parent_tool_use_id": null,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<StreamEvent> {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/stream/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
        .lines()
        .filter_map(parse_line)
        .collect()
    }

    #[test]
    fn recorded_turn_parses() {
        let ev = fixture("turn.jsonl");
        assert!(
            ev.iter().any(
                |e| matches!(e, StreamEvent::Init { session_id, .. } if !session_id.is_empty())
            )
        );
        assert!(ev.iter().any(
            |e| matches!(e, StreamEvent::Assistant { text, .. } if text.to_lowercase().contains("ok"))
        ));
        assert!(matches!(
            ev.last().unwrap(),
            StreamEvent::Result {
                is_error: false,
                ..
            }
        ));
    }

    #[test]
    fn recorded_tool_use_parses() {
        let ev = fixture("approve.jsonl");
        assert!(ev.iter().any(
            |e| matches!(e, StreamEvent::Assistant { tool_uses, .. } if tool_uses.iter().any(|t| t.name == "Write"))
        ));
        assert!(
            ev.iter()
                .any(|e| matches!(e, StreamEvent::ToolResult { .. }))
        );
    }

    #[test]
    fn unknown_events_are_kept() {
        assert!(matches!(
            parse_line(r#"{"type":"future_thing","x":1}"#),
            Some(StreamEvent::Unknown(_))
        ));
        assert!(matches!(
            parse_line("not json"),
            Some(StreamEvent::Unknown(_))
        ));
        assert!(matches!(
            parse_line(r#"{"type":"system","subtype":"compact_boundary"}"#),
            Some(StreamEvent::System { .. })
        ));
        assert_eq!(parse_line("  "), None);
    }

    #[test]
    fn user_message_is_the_documented_shape() {
        let v: serde_json::Value = serde_json::from_str(&user_message("hi \"there\"")).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"type":"user","message":{"role":"user","content":"hi \"there\""},"parent_tool_use_id":null})
        );
    }
}
