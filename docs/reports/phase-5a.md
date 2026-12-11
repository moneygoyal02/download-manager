# Phase 5A Report — Local persistence, and the engine behind the protocol

| | |
|---|---|
| Phase | 5A, as planned in `phase-5a-plan.md` |
| Date | 2026-12-11. The measurements of step 13 and the download from a public site were made on 2026-12-08, the closing run on 2026-12-11 |
| State | **Delivered on 2026-12-11.** Built, tested, measured and documented on Windows; every check of the closing run passed on the final tree but one that did not pass every time: the smoke test of the desktop program failed in two of its ten runs, each time in how fast the window and the processes of the system's WebView went away, and passed in the eight others (section 7.1). The disk writes of the phase are 153.2 GiB of the 160 the owner set as their line, by the count the line is held against, which is of the programs of the runs; the volume took 268 GiB from every program on the machine in the same time (D54; section 6.11) |
| Commits | `cdf7b86` (the plan's approval on record) and `13a1626` (step 1) to `bf61600` (step 12), pushed step by step as D33 has it; `af4a155` (the owner's answers to step 12), `b4554cb` (the tools and the data of the measurements) and the commit that closes the phase, pushed together after the closing run. 43 commits in all since the plan was put to the owner (`64fd2c1`) |
| Verified on | Windows 11, this development machine. Linux and macOS: not verified by me. The workflow's Windows and Linux jobs passed with steps 1 to 11 in them (the run of `5a0817f`); what the run of `bf61600`, with step 12, showed has not reached me; the macOS job runs only when it is started by hand (D67), and nothing since step 6 has run on macOS (`roadmap.md`, D39; section 8.3) |

Everything below was actually run, and every number was actually measured, on the machine and under the conditions stated with it. Where something was not run, it says so.

## Summary

- **What exists.** The download engine is reached through the protocol. `service-host` holds the engine and the database together and answers the sixteen methods of `api.md` §1.9: a download is added, one or a thousand at a time, listed in windows, started, paused, resumed, stopped, removed, changed, answered where it waits for the user, given a new address, and its file's digest computed; the mode is changed at work and the engine is ended in order. As many downloads are at work as the mode allows, one, three or five, and the others wait in a line. Every change of state is on record with its entry in the history, in one transaction. A user and a password are stored sealed, under a key that Windows keeps for the user. A file is compared with the digest its server states, in six algorithms. A start takes up what the run before left, cuts the history, and makes a snapshot of the database, at most one a day. The engine is inside the desktop program, whose window cannot add or show a download before Phase 5B, and the same service runs as `dlm-engine serve` on a data folder, told what to do on its standard input.
- **The closing run** on the final tree: the format check, both lint runs, 1,613 Rust tests in 27 test programs (7 more are measurements and tests for a second volume, left out of an ordinary run), 86 tests of the harness in its build for measurements and 42 of the desktop program, the engine's tests without records and through a proxy of each kind, the interface checks, the generated types, the sixteen architecture rules, the licences, the import audits of four programs, the two scripts on the built harness (98 and 68 checks), the page isolation self-test, and the kill loop's round through a proxy and its round for the service, 40 forced ends each. All of that passed. The smoke test passed in eight of ten runs (section 7.1).
- **Every state survives a restart.** `dlm-engine serve` was ended by force forty times with four downloads on record and at most three at work, in step 12 and again in the closing run: after every start each download was in a state it could be in, none was taken up twice, a paused one stayed paused, no end cost more than the engine promises, and every file was completed as its server had it.
- **The download from a public site** (Decision F): the Ubuntu mini ISO through `dlm-engine serve`, added with the SHA-256 its publisher states, paused in the protocol at 35 %, resumed, the program ended by force at 67 %, and completed by the next start, which was told nothing but the handshake and to say what happens. The file has the published SHA-256. The program connected to one address, the source's, and listened on nothing (section 5.5).
- **A thousand files of 1 MiB** through the service take 17.3 s in the Economy mode, 7.0 s in the Balanced and 5.1 s in the Performance mode, never with more downloads at work than the mode allows. A download of that size costs the service 12 to 15 ms of processor time, has 191 KiB written to the log of the database and makes the database 1.2 KiB larger (section 6.2).
- **With 100,000 downloads on record,** a window of 500 rows reaches the client of the desktop program in 1.6 to 13.6 ms, 4 to 7 ms in the middle one of most lists; a text is found in 37 to 90 ms where every download has to be looked at. The service holds 11 MiB of its own at rest with that history. A start takes 0.05 s after an end in order and 0.5 to 0.6 s after a forced end, when the whole database is checked first (section 6.3).
- **The memory ceiling holds for the engine on four threads:** 256 MiB over TLS on eight connections with the buffer pool in full use peaked at 21.5 to 21.7 MiB, 5.5 to 5.7 MiB above the pool where the ceiling is 8; three such downloads at once at 22.4 to 22.6 MiB (D76; section 6.5). The service has more of its own beside the pool than the harness has, about 9 to 11 MiB: with the engine inside, the whole process is above "pool plus 8 MiB" in the Economy mode, by 1.2 MiB. How the ceiling is to be worded for the service is the owner's to say (section 7.1).
- **What the service costs beside the engine,** for the same download of 512 MiB: no processor time that could be told from the spread of the runs (1.0 to 1.5 s for each GiB either way), 4 to 5 MiB more memory at the peak, seven threads more; a client that follows the progress adds nothing that could be told apart (section 6.4).
- **Found by the measurements:** every download sets up the list of trusted certificate authorities for itself, which reads the system's store and takes 3.2 ms, a quarter of what a small download costs. It was built that way in Phase 4A, when a run of the harness was one download. Changing it is a decision about when the system's store is read, and is put to the owner (section 7.1).
- **Not verified:** Linux and macOS, as before. `dlm-engine serve` over TLS with its pool held full was not measured: it has no option for it, by the owner's decision (D76).

## 1. What was implemented

### 1.1 The thirteen steps

| Step | What was built | Where |
|---|---|---|
| 1 | The piece that joins the engine's records to the database moved from the harness into `service-host`. Nothing behaves differently | `crates/service-host/src/records.rs` |
| 2 | The fourth migration: the history of a download (`events`), the two tables of sealed secrets, the words a download can wait under as a table. A state is written with its event in one transaction; the history is cut at a start | `crates/storage` (`events.rs`, `0004_history_and_secrets.sql`) |
| 3 | Lists: a window of the downloads that match, by states, a text, one of five sort keys and a direction, with the count of all that match, read on the connection that cannot write. The indexes of the lists hold the state | `crates/storage/src/lists.rs` |
| 4 | The words of the protocol: the sixteen methods, their parameters and results, six events and two topics as types, with their TypeScript generated and held to the wire by samples | `crates/ipc-protocol`, `packages/protocol` |
| 5 | The download service: add, batch and preflight, list and get, start, pause, resume, stop, remove, update, the mode, the end of the engine; the places of the mode (D51); events and progress; what a start takes up. The engine learned to change its mode at work | `crates/service-host/src/downloads`, `crates/download-engine` |
| 6 | Waiting for the user: `downloads.resolve` with the eight answers, each for the kinds of wait it belongs to; `downloads.refresh_url`; the two new kinds of wait. The fifth migration: the number of a download is given once (D61) | `downloads/waiting.rs`, `download-engine/src/asking.rs`, `0005_numbers_given_once.sql` |
| 7 | Stored credentials: AES-256-GCM, a nonce for each sealing, the row authenticated with it; the key sealed by Windows' data protection for the user and kept as a file in the data folder (D50, D65); where no key is kept, credentials live in memory and are stored nowhere | `storage/src/cipher.rs`, `secrets.rs`, `platform-services/src/keys.rs`, `service-host/src/keeping.rs` |
| 8 | The settings of the engine: the mode, the download folder, the proxy and its sign-in (sealed, beside the settings and never in them), what a changed source does, the ceilings, how much history is kept, whether snapshots are made. A download that waited for a way goes on when the settings name another (D69) | `downloads/settings.rs`, `ipc-protocol/src/settings.rs` |
| 9 | Digests a server states: `Digest`, `Repr-Digest`, `Content-MD5` and the headers of three storage services, in SHA-512, SHA-256, SHA-1, MD5, CRC-32C and CRC-32; the line of a checksum file; `downloads.compute_digest`; a digest that is changed puts the question of a mismatch again (D63). Three crates were added, as approved (D53) | `network-manager/src/headers/digests.rs`, `segment-manager/src/hash.rs`, `downloads/checksums.rs` |
| 10 | Snapshots: a start has SQLite copy the database into `snapshots` beside it, at most once a day, the three newest kept. A database that fails its check is moved aside with its snapshots and said to the client; a file that is no database is moved aside too (D72) | `storage/src/snapshots.rs`, `health.rs` |
| 11 | The engine inside the desktop program: every host has it, the libraries of the shell and what the built program imports were reviewed and recorded, the audit got a section for the functions that seal, and the diagnostics view reports the engine. The program was measured while it was left alone | `apps/desktop`, `xtask` |
| 12 | `dlm-engine serve`: the service host of the desktop program on a data folder, the envelopes of the protocol one a line on standard input and output, the role `cli` and no other. Round H of the kill loop | `service-host/src/lines.rs`, `apps/engine/src/serve.rs`, `xtask/src/killloop/service.rs` |
| 13 | The measurements, with the script and the tests that make them; the download from a public site; the documents; the closing run; this report | `scripts/engine-measure-service.ps1`, sections 5 to 8 |

