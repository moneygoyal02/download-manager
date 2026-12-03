# Phase 4C Report — Pause, Resume and Crash Recovery

| | |
|---|---|
| Phase | 4C, as planned in `phase-4c-plan.md` |
| Date | 2026-12-03 |
| State | **Delivered on 2026-12-03.** Every exit criterion of the plan is met on Windows, two of them in the wording the owner gave them when the measurements were in (section 8.1; `roadmap.md`, D37 and D40). Built, tested and measured on Windows |
| Commits | `5f10e72` to `3fe5b58` on `main`, and the commit that carries this report. The owner pushed `main` to GitHub twice while the phase ran; I push it with this report (D33) |
| Verified on | Windows 11, this development machine. Linux and macOS: not built, not run. CI: its first run failed in all three jobs before anything was compiled (section 8.3) |

Everything below was actually run, and every number was actually measured, on the machine and under the conditions stated with it. Where something was not run, it says so.

## Summary

- **What exists.** A download has a record on the disk and can be stopped and taken up again: by a pause, by the end of the program, and after the program was ended by force. `dlm-engine download <url> --dir <folder> --data-dir <folder>` puts it on record; the words `pause`, `stop` and `quit` on standard input, or Ctrl+C, end a run in order; `dlm-engine resume <id> | --all` takes downloads up; `dlm-engine list` shows what is on record. The record is a local SQLite database. It holds what was asked for, what the server showed of the file, and which parts of the file are on the disk for sure, and no byte of a file and no credentials.
- **One rule carries it: the record never says more than the disk holds.** Bytes are put on the disk and then recorded, every 10 seconds (30 in Economy); what makes the record say less is recorded first, with full durability, and then done. A file is finished in steps with the record written between them, so that a stop at any point is understood by the next start, and the final name never holds half a file.
- **It was ended by force 240 times and every file was completed correctly afterwards.** The kill loop ends the built program at random moments, with one connection and with several, over TLS and without, with a strong tag, a weak one and none, on two volumes, during the download and while the file is being finished. A model of a power cut, which also loses what was written and not yet synced, made 2,006 cuts over 1,565 files with the same result. 1,025 Rust tests pass, 77 of them new tests of pausing, resuming and recovering.
- **One download from a public site** was paused, taken up, ended by force, taken up again and completed, with the SHA-256 its publisher states.
- **What the records cost.** Memory: 0.4 MiB more at the peak, 18.9 MiB for a download of 8 GiB against a ceiling of 24. A pause closes every connection within 6 ms and is on record 0.13 to 0.35 s later, 0.85 s in one run of twelve; the next run has its first new byte in the file 75 to 205 ms after the program was started. A checkpoint took about 150 ms and 1.42 % of the run where the network was the slow side. Where the disk was the slow side it took 19 % of a run of 8 GiB, on a drive that stood still for fifteen seconds at a time with and without records: the rule of the plan did not hold there, and the owner decided what it binds (D40).
- **Decisions the owner took on the way:** what a forced end may cost (D37), the full set of measurements (D38), the workflow on GitHub after the phase (D39), what a checkpoint may cost (D40).
- **Not done here:** the desktop program still cannot download; that is 5A and 5B. A restart of Windows in the middle of a download is a test for the owner, with two commands (section 8.2). Linux and macOS have not run.

## 1. What was implemented

### 1.1 The parts

| # | Part | Where | Contents |
|---|---|---|---|
| 1 | Test support | `tests/support` | The fault server can be asked again and change what it says of a file between two requests: validators of choice, an address that expires, a web page in place of a refusal. As a program it tells what it has served, and every connection and request with its time. A file sink that plays a power cut |
| 2 | The record of a download | `crates/storage` | The tables `downloads` and `segments` as the second migration; typed functions to add, change, checkpoint, read and list; a database that was not closed is checked before it is used, and one that fails the check is moved aside |
| 3 | Files | `crates/platform-services` | A partial file is opened again without following a link and can be read at offsets; the lock of a data folder; a move across volumes through a file of its own |
| 4 | Durable parts | `crates/segment-manager` | The writer's checkpoint: the sync, and the parts of the file it has written. A writer that begins with parts it already holds, and a segment map made from stored parts |
| 5 | Records and checkpoints | `crates/download-engine` | The interface `Records`, through which the engine writes without knowing the database; one timer for the engine; the order of every write that the rule demands |
| 6 | Pause, stop, the end of the engine | `crates/download-engine` | A download is paused or stopped and says what it holds; an engine that ends in order queues what was at work |
| 7 | Resume | `crates/download-engine` | The local check of the partial file, the first request with `If-Range` or with the overlap, a changed source, an expired address |
| 8 | Recovery and finishing | `crates/download-engine` | The start of an engine sorts what the run before left; a file that was being finished is finished, from whichever step it had reached |
| 9 | The harness | `apps/engine` | `--data-dir`, `resume`, `list`, `--control stdin`, `--checkpoint-interval`, exit code 5; the one place that joins the engine's records to the database |
| 10 | The kill loop | `xtask` | `cargo xtask kill-loop`: ends the harness by force again and again and has every file judged by the server's own program |

