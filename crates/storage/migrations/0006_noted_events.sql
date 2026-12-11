-- Phase 5B, step 1: what the engine noted about a download becomes an entry of its history
-- (docs/database.md, sections 3.4 and 7; docs/roadmap.md, D85).
--
-- 1. The words `event_type` may hold move from a CHECK into a table that the column refers to,
--    as the words of `attention_kind` did in the fourth migration. The database still cannot
--    hold a word no build understands, as long as foreign keys are enforced, which they are on
--    the one connection that writes; and the next kind of entry is a row, and not a table made
--    anew.
-- 2. One word is new: `noted`. What was noted is a word too, and stands in `details` beside
--    it, as what every other kind has to say does.
-- 3. `events` is made anew for that. Every row is copied with every value it had, under the
--    number it had. No column changes, and no other table is touched.
--
-- As before, no table can hold the content of a file: the new table takes words of 64 bytes at
-- the most, and `events` takes what it took.

CREATE TABLE event_kinds (
  word TEXT PRIMARY KEY CHECK (octet_length(word) <= 64)
) STRICT, WITHOUT ROWID;

INSERT INTO event_kinds (word) VALUES
  ('added'), ('state'), ('taken_up'), ('started_over'), ('answered'), ('new_address'), ('verified'),
  -- New with this migration: the engine noted something about the download, which changes
  -- nothing of its state.
  ('noted');

-- The new table is filled before the old one goes: dropping a table deletes its rows, and no
-- table refers to `events`, so nothing goes with them.
CREATE TABLE events_next (
  id          INTEGER PRIMARY KEY,
  download_id INTEGER REFERENCES downloads(id) ON DELETE CASCADE,
  event_type  TEXT    NOT NULL REFERENCES event_kinds(word),
  timestamp   INTEGER NOT NULL,                         -- milliseconds since 1970, UTC
  details     TEXT    CHECK (details IS NULL OR octet_length(details) <= 16384)
) STRICT;

INSERT INTO events_next (id, download_id, event_type, timestamp, details)
  SELECT id, download_id, event_type, timestamp, details FROM events;

-- The indexes of a table go with it.
DROP TABLE events;

ALTER TABLE events_next RENAME TO events;

CREATE INDEX idx_events_download ON events(download_id, id);
CREATE INDEX idx_events_time     ON events(timestamp);
