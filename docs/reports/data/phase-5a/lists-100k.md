# Lists with 100,000 downloads on record

Step 3 of Phase 5A, 2026-12-06. This is the storage side of measurement S12 (`phase-5a-plan.md`, section 9): what a window of a list costs when the history is long, which indexes that takes, and whether a text can be looked for without an index. The numbers decided which indexes there are (`database.md`, section 6).

Every number is in `lists-100k.csv` beside this file, both readings of it.

## How it was measured

- The test `list_tests::a_hundred_thousand_downloads_are_listed_as_the_model_lists_them` of the crate `storage`. It is marked to be left out of an ordinary run and is run by name, on a release build:
  `cargo test --release -p storage -- --ignored --nocapture a_hundred_thousand`
- It puts a history on record, 10,000 downloads and then 100,000: of each hundred, 95 are complete, between two and three have failed, and the rest are paused, stopped, queued or at work. A minute lies between two downloads. Names and addresses are made of two dozen words, a dozen endings and eight hosts; three names in ten are in capitals; one word in twenty-four has a letter that is not one of English. The same history every time.
- Every list is read through the crate as a caller reads it (`Database::list_downloads`): on the connection that cannot write, on its own thread, the database a file on the disk. Each window holds 500 rows, the most there can be.
- **Every window is compared with a plain filter, sort and cut of all rows in memory, and has to be the same.** For each history: 180 lists without a text, 56 readings of a first window or of the count by each way there is, and 160 lists with a text.
- A time is the middle one of five readings, in milliseconds, from the call to the rows. The whole test was run twice; a range below is the lowest and the highest of the two runs.
- Windows 11, Intel Core i5-12500H, 32 GiB of memory, the database on the internal solid-state drive. SQLite 3.54.1 as `rusqlite` 0.43.0 bundles it, with a page cache of 2 MiB for the connection, as in the product.
- **The machine was in use while this ran**: a browser played video, and other programs wrote to the same drive. The numbers are the ones of such a machine, and they moved by up to a third from one run to the next. The file had just been written, so the system held it in memory: this is not the first list after the computer was switched on, which has to read the file from the drive and was not measured.

## Lists without a text

A window of 500 rows, by every sort key and in both directions. Milliseconds.

**100,000 downloads on record** (the database is 42,409,984 bytes, 424 for each download):

| States | Downloads in them | At the start | In the middle | At the end | Longest single reading |
|---|---:|---:|---:|---:|---:|
| every state | 100,000 | 1.2 to 9.9 | 7.1 to 18.6 | 1.4 to 10.5 | 86.2 |
| completed | 95,018 | 1.7 to 10.6 | 7.4 to 22.4 | 1.8 to 11.7 | 36.0 |
| not completed | 4,982 | 2.2 to 24.2 | 2.2 to 27.7 | 1.7 to 28.6 | 36.9 |
| failed or waiting for the user | 2,534 | 1.7 to 20.6 | 1.9 to 23.4 | 1.9 to 23.7 | 25.7 |
| paused | 1,008 | 1.9 to 18.9 | 1.7 to 25.6 | 1.6 to 28.2 | 49.0 |
| at work | 241 | 1.2 to 2.4 | 1.3 to 2.1 | 1.1 to 1.9 | 6.5 |

- No list took longer than 28.6 ms as the middle one of five readings. The longest single reading was 86 ms in the first run and 44 ms in the second.
- The count alone, for a window of no rows, took between 0.09 and 0.62 ms.

Every state, by sort key:

| Sorted by | At the start | In the middle | At the end |
|---|---:|---:|---:|
| added | 1.5 to 1.8 | 7.9 to 9.7 | 1.4 to 1.9 |
| name | 7.7 to 9.6 | 13.1 to 16.6 | 7.1 to 10.5 |
| size | 6.5 to 8.1 | 11.8 to 18.6 | 5.3 to 10.2 |
| state | 1.2 to 9.9 | 7.1 to 9.0 | 1.4 to 9.0 |
| completed | 1.4 to 7.0 | 8.4 to 10.2 | 1.6 to 9.1 |

Completed, 95,018 of the 100,000, by sort key:

| Sorted by | At the start | In the middle | At the end |
|---|---:|---:|---:|
| added | 1.8 to 3.5 | 10.7 to 16.8 | 1.9 to 2.3 |
| name | 8.3 to 10.6 | 15.7 to 22.4 | 8.4 to 11.7 |
| size | 6.3 to 10.6 | 14.4 to 19.0 | 7.7 to 9.6 |
| state | 1.7 to 2.5 | 7.4 to 10.5 | 1.8 to 2.2 |
| completed | 2.0 to 2.7 | 12.4 to 13.7 | 1.9 to 2.9 |

