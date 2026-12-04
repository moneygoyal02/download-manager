-- One more word for `attention_kind`: `proxy_setting`, the decision a download waits for when the
-- engine was told to follow the system's proxy setting and cannot (docs/roadmap.md, D48;
-- docs/database.md, section 3.3).
--
-- SQLite cannot change a CHECK of a table that exists, so the two tables are made anew with the
-- same columns in the same order and every row is copied. Nothing else differs from migration 2:
-- no column is added, changed or removed, and no value of a row is touched.
--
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
  attention_kind   TEXT    CHECK (attention_kind IS NULL OR attention_kind IN (
                     'url_expired', 'credentials', 'file_exists', 'disk_full', 'source_changed',
                     'private_target', 'proxy_setting')),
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
  base_name        TEXT    CHECK (base_name IS NULL OR octet_length(base_name) <= 255)  -- the name before a number
                                                                                -- was added to avoid another file
) STRICT;

INSERT INTO downloads_next SELECT * FROM downloads;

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

CREATE INDEX idx_downloads_status  ON downloads(status);
CREATE INDEX idx_downloads_created ON downloads(created_at DESC);
CREATE INDEX idx_downloads_urlhash ON downloads(url_hash);
CREATE INDEX idx_downloads_parent  ON downloads(parent_id) WHERE parent_id IS NOT NULL;
