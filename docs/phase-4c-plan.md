# Phase 4C Plan — Pause, Resume and Crash Recovery

| | |
|---|---|
| Status | **Approved by the owner on 2026-12-03**, including section 2.6, with the answers recorded in section 14 (decisions D31 to D36 of `roadmap.md`). **Delivered on 2026-12-03** (`reports/phase-4c.md`). Two things of this plan were reworded by the owner when the measurements were in: the exit criterion about what a forced end may cost (section 10; `roadmap.md`, D37) and the rule for what a checkpoint may cost (section 9; D40). The text below is the plan as it was approved, with a note at each of the two |
| Revision | 2 (2026-12-03): the owner's answers recorded in section 14; sections 1 to 13 are the plan as it was presented and approved, unchanged. Revision 1 (2026-12-03): the plan as presented |
| Builds on | `roadmap.md` §3 and §4 (row 4C), `download-engine.md` §3, §7, §8.2, §8.5, §9, §10, §15 and §18, `database.md` §3, §5 and §8, `architecture.md` §3.5, §3.6, §4, §13 and §18.3, `phase-4a-plan.md` §1.2, `reports/phase-4b.md` |

## 1. Scope, conditions and order

### 1.1 What Phase 4C builds

The third part of the engine: a download that can be stopped and taken up again. By the user, with pause and resume. After the program has ended. And after the program or the machine has stopped without warning. At the end of the phase a download has an identity and a record on the disk; `dlm-engine` can pause it, resume it and list what it knows; and a download whose program was ended by force at any moment is completed by the next run, with the right bytes.

One rule carries the phase, and section 4.1 spells it out: **the record never says more than the disk holds.**

| # | Part | Where | Contents |
|---|---|---|---|
| 1 | The record of a download | `crates/storage` | The tables `downloads` and `segments` of `database.md` §3, as the second migration. Typed functions to add a download, to change what is known of it, to store a checkpoint, to read it back and to list. A change of state is written with full durability; checkpoints are one transaction for all downloads. After an unclean end the database is checked before it is used |
| 2 | Checkpoints | `crates/segment-manager`, `crates/download-engine` | What is on the disk for sure. The writer puts the file on the disk and says which parts of it that covers; those parts are what is stored. One tick for the whole engine, every 10 s (30 s in Economy), and always at pause, stop, completion and when the engine ends in order |
| 3 | Pause, stop, ending in order | `crates/download-engine` | Every connection ends at once and hands over what it holds; a last checkpoint; the file closed; the state recorded. A download at rest holds no connection, no buffer, no file and no timer |
| 4 | Resume | `crates/download-engine`, `crates/platform-services` | The partial file is checked against its record. The first request of the run asks for bytes that are missing, and its answer is checked against what is recorded of the file: with `If-Range` for a strong tag; with an overlap of up to 64 KiB, fetched again and compared with the disk, for a weak tag or none. The same file continues with what is missing; a changed one starts over; everything else keeps the partial file and says what is needed |
| 5 | Recovery at start | `crates/download-engine`, `crates/storage` | What a run that ended without warning left behind is sorted by its stored state (section 4.6). One engine at a time for a data folder |
| 6 | Finishing a file, safe at every step | `crates/download-engine`, `crates/platform-services` | The steps of `download-engine.md` §18 with the record written between them, so that a stop at any point is understood by the next start. The final name never holds half a file |
| 7 | Downloads with identities | `crates/download-engine` | The engine adds, starts, pauses, resumes, stops, starts over and lists downloads by their ids, and runs each one at most once. It writes its records through an interface, and a version of that interface that keeps everything in memory serves the tests |
| 8 | Harness | `apps/engine` | `--data-dir`, `resume`, `list`, a way to pause a running download, a new exit code (section 4.8). Without `--data-dir` it stores nothing, as before |
| 9 | Test support | `tests/support`, `xtask` | The fault server gets validators of choice, an address that expires, and a web page in place of a refusal. A file sink that plays a power cut. `cargo xtask kill-loop`, which ends the harness by force at random moments until the file is complete |
| 10 | Checks | `xtask`, `scripts`, `.github/workflows/ci.yml` | The dependency rule for a harness that reaches the database; the audit baseline of `dlm-engine` reviewed again; the scan of the database for file content, which has something to scan for the first time |

### 1.2 Not built in Phase 4C

| Item | Where it goes |
|---|---|
| The `downloads.*` methods and download events on the protocol; the engine inside `service-host` and with it inside the desktop program | Decision A (section 2.1). I propose 5A |
| Digests a server states for a file (`Repr-Digest`, `Content-MD5`, the checksum headers of storage providers), and checksum files | Decision B (section 2.2). I propose 5A |
| A new address for a partial download ("refresh address"); answering a download that waits for a decision, beyond the two answers of section 4.5 | 5A, with `downloads.refresh_url` and `downloads.resolve` |
| Credentials that outlive the program: `download_secrets`, the key in the system's credential store | 5A, where `database.md` places that table (section 2.6, item 3) |
| The `events` table, list queries, retention, backups of the database | 5A, unchanged |
| The ceiling on active downloads, queues, priorities, the speed limiter | 6, unchanged. `resume --all` in the harness starts every download it is given |
| Proxies | 4D, unchanged |
| The engine as something that stays: inside the desktop program, and later as a process of its own with start at login and the session's shutdown signal | 5A and 5B; 7. Until then "ending in order" is what the harness does on Ctrl+C |
| Changes to the desktop program | None, unless Decision A says otherwise |

### 1.3 Conditions that continue to apply

The owner's conditions hold unchanged: no installation, elevated command or system setting change without explicit approval; the nine old drafts stay untouched; branding and the project licence stay open; no interface polish before the engine works; only actual results are reported; the eight-point report follows the phase. When a privacy check fails I stop and ask before changing anything. What changed is the repository: it has a remote now, and what I do with it is Decision C.

### 1.4 Order of work

1. The owner answers section 2.
2. I record the answers in `roadmap.md` and bring the other documents into line (section 13).
3. The steps of section 5, each ending in a commit.
4. If a stop condition of section 11 occurs, I stop and ask.

If the owner chooses (a) or (b) under C2, the first look at what the workflow shows comes before step 1. It changes no code.

## 2. What I need from the owner

Five decisions, and approval of the plan with the differences in 2.6. My recommendation is given with each. Decisions A and C are the ones that change how the project has worked until now.

### 2.1 Decision A — how far Phase 4C reaches towards the interface

The engine may not use the database directly. `download-engine` and the crates below it handle the content of files, and the rule of `architecture.md` §4 and §18.3 is that no such crate can reach `storage`: file content has no way into the database. So the engine writes its records through an interface of its own, in typed values, and something that knows both sides joins that interface to SQLite. By the architecture that something is `service-host`, which the desktop program is built on.

