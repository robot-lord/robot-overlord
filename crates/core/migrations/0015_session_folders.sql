-- Where a session has lived (`rlord_daemon::moves`). The current place
-- stays on `sessions` (project_path, repo_path, workspace_path, branch);
-- this keeps the history, written only by plain code: one open row (the
-- current folder, `left_at` NULL) and the closed ones before it. A
-- session made before this table has no rows until its first move or stop.
-- See docs/architecture.md, "Sessions that change folder".
CREATE TABLE session_folders (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id     TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  path           TEXT NOT NULL,       -- project_path while it was here
  repo_path      TEXT,
  workspace_path TEXT,
  branch         TEXT,                -- last seen here
  head           TEXT,                -- last commit seen here (may be NULL)
  first_head     TEXT,                -- first commit seen here (did it move?)
  entered_at     INTEGER,             -- ms epoch; NULL: before rlord kept history
  left_at        INTEGER,             -- ms epoch; NULL: the current one
  left_why       TEXT,                -- moved | recreated | relocated
  by             TEXT                 -- who moved it away: hook | restart | user | overlord | session
);

CREATE INDEX session_folders_session ON session_folders (session_id, id);
