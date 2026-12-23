-- Where a session has worked (`rlord_daemon::places`): git checkouts and
-- the branch there, never files. One row per (session, folder, branch);
-- a revisit updates it. At most PLACES_KEPT per session (4 once archived).
-- `session_folders` stays the conversation home's ledger; the home is also
-- noted here, so one query answers "where has it worked, newest first".
-- See docs/architecture.md, "Sessions that change folder".
CREATE TABLE session_places (
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  path       TEXT NOT NULL,              -- checkout's top folder, resolved
  branch     TEXT NOT NULL DEFAULT '',   -- '' : detached, or not a repo
  repo_path  TEXT,                       -- main repo root
  head       TEXT,                       -- last commit seen there
  first_seen INTEGER NOT NULL,           -- ms epoch
  last_seen  INTEGER NOT NULL,           -- ms epoch: last entered or stopped in
  seen_count INTEGER NOT NULL DEFAULT 1, -- times entered
  source     TEXT NOT NULL,              -- hook | stop | session | restart | tool
  why        TEXT,                       -- the tool's `why`, at most 200 chars
  PRIMARY KEY (session_id, path, branch)
) WITHOUT ROWID;

CREATE INDEX session_places_recent ON session_places (session_id, last_seen DESC);