### 1.2 A download behind the protocol

A client shakes hands, says which topics it follows, and adds an address with what it knows of the file: a folder, a name, a digest or the text of a checksum file, a policy for a name that is taken, a ceiling on connections, a priority, a user and a password. The service checks the address by the engine's rules, puts the download on record with its entry in the history, and answers with its row. When a place of the mode is free the download is at work: the engine asks the server, learns the name, the size and what the server states of the file, and fetches it as since Phase 4B, with every checkpoint written through the service's own join to the database. What happens is said to every session that follows the downloads, in the order of the writes; how far the downloads are is said to those that follow the progress, at most four times a second, and nothing is made of it while nobody follows. A download that needs a decision waits with the word for it, and is answered with `downloads.resolve`. A finished file is checked against its size, or against the digest that was given, that its server stated or that a checksum file holds, and the record says which. When the program ends, in order or not, the next start sorts what it finds: what was being finished goes first, what was at work goes before what only waited, and what was paused stays paused.

### 1.3 Where the build differs from the plan, or settles what it left open

Each of these was put to the owner with the report of its step and is on record in `roadmap.md` with its reasons.

| Decision | What |
|---|---|
| D57 | No container for Linux tests on the development machine: the workflow's Linux job is what verifies Linux |
| D58 | The import audit allows WebKitGTK's HTTP library for the desktop program on Linux, and for nothing else; Linux stays "not supported" |
| D59 | The protocol: a priority is one of three words; a request names at most a thousand downloads; a file of $2^{53}$ bytes or more is refused; what `downloads.update` takes away is named in `clear` |
| D60 | A mode with fewer places takes none from a download at work: no further one starts until enough have ended |
| D61, D62 | The number of a download is never given twice, kept as a table of one row; the engine notes its moments in milliseconds |
| D63, D69 | A digest that is changed puts the question of a mismatch again; a download that waits for a way goes on when the settings name another |
| D64 | The tests of the controller that judge a rate over 400 ms stay as they are until Phase 10 |
| D65, D66 | How what Windows hands out is read when the key is sealed and opened: one read of a fixed form in the one file with `unsafe` code; what step 7 settled |
| D67 | The macOS job of the workflow runs when the workflow is started by hand |
| D68, D70, D71, D73, D75 | What steps 8 to 12 settled on the way, each list confirmed by the owner |
| D72 | A file at the place of the database that is no database is moved aside also where no run left a log beside it |
| D74 | No file of the repository names the account of the machine it was written on; everything that is written into a report is masked |
| D76 | The memory ceiling over TLS is measured with the harness on four threads; `serve` gets no option that only a measurement needs |
| D54 | The line of the disk writes was moved three times, each time on the owner's word: from 65 GiB to 125, 140 and 160 |

What step 13 itself settled, for the owner to confirm or to change, is in section 7.1.

## 2. Files created

144 files were created in the phase, counted from the tree the owner approved the plan on (`64fd2c1`) to the commit that closes the phase:

| Where | Files | What |
|---|---:|---|
| `crates/service-host` | 15 | The join to the database (`src/records.rs`); the download service (`src/downloads/`: `mod.rs`, `commands.rs`, `adding.rs`, `waiting.rs`, `settings.rs`, `secrets.rs`, `checksums.rs`, `rows.rs`, `tests.rs`); who keeps the key (`src/keeping.rs`); the protocol over lines (`src/lines.rs`); and three test programs: `tests/downloads.rs`, `tests/lines.rs`, and `tests/history.rs`, which measures |
| `crates/storage` | 13 | Migrations 4 and 5; `events.rs`, `lists.rs`, `secrets.rs`, `cipher.rs`, `snapshots.rs`, and six files of tests (`event_tests.rs`, `list_tests.rs`, `secret_tests.rs`, `snapshot_tests.rs`, `service_tests.rs`, `settings_tests.rs`) |
| `crates/ipc-protocol` | 7 | `adding.rs`, `commands.rs`, `records.rs`, `digest.rs`, `limits.rs`, and the wire tests `tests/download_messages.rs` and `tests/settings_messages.rs` |
| `crates/download-engine` | 7 | `asking.rs` (what a download is asked, checked without one), `live.rs` (what changes at work), and five test files: `engine/digests.rs`, `engine/modes.rs`, `resumption/answers.rs`, `resumption/digests.rs`, `resumption/keeper.rs` |
| `crates/network-manager`, `crates/platform-services`, `apps/engine` | 3 | `headers/digests.rs`; `keys.rs`; `serve.rs` |
| `packages/protocol` | 53 | 52 generated TypeScript declarations of the new messages, and `src/wire-samples.ts`, written by hand: the messages of the Rust crate's wire tests, which the type checker holds the declarations to |
| `xtask` | 11 | `src/killloop/service.rs` (round H) and ten import baselines: the desktop program and the harness on Linux and macOS, and the two programs of crates that open no connection on all three systems |
| `scripts` | 1 | `engine-measure-service.ps1` |
| `docs/reports` | 34 | This report, and 33 files of data below `data/phase-5a` (section "Data") |

## 3. Files modified

131 files were modified, and two removed (`apps/engine/src/records.rs`, whose content moved in step 1, and the baseline of a program that is no longer audited):

