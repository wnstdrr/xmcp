-- Whole-file edit locks (global DB). path is relative to the project root.
CREATE TABLE locks (
  project TEXT NOT NULL,
  path TEXT NOT NULL,
  holder TEXT NOT NULL,
  acquired_at TEXT NOT NULL,
  PRIMARY KEY (project, path)
);
CREATE INDEX locks_holder ON locks(holder);