**10,000 downloads on record** (4,235,264 bytes):

| States | Downloads in them | At the start | In the middle | At the end | Longest single reading |
|---|---:|---:|---:|---:|---:|
| every state | 10,000 | 0.8 to 1.5 | 0.9 to 2.6 | 0.8 to 1.4 | 3.9 |
| completed | 9,498 | 0.9 to 1.6 | 1.1 to 1.8 | 0.8 to 2.0 | 3.1 |
| not completed | 502 | 1.0 to 3.1 | 0.9 to 2.7 | 1.0 to 2.5 | 5.8 |
| failed or waiting for the user | 246 | 0.6 to 1.7 | 0.5 to 1.4 | 0.5 to 1.6 | 2.6 |
| paused | 108 | 0.2 to 1.1 | 0.2 to 1.1 | 0.3 to 1.2 | 1.9 |
| at work | 26 | 0.1 to 0.5 | 0.1 to 0.3 | 0.1 to 0.3 | 0.9 |

What the numbers show:

- **The first window of a list does not cost more in a long history.** By the moment of adding it takes 1.5 to 1.8 ms with 100,000 downloads on record and 0.9 to 1.4 ms with 10,000: most of it is the reading of 500 rows.
- **A window costs more the farther it lies from both ends of its list.** The downloads in front of it are passed in the index, from the nearer end: about 0.15 ms for each thousand of them, so 6 to 8 ms more in the middle of 100,000, and nothing more at the far end.
- **By name and by size the rows of a window lie all over the table**, and each is read from its own page: 6 to 10 ms for 500 rows, where rows that were added one after the other take 1.5 ms.
- **A list of some states passes the downloads of the other states in the index.** That costs 0.2 to 0.3 ms for each thousand passed. The worst there is: every download of another state lies in front of the first one that is asked for, as when the downloads that are not complete are sorted by their moment of completion and read from the end where the complete ones lie. Then the whole index is passed once: 18 to 29 ms.

## The two ways to a window, and which is taken

The first window of a group of states, the newest first, read by each way. Milliseconds, 100,000 downloads on record.

| States | Downloads in them | As chosen | Walked | Gathered through the index of the states | Gathered from the table | The count alone |
|---|---:|---:|---:|---:|---:|---:|
| at work | 241 | 1.6 to 1.7 | 23.5 to 23.8 | 1.2 to 1.6 | 57.4 to 67.7 | 0.10 to 0.11 |
| queued | 508 | 4.0 to 4.7 | 21.1 to 26.6 | 3.3 to 9.2 | 64.9 to 73.7 | 0.10 to 0.10 |
| stopped | 691 | 6.8 to 7.7 | 17.2 to 22.8 | 6.2 to 7.4 | 62.5 to 69.4 | 0.14 to 0.39 |
| paused | 1,008 | 12.1 to 14.0 | 12.4 to 14.3 | 10.2 to 11.6 | 57.6 to 61.9 | 0.09 to 0.14 |
| failed or waiting for the user | 2,534 | 8.9 to 8.9 | 8.8 to 10.2 | 22.2 to 22.5 | 62.2 to 67.2 | 0.23 to 0.27 |
| not completed | 4,982 | 3.4 to 4.8 | 3.4 to 5.5 | 45.4 to 57.0 | 73.3 to 74.0 | 0.39 to 0.62 |
| completed | 95,018 | 1.6 to 2.1 | 2.0 to 3.9 | 108.8 to 116.4 | 100.5 to 106.8 | 0.36 to 0.48 |

- Gathering reads the record of every download of the group, at 5 to 11 microseconds each. Walking passes other downloads in the index, at 0.2 to 0.3 microseconds each. So a record costs what passing about 35 entries does, between 20 and 55.
- A group is gathered where the history holds a hundred downloads or more for each one of the group, and walked otherwise (`GATHERED_IF_ONE_IN` in `crates/storage/src/lists.rs`). Here that puts the line at a thousand downloads, where the two ways cost about the same; below it gathering is shorter, above it walking.
- The length of the history is taken to be the highest number a download has, which is read at the end of the table and not counted.
- A group that holds the complete downloads is counted by what it leaves out: 0.4 ms. Counted as it is, entry by entry in the index, it took about 5 ms in a run of the same day before this was built; that run is not in the file.

## A text