The plan of Phase 4A (§1.2) placed two more things in 4C: the `downloads.*` methods of the protocol, and the engine inside `service-host`. If `service-host` gains the engine, the desktop program gains it with it: from that phase on it contains the engine's networking code, although nothing in its interface can start a download before 5B.

- **Option 1 (recommended): the join is made in the harness, and the rest moves to 5A.** In 4C `dlm-engine` is the only program that holds the engine and the database together. The piece that joins them is small, and it moves into `service-host` as it is when the engine does. The `downloads.*` methods and the engine inside `service-host` are built in 5A, beside the list queries and the answers to a download that waits, which are protocol work of the same kind. The desktop program is not touched in 4C: its dependency lists and its import baseline stay as they were reviewed.
- **Option 2: as the plan of 4A said.** The methods `downloads.add`, `.get`, `.start`, `.pause`, `.resume` and `.stop`, the download events and the engine inside `service-host` are built in 4C: about four more steps. The desktop program then links the engine. Its lists of network-capable libraries and its import baseline are recorded anew and reviewed in this phase, and the statement that the desktop program contains no networking code ends here.

Why 1: the exit criteria of 4C, the kill loop, pause and resume, a changed source, need the engine and its records and nothing of the interface. And the first time the desktop program contains networking code deserves a phase in which that is the subject. It is also the owner's order: pause, resume and recovery, then persistence, then the interface.

### 2.2 Decision B — digests a server states for a file

`download-engine.md` §11 lets a reference digest come from the user, from a checksum file, or from the headers of a response: `Repr-Digest` and `Digest`, `Content-MD5`, and the checksum headers of storage providers. Phase 4A built the user's SHA-256, and its plan said that I would propose the rest for 4C together with its dependencies. They are code for MD5, CRC-32C and SHA-1: three crates that are not in the lockfile and would have to be fetched.

- **In 5A (recommended).** A digest that does not match needs the user's answer, "download again" or "keep anyway" (§15), and answers arrive with 5A. Before that a mismatch could only fail a download that the user may want to keep. Phase 4C stores the SHA-256 the user gave with the record, so a download that is resumed is still verified against it.
- **In 4C.** Two more steps. I would show the three crates with their versions and licences before adding any of them.

### 2.3 Decision C — the repository on GitHub

While this plan was being written the repository gained a remote: `origin`, at `https://github.com/moneygoyal02/download-manager.git`. `main` there stands at `82ebcdb`, the commit that carries the Phase 4B report. I did not add the remote and I pushed nothing; I take it that the owner did, as D1 and D8 foresee. Until the owner answers this section I push nothing.

**C1 — what I push.**

- **(a) `main`, when a phase is delivered and its checks pass, and otherwise when asked (recommended).**
- (b) `main`, after every step that passes its checks.
- (c) Nothing. The owner pushes.

In every case: no forced push, no change to the repository's settings, and no branch other than `main` unless C2 needs one.

**C2 — the workflow.** `.github/workflows/ci.yml` starts on every push, with one job each for Windows, Linux and macOS. It had never run, and nothing of this project has ever been compiled on Linux or macOS. I expect the first run to fail on both: at the latest at the audit of the built programs, which has no reviewed baseline there, and possibly at the first compile. I cannot see the results from here.

- **(a) The owner tells me what the three jobs show; the failing lines are enough (recommended, and before Phase 4C adds more code that was never compiled there).** I say what it means and propose the repairs with their size. They are work of their own, on a branch, and nothing in section 5 waits for them.
- (b) The owner lets me read the results. For a public repository a plain web request to GitHub is enough. For a private one it needs GitHub's command-line tool, installed and signed in: an installation, which I would list first, as D11 asks.
- (c) Nothing until Phase 4C is delivered.

**Two things to know, whatever the answers.**

- If the repository is public, anyone can read the source. No licence is declared (D9), so nobody is given a right to use it, and every name in it is a placeholder (D2). If it is private, the minutes of the workflow count against the account's allowance; each job may run for up to 60 minutes, and the macOS job is the dearest. I have not looked up the present rates.
- What the repository shows besides the code: the commits carry the name and the e-mail address of the git identity of this machine, as every push does; and one data file of Phase 4A names the Windows account in a path (`docs/reports/data/phase-4a/desktop-smoke-test-closing.txt`).

### 2.4 Decision D — the second volume, and a stick

`download-engine.md` §8.5 asks three things of every filesystem: the strategy that is chosen, a correct file, and a correct file after a kill and resume. D27 allowed one scratch folder on drive D: for the tests of Phase 4B. I ask for the same again: `D:\dlm-test-scratch`, at most 1 GiB at a time, created and removed by the tests. It is for two cases: a download on a second volume that is ended by force and taken up again, and a finished file that is moved from one volume to another while the program is ended in the middle of the move (section 4.7).

- **Yes (recommended).**
- **No:** both cases are shown with injected faults only, and the report says so.

Optional, as before: a USB stick formatted as exFAT, and later as FAT32, would let the kill loop run on a filesystem where a file is written in order. Without one that stays untested on a real volume.

### 2.5 Decision E — one check against a real site

As in D20 and D28, every automated test talks to servers on this machine. I propose one run by hand against the same address, the Ubuntu mini ISO, with the Balanced defaults and at most four connections. This time the download is paused at about a third and resumed, and the program is ended by force at about two thirds and the download taken up by a new run. The file must have the SHA-256 its publisher states, and the report says how many bytes were asked for a second time. The server sees one download with two interruptions.

- **Yes:** I run it once after the tests pass and report the outcome.
- **No:** the report says that resume was tested against local servers only.

Optional, and the owner's to do: **a restart of Windows in the middle of a download.** It is the one case of the brief that I cannot produce: recovery after a restart of the system. I would hand over two commands, one that starts a download from the test server and one for after the restart, and read the result afterwards. A restart is not a power cut, since Windows ends programs in order, and I do not ask for the power to be cut.

### 2.6 Where this plan differs from the approved documents, or settles what they left open

Approving the plan approves these.

