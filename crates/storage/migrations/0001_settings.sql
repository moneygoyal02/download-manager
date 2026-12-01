-- Application settings, one row per setting, each value a small JSON document.
--
-- Both columns that take outside input are size-limited, so this table cannot hold file content
-- (docs/database.md, section 3.1).
CREATE TABLE settings (
  key        TEXT PRIMARY KEY CHECK (octet_length(key) <= 128),
  value      TEXT    NOT NULL CHECK (octet_length(value) <= 65536),
  updated_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
