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
