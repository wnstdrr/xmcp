-- Agent messages (global DB). recipient NULL = broadcast to project; sender NULL = the user.
CREATE TABLE messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts TEXT NOT NULL,
  project TEXT NOT NULL,
  sender TEXT,
  recipient TEXT,
  body TEXT NOT NULL
);
CREATE INDEX messages_project ON messages(project, id);
CREATE INDEX messages_recipient ON messages(recipient, id);
CREATE TABLE message_reads (
  message_id INTEGER NOT NULL REFERENCES messages(id),
  session_id TEXT NOT NULL,
  read_at TEXT NOT NULL,
  PRIMARY KEY (message_id, session_id)
);

-- Memories gain kind 'handoff', a scope, the author's session (owner) and a
-- handoff recipient handle. SQLite can't alter a CHECK, so rebuild the table;
-- ids are kept, so memories_fts stays in sync.
CREATE TABLE memories_v5 (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('decision','spec','note','handoff')),
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  tags TEXT NOT NULL DEFAULT '[]',
  agent_id INTEGER REFERENCES agents(id),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  scope TEXT NOT NULL DEFAULT 'project' CHECK (scope IN ('project','private')),
  owner TEXT,
  recipient TEXT
);
INSERT INTO memories_v5 (id, kind, title, body, tags, agent_id, created_at, updated_at)
  SELECT id, kind, title, body, tags, agent_id, created_at, updated_at FROM memories;
DROP TABLE memories;
ALTER TABLE memories_v5 RENAME TO memories;

CREATE TRIGGER memories_ai AFTER INSERT ON memories BEGIN
  INSERT INTO memories_fts(rowid, title, body, tags)
  VALUES (new.id, new.title, new.body, new.tags);
END;

CREATE TRIGGER memories_ad AFTER DELETE ON memories BEGIN
  INSERT INTO memories_fts(memories_fts, rowid, title, body, tags)
  VALUES ('delete', old.id, old.title, old.body, old.tags);
END;

CREATE TRIGGER memories_au AFTER UPDATE ON memories BEGIN
  INSERT INTO memories_fts(memories_fts, rowid, title, body, tags)
  VALUES ('delete', old.id, old.title, old.body, old.tags);
  INSERT INTO memories_fts(rowid, title, body, tags)
  VALUES (new.id, new.title, new.body, new.tags);
END;
