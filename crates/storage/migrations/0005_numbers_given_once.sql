-- Phase 5A, step 6: the number of a download is given once (docs/database.md, section 3.4;
-- docs/roadmap.md, D61).
--
-- `downloads.id` is an INTEGER PRIMARY KEY, and SQLite gives a new row of such a table the
-- number after the highest the table holds. So the number of the newest download was given again
-- once that download had been removed, and whoever still held the number named another download
-- with it. Since step 5 the program remembers the highest number while it runs. This table
-- remembers it for good: the highest number a download was ever given, written in the
-- transaction that gives the next.
--
-- It starts at the highest number on record now. A number that was given and removed before
-- this migration is not known to anybody.
--
-- SQLite has a mechanism of its own for this, AUTOINCREMENT, and it is not used: it keeps its
-- count in a table of SQLite's making, `sqlite_sequence`, whose columns have no type and no
-- limit, and no table of this database has a column that takes whatever it is given
-- (docs/database.md, section 3.1). This one takes a word of a list and a whole number.

CREATE TABLE numbers_given (
  of_what TEXT    PRIMARY KEY CHECK (of_what IN ('downloads')),
  highest INTEGER NOT NULL CHECK (highest >= 0)
) STRICT, WITHOUT ROWID;

INSERT INTO numbers_given (of_what, highest)
  SELECT 'downloads', coalesce(max(id), 0) FROM downloads;
