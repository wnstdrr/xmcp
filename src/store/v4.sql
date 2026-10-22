-- One row per Claude Code session (an agent). Written in the global DB.
CREATE TABLE crew (
  session_id TEXT PRIMARY KEY,
  handle TEXT NOT NULL UNIQUE,
  project TEXT NOT NULL,
  ticket TEXT,
  spawned INTEGER NOT NULL DEFAULT 0,
  parent TEXT,
  depth INTEGER NOT NULL DEFAULT 0,
  claude_pid INTEGER,
  status TEXT NOT NULL,
  status_reason TEXT,
  task TEXT,
  started_at TEXT NOT NULL,
  last_seen TEXT NOT NULL,
  ended_at TEXT
);
CREATE INDEX crew_project ON crew(project, last_seen);
CREATE INDEX crew_pid ON crew(claude_pid);