### 1.2 What a download with a record does

1. It is put on record as `queued` and gets its number. From then on every change of state is written with full durability before the engine acts on it.
2. The path of its partial file is recorded before the file is created.
3. While it runs, the engine's one timer asks the writer of every download that received something: the writer finishes what is queued, puts the file on the disk and says which parts it has written. What all writers said is recorded in one transaction.
4. A pause or a stop closes the connections, puts the file on the disk, and records the parts, the state, and the length and time of the partial file.
5. A download that is taken up checks its partial file first: after a stop in order its length and time must be those on record; after any other end it must be at least as long as its record says. It then asks for bytes that are missing, from the original address. With a strong entity tag the request carries `If-Range`. Without one, up to 64 KiB at the end of the lowest and of the highest part are fetched again and compared with the disk. A file that changed starts over, in the same partial file, with the record of the new generation written first.
6. A file that holds every byte is on record as `verifying`. The checks, the move and the mark of origin follow with the record written between them; the next start finishes a file from whichever of these it had reached.

### 1.3 Where the build differs from the plan and the design

| # | Subject | The plan or the design | As built | Why |
|---|---|---|---|---|
| 1 | Columns of `downloads` | Three more | Four: `base_name` too | A download whose name was taken and that is taken up again needs the name it had before a number was added |
| 2 | Finishing a file (plan §4.7) | The checks, then the record | The results of the checks are on record before the move; a file found complete under its final name is not hashed again; the record names a final path anew only when another name is tried; a whole file is `verifying` from the moment its work begins; a fresh start is on record as `connecting`; a digest that does not match is on record as `mismatch` | Each makes a stop in finishing readable for the next start |
| 3 | The kill loop (plan §7.3) | One server; round B at 1 MiB/s for each connection; kills in the two finishing rounds at fixed moments | A fresh server for each file; round B at 512 KiB/s; the windows of the kills in rounds E2 and F2 follow the size of the file; one seed for the loop. The owner accepted these | A server that is asked about one file only answers exactly; the windows have to reach the copy, which lasts as long as the file is large |
| 4 | Tests of earlier phases (plan §2.6, item 15: unchanged in what they assert) | No test changed | Three were: a stopped download now ends with exit code 5 and not 1; and two tests that list every field of the command line list the new ones. The owner accepted these | The exit code is the new behaviour; the lists are literal |
| 5 | The cost of a forced end (exit criterion) | No more than one checkpoint interval of data | One interval of data, plus what was in memory and on the wire (D37) | A checkpoint is on record only after its sync and its write |
| 6 | The cost of a checkpoint (plan §9) | 5 % of a run at most, at the product's interval | 5 % where the network is the slow side; reported where the disk is (D40) | Section 6.2 |
| 7 | Measurements (plan §9) | Pause at full speed; no run with the network as the slow side | The pause runs take their file from a server that sends 256 MiB a second; two runs at 32 MiB a second were added; a run without records stands beside the memory run | At full speed a download of 512 MiB is over in half a second and cannot be told to pause at half from outside; and the rule had to be seen where a line is the slow side |
| 8 | The harness after the runs of record | Unchanged | Its build for measurements gained `--timings`; the plain build's functions take one more argument, which is empty there | The kill loop and the check against a real site ran on the build before that; the harness script, the socket script and the audits were run again on the final one (section 5.1) |
| 9 | A mode of the tests with a checkpoint every 25 ms | Not in the plan | Added, in the job of the workflow that is started by hand | It makes the timer meet every other step of a download |

## 2. Files created

