//! Daemon requests and replies: one JSON line each way per connection.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Ping,
    /// Start an agent on `task` in `project`; `parent` is the spawning
    /// agent's session id (`None`: the user).
    Spawn {
        project: String,
        task: String,
        parent: Option<String>,
        ticket: Option<String>,
    },
    /// A user message to a running agent.
    Send {
        handle: String,
        text: String,
    },
    Kill {
        handle: String,
    },
    List,
}

pub fn ok(data: Value) -> Value {
    json!({ "ok": true, "data": data })
}

pub fn err(error: impl Into<String>) -> Value {
    json!({ "ok": false, "error": error.into() })
}
