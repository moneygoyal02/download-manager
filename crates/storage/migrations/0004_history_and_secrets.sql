-- Phase 5A: the history of a download, the sealed secrets, two more decisions a download can
-- wait for, three columns, and the indexes of the lists (docs/database.md, sections 3.4 and 6;
-- docs/roadmap.md, D50 and D56).
--
-- 1. The words `attention_kind` may hold move from a CHECK into a table that the column refers
--    to. The database still cannot hold a word no build understands, as long as foreign keys are
--    enforced, which they are on the one connection that writes; and the next word is a row and
--    not two tables made anew. Two words are new: `cannot_continue` and `digest_mismatch`.
-- 2. `downloads` and `segments` are made anew for that, as in migration 3, and `downloads` gains
--    three columns. Every row is copied with every value it had.
-- 3. `events`, `download_secrets` and `engine_secrets` are created.
-- 4. A list is read in the order of an index, so each key a list can be sorted by has one.
--
-- No table can hold the content of a file: every column that takes text from outside has a limit
-- in bytes, every other text column takes one of a few words, and the only binary columns are the
-- nonce and the sealed bytes of the two tables of secrets, 32 bytes and 64 KiB at the most.

CREATE TABLE attention_kinds (
  word TEXT PRIMARY KEY CHECK (octet_length(word) <= 64)
) STRICT, WITHOUT ROWID;

INSERT INTO attention_kinds (word) VALUES
  ('url_expired'), ('credentials'), ('file_exists'), ('disk_full'), ('source_changed'),
  ('private_target'), ('proxy_setting'),
  -- New with this migration: what a download holds cannot be continued (the answer is to start
  -- over), and the finished file does not have the digest it should have (download again, or
  -- keep it all the same).
  ('cannot_continue'), ('digest_mismatch');