- **Engine:** `crates/download-engine/src/records.rs`, `checkpoints.rs`, `restore.rs`, `running.rs`, `witness.rs`.
- **Storage:** `crates/storage/migrations/0002_downloads.sql`, `crates/storage/src/downloads.rs`, `health.rs`, `download_tests.rs`.
- **Platform:** `crates/platform-services/src/lock.rs`.
- **Harness:** `apps/engine/src/records.rs`, `apps/engine/src/timings.rs` (the build for measurements only).
- **Tests:** `crates/download-engine/tests/resumption/` (`main.rs`, `common.rs`, `pausing.rs`, `resuming.rs`, `recovering.rs`, `records.rs`, `privacy.rs`), `crates/download-engine/tests/engine/shared.rs`, `tests/support/tests/recognition.rs`.
- **Tools:** `xtask/src/killloop.rs`, `scripts/engine-measure-records.ps1`, `scripts/engine-restart-test.ps1`.
- **Documents and data:** `docs/phase-4c-plan.md`, this report, and `docs/reports/data/phase-4c/` (listed under Data).

## 3. Files modified

- **Engine and its crates:** `crates/download-engine/src/` (`lib.rs`, `config.rs`, `coordinator.rs`, `files.rs`, `ranged.rs`, `types.rs`), `crates/segment-manager/src/` (`lib.rs`, `map.rs`, `sink.rs`, `writer.rs`), `crates/platform-services/src/` (`lib.rs`, `files.rs`, `moving.rs`), `crates/storage/src/` (`lib.rs`, `error.rs`, `migrations.rs`, `tests.rs`), `crates/resource-manager/src/modes.rs`, `crates/ipc-protocol/src/` (`downloads.rs`, `error.rs`) with the generated `packages/protocol/src/generated/ErrorCode.ts`.
- **Harness:** `apps/engine/Cargo.toml`, `apps/engine/src/` (`main.rs`, `arguments.rs`, `output.rs`, `run.rs`).
- **Tests and tools:** `crates/download-engine/tests/engine/` (`main.rs`, `common.rs`), `tests/support/` (`src/lib.rs`, `src/server.rs`, `src/encoding.rs`, `examples/fault-server.rs`), `xtask/src/` (`main.rs`, `graph.rs`, `process.rs`), `xtask/baselines/` (`imports/engine.windows-x86_64.txt`, `library-dependencies.txt`), `scripts/` (`engine-common.ps1`, `engine-harness-test.ps1`, `engine-network.ps1`), `.github/workflows/ci.yml`, `Cargo.lock`.
- **Documents:** `README.md`, `docs/roadmap.md`, `docs/download-engine.md`, `docs/database.md`, `docs/architecture.md`, `docs/security.md`, `docs/api.md`.

In all: 88 files, about 27,900 lines added and 900 removed since `82ebcdb`.

## 4. Tests executed

| What | How | Where it ran |
|---|---|---|
| Format, lints (plain and measurement build), interface types, architecture rules, licences | `cargo fmt`, `cargo clippy`, `cargo xtask check-types`, `check-architecture`, `licenses` | Windows |
| All Rust tests | `cargo test --workspace`: 1,025 tests in 21 programs | Windows |
| The engine's tests of Phases 4A and 4B without records | The same 193 tests with an engine that keeps none | Windows |
| The harness in its build for measurements | 68 tests | Windows |
| The desktop program | 42 tests | Windows |
| The kill loop | `cargo xtask kill-loop --second-volume D:\dlm-test-scratch`: 240 forced ends in eight rounds | Windows, NTFS, two volumes |
| The power cuts | `DLM_TESTS_POWER_CUTS=2000 cargo test -p download-engine --test resumption -- recovering::power_cuts`: 2,006 cuts | Windows |
| The built harness | `scripts\engine-harness-test.ps1 -Profile release` (54 checks), `scripts\engine-network.ps1 -Profile release` (40 checks) | Windows |
| The built programs' imports | `cargo xtask audit-binary` for `dlm-engine.exe`, the test program and the desktop program | Windows |
| One download from a public site | By script, once (D35) | Windows, the owner's line |
| A restart of Windows | `scripts\engine-restart-test.ps1`, tried with a forced end in place of the restart | Not made: the owner's to do (section 8.2) |
| Linux, macOS, exFAT, FAT32, a real power cut, a link under the partial name | | Not run |