| # | Subject | The approved documents say | Phase 4C does | Why |
|---|---|---|---|---|
| 1 | The protocol methods and the engine inside `service-host` | 4C (`phase-4a-plan.md` §1.2; `api.md` §1.8) | Decision A | Section 2.1 |
| 2 | Digests from response headers and checksum files | 4C (`phase-4a-plan.md` §1.2) | Decision B | Section 2.2 |
| 3 | Credentials in an address | "Nothing is stored before Phase 4C" (`security.md` §3). `database.md` places `download_secrets` in 5A | Still held in memory only, and never in the record. A paused download continues with them in the same run. After the program has ended, a server that asks for them leaves the download waiting (`credentials`), with its partial file kept | The table, the cipher and the key in the system's credential store are one piece of work, and it is 5A's |
| 4 | What a checkpoint stores | "Snapshot the `written` cursor of every segment" (§9), with three cursors for each segment (§8.2) | The writer is asked. It puts the file on the disk and says which parts of the file it has written. Those parts are stored, each with the gap behind it as one row of `segments`. A boundary between two parts of which the upper holds nothing yet is not stored | Since Phase 4B the writer is what knows which bytes are in the file. Asked at the moment of the sync, it cannot be wrong about a block that was still on its way |
| 5 | `segments.retry_count` and the status `failed` | Columns of the table (`database.md` §3) | Created as designed, and not used | Since Phase 4B a failure belongs to a connection, not to a part of the file. The download's own failures in a row are stored (`retry_count`, `next_retry_at`) |
| 6 | The columns of `downloads` | The list of `database.md` §3 | Three more: who asked for the download (typed or captured), its size cap, and whether the volume could put the file on the disk on request. One fewer for now: `category_id` joins with the table it points to (Phase 6) | Without the first, a captured download would be judged after a restart by the rules for an address the user typed (`security.md` §4). The second is part of the request. The third is the mark of `download-engine.md` §8.5 |
| 7 | What a change of state writes | "One SQLite transaction (status change plus an `events` row)" (§3) | The status change, without the row | The `events` table is 5A's |
| 8 | The length a partial file must have | "The expected length" (§10) | After a clean stop: the recorded length and modification time, exactly. After an unclean one: at least the end of the last part on record, and the full length if the parts lie apart. A longer file is no fault: it holds bytes that arrived after the last checkpoint, and they are fetched again | The record may lag behind the file. It may never lead it |
| 9 | A changed source | "Restarts from zero into a fresh partial file" (§10) | Into the same partial file, emptied, as Phase 4A built it. The record of the new generation is written before the file is emptied | A download has one partial file, under one name; the order of the two writes makes it safe |
| 10 | Finishing across volumes | As built in Phase 4A: the final name is claimed and the content copied into it | The content is copied into a file of its own beside the destination, put on the disk, and given the final name only then | A stop in the middle of the copy must not leave half a file under the final name (section 4.7) |
| 11 | An expired address that answers `200` with a web page | A known gap, "proposed for Phase 4C" (§15) | Closed. A `200` whose media type is a web page, for a file that was none, is an expired address, not a changed file | After a restart an expired address is the common case, and the gap would throw a partial file away to save a page |
| 12 | A partial file that is gone | `part_missing`, `needs_attention` (§15), with no kind named | Reported with the kind `source_changed`, as `range_invalid` is since Phase 4A: both ask whether to start over | A kind of its own is a change to the vocabulary, which goes with the protocol work |
| 13 | The crash test | "`dlm-engine` killed at random points and restarted" (`architecture.md` §13) | A command of the development tool, `cargo xtask kill-loop`, written in Rust | The same loop can then run on the three systems of the workflow, which a PowerShell script could not |
| 14 | What a kill proves | Not named | A kill is tested as a kill. A power cut is tested with a model: a file sink that forgets whatever was not synced (section 7.4) | A program that is ended by force loses nothing the system has already taken. Only the model shows that the order of sync and record is right |
| 15 | The harness | "Stores nothing between runs" (as built) | With `--data-dir` it stores. Without it nothing changes, and no test or script of Phases 4A and 4B is touched | — |
| 16 | The connections of a download that is resumed | Not named | It begins on one, like every download, and the controller decides again | What a host has shown is kept in memory only (§12) |

## 3. Installations, downloads and what is written

### 3.1 Installations

**None.** No tool, no SDK component, no global package.

### 3.2 Downloads

**None expected.** Every crate the phase needs is in the lockfile and in cargo's cache. I resolved the manifests as section 6 changes them, in a throw-away copy of the repository with cargo's offline switch, so that nothing could be fetched: no package entered the lockfile and none left it. The copy is deleted, and what it showed is in `reports/data/phase-4c/plan-checks.txt`. If the owner decides for digests in 4C (Decision B), three crates would be new, and I would show them first.

### 3.3 What tests and measurements write