- **The engine** (`crates/download-engine`, 29 files): a mode that changes at work, a pool bounded in bytes, the two new kinds of wait, answers, the digests a server states, the credentials a download is given from a store, moments in milliseconds, the order in which a first answer is spoken for (the fault of section 5.4).
- **Its neighbours** (35 files): `network-manager` (5: the headers of the digests; the test that measures the trust, section 6.2), `segment-manager` (4: six algorithms in one pass; the pool that can be resized), `resource-manager` (2: the places of a mode), `platform-services` (5: the three calls that seal, the key file), `storage` (10: the settings of the engine, the check of a database, the downloads' queries), `ipc-protocol` (9: settings, vocabulary, methods).
- **The service host** (`crates/service-host`, 6 files): the host, which holds the engine in every build since step 11, its router, its client, and their tests.
- **The harness** (`apps/engine`, 5 files): `serve`; its join to the database gone to `service-host`.
- **The desktop program** (`apps/desktop`, 5 files): the diagnostics view and its words, and their tests. The shell's own code is unchanged: it gets the engine through `service-host`.
- **The protocol as the interface reads it** (`packages/protocol`, 11 files): eight generated declarations that changed, the two generated lists of the types and of the methods, and `index.ts`.
- **The tool** (`xtask`, 13 files): the rule that only `service-host` names both the engine and the storage; the rules on tokio's features and on the libraries of the shell; the audit's seventh section; the check that no file names the user's folder; the kill loop's eighth round.
- **Scripts** (11 files): the parts of the harness script and of the network script for `serve`; the helpers for it; the filter that masks the user's folder; `engine-measure-records.ps1` with the two scenarios of the ceiling; `measure.ps1` with the start-up of two builds in turns.
- **The support of the tests** (`tests/support`, 2 files): the test proxy and its sockets, which show a source that resets a connection at once to the proxy's client as that (section 5.1).
- **Documents** (11 files): `api.md` (§1.1, §1.5, §1.9, §1.10), `architecture.md`, `database.md`, `download-engine.md`, `security.md`, `feature-spec.md`, `performance.md`, `README.md`, `roadmap.md` (revisions 20 to 44), `phase-5a-plan.md`; and one file of data of the report of Phase 4A, in which the account of the machine was replaced by a placeholder (D74).
- **The workspace** (3 files): `Cargo.toml`, `Cargo.lock`, and the workflow (`.github/workflows/ci.yml`).

## 4. Tests executed

| What | How | On |
|---|---|---|
| Format and lints | `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings`; the same for `dlm-engine` with its feature for measurements | Windows |
| Rust tests | `cargo test --workspace --no-fail-fast`: 1,613 tests in 27 test programs | Windows |
| The harness in its build for measurements | `cargo test --package dlm-engine --features measurement`: 86 tests | Windows |
| The desktop program | `cargo test --package dlm-desktop --features tauri/custom-protocol`: 42 tests | Windows |
| The engine's tests without records | `DLM_TESTS_WITHOUT_RECORDS=1`, the program `engine`: 242 tests | Windows |
| The engine's tests through a proxy | `DLM_TESTS_THROUGH_A_PROXY=http`, `socks5`, `https`, the programs `engine` and `resumption`: 242 and 96 tests, three times | Windows |
| Project rules | `cargo xtask check-types`, `check-architecture`, `licenses` | Windows |
| The interface | `pnpm typecheck`, `lint`, `format:check`, `test`: 33 tests in 4 files | Windows |
| The built programs | `pnpm build`; `cargo xtask audit-binary` for `storage-tests`, `platform-tests`, `desktop` and `engine` | Windows |
| The built harness | `scripts\engine-harness-test.ps1 -Profile release` (98 checks, 18 of them for `serve`); `scripts\engine-network.ps1 -Profile release` (68 checks, 12 for `serve`) | Windows |
| The built desktop program | `scripts\smoke-test.ps1` (34 checks), ten times; `scripts\isolation-test.ps1 -NetworkLog` (14 checks) | Windows |
| The kill loop | `cargo xtask kill-loop --rounds G` and `--rounds H` in the closing run, 40 forced ends each; all eight rounds in step 12, the seven older ones in their short form (50 ends) and round H whole | Windows, NTFS |
| The power cuts | The four tests of the model in the program `resumption`, 256 cuts in every run of it | Windows |
| One download from a public site | By script, once (Decision F) | Windows, the owner's line |
| Measurements | Sections 6.1 to 6.10 | Windows |
| Linux, macOS | The workflow's jobs, read by the owner (section 8.3) | Not run by me |

Each step of the phase closed with the checks of what it touched, and the steps that changed what others build on with every test of the workspace; the runs are listed, with what each wrote, in `data/phase-5a/written.csv`.

## 5. Test results

### 5.1 Checks

All of these pass on the tree of this report, in the closing run of 2026-12-11: the format check; both lint runs; **1,613 Rust tests**, with 7 left out of an ordinary run (2 need a second volume, 5 are measurements); 86 tests of the build for measurements; 42 of the desktop program; the engine's 242 tests without records; its 242 and 96 tests through an HTTP, a SOCKS5 and an HTTPS proxy; the generated types (78 files, up to date); the architecture rules (16 checks over 213 Rust files and 533 files of text; 539 when they were run again on the finished documents, with this report and the last files of its data); the licences; the interface's type check, lint, format check and 33 tests.

The plan was approved with 1,199 Rust tests. The 414 that the phase added are, by test program: the download service through the client of the desktop shell (`service-host`, `tests/downloads.rs`), the protocol over lines, the storage layer (events, lists, secrets, the cipher, snapshots, settings, the service's queries), the engine (modes at work, answers, digests, the keeper of credentials), the wire format of the new messages, the headers of the digests, the key file, and the tool.

The built programs: `dlm-engine.exe` (10,539,008 bytes) and `dlm-desktop.exe` (16,876,544 bytes) import what their reviewed baselines list; the unit tests of `storage` and of `platform-services`, each built by itself, import nothing of the network. The harness script passes its 98 checks and the network script its 68 on the release build of the closing run: before `serve` is given a download it has no connection, while it fetches four files every connection goes to an address it has on record, and it never listens. The page isolation self-test passes its 14 checks, with the WebView's own network log: no name looked up, no connection attempted, nothing sent.

**The smoke test did not pass every time.** Of ten runs on the program the closing run built, eight passed all 34 checks. The first failed one check and the third two, each about how soon the window and the processes of the system's WebView are gone; section 7.1 has what was seen and what was tried.

**Tests of earlier phases that changed in this phase,** each with its reason. None was changed to let the engine do less:

| Test | What changed, and why |
|---|---|
| Two tests of Phase 3 that ask for a method that does not exist | They asked for `downloads.add`, which exists since step 4, and ask for another name. They assert what they asserted |
| The test of Phase 3 that a file which is no database is refused where no run left a log beside it | Changed on the owner's word: such a file is moved aside and the engine starts (D72). A new test holds what that does not change: a database that was closed in order and is damaged further in is not moved |
| Three tests of a host without the engine | Removed with that host in step 11; what they asserted that does not depend on the build is asserted of the host there is, in two new tests (D73) |
| Two tests of the tool that hold the list of the kill loop's rounds | They hold eight rounds where they held seven |
| `segmented::the_connection_that_works_stays_until_the_others_have_shown_what_they_are` (4B) | It expected that one of three connections with wrong answers is given up at its third answer, which is a matter of moments: 4 failures in 70 runs through the HTTPS proxy. It asserts what holds in every order: the file, the generation, that nothing was begun again, that every byte came over the first connection (`e79fe1d`) |
| `proxied::a_download_is_paused_and_taken_up_again_through_each_kind_of_proxy` (4D) | It read the test proxy's count of connections at the moment the download said "paused"; the proxy counts a connection as over a step later. It asserts the engine's own count at once and waits for the proxy's (`0617002`; the Windows job of `f579c92`) |
| `pausing::a_paused_download_comes_to_rest_with_what_it_had_on_the_disk_and_on_record` (4C) | Told to pause two spans before the end, the download was complete on a slow runner. Its server now sends what lies beyond the pause sixty-four times as slowly; the test asserts what it asserted (`8b0c259`; the Linux job of `90fb973`) |
| `segmented::a_file_a_little_larger_than_the_smallest_segment_stays_on_one_connection` (4B) | It prints what its server saw when it fails (`2d4f8d0`). What it showed on Linux was a fault of the engine, repaired in step 6 (section 5.4) |
| The test proxy (4D) | A source that resets a connection at once is shown to the proxy's client as that, on Linux too (`cdc4722`): the proxy had answered in its own name and kept the connection, and the counts of a test differed by it |
| One test of step 5 that pauses two downloads | Its preparation could pause a download that held nothing, in a slow run; made stricter in step 10 |

### 5.2 The kill loop

| Round | When | Forced ends | Rows | Above the promise | The dearest end cost the data of |
|---|---|---:|---:|---:|---|
| H, the service | Step 12 (`kill-loop-h.txt`) | 40 | 101 | 0 | 11.08 s |
| A to G, short form | Step 12, closing | 50 | 50 | 0 | within the promise of each part |
| G, through a proxy | Closing run (`kill-loop-closing-g.txt`) | 40 | 40 | 0 | 0.50 s, at a checkpoint every 0.3 s |
| H, the service | Closing run (`kill-loop-closing-h.txt`) | 40 | 99 | 0 | 10.91 s, at the product's checkpoint every 10 s |

In round H what is ended by force is `dlm-engine serve` with four downloads on record and at most three at work, each from a server of its own; a forced end is counted once for every download it found at work. After every start the first list is read before anything else is asked: every download was in a state it can be in after a kill, a paused one stayed paused through the kills that followed, none was at work twice, and no place was lost. In the closing run 82 of the 99 rows met a download that was being fetched, 7 one that was whole on record and being checked, 1 a file in its place, and 9 one that was complete; all 40 starts that followed a kill found that the database had not been closed, checked it, and found it in order. Every file was judged complete and correct by the server's own program. No end cost more than one checkpoint interval of data plus what was in memory and on the wire (D37).

The power-cut model of Phase 4C makes 256 cuts in every run of the engine's tests, with the join in its new place since step 1; it passed in every run of the phase.

### 5.3 Privacy checks (`phase-5a-plan.md`, section 8)

| # | What must hold | What showed it |
|---|---|---|
| 1 | The desktop program with the engine inside connects to nothing by itself | Step 11: left alone for thirty minutes in three window states, no socket of the program's own process in 3,846 readings, no listening socket. The page isolation self-test passes on the program of the closing run. Its import baseline was reviewed entry by entry: no `listen`, no `accept`, no refused library |
| 2 | A secret is nowhere in plain text | Marked users and passwords are given in every way the protocol takes them; the database, its log, its snapshots, the program's log, every event and every answer are searched for them after every test of the service that carries one |
| 3 | A secret goes only where it belongs | The server's to its server and to no host a redirect leads to; the proxy's to the proxy; held against the header table of `download-engine.md` §4.4 at every server of the tests |
| 4 | The key is nowhere but where Decision A puts it | Searched for in the same places; a sealed key that cannot be opened here counts as no key, and nothing is then stored |
| 5 | The history holds no query string and no secret | Marked values in the query of an address and of a redirect are searched for in `events` |
| 6 | The database cannot hold the content of a file | The schema test: the only binary columns are the two of the secrets, with their limits. The scan after every test download. Measured in section 6.2: a download of 1 MiB makes the database 1.2 KiB larger |
| 7 | A snapshot stays in the data folder | A test lists everything a run of the service created |
| 8 | `dlm-engine serve` speaks to its caller and to the sources of its downloads | The network script: Windows is asked for its sockets while it serves. The download from a public site: one address, and no listening socket (section 5.5) |
| 9 | Mistakes on purpose are found | Below |

Each of the seven mistakes that check 9 names was made in the phase, seen to fail a test, and taken out:

| The mistake | Made in | Found by |
|---|---|---|
| A password written into an event | Step 7 | Four tests of the service that search what was said |
| A secret stored in a setting | Step 8 | The test that the user and the password of the proxy are sealed beside the settings and never in them, and the service's search of the disk |
| The key written to the log | Step 7 | Three tests of the service that search the log |
| A sealed value moved to another row | Step 7 | Three tests of the cipher and of the stored secrets: the row is part of what is authenticated |
| The ceiling on active downloads ignored | Step 5, and again in step 12 | The tests of the places; round H, which found four at work |
| A state written without its event | Step 2 | The test that a state and its event are on record together or not at all |
| A completed file deleted without the word for it | Steps 4 and 5 | The wire tests (`delete_file` has to be said) and the service's test of removal |

In all, 167 mistakes made on purpose are counted in the notes of the steps: 1 in step 2, 8 in step 4, 25 in step 5, 22 in step 6, 14 in step 7, 9 in step 8, 42 in step 9, 26 in step 10, 11 in step 11, 8 in step 12 and 1 in step 13 (the measuring script was given a ceiling of four for a mode that allows five, and said so). Each was marked in the source, seen to fail, and taken out; a search of the tree for the mark finds nothing.

**A limit, as the plan said in advance:** what the sealing of the key protects against is another user and a copy of the folder. A program that runs as this user can ask Windows to open the key.

### 5.4 Faults found in the phase, and repaired

- **The host's runtime drove no connections** (step 5): the engine inside `service-host` could not connect, because the runtime of the host was built without the part that drives sockets. Found by the first test that completed a file through the service.
- **A command that followed the end of a download at once was taken for one to a download at work** (step 5): a client that hears of a state can ask for the next thing in that moment, before the place is free. The service now makes such a command wait for the report of the end.
- **The first answer of a download was not spoken for before the download looked for more work** (found by the Linux job, repaired in step 6): on a multi-threaded runtime a second connection could be opened for a file that is worth one. The order is fixed in the engine, and a test holds it.
- **The rule that only `network-manager` asks tokio for networking read the lines of the dependencies and not the tables of features** (step 11): `service-host` had asked for `net` through a feature and the rule had not seen it.
- **A report file named the account of the development machine** (found while step 11 was written; D74): replaced, the scripts mask the folder, and a sixteenth architecture check holds the repository to it.

### 5.5 The download from a public site (D55)

The Ubuntu mini ISO, 102,651,904 bytes, from `cdimage.ubuntu.com`, through `dlm-engine serve` on a data folder of its own, in the Balanced mode with at most four connections, and with the engine's own default for the proxy, which follows the system's setting. Everything that was sent and received is in `data/phase-5a/real-site-check.jsonl`, with the sockets of the program as Windows listed them twice a second.

| Moment (UTC, 2026-12-08) | What |
|---|---|
| 15:43:11.47 | `downloads.add`, with the SHA-256 its publisher states and `max_connections` 4 |
| 15:43:12.97 | The download is being fetched |
| 15:43:20.11 | Progress says 35,602,792 bytes (34.7 %): `downloads.pause` |
| 15:43:20.64 | `paused`, with 40,338,792 bytes on record (39.3 %); no connection is left |
| 15:43:21.18 | `downloads.resume`; fetched again from 15:43:21.76, taken up with 40,338,792 bytes |
| 15:43:27.79 | Progress says 68,747,653 bytes (67.0 %): the program is ended by force |
| 15:43:27.81 | The next start: the handshake, and the two topics. Nothing else is asked of it |
| 15:43:28.23 | The download is taken up without a word, with 40,338,792 bytes |
| 15:43:38.99 | `completed`, `hash_verified` |

The file has the SHA-256 that was given, `d528bd5a…cda3cb`, by the engine's check and by a second reading of the file afterwards. It was never begun again. **The forced end cost what had been fetched since the pause, 28.4 MiB:** it came 6.6 s after the download was resumed, before the first checkpoint of that stretch, which is due ten seconds in. That is within what the engine promises (D37). The program had connections to one address, `185.125.190.40:443`, at most two at a time as far as the sampling shows, and no listening socket and no UDP endpoint at any reading. The data folder held the database, the lock, the log and one snapshot; no key file, since nothing was stored that needs one.

## 6. Performance measurements

### 6.1 Conditions

Windows 11 Pro (build 26300), Intel Core i5-12500H (16 logical processors), 31.7 GiB of memory, mains power, the system drive (NTFS), the loopback interface, release builds: `dlm-engine.exe` (10,539,008 bytes) for everything that is measured through the service, its build for measurements (10,645,504 bytes) for the memory ceiling, the test server in a process of its own. Measured on 2026-12-08 between 20:25 and 21:05 local time, except the start-up of the desktop program and the processor time of the test that sets up the trust (2026-12-11).

**The machine was in use while this ran:** a browser played video and other programs were open. The load of the system during each run is in its row, 15 to 60 %. No antivirus exclusion was added. Runs that are compared took turns, and the turn changed direction with every round. Numbers of different days are not laid side by side (`reports/phase-4b.md` §6.6).

How a number was taken is said with it. A time that is called the service's own is the difference of two moments the service put on record, in whole milliseconds. Processor time and peak memory are of the whole process from its start to its end, as Windows counts them.

### 6.2 S5: a thousand files of 1 MiB through the service

One request adds a thousand addresses (`downloads.add_batch`); a client follows the downloads, as an interface would. The time is from the adding to the last completion, by the service's own moments. Every file was compared with the server's SHA-256. Rows: `service-s5.csv`, `s5-again/service-s5.csv`.

| Mode | At work at once, of | Time | Downloads a second | Processor time for each | Peak private memory | Threads at most |
|---|---|---:|---:|---:|---:|---:|
| Economy | 1 of 1 | 17.30 s | 57.8 | 12.1 ms | 13.19 MiB | 17 |
| Balanced | 3 of 3 | 6.96 s | 143.6 | 12.4 ms | 17.81 MiB | 21 |
| Performance, first run | 5 of 5 | 17.30 s | 57.8 | 15.4 ms | 20.29 MiB | 24 |
| Performance, again | 5 of 5 | 5.09 s | 196.5 | 14.4 ms | 19.55 MiB | 24 |

- **Never more at once than the ceiling.** By the service's own events, the most downloads at work at one moment were 1, 3 and 5; the server saw 1, 3 and 5 connections at once, one for each download.
- **The first run in the Performance mode was disturbed, and I do not know by what.** It took as long as the Economy run to within two milliseconds, with the processor time of one core for seventeen seconds where the repeat had nearly three cores for five. Two runs of 200 files in each mode, made afterwards in both orders, gave 55 to 56, 159 to 162 and 203 to 205 downloads a second, and the repeat with a thousand files gave 196.5. The first run is kept in the file as it was.
- **What a download writes to the database.** The database grew by 1,159 to 1,176 bytes for each download. The service wrote 191 KiB beside each file (195,124 to 195,597 bytes): nearly all of it the log of the database, into which each change of a download's state goes in whole pages, with the indexes of the lists that hold the state (`database.md` §6; measured at the level of the crate in step 3). The program's own log took 374 bytes for each download, and what the client was sent, 2.2 KiB in five events.
- **What a download costs the processor: 12 to 15 ms,** where a megabyte of a large download costs about 1.2 ms (section 6.4). So nearly all of it is what a download costs whatever its size. One part was measured apart: **every download sets up the list of the certificate authorities it trusts, and that takes 3.15 ms,** of which 3.04 ms is the reading of the system's store (112 authorities built in, 49 from the system; `trust-set-up.txt`). That this is processor time and not waiting was looked at on 2026-12-11, with the same test program in five processes: each used 344 to 391 ms of processor time, which Windows counts in steps of 15.6 ms, where its two loops took 360 to 385 ms (`trust-set-up-processor-time.txt`); a set-up took 3.6 to 3.9 ms on that day. A download over plain HTTP pays it too. The rest, about 9 ms, was not taken apart: five transactions, a file that is made, synced, renamed and marked, and the tasks of a download.
- Memory follows the pool of the mode: 4 MiB in the Economy mode, 16 in the Balanced, 48 in the Performance mode, of which files of 1 MiB use little.

### 6.3 S12, the engine's side: 100,000 downloads on record

A test of the crate `storage` puts a history at rest on record: 100,000 downloads, of each hundred 95 complete, between two and three failed, the rest paused or stopped, with what happened to each as the service writes it, 585,638 entries. Nothing in it waits or is at work, so a service that starts on it asks no server anything. The same lists were then read at three levels, on the same database, within a few minutes: in the crate; through the client the desktop program uses, inside one process (a test of `service-host`); and through the pipe of `dlm-engine serve`, by the script. Each list was read five times; a number is the middle one. Rows: `service-history-storage.txt`, `service-history-in-process.txt`, `service-lists.csv`, `service-starts.csv`.

**A window of 500 rows,** at the start, in the middle and at the end of every list, by each of the five sort keys, in both directions (30 lists for each group of states). Milliseconds: the fastest, the middle one and the slowest of the thirty.

| States | Downloads in them | In the crate | Through the client, as its answer | The same as the text for the window | Through the pipe of `serve` |
|---|---:|---:|---:|---:|---:|
| every state | 100,000 | 0.7 / 3.4 / 9.0 | 1.4 / 4.1 / 8.7 | 1.6 / 4.4 / 9.0 | 2.3 / 5.2 / 11.5 |
| completed | 95,018 | 0.9 / 3.8 / 10.1 | 1.6 / 4.6 / 10.7 | 1.8 / 4.9 / 11.1 | 2.6 / 5.8 / 11.6 |
| not completed | 4,982 | 0.9 / 4.2 / 12.9 | 1.6 / 5.1 / 13.3 | 1.7 / 5.3 / 13.6 | 2.6 / 6.2 / 17.0 |
| failed or waiting for the user | 2,534 | 0.9 / 4.9 / 10.8 | 1.5 / 5.8 / 11.4 | 1.7 / 6.0 / 11.5 | 2.6 / 6.7 / 12.3 |
| paused | 1,516 | 0.9 / 5.7 / 10.1 | 1.5 / 6.4 / 10.6 | 1.6 / 6.6 / 10.9 | 2.3 / 7.6 / 13.0 |
| at work | 0 | 0.02 / 0.03 / 0.14 | 0.04 / 0.05 / 0.16 | 0.04 / 0.05 / 0.16 | 0.2 / 0.3 / 0.6 |

- **No window took the client of the desktop program longer than 13.6 ms,** as the middle one of five readings and with the answer written as the text that is handed to the window; the longest single reading was 19.6 ms. That is within one or two frames of a screen. Through the pipe of `serve` the slowest was 17.0 ms and the longest single reading 33.8 ms.
- **Nearly all of it is the crate's reading.** The service, its router and the answer as JSON add 0.6 to 1 ms to a window of 500 rows; the text of 160 to 180 KiB adds 0.2 to 0.4 ms; the pipe and its reader add about 1 ms, and up to 3.4 ms in the slowest list, which is the transport and not the engine.
- The count alone, for a window of no rows, took 0.3 to 0.5 ms through the pipe.
- By where the window lies, in every state: 2.9 ms at the start, 5.0 in the middle, 2.8 at the end, in the crate, as in step 3.

**A text,** looked for in the name and the address, the first window, the newest first and by name. Milliseconds, the two sort keys:

| Text | every state, in the crate | Through the client | Through the pipe | not completed, through the pipe |
|---|---:|---:|---:|---:|
| in a few names (99 downloads) | 37 to 38 | 38 | 38 to 39 | 15 |
| in one address in eight (12,570) | 55 | 56 to 58 | 57 to 60 | 19 to 20 |
| in every address (100,000) | 59 to 90 | 55 to 85 | 59 to 86 | 21 to 23 |
| in nothing | 41 | 38 | 39 to 44 | 15 to 18 |
| letters that are not those of English, in the other case (985) | 36 to 37 | 45 to 46 | 39 to 40 | 14 to 15 |

A search reads every download that is in the states asked for: 37 to 90 ms where that is all of them, with a longest single reading of 103 ms. It has no index, as decided in step 3; an interface waits a moment after the last key before it asks (Phase 5B).

**A start, the cut of the history, and a snapshot:**

| What | In the crate | Through `serve`, from the start of the program |
|---|---:|---:|
| A start after an end in order | The database open in 14.3 ms; the records of the run before sorted in 0.2 ms | The handshake answered after 44 to 60 ms, a first list after 51 to 65 ms (3 starts) |
| A start after a forced end: the whole database is checked first | 1,066 ms, with the whole history in it (3 starts, up to 1,092) | The handshake answered after 524 and 596 ms, with the history cut (2 starts) |
| The cut of the history to what the engine keeps, 10,000 entries: 575,638 go | 717 ms | A first list 797 ms after the start, with the cut in it |
| A snapshot of the database after the cut | 211 ms, 41.4 MB | There 1.0 s after the start |

- The database is 89.8 MB with the whole history, 897 bytes for each download; 42.4 MB of it is the downloads, as in step 3. After the cut the file keeps its size, with the room of what went left in it for what comes; the snapshot is the database without that room.
- **A cut this large happens once:** a history is cut at every start, so a start finds what one run added. With nothing to cut it took 0.75 ms.
- **The service's memory with that history:** 11.1 MiB of its own at rest (19.2 MiB working set), 13.1 MiB after 1,230 lists. **Its peak was 34.5 MiB, at the first start,** when 575,638 entries were cut in one transaction and the snapshot was made; neither was measured apart.
- The check of a database that was not closed reads every page and every row: half a second to a second for this history. It is paid after a forced end, and never after an end in order.

### 6.4 What the service costs beside the engine

The same download three ways, in turns, three rounds: 512 MiB from the test server at full speed over plain HTTP, in the Balanced mode. By the harness itself with a data folder (`dlm-engine download`); through `serve` with a client that follows the downloads; and through `serve` with a client that follows their progress as well. Rows: `service-cost.csv`.

| Way | Processor time for each GiB | Peak private memory | Peak working set | Threads at most |
|---|---:|---:|---:|---:|
| The harness | 1.16 s (1.00 to 1.47) | 11.21 MiB (10.15 to 12.17) | 21.0 MiB | 9 to 10 |
| The service | 1.22 s (1.06 to 1.22) | 15.98 MiB (13.85 to 16.15) | 26.5 MiB | 17 |
| The service, with a client that follows the progress | 1.16 s (1.13 to 1.34) | 17.95 MiB (17.05 to 19.15) | 28.5 MiB | 17 |

- **Processor time: no difference that could be told from the spread of the runs.** The engine does the same work either way; what the service adds to one download, a few transactions and a few dozen events, does not show beside half a gibibyte.
- **A client that follows the progress** was sent 3 to 5 messages in the 1.4 to 2.1 s a download took, and costs nothing that could be told apart. Its runs had 2 MiB more at the peak than those without; I cannot say that this is the progress and not the pool: how full the pool was in a run of the service is not known, and the three runs of each way differ by as much among themselves.
- **Memory: the service had 4 to 5 MiB more at its peak than the harness** (the middle runs: 15.98 against 11.21 MiB), and seven threads more (17 against 9 to 10): its runtime has four threads where the harness has one, two threads carry the lines, and its log has a writer of its own. In every run the download stayed on one connection: the controller found no gain in a second one on the loopback interface.
- **Three downloads of 128 MiB at once** (`service-three.csv`, two rounds): the harness, taking them up together, 11.25 and 14.25 MiB at the peak and 1.04 and 1.38 s of processor time for each GiB; the service 15.09 and 15.46 MiB and 1.33 and 1.42 s; 12 threads against 19 to 20.

### 6.5 The memory ceiling, on four threads (D76)

The engine in the harness, in its build for measurements: over TLS, a fixed eight connections, four threads for the sockets, which is as many as the service's runtime has, records in a data folder, and every write to the disk held back so that the buffer pool is in full use. Rows: `ceiling/records-runs.csv`.

| Run | Peak private memory | Above the pool of 16 MiB | Working set | Threads | The pool |
|---|---:|---:|---:|---:|---|
| One download of 256 MiB (3 runs) | 21.50 to 21.66 MiB | 5.50 to 5.66 MiB | 31.9 MiB | 14 | all 16 blocks in use |
| Three such downloads at once (2 runs) | 22.36 and 22.55 MiB | 6.36 and 6.55 MiB | 32.6 MiB | 16 | memory held for all 16 blocks; one download held 7 or 8 of them at most |

- **The ceiling of D22 holds for the engine on four threads:** no run exceeded its pool by more than 5.66 MiB with one download, where the ceiling is 8 MiB. Phase 4B measured 5.11 MiB over the pool on four threads at full speed; Phase 4C, 3.7 MiB with records on one thread over plain HTTP.
- Three downloads at once share the one pool, and had 0.9 MiB more than one. The three had six connections between them, by the server's count. Each of their writes was held back four times as long as in the run of one, since three writers empty the pool three times as fast.
- **A correction to the report of Phase 4C** (its section 6.4): it says of three downloads at once that "12 MiB of [the pool was] in use at most". That number was the most one of the three downloads held, which is what a download reports of itself; what the pool as a whole had in use was not recorded then. The script records both now.
- **What this does not show:** the service itself over TLS with its pool held full. `serve` has no option to hold its writes or to trust the authority of the test server, by the owner's decision (D76). What the service has of its own beside the engine is in sections 6.2 to 6.4: 11.1 MiB at rest with a long history, and a peak of 13.19 MiB in the Economy mode, whose pool is 4 MiB. Added to a full pool of 16 MiB and to what eight TLS connections hold, that is an estimate of 27 to 29 MiB for the service in the Balanced mode, and not a measurement.

### 6.6 The desktop program at rest, with the engine inside

Measured in step 11, on 2026-12-08, with the script of Phase 3 (`data/phase-5a/desktop-with-the-engine`): left alone for ten minutes in each of three states, the program's own process, which holds the engine, used 0.016 s of processor time with the window open and none that the counters show while minimised and in the tray; it held 9.0 MB of private working set (10.7 to 10.9 MB of private bytes) in each; and it had no connection and no listening socket in any of 3,846 readings. As in Phase 3, the main process of the system's WebView held a connection to a Microsoft server while the window was open (D18).

### 6.7 The start-up of the desktop program, with the engine and without

Two builds in turns, ten starts of each after one of each that is not counted, on 2026-12-11: the program of the closing run, and the program as it was before step 11, without the download engine (`data/phase-5a/startup-compared`). By the program's own clock, from its start:

| | Engine ready | Window created | Interface ready |
|---|---:|---:|---:|
| With the engine (16,876,544 bytes) | 32.3 ms (29.3 to 62.9) | 471 ms | 551 ms (526 to 581) |
| Without it (12,054,528 bytes) | 30.0 ms (25.0 to 35.8) | 458 ms | 546 ms (525 to 638) |

The engine costs the start about 2 ms, and the interface is ready as soon as before: what a start takes is the system's WebView. The numbers of step 11 and of Phase 3, taken on other days, were 35 to 69 ms and 0.9 to 1.7 s; they cannot be laid beside these.

### 6.8 Digests

One thread, bytes that do not repeat, the best of three readings (`digests.txt`). In memory, a gibibyte through the buffer of 1 MiB a file is read with; and from a file of 256 MiB that the system holds in memory, as the engine reads a file it has finished:

| Algorithm | In memory, MiB a second | From a file |
|---|---:|---:|
| SHA-512 | 370 | |
| SHA-256 | 1,860 | 934 |
| SHA-1 | 2,311 | |
| MD5 | 438 | |
| CRC-32C | 3,061 | |
| CRC-32 | 2,930 | |
| All six at once | 152 | 133 |

All six at once cost what each costs by itself, added up. A file is compared with one digest, the strongest that is there, so the pass over a finished file runs at the speed of that one: a gibibyte in about a second with SHA-256, in about three with SHA-512.

### 6.9 A start after an unclean end

The service is ended by force while three downloads are at work, with bytes on record, and started again; it is told nothing but the handshake. The server sends 256 KiB a second in all, so nothing completes meanwhile. Measured: from the start of the program, as Windows records it, to the moment the server had read the first request for the bytes of a download that was at work, by the server's clock; both are the system's clock. Three runs of each, in turns (`service-restart.csv`).

| Unfinished downloads on record | Of them | The handshake answered after | The first request for new bytes after |
|---|---|---:|---:|
| 4 | 3 at work, 1 waiting | 44 to 74 ms | 54 to 90 ms, 77 in the middle run |
| 400 | 3 at work, 39 paused with a part of their file, 358 waiting | 62 to 70 ms | 75 to 82 ms, 79 in the middle run |

- **A hundred times as many unfinished downloads make no difference that could be told.** In every run the first request asked for the file from the byte the record held (about 0.5 MiB into it), and after the start the same three downloads were at work, the same were paused and the same waited.
- The start includes the check of the database after the forced end, which is short here: the database of 400 downloads is 0.3 MB. With a long history that check is what a start after a forced end takes (section 6.3).
- Against a public server, the next start of the real-site check was connecting 0.42 s after its start and fetching 0.99 s after it (section 5.5).

### 6.10 Targets

| Target | Measured | Verdict |
|---|---|---|
| The memory ceiling of D22, for the engine's part | 5.50 to 5.66 MiB above the pool with one download over TLS on four threads and the pool in full use; 6.36 and 6.55 with three | Holds for the engine. For the service as one process the wording cannot be judged as it stands (section 7.1) |
| Engine memory below 100 MB with three downloads in the Balanced mode | The service: 15.1 and 15.5 MiB at the peak, over plain HTTP. The engine over TLS with the pool in full use: 22.4 and 22.6 MiB | Holds |
| No connection and no wake-up of the engine's own in an idle program | Step 11: no socket in 3,846 readings; no processor time in two of the three states | Holds on Windows |
| A window of a list within what an interface can show without a pause | 1.6 to 13.6 ms to the client of the desktop program with 100,000 downloads on record | Holds. A search takes 37 to 90 ms over the whole history, which an interface has to allow for |
| Never more downloads at work than the mode allows | 1, 3 and 5 in the three modes, by the service's events and by the server's count; round H | Holds |
| No corrupted files | Every file of every measured run and of every test that completes one had the digest of its server | Holds |

### 6.11 What was written to the disk

Every run of the phase was started through the script that counts it (D54): what the programs of the run wrote, by a job of Windows, and beside it what the volume took in that time from every program on the machine. The line is held against the first count, as the plan has it (`phase-5a-plan.md` §2.5), and both are reported. The list is `data/phase-5a/written.csv`. Its last two rows are the check of the rules on the finished documents, run after this section was written: the table is of the 605 rows before them. One row is an estimate (section 7.1, item 6) and has no count of the volume.

| Step | Runs | Written by the programs of the runs, GiB | Taken by the volume in the same time, GiB |
|---|---:|---:|---:|
| 1 | 7 | 3.96 | 7.60 |
| The workflow, repaired beside the steps | 32 | 7.85 | 17.58 |
| 2 | 10 | 4.16 | 7.57 |
| 3 | 24 | 9.99 | 18.08 |
| 4 | 25 | 6.25 | 25.18 |
| 5 | 61 | 11.85 | 17.31 |
| 6 | 45 | 12.83 | 28.69 |
| 7 | 78 | 10.62 | 14.14 |
| 8 | 37 | 8.19 | 11.17 |
| 9 | 43 | 11.21 | 13.82 |
| 10 | 67 | 14.90 | 16.62 |
| 11 | 55 | 6.86 | 10.18 |
| 12 | 60 | 15.62 | 21.90 |
| 13 | 61 | 28.86 | 58.10 |
| **The phase** | **605** | **153.16** | **267.94** |

Each number is rounded by itself, so a column can differ from its last row by a hundredth.

- **153.2 GiB of the 160 GiB of the line,** by the count the line is held against. About 50 GiB were expected when the plan was approved. The line was moved three times, each time on the owner's word and before it was reached: to 125 GiB after step 5, to 140 after step 8 and to 160 after step 10; `roadmap.md`, D54, has the reckoning after every step. What made the difference: every step ends with a closing run, and those of steps 5 to 13 were 2.8 to 7.6 GiB each, 47 GiB together; the test program of the host is linked anew for every change to the host or to anything below it; and the measurements of step 13 write what they download.
- **Step 13: 28.9 GiB,** where 18.4 were reckoned for it. 19.7 in the measurements: 11.0 in the one run of the script that measures the service; 6.2 for the memory ceiling over TLS, in three sessions, since the scenario for three downloads at once did not record at first how much of the pool was in use; 2.5 for S5 a second time. 7.6 in the closing run: the tests of the workspace, of the harness in its build for measurements and of the desktop program 1.4; the engine's two test programs without records and through each kind of proxy 1.8; rounds G and H of the kill loop 2.6; the builds, the audits and the two scripts on the built harness 0.9; what ran on the desktop program 0.1; and 0.9 for the test run that the restart of the machine cut short. 1.6 in trials of the scripts, the measuring tests, the download from a public site and one mistake made on purpose.
- **The volume took 267.9 GiB in the time of those runs, 114.8 more than their programs wrote, and that count is not the runs' alone.** It is of every program on the machine in the ten hours the runs took together, and the machine was in use. Neither count is what the runs put on the drive. The first holds what a program writes to a pipe, and what was deleted before the system had written it out: in 181 runs the volume took less than the programs wrote, 8.4 GiB less together. It does not hold what is written through a mapping, as a linker may write a program, nor what the file system writes of its own (`reports/phase-4d.md` §6.5). The second holds everybody's. By day, the volume took 1.9, 2.4, 2.5, 1.6, 1.2 and 4.7 times what the programs of the runs wrote. The day with the most runs was the nearest to their own count: on 2026-12-08, 227 runs wrote 64.1 GiB in 4.4 hours and the volume took 78.5, so that on that day everything the runs added beyond their count and everything the rest of the machine wrote were 14.4 GiB together.
- **The last day stands out, and I cannot say whose the writes were.** On 2026-12-11, after the machine had restarted, the volume took 34.6 GiB during the 29 runs that followed, 34 minutes in all, in which their programs wrote 6.8. Of the difference, 13.8 GiB came in the ten minutes of round H: 15.3 GiB at the volume against 1.6 by its programs, where the same round, unchanged, had 2.4 against 1.9 three days before. Forty minutes after that round, with nothing of mine running, the volume took 2.1 MiB a second (64.6 MiB in 30 s), which is what it took at rest in Phase 4D; and by Windows' count it had taken 56.9 GiB in the 1 h 52 min since the restart, when I read it at 14:17. The counts Windows keeps for each process hold what a program writes to other programs as well as to files. Read at the same moment, they named programs that are no part of this project as the largest by far, and which of them wrote to the drive cannot be read from them. I did not look into other programs further.
- **For the plan of Phase 5B:** both counts again, and the volume's rate at rest read before every closing run, so that a burst of the machine's own can be told from what a run adds. A count of what each program puts on the drive needs tracing with administrator rights, as far as I know; I have not asked for them.

## 7. Known issues

### 7.1 Found or settled in step 13: for the owner to decide, to confirm or to know

**1. Every download sets up its own list of trusted certificate authorities (a decision).** The engine builds the trust of a download when the download begins: the authorities compiled into the program and those of the system's store, read each time (`network-manager`, `trust.rs`; `download-engine`, `coordinator.rs`). It dates from Phase 4A, when a run of the harness was one download. It takes 3.15 ms of processor time, about a quarter of what a small download costs, and a download over plain HTTP pays it as well. What follows from it today: a change of the system's store holds for the next download that begins. The ways I see:

- A: set it up once for an engine, at its first download. A change of the system's store then holds from the next start of the engine.
- B: set it up once and keep it for a while, ten minutes for example; after that the next download that begins reads the store again. A change holds within that time.
- C: leave it. A thousand small downloads cost 3 s of processor time for it.

I recommend B: nearly all of the gain of A, and a user who installs or removes an authority is not told to restart anything. It is a change in `network-manager` and `download-engine`, with tests, and can be the first step of Phase 5B or wait for Phase 10; nothing in 5B depends on it. I changed nothing: when the system's store is read is not mine to move without a word.

**2. The memory ceiling of D22 cannot be judged for the service as it is worded (a decision).** The ceiling says that the engine's memory never exceeds the buffer pool of its mode by more than 8 MiB. It was written for the harness, a process that is little more than the engine, and it holds there: 5.5 to 5.7 MiB above the pool on four threads over TLS (section 6.5). The service is a larger program around the same engine: a runtime of four threads, the router, the database with a connection that writes and one that reads, the log. It has 9 to 11 MiB of its own (11.1 MiB at rest with 100,000 downloads on record). So the process as a whole was at 13.19 MiB at its peak in the Economy mode, where pool plus 8 MiB is 12 MiB; in the Balanced and the Performance mode it stayed far below that sum (17.81 of 24 MiB, 20.29 of 56 MiB), with pools that small files do not fill. The plan binds the ceiling "for the engine's part", which is what D76 has measured. What I propose: D22 stays the ceiling of the engine, judged with the harness as since Phase 4A; and for the process that holds the engine, the service's own memory at rest is measured and reported with every phase, with the target of 100 MB for three downloads in the Balanced mode as what binds it (15.5 MiB measured). If the owner wants a ceiling on the service's own part as well, the 11 MiB of today are the number to set it from.

**3. The smoke test failed in two of its ten runs in the closing run (to know).** The first run failed "no process is left behind": five seconds after the program had quit by its close button, processes of the system's WebView were still there, and the next start showed its window after 6.8 s where 0.5 s is usual. The third run failed "the window is gone" and "the system WebView's processes end with the window": the window was still there five seconds after it had been told to close, and closed when it was told a second time. Runs 2 and 4 to 10 passed all 34 checks. What I tried afterwards: sixteen closes of the window on two builds in turns, the program of the closing run and the kept one from before step 11, and fifteen closes after the same steps the smoke test takes before it closes the window. In all thirty-one the window was gone after 12 to 135 ms and the WebView's processes after 0.3 to 0.5 s. So it was not seen again, and I do not know its cause. What I can say: the shell's code has not changed since step 11, when the test passed every time; the machine had been restarted half an hour before the two runs that failed; and nothing of it touches a download or a record. The test is as it was, with its waits. The Windows job of the workflow runs it with waits eight times as long. I will watch it in Phase 5B, where the window gets its list and the test grows.

**4. What step 13 built that the plan does not name (to confirm).** The plan says what is measured, and not with what. As built: (a) a script, `scripts\engine-measure-service.ps1`, with five scenarios; (b) four tests that measure and are left out of an ordinary run, each run by name on a release build: the history at rest in `storage`, the lists through the client in `service-host`, the digests in `segment-manager`, the trust in `network-manager`; (c) two scenarios in `engine-measure-records.ps1` for the ceiling, and `-CompareWith` in `measure.ps1` for two builds in turns; (d) the history for S12 is generated at rest and not downloaded: a hundred thousand real downloads would have written some 20 GiB to the log of the database, by what S5 measured for a thousand; (e) three downloads at once are 128 MiB each through the service, where the plan names no size, to keep the disk writes below the line; (f) no crate, no call to the system and no word of the protocol was added.

**5. One run of S5 took three times as long as its repeat (to know).** Section 6.2. Not explained, and not seen in four further runs.

**6. One row of the list of disk writes is an estimate (to know).** The machine was restarted on 2026-12-11 while the closing run's first test run was at work. The script that counts a run writes its row when the run ends, so that run has none of its own: its row was written by hand from the files the run left behind, 898 MiB in 198 files, which is at most what it wrote. The run was made again from its start.

**7. A correction to the report of Phase 4C (to know).** Section 6.5: what that report calls the most of the pool that three downloads had in use was the most one of them held.

**8. On the last day the volume took five times what the runs' programs wrote (to know).** Section 6.11: 34.6 GiB against 6.8 in the runs after the restart of the machine, 13.8 GiB of the difference in the ten minutes of round H, which is unchanged since step 12 and showed nothing of the kind there. That count is of every program on the machine, and I cannot say whose the writes were. The line of D54 is held against what the programs of the runs write, and is not touched by it.

### 7.2 Other known issues

- **A first start that has a very long history to cut holds 34.5 MiB for a moment:** 575,638 entries go in one transaction, and the snapshot follows. The engine's default keeps 10,000 entries, so a start finds what one run added; the case measured is a history that was allowed to grow to its largest. Cutting in portions is work for Phase 10, if the number matters.
- **A small download costs the service 12 to 15 ms of processor time and 191 KiB written to the log of the database.** A quarter of the first is item 1 above. The second is what the state in the indexes of the lists costs (`roadmap.md`, section 2.1, since step 3): Phase 10 decides with these numbers.
- **A start after a forced end reads the whole database first:** half a second to a second with 100,000 downloads on record.
- **A text is looked for without an index:** 37 to 90 ms over 100,000 downloads. Phase 5B's interface waits for a pause in the typing.
- **The service does not say how full its pool is,** so its peak memory in a run cannot be set against the pool as the harness's can. The resource monitor of the brief (§19) needs that number; it is not in the protocol yet.
- **`dlm-engine serve` over TLS with its pool held full was not measured** (D76).
- **Stored credentials are a matter of Windows alone in this phase.** On Linux and macOS a user and a password live in memory until the engine ends and are stored nowhere, by the plan.
- **Ctrl+C ends `serve` as a forced end does;** nothing puts a snapshot back; damage in a database that was closed in order is not looked for; a client that has lost events is not told so. Each is on the list of `roadmap.md`, section 2.1, with the phase that settles it.
- **The window cannot add or show a download.** That is Phase 5B.
- **Linux and macOS** are built and tested by the workflow alone, and neither is supported: the page of the desktop program is not cut off from the network there, and on Linux the program is linked against WebKitGTK's HTTP library (D58).
- **The start of a program in section 6.9 is the moment Windows records for it,** by the system's clock, which steps by a millisecond or more; the times there are right to a few milliseconds and not better.

## 8. Remaining tasks

### 8.1 The exit criteria of the plan

| # | Criterion | State |
|---|---|---|
| 1 | The thirteen steps are done and committed | Done |
| 2 | Format, lints, all Rust tests, interface checks, architecture and licence checks pass on Windows, on the final tree, in one closing run | Passed, on 2026-12-11. The run was begun twice: the machine was restarted during its first test run (section 7.1, item 6) |
| 3 | Every test of Phases 3 to 4D passes, unchanged in what it asserts; a test that had to change is listed with the reason | Passes; the list is in section 5.1 |
| 4 | Every method of the service passes its tests through the in-process client | Passes: the 16 methods, in `service-host`, `tests/downloads.rs` |
| 5 | Every state survives a restart: round H passes, and the power-cut model against the join in its new place | Passes: 40 forced ends in step 12 and 40 in the closing run; 256 cuts in every run of the tests |
| 6 | The migration tests pass from every earlier version | Pass: a database of each earlier version, filled in every column, migrated and compared row by row |
| 7 | S5 and the engine's side of S12 are recorded with their conditions, and the memory ceiling holds on the service's threads | Recorded (sections 6.2 and 6.3). The ceiling holds for the engine on four threads, measured with the harness as the owner decided (D76); for the service as one process, see section 7.1, item 2 |
| 8 | Every privacy check passes, and each mistake of check 9 is found | Passes (section 5.3) |
| 9 | The desktop program's audit passes against a baseline reviewed with the engine in it; the smoke test and the isolation self-test pass on that program; `dlm-engine.exe` matches its baseline | The two audits and the isolation self-test pass. **The smoke test passed in eight of ten runs** (section 7.1, item 3) |
| 10 | The disk writes are counted run by run, and the report holds the list | `data/phase-5a/written.csv`, with one row that is an estimate (section 7.1, item 6); both counts are in section 6.11 |
| 11 | The phase report is delivered, in its eight points | This document |

### 8.2 Nothing of the phase is left to build

What the plan names is built. What is open is listed in section 7 and in `roadmap.md`, section 2.1.

### 8.3 The workflow on GitHub (D39)

- The Windows and the Linux job passed with steps 1 to 11 in them, in the run of `5a0817f`; the three import baselines written by hand for Linux were what that system records.
- **What the run of `bf61600` showed, with step 12 in it, has not reached me.** That run is the first in which the parts of the two scripts for `serve` run on a runner, and it says whether the harness with the service inside imports on Linux what its baseline lists.
- The macOS job runs when the workflow is started by hand (D67). Nothing since step 6 has run on macOS; its three baselines of step 11 are a forecast.
- The job that is started by hand with the kill loop has run on no runner.
- The push that closes the phase starts the Windows and the Linux job once more. What they show is the owner's to read.

### 8.4 Carried forward

To Phase 5B: the window's list, with what this phase measured for it (a window in 2 to 14 ms; a search to be asked for after a pause in the typing); a client that has lost events is told so; why a digest that a server stated was not used; a way to put a snapshot back, if the owner wants one; and, for its plan, how the disk writes are counted (section 6.11). To Phase 6: an answer that waits with its download for a place. To Phase 7: the endpoint, the `dlm` client, Ctrl+C in the engine process, the WebView's own connection (D18). To Phase 10: the numbers of section 7.2, the trust of a session if the owner leaves it until then, the tests of the controller that judge a rate (D64), the size of the buffer a connection is read into (D30).

### 8.5 Next

Phase 5B, the interface: its plan is written when the owner says so, and nothing of it is begun before that plan is approved. With this report three things are asked of the owner: a decision on item 1 of section 7.1 (the trust of a session), a decision or a confirmation on item 2 (the ceiling and the service), and a confirmation of item 4 (what step 13 built).

## Data

Below `docs/reports/data/phase-5a/`:

| File | What |
|---|---|
| `written.csv` | Every counted run of the phase, with what it wrote |
| `service-s5.csv`, `s5-again/service-s5.csv` | S5, the three modes; the Performance mode again |
| `service-cost.csv`, `service-three.csv` | The service beside the harness: one download, and three at once |
| `service-lists.csv`, `service-starts.csv` | The lists and the starts through the pipe of `serve`, 100,000 downloads on record |
| `service-history-storage.txt`, `service-history-in-process.txt` | The same history at the level of the crate, and through the client inside one process |
| `service-restart.csv` | A start after a forced end, with 4 and 400 unfinished downloads |
| `service-summary.json`, `s5-again/service-summary.json` | The conditions of each session, and the lowest, the middle and the highest run of each scenario |
| `ceiling/records-runs.csv` and its three companions | The memory ceiling over TLS on four threads |
| `digests.txt`, `trust-set-up.txt`, `trust-set-up-processor-time.txt` | What the two measuring tests printed; the processor time of the second one's process, in five runs |
| `startup-compared/` | The start-up of the desktop program with the engine and without, in turns |
| `desktop-with-the-engine/` | The desktop program left alone (step 11) |
| `lists-100k.md`, `lists-100k.csv` | The lists at the level of the crate, and which indexes they take (step 3) |
| `kill-loop-h.txt`, `kill-loop-closing-g.txt`, `kill-loop-closing-h.txt` | What every forced end cost: round H in step 12, rounds G and H in the closing run |
| `real-site-check.jsonl` | The download from a public site: everything that was sent and received, and the sockets of the program |