The tests were also repeated: the engine's tests four times with records and four times without, and three rounds with a checkpoint every 25 ms.

## 5. Test results

### 5.1 Checks

All pass on the tree of this report: format, both lint runs, 1,025 Rust tests (2 ignored, as before), the 193 engine tests without records, 68 tests of the measurement build, 42 of the desktop program, the generated types, the architecture rules and the licences. Phase 4B had 797 Rust tests. Of the new ones 77 are the program `resumption`; the rest are tests of the storage, the writer, the files, the harness and the tools.

The harness script passes its 54 checks and the socket script its 40, on the final release build. `dlm-engine.exe` (7,069,696 bytes) and the test program import what their reviewed baselines list. The baseline of the harness changed in this phase and was reviewed: with SQLite linked in, the program grew from 4.3 to 7.1 MB and imports 55 functions more, and none of them is a networking function, starts a program or loads code at run time (`docs/reports/data/phase-4c/harness-imports.txt`). The desktop program was built from the sources of this phase into a folder of its own and imports what the baseline of Phase 3 lists, unchanged (`desktop-audit.txt`); the program in `target\release` was not replaced.

### 5.2 The kill loop

240 forced ends in 1,749 s, seed 4, every file complete and correct by the judgement of the server's own program (`kill-loop.txt`). 236 of the 239 runs that followed a forced end found the database not closed, checked it and found it in order.

| Round | What | Ends | The dearest end cost the data of |
|---|---|---|---|
| A | One connection, a strong tag, a checkpoint every 0.3 s | 60 | 0.42 s |
| B | Performance mode with the controller free, the product's interval of 10 s | 40 | 10.51 s |
| C | A fixed four connections, a weak tag: the overlap is compared | 60 | 0.51 s |
| D | A fixed four connections over TLS, no validator | 30 | 0.51 s |
| E1 | A file whose size the server does not state | 15 | 0.33 s |
| E2 | A file with a SHA-256, ended while it is being finished: 10 ends met it whole on record, 1 in place, 4 completed | 15 | nothing |
| F1 | On the second volume | 10 | 0.45 s |
| F2 | Across volumes, ended in the copy (9) or just after it (1) | 10 | nothing |

What an end cost was measured, not assumed: what the server sent after it, less what was missing. No end cost more than one interval of data plus the buffers and what was on the wire (D37). 73 ends cost more than what had arrived in one interval, which is why the criterion could not stand as the plan wrote it.

Two mistakes were built in on purpose and seen to fail: a record that claimed 1 MiB more than was on the disk made the loop fail in round A, and in round C it passed the harness and was found by the server's check as a hole in the file.

### 5.3 The power cuts

2,006 cuts over 1,565 files in four tests, 116.75 s (`power-cuts.txt`). After every cut the record claimed nothing the disk did not hold for sure, what it claimed was the content, and the download went on without starting over and ended with the right file. 1,322 cuts took something of the file that was written and not synced; 1,015 took writes to the records; 110 came while a file was being finished and 39 with the write that says the download is complete.

### 5.4 Privacy checks

- Every test of pausing, resuming and recovering compares what its downloads did on the network with its servers: each run reached the servers of the test and nothing else, sent `GET` and `HEAD` without a body with the headers of `download-engine.md` §4.4 and no others, and opened no more connections than it reported.
- The user, the password, their base64 form and a token of a redirect target are in no record, no write to the records, no report and no log. The query of an address is on record, as it must be to ask again, and is not in the log.
- The harness's tests read the database and its write-ahead log every 200 ms while downloads run: nothing of a file is in either, and none of the secrets. A data folder holds the database, its two side files, the lock, and the partial and the finished files, and nothing else. The database grew by less than 64 KiB over about 200 checkpoints; in the measurements it stayed at 40,960 bytes through 8 GiB.
- The referrer is never sent unless a server refused without it.
- Four mistakes were built in on purpose and each was found: credentials on record, a final address with its query, an address with its query in the log, a referrer that is always sent.
- One limit: the scan looks for the bytes of a file as they are, not for encodings of them.

### 5.5 The check against a real site (D35)

The Ubuntu mini ISO, 102,651,904 bytes, Balanced, four connections at most (`real-site-check.jsonl`). The run was told `pause` when its progress first showed more than a third and ended with exit code 5 holding 46,956,784 bytes (45.7 %: the rate had tripled in that second). The second run took it up with exactly those bytes and was ended by force 6.05 s in, at 67 %. The third said that the database had not been closed and was in order, took the download up, and completed it: SHA-256 `d528bd5a…cda3cb` as published, mark of origin applied, exit code 0.