| What | Where | Size |
|---|---|---|
| The Rust test set | Scratch folders in `C:\download-manager\target\tmp`, removed by each test | A few MiB for each test that completes a file, some up to 64 MiB; a database is well under 1 MiB. One run of the whole set writes about 0.5 GiB: 513 MiB in a run of 797 tests, measured on 2026-12-03 with the system's counter for the drive. The phase adds cases and runs the set many dozens of times: about 35 GiB |
| The kill loop | `target\tmp`, each file deleted when it is verified | Files of 64 to 128 MiB. About 9 GiB for one full run. I plan two full runs and short ones while building: about 25 GiB |
| With permission (Decision D) | `D:\dlm-test-scratch` | At most 1 GiB at a time, removed afterwards |
| Measurement files | `target\tmp`, each deleted as soon as its run is verified | Up to 8 GiB at a time. About 35 GiB over the session (section 9) |
| Results | `C:\download-manager\docs\reports\data\phase-4c\` | Small text files |

**About 95 GiB in all, and at 120 GiB I stop and ask,** whatever is unfinished. Phase 4B wrote about 175 GiB for its measurements where its plan said 60, and said so afterwards; and that number left out the runs of the test set, which I had not measured until today. This time everything is counted, run by run while the work goes on, and the limit is a stop condition (section 11). If 95 GiB is more than the owner wants on this drive, the two largest measurements can be cut: the 8 GiB file run once, with records only, and the checkpoint series in one round instead of three. That is about 16 GiB less.

Nothing is written to the system's temporary folder, and nothing to the data folder of the desktop program: the harness is always given a data folder of its own below `target\tmp`. C: has about 129 GiB free today; I stop if it falls below 30 GiB.

### 3.4 Network use during the phase

| Who | Connects to | When |
|---|---|---|
| Every test, the kill loop and every measurement | This machine only: `127.0.0.1` and `::1` | Always |
| The harness, once, by hand | The address of decision D20, on at most four connections | Only if the owner says yes to Decision E |
| cargo | crates.io | Not expected. Only if a crate turns out to be missing from the cache, and I would say so |
| git | GitHub | Only what the owner allows under Decision C. Until then nothing |

Nothing else.

### 3.5 What is not changed

The system PATH, firewall rules, antivirus exclusions, services, scheduled tasks, start-up entries, the system's certificate store, the desktop program and its interface (unless Decision A says option 2), the data folder of the desktop program, the settings of the repository on GitHub, and the nine old drafts.

## 4. How it works, in brief

### 4.1 The rule, and the order of two writes

A download has two things on the disk: its partial file, and its record in the database. A stop without warning can fall between any two writes. The rule that makes every such stop harmless:

> **The record never says more than the disk holds.** What makes the record say more is written to the file first. What makes it say less is written to the record first.

| What happens | First | Then | A stop in between leaves |
|---|---|---|---|
| Bytes have arrived | The file is put on the disk | The record gets the parts that are now safe | A file that is ahead of its record. The bytes beyond the record are fetched again |
| The partial file is created | The record gets its path | The file is created | A record of a file that does not exist yet and of which nothing is claimed. The next run creates it |
| What was fetched is given up: the source changed, or the download falls back to one connection | The record gives it up | The file is emptied or cut back | A file that holds more than its record claims. The surplus is ignored and written over |
| The file is complete | The file is put on the disk | The record says so, and names where the file will go | Section 4.7 |

A checkpoint is written with SQLite's ordinary durability: if a power cut loses the last one, the record is older and says less, which is the safe side (`database.md` §5). Every write of the second and third row, and every change of state, is written with full durability before the engine does what the record announces.

### 4.2 What is recorded

| About | Fields |
|---|---|
| What was asked for | The address, without credentials; the folder; the name the user wants; the conflict policy; who asked, typed or captured; the referrer; the SHA-256 the file must have; the size cap; the most connections |
| What the server showed | Size, entity tag, modification date, media type, the last address the file came from without its query, whether ranges work, how firmly the file can be recognised |
| Where the bytes are | The path of the partial file; the generation; the parts that are on the disk for sure, as rows of `segments`; how many bytes that is; whether the volume could put the file on the disk when asked |
| Where the download stands | Its state; the error code and its text; what it waits for; failures in a row and when the next attempt is due; whether it stopped cleanly, and then the length and the modification time of the partial file; the integrity reached, the digest, the final path |

Not recorded: speed, progress between checkpoints, which connection fetches what, what a host has shown, credentials, and nothing of a file's content. Every column that takes something from outside has its limit in bytes (`database.md` §3.1); a header value that does not fit is not recorded, and the download then counts as one that cannot be recognised by it.

### 4.3 A checkpoint

1. The engine has one tick while at least one download is active: every 10 s, in Economy every 30 s. With no active download there is no timer.
2. At a tick every download that received something since its last checkpoint asks its writer. The writer finishes what is queued, puts the file on the disk, and returns the parts of the file it has written.
3. All answers are stored in one transaction: for each download the parts, and their sum as `downloaded_size`.
4. The same happens outside the tick for one download when it is paused, stopped or complete, when it ends in any other way, and when the engine ends in order.

A download that arrives as one stream, from a server without ranges, cannot be continued; it is not checkpointed, and its record claims nothing until the file is complete.

### 4.4 Pause, stop, and the engine ending in order

| | Asked by | Stored state | Taken up again by |
|---|---|---|---|
| Pause | The user | `paused` | Resume, Resume all |
| Stop | The user | `stopped` | An explicit start only |
| The engine ends in order | Quit; in the harness Ctrl+C | `queued`, marked as stopped cleanly | The next start |

All three do the same to a running download. Every connection is told to end and closes at once; each hands the bytes it holds to the writer; a last checkpoint; the file is closed; the record gets the state, and the length and modification time of the partial file. The state is reported when the checkpoint is done, so a pause takes as long as the disk needs for what was in the buffers, at most the buffer pool, and for the sync.

A download from a server without ranges can be paused, but nothing of it can be continued: resume starts it over and says so. The interface will say it before the user pauses (5B); the harness prints it.

### 4.5 Resume

1. **The record.** A download that is running is not started a second time, and a completed one is not resumed.
2. **The partial file** (section 2.6, item 8). It is opened without following a link. A file that is gone while its record claims bytes: `part_missing`, and the user decides. A file that is shorter than its record, or that was changed after a clean stop: `part_corrupt`, and the download starts over, as `download-engine.md` §15 has it.
3. **The first request** starts at the original address, so the redirects are walked anew, and asks for bytes that are missing. With a strong entity tag it carries `If-Range`.
4. **With a weak tag, with none, or on a volume that could not sync:** before that, up to 64 KiB before the end of the lowest part and of the highest part that hold data are fetched again and compared with the file. The comparison happens in memory; nothing of the file is sent anywhere.
5. **The answer is judged against the record,** by the checks of §7.

| The answer shows | What happens |
|---|---|
| The same file | The download continues. Only bytes that are missing are asked for |
| Another file: other validators, another size, the whole file in answer to `If-Range`, an overlap that differs | A new generation from zero, by itself up to three times; after that the user decides (`source_changed`) |
| `200` with a web page, where the file was none | The address has expired: the redirects are walked again once, then the user decides (`url_expired`). The partial file is kept |
| `403`, `410` or a redirect at an address that had delivered data | The same |
| Ranges are not honoured any more | Asked twice more, then the user decides (`range_invalid`). The partial file is kept |
| `401` | The user decides (`credentials`). The partial file is kept |
| `404` | Failed. The partial file is kept |

A download that waits for a decision can be answered in two ways in this phase: resume it as it is, with another conflict policy if it waited because a file of its name exists; or start it over. Everything else arrives with `downloads.resolve` in 5A.

### 4.6 Recovery at start

Before anything else the engine takes a lock on its data folder; a second engine for the same folder ends at once. If the last run did not close the database, it is checked (`PRAGMA quick_check`); a database that fails the check is moved aside under a name with the time, a new one is made, and the run says so (`database.md` §8). Partial files are not touched.

| Stored state | At the start |
|---|---|
| `queued` | Stays. Its host starts it |
| `connecting`, `downloading`, `waiting_retry` | Becomes `queued`, marked as not stopped cleanly. A next attempt that is not due yet stays not due |
| `verifying` | Sorted by what is on the disk (section 4.7) |
| `paused`, `stopped`, `needs_attention`, `failed`, `completed` | Untouched |

### 4.7 Finishing a file

| Step | What is done | A stop after it is found as |
|---|---|---|
| 1 | Last checkpoint; the record says `verifying` | Every byte on record; the partial file alone. The checks are run again |
| 2 | Size, cover and, if one was given, the SHA-256 | The same |
| 3 | The record names the final path | The same |
| 4 | The move. On one volume: the file gets its final name beside its partial name, which is then removed. Across volumes: a copy beside the destination, put on the disk, then the same | The final name is absent, or it holds the whole file |
| 5 | The mark of origin | The final file alone: the mark is applied again |
| 6 | The record says `completed` | — |

What the next start does with a download it finds in `verifying`:

| On the disk | Means | What happens |
|---|---|---|
| The partial file, and nothing under the final name | The move had not happened | From step 2 |
| A file of the right size under the final name, and no partial file | The move was done | The mark is applied, and the record says `completed` |
| Both, with the same content | The file had both names when the run stopped | The partial name is removed, then as above |
| Both, with different content | The name was taken by something else | The conflict policy decides, as it does at any move |

The comparison of content reads both files once, with a bounded buffer, and only in this case. A copy that was left unfinished beside the destination is known to the record by its name and is removed. One limit stays: on a filesystem without hard links the final name is claimed with an empty file a moment before the partial file is renamed onto it, and a stop in that moment leaves the empty file; the download then finds the name taken and treats it by the conflict policy.

### 4.8 The harness

```text
dlm-engine download <url> --dir <folder> [the options of Phases 4A and 4B]
                          [--data-dir <folder>] [--checkpoint-interval <ms>] [--control stdin]
