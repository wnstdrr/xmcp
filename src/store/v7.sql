-- Conversation lines of agents xmcp started (global DB), from their stream.
CREATE TABLE agent_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts TEXT NOT NULL,
  session_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  text TEXT
);
CREATE INDEX agent_events_session ON agent_events(session_id, id);

-- Permission prompts of agents xmcp started, waiting for the user.
CREATE TABLE approvals (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts TEXT NOT NULL,
  session_id TEXT NOT NULL,
  tool TEXT NOT NULL,
  input TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('pending','allowed','denied','expired')),
  reason TEXT,
  decided_at TEXT
);