The forced end cost everything the second run had fetched, 22,264,443 bytes: it came before that run's first checkpoint, which is due ten seconds after a run begins. The two runs that ended in order asked only for `cdimage.ubuntu.com` and connected to one address of it; the run that was ended by force printed no report. None of the 743 stretches of the database with six or more different bytes occurs in the file.

### 5.6 What repeating the tests found

With a checkpoint every 25 ms and every test at once, two rounds failed in a test of Phase 4B that reads a rate at its start: the disk was kept busy by hundreds of syncs a second. Alone it passed five times of five, and no assertion was changed; that mode now runs four tests at a time and passed three rounds of three. One new test of the records was sensitive to the same thing and was corrected.

## 6. Performance measurements

### 6.1 Conditions

Windows 11 Pro, i5-12500H, 31.7 GiB of memory, mains power, the system drive (NTFS), the loopback interface, the release build of the harness for measurements (7,267,840 bytes), the test server in a process of its own. Other programs were running; the load of the system was 20 to 60 %. Compared scenarios ran in turns that change direction with every round. Rows: `records-runs.csv`, `records-syncs.csv`, `records-pauses.csv`, `records-progress.csv`, `records-summary.json`.

**The drive was not steady that day.** The same file of 2 GiB was written at 880 MiB/s and at 98 MiB/s within ten minutes, and 8 GiB at 189 MiB/s where Phase 4B measured 333 to 364. Numbers of full-speed runs say what happened in that run and little about the next one.

### 6.2 What a checkpoint costs

| Run | Without records | With records | Checkpoints | The writer stood still for their syncs |
|---|---|---|---|---|
| 1 GiB from a server that sends 32 MiB/s, interval 10 s | 32.8 s | 32.3 s | 3, each on time | 147, 150 and 161 ms: 1.42 % of the run |
| 8 GiB at full speed, interval 10 s | 43.3 s | 71.7 s | 5 | 5.8, 0.7, 1.5, 3.8 and 2.0 s: 19.2 % of the run |
| 2 GiB at full speed, interval 1 s, three runs | 2.3, 19.4, 21.0 s | 3.9, 24.0, 5.9 s | 2, 4, 2 | 47.6, 61.9 and 29.2 % of the run |

- **Where the network is the slow side the rule holds** (D40): 1.42 % against 5 %, and the download is as fast with records as without. A transaction took 0.3 to 0.4 ms.
- **Where the disk is the slow side it does not**, and the owner decided that it is reported there and not limited. In two of the three runs of 2 GiB without records the download stood still for fifteen seconds with no checkpoint anywhere; with records the same wait shows as a sync that does not return, 11.4 s in one run. The bytes have to reach the disk either way.
- **What could not be shown:** whether checkpoints make a download that waits for its disk slower in all. Without records 8 GiB took 43 s and with them 72 s, but the drive's own speed differed more between two runs of the same thing than the two differ.
- **A slow disk holds a checkpoint up.** The first checkpoint of the 8 GiB run was due at 10 s; its sync began at 26.9 s, behind the writes that were queued before it, and it was on record at 32.7 s. A forced end in that time would have cost what the first ten seconds brought and the buffers, by my reading of the writer's queue, which takes nothing more while it waits; I did not measure that end. In seconds the record was up to 33 s old.

### 6.3 Pause and resume

512 MiB from a server that sends 256 MiB a second, told `pause` when half was sent; three runs each; lowest, middle and highest value. Times of the pause count from the moment the word reached the program.

| | One connection | Eight connections | One, overlap | Eight, overlap |
|---|---|---|---|---|
| Every connection closed after | 0.2 / 0.2 / 0.2 ms | 1.5 / 2.4 / 5.4 ms | 0.2 / 0.2 / 0.3 ms | 1.2 / 1.3 / 1.5 ms |
| The sync of what had arrived | 124 / 136 / 153 ms | 180 / 270 / 344 ms | 140 / 154 / 182 ms | 165 / 222 / 795 ms |
| `paused` on record after | 126 / 141 / 157 ms | 185 / 331 / 351 ms | 146 / 157 / 186 ms | 171 / 284 / 855 ms |
| The program had ended after | 142 / 160 / 179 ms | 203 / 357 / 368 ms | 164 / 176 / 203 ms | 191 / 306 / 878 ms |
| Next run: first new byte in the file, from the start of the program | 75 / 80 / 156 ms | 82 / 105 / 150 ms | 104 / 117 / 162 ms | 93 / 131 / 204 ms |
| Requests before that byte | 1 | 1 to 8 | 2 | 3 |
| Bytes fetched a second time | 0 | 0 | 65,536 | 131,072 |