A text is looked for in the name and in the address of every download that is in the states asked for: there is no index for it. The first window of 500, sorted by the moment of adding and by name. Milliseconds; in brackets, how many downloads have the text.

**100,000 downloads on record:**

| Text | every state | completed | not completed | failed or waiting for the user | at work |
|---|---:|---:|---:|---:|---:|
| `holiday-12`, in a few names | 82.3 to 93.7 (99) | 76.9 to 101.5 (96) | 31.2 to 35.8 (3) | 16.3 to 20.3 (2) | 0.2 to 0.4 (0) |
| `üBUNG-4`, letters that are not those of English, in the other case | 77.5 to 98.3 (985) | 75.1 to 105.5 (936) | 30.2 to 51.5 (49) | 14.6 to 17.4 (21) | 0.3 to 0.5 (4) |
| `example.org`, in one address in eight | 97.9 to 117.9 (12,570) | 104.3 to 120.9 (11,927) | 38.6 to 45.1 (643) | 18.6 to 21.6 (316) | 0.5 to 0.5 (30) |
| `HTTPS://`, in every address | 110.8 to 156.7 (100,000) | 112.6 to 187.6 (95,018) | 37.8 to 41.8 (4,982) | 18.6 to 28.1 (2,534) | 1.2 to 1.4 (241) |
| `no download has this`, in nothing | 67.5 to 87.0 (0) | 71.6 to 87.9 (0) | 30.1 to 50.4 (0) | 12.4 to 35.6 (0) | 0.3 to 0.4 (0) |

**10,000 downloads on record:**

| Text | every state | completed | not completed | failed or waiting for the user | at work |
|---|---:|---:|---:|---:|---:|
| `holiday-12`, in a few names | 4.2 to 8.3 (8) | 4.8 to 8.2 (8) | 0.5 to 0.5 (0) | 0.2 to 0.3 (0) | 0.1 to 0.2 (0) |
| `üBUNG-4`, letters that are not those of English, in the other case | 7.5 to 8.4 (93) | 7.9 to 8.7 (90) | 0.5 to 0.8 (3) | 0.2 to 0.3 (1) | 0.1 to 0.2 (0) |
| `example.org`, in one address in eight | 11.8 to 14.5 (1,260) | 12.0 to 15.8 (1,202) | 0.7 to 0.8 (58) | 0.4 to 0.6 (36) | 0.1 to 0.2 (3) |
| `HTTPS://`, in every address | 13.5 to 16.9 (10,000) | 12.8 to 17.1 (9,498) | 2.7 to 3.5 (502) | 1.5 to 1.8 (246) | 0.2 to 0.4 (26) |
| `no download has this`, in nothing | 7.2 to 7.7 (0) | 8.2 to 9.0 (0) | 0.4 to 0.8 (0) | 0.3 to 0.3 (0) | 0.1 to 0.1 (0) |

- **In every state, or in the complete downloads, a search reads the whole table: 68 to 188 ms with 100,000 downloads on record, 4 to 17 ms with 10,000.** The longest single reading was 258 ms. It grows with the history. What has the text has to be put in order as well: a text that nothing has took 68 to 88 ms, and one that every address has, 111 to 188 ms.
- In a group of states that holds few downloads, only their records are read: 0.2 to 52 ms.
- Where the time of the long search goes was not measured apart. The table is read from the file a page of 4 KiB at a time, through a page cache of 2 MiB, which the table is many times larger than.

## What the state in the indexes of the lists is for, and what it costs

Each index of a sort key holds the state behind the key and the number (`database.md`, section 3.4), so that a list of some states can pass the downloads of the others without reading their records. The same lists were read once more with indexes of the key alone, descending. Milliseconds, 100,000 downloads on record: as built, and without the state in the indexes.

