//! Claude Code's stream-json protocol (`claude -p --input-format stream-json
//! --output-format stream-json`): typed events and a process driver.

pub mod events;

pub use events::{StreamEvent, ToolUse, parse_line, user_message};