A pause is over when the disk has what arrived; the write of the record itself took 1.1 to 4.8 ms. Of the time to the first new byte, 41 to 85 ms pass before the program's own clock starts, and the database is open 14 to 43 ms after that. After every pause the server had no connection left open.

### 6.4 Memory, threads, and three downloads at once

| Run | Peak private memory | Working set | Threads | Buffer pool |
|---|---|---|---|---|
| 256 MiB, eight connections, pool in full use, without records (3 runs) | 19.20 to 19.21 MiB | 28.8 MiB | 8 | 16 MiB |
| The same with records (3 runs) | 19.59 to 19.68 MiB | 29.2 MiB | 10 | 16 MiB |
| 8 GiB at full speed, without and with records | 18.41 and 18.86 MiB | 28.0 and 28.6 MiB | 7 and 9 | 16 MiB |
| Three downloads of 512 MiB at once, with records (2 runs) | 20.26 and 20.37 MiB | 29.9 MiB | 12 and 14 | 16 MiB, 12 MiB of it in use at most |

Records cost 0.4 MiB at the peak and two threads. The most any download exceeded its pool by is 3.68 MiB; the ceiling is 8 (D22). Three downloads at once had 21.4 MB at their peak against the target of 100 MB for the engine, and their checkpoints were one transaction for each tick, with all three in it. The pool was not in full use in those two runs.

### 6.5 Against the targets

| Target | Result |
|---|---|
| Memory of a transfer: the pool of its mode plus 8 MiB at most (D22) | Met with records: 19.68 MiB against 24 |
| Core engine below 100 MB | Met for three downloads at once: 21.4 MB |
| Persist state without writing every progress event | One transaction for all downloads every 10 s; the database stayed at 40,960 bytes; a download of 8 GiB with records wrote 1.00003 times its size |
| A forced end costs one interval of data, the buffers and the wire at most (D37) | Met in 240 ends |
| A checkpoint holds the writer for 5 % of a run at most where the network is the slow side (D40) | Met: 1.42 % |
| Processor time | 0.95 CPU s/GiB without records and 1.04 with, at full speed |

### 6.6 What was written

About 120 GiB in the phase, by my count of the files that were written: tests and builds 73, the kill loop 9.5, the measurements 42 of which 1.5 were lost to three runs that could not be paused at full speed, the closing runs 2. The plan said about 95 and set the line at 120. The count is a sum of file sizes and is good to a few GiB.

## 7. Known issues

### 7.1 For the owner to know

- **I ended a program of the owner's by mistake.** On 2026-12-03, cleaning up after a test that hung, I stopped every process that ran from `target\`, and the running `dlm-desktop` was one of them. It keeps only settings and nothing was damaged. Since then I end only processes I started, by their handle.
- **A disk that stalls** holds a checkpoint up for as long as it stalls, and the record is then older than one interval (section 6.2). Phase 10 looks at it on a steadier drive (D40).
- **A forced end shortly after a run begins costs the whole run so far:** the first checkpoint is due one interval after the start (section 5.5).
- **A database of this phase is not read by the desktop program of Phase 3.** A build of the desktop program from these sources moves its database to the new schema, and the older build then refuses it. Development data is disposable.

### 7.2 Other known issues

- A download from a server without ranges cannot be continued and is not checkpointed. A connection that waits, in a ranged transfer, is not on record.
- Credentials in an address are held in memory only: after the program has ended, a server that asks for them leaves the download waiting (5A stores them, encrypted).
- A destination that is not valid Unicode fails with `path_invalid` when records are kept.
- A partial file that is gone leaves its record's claim in place, and the download says `part_missing`.
- An entity tag that was set aside reaches the record at the next end in order.
- `list` takes the lock of the data folder, so it waits for a run that holds it. `resume --all` also takes up downloads that were being finished.
- Not run on this machine: the refusal of a link under the partial name (the account may not make one), every line of code for other systems, exFAT and FAT32, a real power cut.