| Sorted by | States | Start, as built | Start, without | Middle, as built | Middle, without | End, as built | End, without |
|---|---|---:|---:|---:|---:|---:|---:|
| added | completed | 2.5 to 3.5 | 1.7 to 3.2 | 10.7 to 16.8 | 31 to 36 | 1.9 to 2.2 | 1.4 to 1.8 |
| added | not completed | 3.2 to 4.4 | 8.5 to 14.8 | 17.8 to 20.6 | 38 to 52 | 3.5 to 4.0 | 7.2 to 7.9 |
| added | failed or waiting for the user | 8.4 to 11.1 | 12.9 to 14.7 | 15.7 to 19.6 | 42 to 50 | 9.0 to 12.6 | 10.8 to 11.7 |
| added | paused | 16.9 to 18.2 | 29 to 34 | 16.1 to 20.2 | 44 to 52 | 12.1 to 13.6 | 22.9 to 28.6 |
| name | completed | 8.3 to 9.1 | 7.8 to 8.2 | 15.7 to 22.4 | 449 to 524 | 8.4 to 10.5 | 8.3 to 11.4 |
| name | not completed | 8.0 to 11.3 | 86 to 106 | 17.4 to 24.2 | 485 to 587 | 9.4 to 11.2 | 92 to 97 |
| name | failed or waiting for the user | 9.8 to 13.7 | 186 to 248 | 16.2 to 21.9 | 497 to 547 | 10.7 to 13.1 | 182 to 297 |
| name | paused | 14.0 to 17.8 | 415 to 714 | 18.5 to 23.3 | 629 to 953 | 13.6 to 18.7 | 438 to 542 |
| size | completed | 8.3 to 10.6 | 8.2 to 12.0 | 16.2 to 18.6 | 411 to 731 | 8.3 to 9.6 | 6.7 to 8.4 |
| size | not completed | 8.3 to 10.2 | 95 to 103 | 18.4 to 18.8 | 661 to 675 | 9.0 to 9.0 | 95 to 107 |
| size | failed or waiting for the user | 9.7 to 12.3 | 191 to 244 | 16.3 to 19.5 | 557 to 751 | 10.6 to 10.9 | 187 to 204 |
| size | paused | 13.4 to 15.4 | 508 to 541 | 17.5 to 20.0 | 665 to 702 | 13.6 to 17.0 | 452 to 477 |
| completed | completed | 2.7 to 2.7 | 1.8 to 3.0 | 12.5 to 13.4 | 36 to 53 | 2.1 to 2.9 | 31 to 38 |
| completed | not completed | 22.7 to 24.2 | 74 to 95 | 25.0 to 26.5 | 84 to 96 | 1.7 to 2.8 | 2.2 to 3.2 |
| completed | failed or waiting for the user | 20.3 to 20.6 | 76 to 79 | 20.4 to 23.4 | 84 to 90 | 2.0 to 2.1 | 8.0 to 8.3 |
| completed | paused | 18.7 to 18.9 | 89 to 93 | 18.2 to 24.9 | 91 to 102 | 5.3 to 5.5 | 14.6 to 17.9 |
| state | completed | 1.8 to 2.5 | 2.1 to 2.4 | 8.8 to 10.5 | 8.1 to 20.7 | 1.8 to 1.9 | 1.9 to 2.9 |
| state | not completed | 6.7 to 7.8 | 7.7 to 9.4 | 2.2 to 2.4 | 2.5 to 2.8 | 2.3 to 3.4 | 2.4 to 2.5 |
| state | failed or waiting for the user | 2.1 to 2.4 | 2.0 to 2.7 | 2.0 to 2.0 | 2.5 to 2.9 | 1.9 to 2.1 | 1.9 to 2.8 |
| state | paused | 1.9 to 2.1 | 1.8 to 2.8 | 1.7 to 1.8 | 1.8 to 2.5 | 1.6 to 2.3 | 2.0 to 2.2 |

| | As built | Without the state in the indexes |
|---|---:|---:|
| The slowest list without a text | 28.6 ms | 953 ms |
| What one download adds to the write-ahead log, from its adding to its completion | 271,205 bytes | 220,488 bytes |
| The database with 100,000 downloads | 42,409,984 bytes | 35,168,256 bytes |

- Without the state, a list of some states reads the record of every download it passes, to learn its state. By name and by size those records lie all over the table: half a second and more, where it is a fiftieth of a second as built.
- **The price is in what is written.** A change of state rewrites the entry of the download in each of the four indexes. A download that is added, connects, learns its name and size, downloads through two checkpoints, is verified and is complete changes its state four times and adds 271,205 bytes to the log; without the state in the indexes it adds 220,488. That is 50,717 bytes more for each download, 23 in a hundred, or about three pages of 4 KiB for each change of state. The log is written in whole pages, which is why a few bytes of an index cost so much.
- The database is 72 bytes larger for each download: 424 where it would be 352.
- These were measured with the functions the crate writes with, on a connection that did not fold the log back into the database, so that the log's length is what was written. 300 downloads, added to the history of 100,000 and taken off again.

## What was not measured here

- The first list after the computer was switched on, when the file is not in memory yet.
- A list through the service and the protocol, with the rows as JSON: step 13 of the phase measures that, with the service's memory.
- More than 100,000 downloads.