-- The order matters while foreign keys are enforced, as they are for this connection. The new
-- tables are filled first. The old `segments` goes before the old `downloads`: dropping a table
-- deletes its rows, and rows of `downloads` that go take with them the rows of whatever table
-- still refers to them. At that moment no table does.
CREATE TABLE downloads_next (
  id               INTEGER PRIMARY KEY,
  url              TEXT    NOT NULL CHECK (octet_length(url) <= 16384),          -- as given, without credentials
  filename         TEXT    NOT NULL CHECK (octet_length(filename) <= 255),       -- the name the user wants, until
                                                                                -- the partial file has its path
  destination      TEXT    NOT NULL CHECK (octet_length(destination) <= 32768),  -- absolute folder
  total_size       INTEGER CHECK (total_size IS NULL OR total_size >= 0),
  downloaded_size  INTEGER NOT NULL DEFAULT 0 CHECK (downloaded_size >= 0),      -- on the disk for sure
  status           TEXT    NOT NULL CHECK (status IN (
                     'queued', 'connecting', 'downloading', 'paused', 'stopped',
                     'waiting_retry', 'needs_attention', 'verifying', 'processing',
                     'completed', 'failed')),
  created_at       INTEGER NOT NULL,
  updated_at       INTEGER NOT NULL,
  etag             TEXT    CHECK (etag IS NULL OR octet_length(etag) <= 1024),
  last_modified    TEXT    CHECK (last_modified IS NULL OR octet_length(last_modified) <= 1024),
  content_type     TEXT    CHECK (content_type IS NULL OR octet_length(content_type) <= 1024),
  error_code       TEXT    CHECK (error_code IS NULL OR octet_length(error_code) <= 1024),

  url_hash         INTEGER NOT NULL,
  final_url        TEXT    CHECK (final_url IS NULL OR octet_length(final_url) <= 16384),
  referrer         TEXT    CHECK (referrer IS NULL OR octet_length(referrer) <= 16384),
  part_path        TEXT    CHECK (part_path IS NULL OR octet_length(part_path) <= 32768),
  completed_at     INTEGER,
  error_detail     TEXT    CHECK (error_detail IS NULL OR octet_length(error_detail) <= 4096),
  attention_kind   TEXT    REFERENCES attention_kinds(word),                     -- what the download waits for
  source_kind      TEXT    NOT NULL DEFAULT 'http'
                     CHECK (source_kind IN ('http', 'media_native', 'media_delegated')),
  parent_id        INTEGER REFERENCES downloads_next(id) ON DELETE CASCADE,
  priority         INTEGER NOT NULL DEFAULT 0,
  range_support    TEXT    NOT NULL DEFAULT 'unknown'
                     CHECK (range_support IN ('unknown', 'yes', 'no')),
  identity         TEXT    NOT NULL DEFAULT 'none'
                     CHECK (identity IN ('strong', 'weak', 'none')),
  generation       INTEGER NOT NULL DEFAULT 0 CHECK (generation >= 0),
  max_connections  INTEGER CHECK (max_connections IS NULL OR max_connections >= 1),
  speed_limit_bps  INTEGER CHECK (speed_limit_bps IS NULL OR speed_limit_bps >= 0),
  conflict_policy  TEXT    NOT NULL DEFAULT 'ask'
                     CHECK (conflict_policy IN ('ask', 'rename', 'overwrite', 'skip')),
  expected_digest  TEXT    CHECK (expected_digest IS NULL OR octet_length(expected_digest) <= 1024),
  actual_digest    TEXT    CHECK (actual_digest IS NULL OR octet_length(actual_digest) <= 1024),
  integrity        TEXT    NOT NULL DEFAULT 'pending'
                     CHECK (integrity IN ('pending', 'hash_verified', 'size_verified',
                                          'unverified', 'mismatch')),
  retry_count      INTEGER NOT NULL DEFAULT 0 CHECK (retry_count >= 0),
  next_retry_at    INTEGER,
  clean_stop       INTEGER NOT NULL DEFAULT 1 CHECK (clean_stop IN (0, 1)),
  part_fingerprint TEXT    CHECK (part_fingerprint IS NULL OR octet_length(part_fingerprint) <= 1024),

  -- Added with Phase 4C (docs/database.md, section 3.2).
  origin           TEXT    NOT NULL DEFAULT 'typed'
                     CHECK (origin IN ('typed', 'captured')),                    -- who asked for the download
  size_cap         INTEGER CHECK (size_cap IS NULL OR size_cap >= 0),            -- NULL = no cap
  volume_syncs     INTEGER NOT NULL DEFAULT 1 CHECK (volume_syncs IN (0, 1)),    -- 0: the volume could not put
                                                                                -- the file on the disk on request
  base_name        TEXT    CHECK (base_name IS NULL OR octet_length(base_name) <= 255), -- the name before a number
                                                                                -- was added to avoid another file

  -- Added with Phase 5A (docs/database.md, section 3.4).
  private_allowed  INTEGER NOT NULL DEFAULT 0 CHECK (private_allowed IN (0, 1)), -- 1: the user let this one download
                                                                                -- reach the local network
  digest_origin    TEXT    CHECK (digest_origin IS NULL OR digest_origin IN (
                     'user', 'server', 'checksum_text')),                        -- where `expected_digest` came from
  name_folded      TEXT    NOT NULL DEFAULT ''
                     CHECK (octet_length(name_folded) <= 510),                   -- `filename` with its letters in
                                                                                -- lowercase: what a list is sorted
                                                                                -- and searched by. Written by the
                                                                                -- code that writes `filename`
  -- A reference digest is on record with its origin, and an origin with its digest.
  CHECK ((expected_digest IS NULL) = (digest_origin IS NULL))
) STRICT;


-- A digest that is on record so far was given by the user: nothing else could set one. The
-- second form of the name is made here for the letters A to Z, which are the ones SQLite knows;
-- the code that runs this migration goes over the names afterwards for every other letter.
INSERT INTO downloads_next
  SELECT *, 0, CASE WHEN expected_digest IS NULL THEN NULL ELSE 'user' END, lower(filename) FROM downloads;