dlm-engine resume <id> | --all  --data-dir <folder> [--start-over] [--on-conflict <policy>]
                                [--mode <mode>] [--max-attempts <n>] [--events text|json|none]
                                [--checkpoint-interval <ms>] [--control stdin]
dlm-engine list --data-dir <folder> [--events text|json]
dlm-engine inspect <url>
```

- `--data-dir` names the folder for the database and, for destinations in a synchronised folder, the partial files. Without it `download` stores nothing and behaves as in Phase 4B.
- `resume <id>` takes up one download whatever its state, except a completed one. `resume --all` is "Resume all": every `queued` and `paused` download, all at once.
- With `--control stdin` a running download is paused with the word `pause` on standard input, stopped with `stop`, and ended in order with `quit`. Ctrl+C ends it in order too. Another process cannot reach a running download before the engine has an endpoint of its own (Phase 7).
- `--checkpoint-interval` exists so that the kill loop can test with many checkpoints in short runs. The default is the mode's.
- A new exit code, `5`: the download was paused, stopped or ended in order before the file was complete, and `resume` continues it. When `resume --all` ran several downloads, the exit code is `0` if all of them are complete, and otherwise that of the one with the lowest id that is not.

## 5. Work breakdown

Each step ends with a commit and is not followed by the next until its checks pass: format, lints with warnings as errors, all tests, the architecture check and the licence check.

| # | Step | What is built | Checked by |
|---|---|---|---|
| 1 | Test support | The fault server: validators of choice for a file, which a test can change between two requests; an address that expires; a web page in place of a refusal; the standalone server tells on request what it has served so far. A file sink that plays a power cut: it keeps apart what was synced and what was only written, and forgets the second on command | Its own tests with a plain socket client; the sink's own tests |
| 2 | The record | Migration 2 with `downloads` and `segments`; the typed functions; full durability for a change of state and for what section 4.1 writes first, ordinary durability for checkpoints; the check after an unclean end | A database of version 1 is brought to version 2 and keeps its settings. The schema test of `database.md` §3.1 over every table: no binary column, a limit on every column that takes something from outside. Each kind of write is read back; a value beyond its limit is refused; a database of a newer build is not opened |
| 3 | Files | Reopening a partial file without following a link, reading it at offsets, its length and its time; the lock of a data folder; the move across volumes through a file of its own. On Linux and macOS the folder is synced after a file was created in it or renamed | On NTFS: a reopened file is written and read where it should be; a second lock is refused, and a lock is free when its holder is gone; a stop injected at each step of a move leaves the final name absent or whole |
| 4 | Durable parts | The writer's checkpoint: sync, and the parts written. A writer that begins with parts it already holds. A segment map made from stored parts | Property tests: stored parts, map, stored parts again is the identity; a map made from parts never asks for a byte the parts hold; with the power-cut sink under the writer, the parts last reported are in the file after any cut |
| 5 | Records in the engine | The id of a download; the interface for records and its version in memory; the order of writes of section 4.1; the engine's tick; a checkpoint at every end | Every test of Phases 4A and 4B passes, unchanged in what it asserts, with records and without. A test follows every write to the record and to the file, and fails if the record is ever ahead |
| 6 | Pause, stop, ending in order | Section 4.4 | The pause cases of section 7.2 |
| 7 | Resume | Section 4.5: the local check, the first request, the overlap, the outcomes, starting over | The resume cases of section 7.2 |
| 8 | Recovery and finishing | Sections 4.6 and 4.7 | A restart test for every stored state; a stop injected after every step of finishing; the power-cut property test over whole downloads |
| 9 | Harness | The options of section 4.8; the piece that joins the engine's records to `storage`; the rule that lets the harness, and nothing below it, reach `storage` | Argument tests; harness tests with a data folder; the rule proved with a deliberate violation; the audit baseline of `dlm-engine` recorded anew and reviewed entry by entry |
| 10 | The kill loop | `cargo xtask kill-loop` (section 7.3) | A short run passes, and a run fails when the record is deliberately made to run ahead of the file |
| 11 | The full test set | Every case of section 7.2, the privacy checks of section 8; the test programs repeated to find tests that fail now and then | All pass; in every completed download the SHA-256 equals the generator's |
| 12 | Audit, scripts, workflow | The audits; the harness script and the socket script with a data folder; the kill loop as a job of the workflow that is started by hand | The desktop program's baseline is unchanged |
| 13 | The runs of record | The kill loop in full; the cases on drive D: if allowed; the measurements of section 9; the check of Decision E if approved | Raw data and summaries under `docs/reports/data/phase-4c/` |
| 14 | Report | `docs/reports/phase-4c.md` in the eight-point format; the documents brought up to date | Delivered to the owner |

With option 2 of Decision A there are four more steps before step 11: the types of the protocol, the router, the events, and the desktop program's lists and baseline. With digests in 4C (Decision B) there are two more.

## 6. Dependencies

| Crate | Version | Licence | Change |
|---|---|---|---|
| `storage` (this repository) | — | — | Becomes a dependency of the harness `dlm-engine`. No crate below the harness may name it |
| `rusqlite`, `libsqlite3-sys` | 0.43.0, 0.40.0 | MIT | Enter the harness with `storage`. Both are in the desktop program since Phase 3 |
| `hashlink`, `hashbrown`, `foldhash`, `fallible-iterator`, `fallible-streaming-iterator`, `bitflags` | 0.12.2, 0.17.2, 0.2.0, 0.3.0, 0.1.9, 2.13.2 | MIT OR Apache-2.0; `foldhash` Zlib | The same: what `rusqlite` is built from |
| `tokio`, feature `signal` | 1.54.1 | MIT | For Ctrl+C in the harness. On Windows no crate comes with it. On Linux and macOS it brings `signal-hook-registry` 1.4.8 and `errno` 0.3.15, both MIT OR Apache-2.0 and both in the lockfile already |

- **Nothing is new to the lockfile.** I resolved these changes offline (section 3.2): no package entered and none left.
- The harness grows from 111 to 120 packages on Windows, from 107 to 118 on Linux and from 111 to 121 on macOS, as `cargo tree` counts them, this repository's own crates included.
- The engine's crates get no new dependency. The lock of a data folder, reading a file at an offset and a file's times are in Rust's standard library. No `unsafe` code is added, and the one file that has some keeps its five calls (D26).
- Every licence above is on the accepted list. `cargo xtask licenses` judges the real graph again at every step.

## 7. Tests

Everything below runs on Windows, on this machine. What runs on Linux and macOS depends on Decision C.

### 7.1 Layers

| Layer | Covers |
|---|---|
| Unit and property tests | The record and its migration; stored parts and the segment map; the writer's checkpoint; the lock; the move; the power-cut model |
| Engine integration | Real transfers against the fault server that are paused, stopped, dropped and resumed (7.2), with the records in memory |
| The same against SQLite | The cases that depend on the database, run through the harness with a data folder |
| Regression | Every test of Phases 4A and 4B, unchanged in what it asserts |
| The kill loop | The built programs, ended by force (7.3) |
| Rules | The architecture check, with a deliberate violation for the new rule |
| Built-program audit | `dlm-engine.exe` against its new baseline; `dlm-desktop.exe` against its unchanged one |
| Runtime privacy tests | Section 8 |

### 7.2 Cases

A case passes only if the outcome is the stated one, the SHA-256 of a completed file equals the generator's, the server never saw more connections at once than the ceiling in force, and the record was never ahead of the file.

| Subject | What happens | What must hold |
|---|---|---|
| Pause and resume, one connection | Paused at a quarter, at a half and just before the end, and resumed | Complete. The bytes on record at the pause are not asked for again: the server's account shows every byte served once |
| Pause and resume, several connections | Paused with a fixed 2, 4 and 8 connections at work, the parts lying apart | The same. The partial file keeps its full length, and the stored parts are the ones the writer reported |
| Pause at awkward moments | Before the first answer; while every connection waits to try again; while the file is given its length; during the final hash; twice in a row; pause and resume in one breath | Each ends at rest, with a record that resume understands |
| Stop, and ending in order | — | Resume all leaves `stopped` alone. A download that ended in order is `queued` and runs at the next start |
| A download that cannot be continued | A server without ranges; a content encoding | Pause keeps the file; resume starts over and says so; the result is correct |
| A file of unknown size | Ranged, with the total `*` | Resumed from its cursor; complete |
| The same file, strong tag | Unchanged between the runs | `If-Range` on the first request, `206`, and the download continues |
| A changed file | New content and a new tag between pause and resume; the same with only the size changed; with only the date changed | A new generation. The file equals the new content, and nothing of the old is in it |
| Weak tag, and no validator | An unchanged file | The overlap is asked for, at most twice 64 KiB; it matches; the download continues |
| Weak tag, changed content | The same date and size, other bytes before a cursor | The overlap differs: a new generation |
| A short overlap, and none | Fewer than 64 KiB on record; nothing on record | What is there is compared; with nothing there, nothing is asked |
| The mirror exception across a restart | Tags that differ from answer to answer, the same size and date | The download continues; the identity on record is weak, and the next resume compares the overlap |
| Ranges no longer honoured | After the pause the server answers every range request with the whole file | Asked twice more; then the download waits for the user, and the partial file is kept |
| An expired address | The original address answers `403`; a redirect that leads elsewhere now; a `200` with a web page | The redirects are walked again once. Where that helps, the download continues with its partial file. Where it does not, it waits (`url_expired`), and no page is saved |
| Credentials | An address with credentials, paused and resumed in one run; and after a restart | In one run they are sent again. After a restart the record holds none, and a `401` leaves the download waiting |
| The partial file is gone | Deleted between the runs | `part_missing`, waiting; starting over works |
| The partial file is damaged | Shortened; changed after a clean stop; replaced by a link | `part_corrupt` and a fresh start. A link is not followed, and nothing is written through it |
| The record lags | The run is dropped without a last checkpoint | The file is longer than its record. Resume asks again for what the record does not claim, and for nothing else |
| The power cut | The model of section 7.4 at random moments, with one connection and with several | After every cut the record claims nothing the file lacks, and the download completes correctly |
| A volume that cannot sync | Injected | The download continues with a note, and the record says so. Every resume compares the overlap, also with a strong tag |
| Recovery, state by state | The engine is dropped in each stored state and started again | The table of section 4.6, row by row |
| Finishing | A stop injected after each step of section 4.7; across volumes, in the middle of the copy | The tables of section 4.7, row by row. The final name never holds half a file, and nothing is replaced that the policy protects |
| A name that was taken meanwhile | A file appears under the final name between pause and resume | The conflict policy decides at the end, as since Phase 4A |
| An attempt that is not due | `Retry-After: 120`, and the engine restarted | Started by itself, the download waits out the rest. An explicit resume asks at once |
| Two engines | A second one for the same data folder | It ends at once and changes nothing |
| A download that runs | Resumed a second time | Refused, and the first is not disturbed |
| Several downloads | Three at once, paused and resumed together | One tick and one transaction for all; each completes |
| The database after a kill | The write-ahead log is still there | Checked, then used. A damaged file is moved aside, a new one is made, and the run says so |
| At rest | Every download paused | No timer, no connection, no open file, no buffer |
| On drive D: (Decision D) | Kill and resume; the move across volumes with a kill in it | A correct file |

### 7.3 The kill loop

`cargo xtask kill-loop` starts the test server once and keeps it. It starts the harness, ends it by force after a time drawn from a seeded generator, starts `dlm-engine resume --all`, ends that by force, and so on, until a run ends by itself with exit code 0. Then it checks: the file has the SHA-256 of what the server generated; the data folder holds one completed record and no partial file; and what each kill cost, the bytes asked for a second time, is no more than what arrives in one checkpoint interval. The seed of every round is printed, so a round can be run again as it was.

| Round | Program | Download | Kills | When |
|---|---|---|---|---|
| A | Plain build | One connection, strong tag, a checkpoint every 300 ms | 60 | 0.1 to 3 s after a start |
| B | Plain build | Performance mode with the controller free, a server that gives each connection 1 MiB/s, the checkpoint interval of the product | 40 | 12 to 45 s after a start |
| C | Build for measurements | A fixed four connections, weak tag, a checkpoint every 300 ms | 60 | 0.1 to 3 s |
| D | Build for measurements | The same over TLS, from a server that sends no validator | 30 | 0.1 to 3 s |
| E | Plain build | A file of unknown size; and a file with `--sha256` | 30 | Any moment; for the second, the moment the harness says `verifying` |
| F | Plain build | On drive D:, and across volumes (Decision D) | 20 | Any moment; the middle of the copy |

240 kills; the roadmap asks for at least 200. Without drive D: round F runs on C: with 20 kills of the kind of round A. Rounds C and D need the build for measurements because only it can fix the number of connections and trust the test server's certificate; the engine in it is the same.

### 7.4 The power cut that cannot be made here

Ending a program by force is not a power cut. The system keeps what the program had written, synced or not, so a kill cannot show that the record waits for the sync. And a real power cut cannot be made on this machine: there is no virtual machine to cut, and I do not ask for the real thing.

So the order of section 4.1 is tested with a model. The file sink of the tests keeps two things apart: what was written, and what was written and then synced. A cut throws away, block by block as the test chooses, any part of the first that the second does not cover. The records in memory keep their writes in order, and a cut takes away any number of the last ones that were not written with full durability. The download is then resumed from what is left. As a property test, with random downloads and random cuts, one connection and several: after every cut the record claims no byte the file lacks, and the resumed download ends with the right file. Every run of the test set makes 256 cuts, and one run of 2,000 is made for the report.

What the model cannot show: a disk that reports a sync it has not done. No program has a defence against that, and the SHA-256 at the end, where the user gave one, is the check that remains. SQLite's own safety across a power cut is SQLite's; this project relies on it and does not test it.

## 8. Privacy checks

Phase 4C is the first phase in which the engine writes to the database, and the first in which it reads a file it has written. What changes:

| Layer | Check | How |
|---|---|---|
| 1 Restrictions | The crates that handle file content still cannot reach the database | The rule of `xtask` stays as it is for `network-manager`, `segment-manager`, `resource-manager` and `download-engine`. Only the harness is allowed `storage`, and a deliberate violation shows that the rule refuses it one level lower |
| 1 | The database takes typed values, and every column has its limit | The schema test of `database.md` §3.1, now over three tables: no binary column, and no column that takes something from outside without a limit |
| 1 | No request has a body | Unchanged since Phase 4B: the type cannot hold a byte. The overlap check reads the user's file and compares in memory; nothing it reads can be put into a request |
| 2 Dependency graph | What the harness is built from | The reviewed list gains the crates of section 6 for the harness. `network-manager` is still the only crate with a network library |
| 3 Built program | What `dlm-engine.exe` imports | A new baseline, reviewed entry by entry. New in it: what SQLite needs for files and locks, and the console's signal. It must still contain no `listen` and no `accept`, and none of the system's HTTP stacks |
| 3 | The desktop program | Its baseline is unchanged, with option 1 of Decision A |
| 4 Runtime | File content in the database | The scan starts with this phase (`architecture.md` §18.3). After test downloads, byte sequences sampled from the file are searched for in the database file and in its write-ahead log. None may be found |
| 4 | Growth of the database | Completing a 256 MiB download may grow the database by no more than 64 KiB (`database.md` §3.1) |
| 4 | Secrets in the database | Canary values: a password in the address, and a token in the query of a redirect's target. Neither may be found in the database or in a log. The query of the address the user gave is stored, because resume needs it, as `security.md` §8 says |
| 4 | The record of connections | A resume, its overlap included, connects to the source of the download and to nothing else. Every test compares, as since Phase 4A |
| 4 | Headers | `If-Range` is in the table of `download-engine.md` §4.4 already. The test that compares the names a server receives with that table runs over resumed downloads too |
| 4 | What the harness creates | With a data folder: the database and its two side files, the lock, and partial files. Nothing else, and nothing outside the data folder and the destination |
| 4 | The built program | The socket script with a data folder: every connection goes to the test server, there are never more than the ceiling at once, and the program listens on nothing |

What Phase 4C cannot verify is what the earlier phases could not: a connection shorter than the sampling interval, what a name lookup sends, and the runs without a route to the outside, which are jobs of the workflow (Decision C).

## 9. Measurements

All on this machine, release build, on mains power, with the test server in a process of its own. Runs that are compared are made in turns and in the same hour: Phase 4B found that numbers of different days cannot be compared here (`reports/phase-4b.md` §6.6).

| What | Set-up | Runs |
|---|---|---|
| The cost of a checkpoint (the second half of S6) | 8 GiB at full speed with the defaults, once without records and once with them, at the product's interval of 10 s. For every checkpoint: how long the sync took, how long the transaction, and how much had arrived since the last | 1 and 1 |
| The same with many checkpoints | 2 GiB at full speed, without records and with a checkpoint every second | 3 and 3 |
| Pause | 512 MiB, paused at half, with one connection and with a fixed eight: the time from the request until every connection is closed, and until the state is on record | 3 each |
| Resume | The same downloads resumed, with a strong tag and with the overlap: the time from the start of the run to the first new byte, and the requests it took | 3 each |
| What a kill costs | From the kill loop: the bytes asked for a second time after each kill, against the checkpoint interval | Every kill |
| Memory with records | 256 MiB with the buffer pool in full use and with records, against the ceiling of the pool plus 8 MiB (D22) | 3 |
| Three downloads at once | 3 × 512 MiB in Balanced with the pool in full use, started together with `resume --all`: peak memory against the target of 100 MB for the engine, threads, and one transaction for each tick | 2 |

Recorded for each run, as before: time and throughput, processor time and from it the cost of a gibibyte, peak private memory and peak working set, threads, bytes written against the file size, the hash.

**The rule for the checkpoint, set before the runs.** Its cost is the time the writer stands still for it, as a share of the run. If that share is above 5 % at the product's interval, I stop and put the choices to the owner: a longer interval, or a sync that does not hold the writer up. I do not change the interval to make the number look better.

> **Outcome (2026-12-03, `roadmap.md`, D40).** Measured, the share was 1.42 % where the network was the slow side and 19.2 % where the disk was. I stopped and put the choices to the owner, who decided: the engine and the interval of 10 seconds stay as built; the rule binds where the network is the slow side; what a slow disk does to a checkpoint is reported as seen and looked at again in Phase 10.

Disk writes of these measurements: about 35 GiB, never more than 8 GiB on disk at once.

## 10. Exit criteria

Phase 4C is complete on Windows when all of these hold:

- [ ] The steps of section 5 are done and committed.
- [ ] Format, lints, all Rust tests, the interface checks, the architecture check and the licence check pass on Windows.
- [ ] Every test of Phases 4A and 4B passes, unchanged in what it asserts.
- [ ] Every case of section 7.2 passes, and in every test that completes a download the SHA-256 of the file equals the generator's.
- [ ] The kill loop of section 7.3 has run in full: at least 200 kills, every file complete and correct, no download left that could not be continued, and no kill that cost more than one checkpoint interval of data. *Reworded by the owner on 2026-12-03 (`roadmap.md`, D37), because it cannot hold as written: "no kill cost more than one checkpoint interval of data plus what was in memory and on the wire."*
- [ ] The power-cut test has run with at least 2,000 cuts: the record was never ahead of the file, and every download completed correctly.
- [ ] Every stored state has a restart test, and every step of finishing has a test with a stop after it.
- [ ] In no test and no measured run did a server see more connections at once than the ceiling in force.
- [ ] Every privacy check of section 8 passes, the scan of the database among them.
- [ ] The measurements of section 9 are recorded with their conditions. The memory ceiling and the rule for the checkpoint hold, or section 11 has been followed.
- [ ] `dlm-engine.exe` matches its reviewed baseline, and the desktop program's baseline is unchanged.
- [ ] The phase report is delivered.

Carried forward, not claimed: Linux and macOS stay "not run" until the workflow has passed there; exFAT and FAT32 stay untested on a real volume without a stick; a real power cut stays untested.

## 11. Risks and stop conditions

| Risk | Consequence | Response |
|---|---|---|
| Two things on the disk that must agree | A record that is ahead of its file would put wrong bytes into a finished file | The rule of section 4.1; a test that follows both writes; the power-cut model; the kill loop; every completed file is hashed |
| The checkpoint holds the writer up | Throughput falls at every tick | Measured, with the rule of section 9. Above it I stop and ask |
| SQLite in the harness | More memory and two more threads. The ceiling of D22 was measured without it | Measured again. If a download with records passes the ceiling, I stop and ask; I do not tune the number away |
| Another program holds a partial file for a moment when it is reopened | A resume that fails now and then on Windows | The reopening is tried again for a short time. If the file stays in use, the download says so and can be resumed later |
| Time in the kill loop | A round that depends on how fast this machine is that day | Kills are drawn over a range; a round is judged by its files, not by how many kills a file took; the seed is recorded |
| Not every Windows account may make a link | The test with a link planted under the partial name cannot run | It runs where the account may make one, and is reported as not run where it may not |
| A real power cut, a real restart | Neither can be made here | The model of section 7.4; and the restart the owner may make (section 2.5) |
| NTFS is the only filesystem here | Kill and resume elsewhere stay untried | Decision D; rows that did not run are listed as not run |
| The PC is in use | Noisy numbers | Runs that are compared are made in turns; the spread is reported with the middle value |

**I stop and ask before continuing if:**

1. Any step would need an installation, an elevated command or a change to a system setting. None is planned.
2. A crate beyond section 6 would be needed, or a version outside the lockfile.
3. `unsafe` code would be needed anywhere but in the one file of D26, or a sixth call in it.
4. Any command would write outside the locations of section 3; or the writes of the phase reach 120 GiB; or free space on C: falls below 30 GiB.
5. A privacy check fails, a server sees more connections than the ceiling, or the engine connects to anything but the test servers or the address approved under Decision E. I stop before changing anything.
6. A test of Phase 4A or 4B could pass only by changing what it asserts.
7. The rule of section 4.1 turns out not to be enough: a case in which the record can be ahead of the file although every write follows the rule. I say what the case is before I add a rule.
8. A rule of `download-engine.md`, `database.md` or `security.md` cannot be built as written.
9. An exit criterion could only be met by weakening it.
10. Something would touch the repository on GitHub beyond what Decision C allows.

## 12. Commitments

No unapproved change will be made. Specifically:

- No engine code for Phase 4C is written until this plan is approved.
- Nothing is installed, no elevated command is run, and no system setting is changed.
- No test, no kill loop and no measurement contacts an address outside this machine. The only exception is the one run of Decision E, and only if the owner says yes.
- Nothing is written to drive D: or to a USB stick unless the owner says so under Decision D.
- The desktop program stays as it is, without networking code, unless the owner chooses option 2 of Decision A. The harness never opens the data folder of the desktop program.
- Nothing is pushed, and nothing on GitHub is read or changed, beyond what the owner allows under Decision C.
- The nine old drafts are left untouched.
- Branding stays on placeholders and no licence is declared.
- The bytes written are counted while the work goes on, and the report gives the count.
- The phase report states what was actually tested and measured, on Windows, and nothing more.

## 13. Documents and lists brought into line after approval

Nothing below is changed before the owner has answered.

| Document | Change |
|---|---|
| `roadmap.md` | Decisions A to E and the approval of the plan recorded; the rows of 4C and, with option 1 of Decision A, of 5A; a new revision |
| `download-engine.md` | §8.2 and §9: what a checkpoint stores. §10: the length of a partial file, the overlap, the same partial file after a change. §15: the web page in place of a refusal, `part_missing`. §18: finishing across volumes and after a stop |
| `database.md` | §3 and §4: the three columns that are added and the one that waits. §5: which write has which durability. The phase in which each table arrives |
| `architecture.md` | §4: the rule for the harness. §13: the crash layer as a command of `xtask`, and the model of a power cut. §18.3: the scan of the database starts |
| `api.md` | §1.6 and §1.8: when the `downloads.*` methods arrive, as Decision A says |
| `security.md` | §3: what is stored of an address and what is not; a partial file is reopened without following a link |
| `README.md` | Status; the commands of the harness |
| `xtask/baselines/` | The reviewed list of the harness's dependencies and the import baseline of `dlm-engine`, each with the step that changes it and not before |
| This document | The owner's answers, in section 14 |

## 14. The owner's answers

Given on 2026-12-03, in the owner's words: "go ahead with your recommendations". The recommendation of each section is therefore the decision.

| Decision | Answer | Recorded as | What follows |
|---|---|---|---|
| A (section 2.1) | **Option 1**: the engine, its records and the harness; the join to the database is made in the harness | D31 | The `downloads.*` methods, the download events and the engine inside `service-host` move to 5A. The desktop program is not touched in 4C, and the four extra steps mentioned under section 5 do not exist |
| B (section 2.2) | **In 5A** | D32 | No crate for MD5, CRC-32C or SHA-1 in 4C. The SHA-256 the user gave is stored with the record. The two extra steps do not exist |
| C1 (section 2.3) | **(a)**: I push `main` when a phase is delivered and its checks pass, and otherwise when asked | D33 | The commits of 4C stay on this machine until the phase is delivered. No forced push, no change to the repository's settings |
| C2 (section 2.3) | **(a)**: the owner tells me what the three jobs of the workflow show | D33 | With the owner. When the answer came, the owner had not yet said what the jobs show; I asked again with the first message of the phase. The first look is made when they are known, and the steps of section 5 began meanwhile, since none of them waits for it |
| D (section 2.4) | **Yes** | D34 | `D:\dlm-test-scratch`, at most 1 GiB at a time, created and removed by the tests, for kill and resume on a second volume and for the move across volumes. No stick has been offered: exFAT and FAT32 stay untested on a real volume |
| E (section 2.5) | **Yes** | D35 | One run by hand against the address of D20, with a pause and a kill, after the tests pass. The restart of Windows in mid-download is the owner's to make; I hand over the two commands when the harness can be resumed |
| The plan, with the differences of section 2.6 | **Approved** | D36 | Sections 1 to 13 stand as presented |