## 8. Remaining tasks

### 8.1 The exit criteria of the plan

- [x] The steps of section 5 are done and committed.
- [x] Format, lints, all Rust tests, the interface checks, the architecture check and the licence check pass on Windows.
- [x] Every test of Phases 4A and 4B passes. Three were changed in what they list or expect, and the owner accepted that (section 1.3, row 4).
- [x] Every case of section 7.2 passes, and in every test that completes a download the SHA-256 of the file equals the generator's.
- [x] The kill loop has run in full: 240 ends, every file complete and correct, no download left that could not be continued, and no end that cost more than one checkpoint interval of data plus what was in memory and on the wire (the owner's wording, D37).
- [x] The power-cut test has run with 2,006 cuts: the record was never ahead of the file, and every download completed correctly.
- [x] Every stored state has a restart test, and every step of finishing has a test with a stop after it.
- [x] In no test and no measured run did a server see more connections at once than the ceiling in force.
- [x] Every privacy check of section 8 passes, the scan of the database among them.
- [x] The measurements of section 9 are recorded with their conditions. The memory ceiling holds. The rule for the checkpoint did not hold where the disk is the slow side; section 11 was followed, and the owner decided (D40).
- [x] `dlm-engine.exe` matches its reviewed baseline, and the desktop program's baseline is unchanged.
- [x] The phase report is delivered.

### 8.2 For the owner, optional: a restart of Windows

The one case of the brief that no test here can produce. From the folder of the repository:

```text
powershell -ExecutionPolicy Bypass -File scripts\engine-restart-test.ps1 -Step before
```

It opens two windows: the test server, and a download of 512 MiB at 1 MiB a second. Let it run for half a minute, restart Windows, sign in, and run:

```text
powershell -ExecutionPolicy Bypass -File scripts\engine-restart-test.ps1 -Step after
```

It takes the download up, checks the file, the record and what the server was asked for, and writes the result to `docs\reports\data\phase-4c\restart-test.txt`. Both steps were tried here with the two programs ended by force in place of the restart, and every check passed.

### 8.3 The workflow on GitHub (D39)

The first run failed in all three jobs before anything was compiled. What I read from the owner's account of it, and what I would change, on a branch of its own:

| Job | What failed | The repair | Size |
|---|---|---|---|
| Windows, Linux | `corepack enable` fetched pnpm 12.15.0 and could not find `pnpm.cjs` in what it had fetched | Set pnpm up with the action made for it, or install the pinned version with npm, and check that the version in `package.json` is one that exists as a package | A few lines of `ci.yml` |
| macOS | The kind of runner the job names is not offered to this repository | Name a runner that is: `macos-latest`, or `macos-15` | One line |
| All | Warnings: the two actions are built for Node.js 20; rustup will stop installing a toolchain by itself | Newer versions of `actions/checkout` and `actions/setup-node`; an explicit `rustup toolchain install` | A few lines |

None of it is a fault of the code. What the jobs find once they get as far as building is not known, and Linux and macOS stay "not run" until they pass.

### 8.4 Carried forward

- Linux and macOS: nothing has run. exFAT and FAT32: untested on a real volume. A real power cut: untested.
- The disk as the slow side of a checkpoint, and whether a sync that does not hold the writer up is worth building: Phase 10 (D40).
- Proxies: Phase 4D. The size of the buffer a connection is read into: Phase 10 (D30).

### 8.5 Next

Phase 4D, proxies, begins with its plan, for the owner's approval. Before it, if the owner wishes: the repair of the workflow.

## Data

`docs/reports/data/phase-4c/`:

| File | What |
|---|---|
| `kill-loop.txt` | The run of record of the kill loop: every end, what it met and what it cost |
| `power-cuts.txt` | The 2,006 power cuts |
| `real-site-check.jsonl` | Every line of the three runs against the public site, and what was checked afterwards |
| `records-runs.csv`, `records-syncs.csv`, `records-progress.csv`, `records-pauses.csv`, `records-summary.json` | The measurements of section 6 |
| `engine-harness-test-closing.txt`, `engine-network-closing.txt` | The closing runs of the two scripts on the built harness |
| `harness-imports.txt`, `desktop-audit.txt` | What the built programs import |
| `plan-checks.txt` | The checks that were made while the plan was written |