CREATE TABLE segments_next (
  id              INTEGER PRIMARY KEY,
  download_id     INTEGER NOT NULL REFERENCES downloads_next(id) ON DELETE CASCADE,
  start_byte      INTEGER NOT NULL CHECK (start_byte >= 0),
  end_byte        INTEGER NOT NULL,                     -- inclusive
  completed_bytes INTEGER NOT NULL DEFAULT 0,           -- on the disk for sure, without a gap from start_byte
  status          TEXT    NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending', 'done', 'failed')),
  retry_count     INTEGER NOT NULL DEFAULT 0,
  CHECK (end_byte >= start_byte),
  CHECK (completed_bytes BETWEEN 0 AND end_byte - start_byte + 1),
  UNIQUE (download_id, start_byte)
) STRICT;


INSERT INTO segments_next SELECT * FROM segments;

DROP TABLE segments;
DROP TABLE downloads;

-- Renaming a table carries the new name into every table that refers to it.
ALTER TABLE downloads_next RENAME TO downloads;
ALTER TABLE segments_next RENAME TO segments;

CREATE INDEX idx_downloads_urlhash ON downloads(url_hash);
CREATE INDEX idx_downloads_parent  ON downloads(parent_id) WHERE parent_id IS NOT NULL;

-- The indexes of the lists (docs/database.md, section 6): one for each key a list can be sorted
-- by. A list is read in the order of its index, forwards or backwards, so nothing is sorted:
-- the downloads in front of a window are passed in the index, and only the records of the
-- window are read. Each index but the first holds the number of the download behind the key,
-- which settles the order of downloads that are alike in the key, and the state behind that: a
-- list of some states passes the downloads of the others in the index too, without reading
-- their records. That costs four more entries to write whenever a state changes. Without it,
-- such a list read the record of every download it passed, and with 100,000 downloads on record
-- it took half a second where it now takes a fiftieth of one
-- (docs/reports/data/phase-5a/lists-100k.md). The first index is in the order of the states
-- already, and behind each state in the order of the numbers, as every index of a table of this
-- kind is.
CREATE INDEX idx_downloads_status    ON downloads(status);
CREATE INDEX idx_downloads_created   ON downloads(created_at, id, status);
CREATE INDEX idx_downloads_name      ON downloads(name_folded, id, status);
CREATE INDEX idx_downloads_size      ON downloads(total_size, id, status);
CREATE INDEX idx_downloads_completed ON downloads(completed_at, id, status);

-- What happened to a download, for the user to read. A change of state is written here in the
-- transaction that writes the state (docs/database.md, section 5). A row holds no secret and no
-- address with a query: `details` is a small JSON value of typed fields.
CREATE TABLE events (
  id          INTEGER PRIMARY KEY,
  download_id INTEGER REFERENCES downloads(id) ON DELETE CASCADE,
  event_type  TEXT    NOT NULL CHECK (event_type IN (
                'added', 'state', 'taken_up', 'started_over', 'answered', 'new_address', 'verified')),
  timestamp   INTEGER NOT NULL,                         -- milliseconds since 1970, UTC
  details     TEXT    CHECK (details IS NULL OR octet_length(details) <= 16384)
) STRICT;

CREATE INDEX idx_events_download ON events(download_id, id);
CREATE INDEX idx_events_time     ON events(timestamp);

-- The credentials of one download, sealed (docs/security.md, section 8). The key is not in the
-- database. A row goes with its download.
CREATE TABLE download_secrets (
  download_id INTEGER PRIMARY KEY REFERENCES downloads(id) ON DELETE CASCADE,
  nonce       BLOB NOT NULL CHECK (octet_length(nonce) <= 32),
  ciphertext  BLOB NOT NULL CHECK (octet_length(ciphertext) <= 65536)
) STRICT;

-- Secrets that belong to no download, each under its name, sealed in the same way. The first is
-- the user and the password of the proxy.
CREATE TABLE engine_secrets (
  name       TEXT PRIMARY KEY CHECK (octet_length(name) <= 128),
  nonce      BLOB NOT NULL CHECK (octet_length(nonce) <= 32),
  ciphertext BLOB NOT NULL CHECK (octet_length(ciphertext) <= 65536)
) STRICT, WITHOUT ROWID;
