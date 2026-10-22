-- Conversation lines of agents xmcp started (global DB), from their stream.
CREATE TABLE agent_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts TEXT NOT NULL,
  session_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  text TEXT
);
CREATE INDEX agent_events_session ON agent_events(session_id, id);
