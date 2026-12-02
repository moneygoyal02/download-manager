# Phase 4B Report — Adaptive Segmented Downloads

| | |
|---|---|
| Phase | 4B, as planned in `phase-4b-plan.md` |
| Date | 2026-12-03 |
| State | **Delivered on 2026-12-03.** Every exit criterion of the plan is met on Windows (section 8.1). One choice is with the owner: whether the buffer a connection is read into stays at the 64 KiB that were decided (section 7.1). Built, tested and measured on Windows |
| Commits | `f48901a` to `f12e1eb` on `main`, and the commit that carries this report. Local only; nothing is pushed |
| Verified on | Windows 11, this development machine. Linux and macOS: not built, not run. CI: not run |

Everything below was actually run, and every number was actually measured, on the machine and under the conditions stated with it. Where something was not run, it says so.

## Summary

- **What exists.** A file whose size is known, from a server that honours ranges, is fetched over as many connections as make it faster, and no more: `dlm-engine download <url> --dir <folder>`, with `--mode economy|balanced|performance` and `--max-connections <n>`. Every download begins on one connection. A controller looks at it once an epoch, three seconds in Balanced, tries more connections, and keeps them only if they brought more speed. It takes connections away when a server pushes back, and adds none while the disk is the slow side, the processor is busy or memory is short. The parts of a file are written into one partial file at their final places; on NTFS that file is sparse while it grows. Where a volume cannot do that, or a server's ranges cannot be trusted, the download stays on one connection, or returns to one in mid-transfer, and the file is correct. The engine opens and owns its connections itself (hyper in place of reqwest, D24), and a connection manager holds every download, every host and the engine to their ceilings.
- **What does not exist.** Pause, resume after the program has ended, and stored state (Phase 4C). Proxies (4D). Queues, the ceiling on active downloads and the speed limiter (6). The engine inside the desktop program: that program still cannot download, and it did not change (5B).
- **Tests.** 797 Rust tests pass. Two more need the second drive and were run by hand. 193 of them run the engine against a server that misbehaves on purpose: every file they complete has the SHA-256 of what the server generated, and no server saw more connections than the ceiling in force, or than the engine accounts for. Every test of Phase 4A passes, unchanged in what it asserts. The built program passes 39 checks of its own, and 21 of its sockets as Windows shows them. Its import table matches its reviewed baseline, and the desktop program's baseline is unchanged.
- **The numbers, in short** (section 6; loopback interface, the machine in use). A server that limits each connection to 2 MiB/s: sixteen connections after 45 s and 32 MiB/s from then on; 2 GiB in 92 s, where one connection would need 1,024 s. A server that limits all connections together to 16 MiB/s: a second connection is tried twice, brings nothing and is taken back; 15.9 MiB/s. At full speed the disk of this machine is the limit, and eight connections are no faster than one. Peak memory with the buffer pool in full use: 18.3 MiB with one connection and 19.2 MiB with eight, for 256 MiB and for 8 GiB alike. The most any run took over its pool was 5.1 MiB; the target allows 8.
- **Three things were found by measuring.** As first built, eight connections took a download to the edge of the memory target and beyond it. The plan says to stop and ask in that case; the owner decided to limit the buffer a connection is read into (D30, section 6.7). The test written to hold that limit showed that the HTTP library's own limit is none: set to 64 KiB it leaves 120 KiB. The engine now uses the setting that is one. And in the measurements a drive stopped taking writes for half a minute, and the controller tried a second connection for it. A wait for the disk now counts while it lasts, and a test holds a disk still (section 5.7).
- **Phase 4B is not heavier than Phase 4A,** but for what decision D30 costs in one case (section 7.1). The processor time of this session's runs is about twice what Phase 4A recorded. Phase 4A's own program, run again beside the present one, takes what the present one takes. The difference lies in the machine on the two days: where the system runs a program changes these numbers twofold by itself (section 6.6).
- **The check against a real site** (D28) passed: the file the owner named, 102,651,904 bytes, arrived in 17.2 s with the SHA-256 its publisher states, over two of the four connections it was allowed, from one address (section 5.8).
- **Privacy.** Every check of the plan's section 8 passes. The engine connected to the test servers and, once, to the address of D28, and to nothing else. No server saw more connections than the ceiling in force, in any test or measured run. One check failed once, during an experiment with the engine's own count of its connections, and showed that the experiment was wrong; it was taken back (section 7.2, item 5). No committed state of the engine failed a privacy check.
- **With the owner:** one choice, 64 or 128 KiB for that buffer (section 7.1), and eleven things to know (section 7.2), the first of them that the measurements wrote about 175 GiB to the drive where the plan said 60.

## 1. What was implemented

### 1.1 The parts

| Part | What it does now |
|---|---|
| `network-manager` | **Connections the engine opens and owns.** hyper is used directly in place of reqwest (D24). A connection is a value: it exists because the engine opened it, it carries one request at a time, and it is closed the moment it is dropped. Nothing runs in the background for it, and there is no pool of idle connections. The body of a request has a type that cannot hold a byte. **The connection manager**: a permit for every connection, held against three ceilings at once, the engine's, the host's and the download's; shares between downloads by weight; and what a host has shown: a ceiling it taught by turning a connection away, which lasts for the controller's cool-down, how long it takes to answer, and whether its ranges can be trusted. A permit lives exactly as long as its connection. A *line* is the way one worker sends its requests on a connection of its own. The buffer a connection is read into has an exact size of 64 KiB (D30). An answer whose head does not fit into it is refused |
| `segment-manager` | **The segment map**: which connection fetches which part of a file and how far each has come. A connection that needs work takes a part nobody is fetching, or the upper half of the largest part nobody has asked a server for; what has been asked for is never cut. Five invariants are checked after every change. **One buffer pool for the engine**, with two buffers kept for each download. The writer gives a file its full length for writes in several places, knows what it wrote, and can cut the file back when a download returns to one connection. Waits for the disk are counted while they last |
| `resource-manager` (new) | The three modes with their numbers, and **the controller**: a state machine that is asked once an epoch with what the download did and answers with the number of connections to aim at and the reason. It has no clock and no thread of its own; a test gives it the time. A sampler reads the processor time of the process and the memory the system has available |
| `download-engine` | **Workers**, one for each connection, each with its segment; the pump that moves a body into buffers; a board through which many workers publish one state and one progress for the download; and the supervisor of a ranged transfer, which adds connections up to the target, asks the controller, watches for writes that zero-fill, falls back to one connection, and carries a changed source, an expired address and the mirror exception across all connections. The reasons a download stays on one connection are part of its report |
| `platform-services` | The one file with `unsafe` code (D26): five calls to Windows, each behind a safe function. They say whether a volume holds sparse files, how large a file it holds, how much room is free, how much processor time the process has used and how much memory the system has available. Synchronised folders: Dropbox, iCloud Drive and Google Drive beside OneDrive |
| `dlm-engine` (the harness) | `--mode` and `--max-connections`. Its report says the most connections the download had, how many it opened, and why it stayed on one if it did; progress says how many it has. The build for measurements has five options a plain build refuses: `--trust-root`, `--hold-writes`, `--writes none`, `--connections` and `--threads` |
| `test-support` | The fault server learned limits: a speed for each connection, a speed for all together, a cap on connections that refuses, resets or answers `429` or `503` beyond it, delayed answers, several threads. It keeps an exact account: which bytes it served, whether each was served once, and how many connections were open at once |
| `xtask` | The rule that `unsafe` code is in one file which makes five calls and no other, proved with deliberate violations. `resource-manager` in the rules of the dependency graph. The baseline of what `dlm-engine` imports, recorded anew after reqwest went and reviewed entry by entry. `audit-binary desktop --at <file>`, for a program that was built into another folder |
| Scripts (Windows) | The measurement script, written anew: eighteen scenarios, the connections of a download second by second, every decision of the controller, a judgement of the memory target over every row. It can take the programs of another version from a folder and hold them to chosen processors, so that versions are measured in turns. The socket script checks a ceiling as Windows shows it. The test of the built harness runs two downloads side by side |
| CI workflow | Extended for the new crate and the ignored tests. Not run: there is no remote repository |

### 1.2 What a download does

| The first answer | What follows |
|---|---|
| `206` with a total size | The file becomes a segment map, and the download runs in segmented form from the start, also while it has one connection. The controller decides how many it gets, within the ceiling of the mode, of `--max-connections`, of the host and of the engine |
| `206` without a total, `200`, or a content encoding | One connection, as in Phase 4A |

How the controller decides (`download-engine.md` §13). An addition is tried in one epoch and judged in the next, so the steps are 1, 2, 4, 6, 8 and so on, two epochs each. An addition that brings less than the gain the mode asks for is taken back, and the next attempt waits 30 s, then twice as long each time. A server that turns a connection away is backed off from at once, and the host is held to what it accepted for a cool-down that doubles as well. Nothing is added while the connections wait for the disk for more than a fifth of an epoch, while the process uses more of a processor than the mode allows, while the system is short of memory, when less than 15 s of the download are left, or when no part of the file is large enough to share. A connection is never cut off: fewer come about as connections finish what they asked for.

A download that could have several connections stays on one, and says so, when:

| Reason | When it is known |
|---|---|
| The volume cannot hold a file with parts that are not written yet (exFAT, FAT32) | Before a second connection is given work |
| The file could not be given its full length | The same |
| A write far into the file took as long as filling the file up to there (a volume that zero-fills) | In mid-transfer: what was written out of order is given up, what was written from the start is kept |
| Writes were slow in that way in the same folder earlier in the session | Before a second connection |
| The host answered a range request on a further connection with something else than the range | When it happens; the host is remembered for it |

Before a second connection the free space of the volume is compared with what is still to come plus 200 MiB, and a file larger than the filesystem can hold fails before any of it is fetched.

### 1.3 Where the build differs from the plan and the design

The seven differences the plan named (its §2.6) are built as approved. These came up while building. Items 6, 7 and 8 are the ones worth a second look.

| # | Subject | The plan or the design says | Built | Why |
|---|---|---|---|---|
| 1 | A ranged download with one connection | Phase 4A's loop for one connection, and workers when there are several | Always the segmented form: a map and workers, also with one | A connection can then be added later without converting anything. One worker reproduces the sequence of states and events of Phase 4A exactly, which its tests check |
| 2 | The two vetoes without a number | The design names a processor ceiling "of the mode" and "low system memory" | The process may use 0.25, 0.50 and 1.00 of one logical processor in Economy, Balanced and Performance before nothing more is added; less than a twentieth of the system's memory available counts as low | Initial values, set against the cost of a gibibyte measured in Phase 4A. Phase 10 tunes them. In section 6.2 the processor veto is the reason a download at full speed stays on one connection |
| 3 | Where slow writes are remembered | "The volume" (§8.5) | The folder, for the life of the engine | A folder is what the engine knows without asking the system for more than D26 allows. Two folders of one slow volume are each found out once |
| 4 | Options of the build for measurements | One more: a fixed number of connections | Three more: `--connections`, `--threads` (the measurement of §2.6, item 5, needs it) and `--writes none` (section 6.7) | A plain build refuses all of them, and a check keeps the feature out of products |
| 5 | What the controller tells | Every change of the target is an event | Also, in the build for measurements only, every decision with the numbers it was made from | Without it a measurement cannot say why a download stayed as it was |
| 6 | When a further connection gets its permit | Not named | The supervisor takes it without waiting, before it starts the worker; a worker never waits for one with work in hand | Found by repeating the tests under load: once in twelve runs a working connection was closed to make room for one that did not exist yet (section 5.7) |
| 7 | The buffer a connection is read into | Not named; the HTTP library's default | An exact size of 64 KiB, by decision D30. With it, the head of an answer may have 64 KiB at most, where it was 408 KiB, and such an answer fails with `http_error` instead of being tried again | Section 6.7. The size is the open choice of section 7.1 |
| 8 | How waits for the disk are counted | "The time the connections waited" | A wait counts while it lasts | Found in the measurements (section 5.7) |
| 9 | Synchronised folders | "OneDrive, Dropbox, iCloud Drive and similar" | OneDrive by its environment variables; Dropbox by its `info.json`; iCloud Drive by its folders; the file provider of macOS; the drive of Google Drive on Windows by the two folders at the root of a drive | Not recognised: an iCloud folder that was moved, the mirror folders of Google Drive, and Google's folder names in other languages than English. Only OneDrive is installed here; the others were tested with planted markers |
| 10 | Order of commits | One commit per step | Steps 8 and 9 are one commit; step 7 is two; step 11 is three, and two fixes have commits of their own | The controller cannot be shown without the harness that asks for it; the other splits follow what was found on the way |
| 11 | The desktop program's audit | The program is built again and audited | Built into another folder and audited there | The owner's copy was running, and a running program cannot be replaced. It was not started: a second instance would have called up the first |
| 12 | The measurements | About a quarter of an hour and 60 GiB of writes | 37 minutes, then 19 more for the scenarios that were measured again; about 175 GiB in all | Section 6.9 |

## 2. Files created

Since the closing of Phase 4A (`d463357`). 89 files: 28 of source and documents, and 61 of data.

| Where | Files |
|---|---|
| `crates/download-engine/` — The board, the pump, the ranged transfer with its workers; three test files | `src/board.rs`, `src/pump.rs`, `src/ranged.rs`, `tests/engine/adaptive.rs`, `tests/engine/segmented.rs`, `tests/engine/several.rs` |
| `crates/network-manager/` — Connections the engine owns, the connection manager, and their tests | `src/connection.rs`, `src/manager.rs`, `src/wire.rs`, `tests/connections.rs`, `tests/permits.rs` |
| `crates/platform-services/` — The one file with `unsafe` code, and the two safe faces of it | `src/system.rs`, `src/volume.rs`, `src/windows.rs` |
| `crates/resource-manager/` — The new crate: the modes, the controller, the sampler | `Cargo.toml`, `src/controller.rs`, `src/lib.rs`, `src/modes.rs`, `src/sampler.rs` |
| `crates/segment-manager/` — The segment map; the ledger of waits | `src/map.rs`, `src/waits.rs` |
| `docs/` — The plan of the phase; this report | `phase-4b-plan.md`, `reports/phase-4b.md` |
| `tests/support/` — What the fault server counts and how it paces; its own tests | `src/coverage.rs`, `src/pacing.rs`, `tests/limits.rs` |
| `docs/reports/data/phase-4b/` | 61 files: the measured runs (`engine-*.csv`, `engine-summary.json`); `read-buffer/` with its summary and the rows of two comparisons, the rounds and the other sizes (37 files); `where-it-runs/` and `phase-4a-again/` (11 files); `real-site-check.jsonl`; and seven texts of evidence. All are listed under "Data" at the end |
| `docs/reports/data/phase-4a/` | `desktop-isolation-closing.txt`, `desktop-smoke-test-closing.txt`: the tests of the desktop program that were still open when Phase 4A closed, run on the rebuilt program before this phase began (commit `3d414c1`) |

## 3. Files modified

64 files.

| Where | Files | Why |
|---|---|---|
| (the repository's root) | `.github/workflows/ci.yml`, `Cargo.lock`, `Cargo.toml`, `README.md`, `clippy.toml` | The workspace knows `resource-manager`; reqwest left the lockfile's use by the engine; lint bans moved from the old HTTP client to the calls that matter now; the README |
| `apps/engine/` | `Cargo.toml`, `src/arguments.rs`, `src/main.rs`, `src/output.rs`, `src/run.rs` | `--mode`, `--max-connections`, the options of the build for measurements, the report of connections |
| `crates/download-engine/` | `Cargo.toml`, `src/config.rs`, `src/coordinator.rs`, `src/inspect.rs`, `src/lib.rs`, `src/placement.rs`, `src/types.rs`, `tests/engine/common.rs`, `tests/engine/destination.rs`, `tests/engine/main.rs`, `tests/engine/privacy.rs` | The coordinator became the supervisor of several connections and asks the controller; modes in the configuration; the reasons for one connection; synchronised folders; the tests' check on the number of connections |
| `crates/ipc-protocol/` | `src/error.rs` | A comment: what `http_error` also says now |
| `crates/network-manager/` | `Cargo.toml`, `src/checked_url.rs`, `src/error.rs`, `src/gate.rs`, `src/lib.rs`, `src/log.rs`, `src/redirect.rs`, `src/response.rs`, `src/session.rs`, `src/validate.rs`, `tests/session.rs` | hyper in place of reqwest; sessions and lines; the fourth part of the connection record; the head that is too large |
| `crates/platform-services/` | `Cargo.toml`, `src/cloud.rs`, `src/files.rs`, `src/lib.rs` | Dropbox, iCloud Drive and Google Drive; a partial file that is given its length |
| `crates/segment-manager/` | `Cargo.toml`, `src/lib.rs`, `src/pool.rs`, `src/sink.rs`, `src/writer.rs` | One pool for the engine; the writer for several connections; faults a test can inject |
| `docs/` | `architecture.md`, `download-engine.md`, `performance.md`, `reports/phase-4a.md`, `roadmap.md`, `security.md` | Brought into line with what was decided and built: D24 to D30, the sections "as built" |
| `scripts/` | `engine-common.ps1`, `engine-harness-test.ps1`, `engine-measure.ps1`, `engine-network.ps1` | The measurement script written anew; the socket script with a ceiling; two downloads side by side |
| `tests/support/` | `Cargo.toml`, `examples/fault-server.rs`, `src/lib.rs`, `src/server.rs`, `src/sockets.rs` | The fault server: limits, a cap, several threads, an exact account |
| `xtask/` | `baselines/imports/engine.windows-x86_64.txt`, `baselines/library-dependencies.txt`, `src/binary.rs`, `src/graph.rs`, `src/main.rs`, `src/selftest.rs`, `src/sources.rs` | The rule on `unsafe` code; the new crate in the graph; the baseline of `dlm-engine`; `--at` |

## 4. Tests executed

| Layer | What | Count |
|---|---|---|
| Unit and property tests | The segment map and its five invariants under any sequence of operations; the arithmetic of permits and shares; the controller, with a clock it is given, in the six scenarios of the design and under random weather; the pool between downloads; the ledger of waits; the five Windows functions; the folders of four cloud clients; the rules of `xtask` | 437 |
| Engine integration | Real transfers against the fault server: `segmented` (26, of which 2 need the second drive), `adaptive` (10), `several` (7), and 152 in the files Phase 4A began, among them the privacy tests | 193, and 2 ignored |
| Network layer against a server | Connections, permits, sessions | 44 |
| The test server itself | Its limits, its cap, its account, with a plain socket client | 15 |
| The harness | Arguments, output, runs through the program's own code | 34 in the plain build, 38 in the build for measurements |
| The desktop program | Unchanged | 42 |
| The protocol and the service host | Unchanged since Phase 3 | 32 |
| Regression | Every test of Phase 4A | Among the above; none changed in what it asserts |
| Rules | The architecture check with a deliberate violation for each rule | 15 checks, 29 violations rejected |
| Built programs | The audit of `dlm-engine.exe`, of `dlm-desktop.exe` and of the engine-side test program | 3 |
| The built harness | `scripts\engine-harness-test.ps1`: each outcome with its exit code, two downloads side by side | 39 checks |
| Its sockets | `scripts\engine-network.ps1`: what Windows shows while it downloads, with one connection and with a ceiling of four | 21 checks |
| Repetition | The engine's test program under load, to find tests that fail now and then | Section 5.7 |
| By hand | The two tests on the second drive (D27); the download of D28 | Sections 5.6 and 5.8 |

## 5. Test results

### 5.1 Checks

All on Windows, at the last commit of the phase.

| Check | Result |
|---|---|
| `cargo fmt --all --check` | Pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | Pass |
| The same for `dlm-engine` with the feature for measurements | Pass |
| `cargo test --workspace` | **797 passed, 0 failed, 2 ignored**, in 62 s |
| `cargo test -p dlm-engine --features measurement` | 38 passed |
| `cargo test -p dlm-desktop --features tauri/custom-protocol` | 42 passed |
| `cargo xtask check-types` | Pass: the TypeScript types are the generated ones |
| `cargo xtask check-architecture` | Pass, 15 checks |
| `cargo xtask licenses` | Pass: every package meets the policy |
| `cargo xtask audit-binary engine`, `engine-tests` | Pass: the imports match the reviewed baselines |
| `cargo xtask audit-binary desktop --at …` | Pass: the program built from these sources matches its baseline, which is unchanged |
| `scripts\engine-harness-test.ps1 -Profile release` | Pass, 39 checks |
| `scripts\engine-network.ps1 -Profile release` | Pass, 21 checks |
| `pnpm format:check`, `pnpm lint`, `pnpm typecheck`, `pnpm test` | Pass; 28 interface tests. The interface did not change |

The tests by program: desktop 42; harness 34; `download-engine` 65 and 193; `ipc-protocol` 2 and 19; `network-manager` 114, 14, 6 and 24; `platform-services` 54; `resource-manager` 22; `segment-manager` 56; `service-host` 4 and 13; `storage` 13; `test-support` 50 and 15; `xtask` 57.

### 5.2 The cases of the plan

Every case of the plan's §7.2 passes. A case passes only if the outcome is the stated one, the SHA-256 of a completed file equals the generator's, and the server never saw more connections at once than the ceiling in force.

| Subject | Shown by | Result |
|---|---|---|
| Segmented, plain | `a_file_is_fetched_over_two_four_and_eight_connections`; over TLS with four | Complete; every byte range asked for once and none twice |
| Work stealing | `a_connection_that_finishes_takes_work_from_the_slow_one` | The fast connection takes the unrequested part; nothing on its way is cancelled |
| The end of a file | `a_file_a_little_larger_than_the_smallest_segment_stays_on_one_connection` | No split |
| Ranges that cannot be trusted | `a_host_that_answers_further_connections_wrongly_is_left_with_the_one_that_works` | Nothing of the wrong answer is written; the host is remembered |
| A reset on one connection | `a_reset_on_one_connection_is_continued_on_a_new_one_while_the_others_go_on` | The others never stop |
| A stall on one connection | `a_connection_that_stops_sending_is_replaced_and_the_others_do_not_wait_for_it` | Replaced at the stall timeout |
| A cap on connections | Three tests: the server answers `503` or `429`, refuses, or resets beyond three | The download is left with three and does not try a fourth while the ceiling it learned lasts |
| A limit per connection | `a_server_that_limits_each_connection_is_met_with_more_of_them_up_to_the_ceiling` | 2, 4, and on to 8; measured with sixteen in S3 |
| A limit in total | `a_server_that_limits_all_connections_together_gets_a_second_one_only_to_try` | Tried, taken back, and the next attempt waits longer; measured in S4 |
| A fast server and a slow disk | `a_disk_that_is_the_slow_side_keeps_a_fast_server_on_one_connection`, and the test of a disk that stands still | No growth |
| Changing source | `a_file_that_changes_while_four_connections_fetch_it_is_fetched_again_from_its_first_byte` | One new generation; the file equals the new content |
| The mirror exception | `machines_that_each_give_the_file_another_tag_serve_one_download_together` | Continues; identity drops to weak |
| Expiring address | `an_address_that_expires_under_four_connections_is_renewed_once_for_all_of_them` | One new walk for all |
| The referrer | `a_server_that_wants_the_referrer_gets_it_on_every_connection` | As decided in D23 |
| Several downloads | Two and four at once, from one host and from hosts of their own (`several.rs`) | The host's eight and the engine's sixteen hold across them; each has its share; the pool is shared and none goes without |
| Each mode | `each_mode_holds_a_download_to_its_own_ceiling`; Performance with its sixteen in S3 | The ceilings in force are the mode's |
| A volume without sparse files | Injected: `on_a_volume_without_sparse_files_the_file_is_written_in_order_over_one_connection` | One connection from the start, a correct file, the reason in the report. Not tried on a real volume (section 5.6) |
| A write that zero-fills | Injected: `a_volume_that_fills_gaps_with_zeros_is_left_to_one_connection_in_mid_transfer` | Falls back in mid-transfer; a correct file |
| A file too large, a disk too full | Two tests | `fs_too_large` before anything is fetched; `disk_full` before a second connection |
| Sparse on NTFS | On C: in every run; on D: by hand (section 5.6) | The partial file takes no room for what has not arrived |
| Stopped | `stopping_closes_every_connection_and_keeps_the_partial_file` | All connections closed; the partial file kept |

### 5.3 Privacy checks

| Layer | Check | Result |
|---|---|---|
| 1 Restrictions | `unsafe` code in one file only | The compiler setting forbids it in every crate but one, and there the architecture check compares the file with the five approved calls. A second file is refused by the compiler, six breaches of the form of the one file by the rule |
| 1 | No upload can be written | The body of every request has a type that cannot hold a byte, and the calls that could change that are banned by lint, each ban proved by a deliberate violation |
| 1 | A certificate check cannot be switched off or replaced | The bans of Phase 4A hold. The system's own verifier is no longer in the program |
| 2 Dependency graph | `network-manager` is the only crate with a network library | Pass. 104 third-party crates in the harness on Windows, 102 on Linux, 106 on macOS, as the plan reckoned; `resource-manager` has none of its own |
| 3 Built program | What `dlm-engine.exe` imports | The new baseline, reviewed entry by entry: 17 libraries, 17 networking functions, none of them `listen` or `accept`, 7 certificate functions, nothing that starts a program. None of the system's HTTP stacks |
| 3 | What `dlm-desktop.exe` imports | Unchanged: 26 libraries, no networking function, no certificate function |
| 4 Runtime | The record of connections | Every test that completes a download compares the record with its servers, as since Phase 4A, and now also the number of connections with what the servers counted. Two tests prove that the comparison can fail |
| 4 | Never more connections than permits | Counted by the server in every test and every measured run, and by Windows in the socket script: never more than the ceiling at once |
| 4 | Headers | The table of `download-engine.md` §4.4 holds on every connection |
| 4 | Canary values, the certificate check, nothing else written | The tests of Phase 4A, run with several connections: the values of a download reach its source and nothing else; checking a certificate four times contacts nobody; nothing is written outside the destination folder |
| 4 | The built program | The socket script: every connection goes to the test server, never more than the ceiling at once, and the program listens on nothing |

What Phase 4B cannot verify is what Phase 4A could not: a connection shorter than the sampling interval of the socket script, the two CI runs, and what a name lookup sends.

### 5.4 What the built programs import

| Program | Libraries | Networking | Certificates | Starting programs | Loading code at run time |
|---|---|---|---|---|---|
| `dlm-engine.exe` | 17 | 17 functions of `ws2_32.dll`; no `listen`, no `accept` | 7 of `crypt32.dll`, for reading the system's list of authorities | None | `GetProcAddress`, `LoadLibraryA` |
| `dlm-desktop.exe` | 26 | None | None | `CreateProcessW`, `ShellExecuteW` | Six, as in its baseline of Phase 3 |

The baseline of `dlm-engine.exe` was recorded anew when reqwest was replaced and has not changed since, through the limit on the read buffer and both fixes. The desktop program was built from the sources of this phase into another folder, because the copy in `target\release` was running, and audited there: 11,594,240 bytes, the same imports as before.

### 5.5 Dependencies and licences

- Nothing is new to the lockfile. `reqwest` is gone from the engine, and with it eleven crates: 116 third-party crates in the harness on Windows became 104, as planned.
- `hyper`, `hyper-util`, `http`, `http-body-util`, `tokio-rustls` and `tower-service` are direct dependencies of `network-manager` now; `windows-sys` of `platform-services`, for the five calls; `serde_json` of `platform-services`, for Dropbox's `info.json`. All were in the program before.
- `cargo xtask licenses`: 509 Rust packages, of which 334 are shipped, and 367 JavaScript packages. Every one meets the policy; none awaits a decision.

### 5.6 Filesystems

| Volume | How | Result |
|---|---|---|
| NTFS, drive C: | In every run of the tests | Segmented mode. A partial file of 805,306,368 bytes that held 2,144,330 of them took 10.7 MB of the volume, with every other program writing to the same volume |
| NTFS, drive D: (D27) | By hand, on 2026-12-02 and again on 2026-12-03 with the last build of the phase | Segmented mode. The same file took 2.4 MB of the volume, and 2.3 MB the second time; a file written in four places had the SHA-256 of the content. The folder `D:\dlm-test-scratch` was created for each run and removed after it |
| A volume without sparse files (exFAT, FAT32) | Injected fault only | One connection from the start, a correct file, the reason in the report. **Not tried on a real volume**: no USB stick was offered (D27) |
| A volume that zero-fills | Injected fault only | Falls back to one connection in mid-transfer, a correct file |
| ReFS, APFS, ext4, Btrfs, XFS, network shares | Not run | They need other machines or CI |

### 5.7 What repeating the tests and measuring found

The engine's test program was run again and again, several copies at once, before the measurements, as the plan asks. Four things came of it, a fifth came of the measurements themselves, and a sixth of the last run of the checks.

| # | Found | Cause | What was done |
|---|---|---|---|
| 1 | A test of Phase 4A, `a_body_that_is_reset_or_closed_early_is_a_transient_reset`, failed 18 times in 120 runs under load | The test server reset a connection right after the last bytes it sent, and Windows discards what was received and not yet read when a reset arrives: the client saw the reset before the head | The **test server** waits a tenth of a second before a reset that follows a cut body. The test is unchanged. 0 failures in 240 runs afterwards |
| 2 | Tests of the controller failed 2 times in 175 | The controller's processor veto reads the processor time of the process, which here is the test program with every other test at work in it | Those tests set the two vetoes where they cannot speak, and a test of its own shows that both vetoes are connected |
| 3 | A new test of a server that refuses a fourth connection failed 8 times in 12 runs | The test was too tight: the test server refuses by closing its listener, and a connection that already waits in the system's queue is then reset, which the engine rightly tries once more | The test allows what is right. The engine was right |
| 4 | **A fault of the engine.** A test of a server that answers a fourth connection with `503` failed once in 12 runs, and once in 32 when 32 ran at once | A worker that had just been started waited for a permit with work in hand; a connection that was working then saw one too many and gave way, and the waiting one opened in its place. Nothing was above a ceiling and the file was whole, but a connection was opened that need not have been | No further connection waits for its permit any more (section 1.3, item 6). 0 failures in 192 runs of the test, 32 at once, and in 24 runs of the whole program, three at once. The trace is in `data/phase-4b/replaced-connection-trace.txt` |
| 5 | **A fault of the engine, found in the measurements.** In the second run of the 8 GiB file the drive stopped taking writes for 30 s, and the controller tried a second connection | A wait for the disk was counted when it ended. While the drive stood still the wait read as none, the processor was idle and nothing had failed, which looked like a download that slows down for no reason. The permit was given back before a connection came about, and the file was whole | A wait counts while it lasts. A test holds a partial file still for six epochs: with waits counted at their end it fails three times of three with the two changes of the measurement, and with the change no connection is added. The trace is in `data/phase-4b/standstill-trace.txt` |
| 6 | A test of this phase, `a_permit_that_rests_on_a_line_is_the_one_its_next_connection_uses`, failed in the last run of the checks, and then in about half of its runs alone | The test let go of an answer whose 10 KiB had not been read and required that its connection was closed by that. An answer that is let go keeps its connection if all of its small body has arrived already, which is the engine's rule since Phase 4A and depends on a moment. With the HTTP library left to itself the test failed 12 times in 60 that night; with the buffer of D30, which takes more from the socket at once, 26 times in 60 | The test closes the line, which gives the permit back either way; what it asserts about permits is unchanged. 0 failures in 100 runs, and in 30 runs each of the three test programs of the network layer, six at once |

After the last change to the engine, its test program ran six times, three copies at once, the new test 24 times, six at once, and the two tests of the read buffer 40 and 96 times: no failure. After the change to the test of item 6, the engine's test program ran five more times and the unit tests of the network layer six: no failure.

### 5.8 The check against a real site

Decision D28: one download by hand from the address of D20, with the Balanced defaults and at most four connections. It ran once, on 2026-12-03 at 02:49, with the plain release build of commit `7e7bdc5`, the last that changes the engine, and no option a user would not have.

```text
dlm-engine download https://cdimage.ubuntu.com/ubuntu-mini-iso/releases/noble/release/ubuntu-mini-iso-24.04.5-mini-iso-amd64.iso
           --dir target\tmp\decision-e --mode balanced --max-connections 4 --events json
           --sha256 d528bd5a55e287430cf2848a3e2a1799fb4c9737e1b2737c0d55913b65cda3cb
```

| | |
|---|---|
| Outcome | Exit code 0, `completed`. Nothing on standard error |
| File | 102,651,904 bytes in 17.2 s |
| Integrity | `hash_verified`: the SHA-256 of the file is the one given on the command line. Windows' own `Get-FileHash` gives the same value |
| How it went | Ranged, identity `strong`, 7 requests, no retry, no fresh start, 4 of the 16 buffers used |
| Connections | One for the first 3.6 s. Then the controller tried a second, and kept it. No more were tried: less than 15 s of the download were left. The last three seconds ran on one. Two at most, two opened in all, of the four allowed |
| Asked for | `cdimage.ubuntu.com:443` |
| The name led to | `91.189.91.124`, `185.125.190.37`, `185.125.190.40` |
| Connected to | **`91.189.91.124:443`, and nothing else**: both connections went to the address the first one had reached |
| Certificate | Accepted by rustls against 112 built-in authorities and 47 from the system's lists |
| On disk | One file in the folder. It carries the mark of a downloaded file, `ZoneId=3`, and nothing about its source |
| Afterwards | The file was deleted. The events are kept in `data/phase-4b/real-site-check.jsonl` |

**The second connection brought nothing here, and was kept.** The download took 17.2 s, which is what one connection took for the same file in Phase 4A, and about 7 MiB/s arrived in all, with one connection then and with two now: that is what the site, or the way to it, gives one client. The controller kept the second connection because it compared the epoch with two connections with the epoch before it, and in that first epoch the one connection was still gathering speed, as every new connection does: 0.05, 0.4 and 1.9 MiB/s in its first three seconds. The gain it reckoned was sound arithmetic and no gain of the second connection. On the loopback interface a connection is at full speed at once, so no test and no measurement showed this. It is a weakness of the first judgement, it costs one connection that brings nothing, and it is listed in section 7.3 for Phase 10, with the controller's other numbers. The plain build tells the changes and not the numbers of each decision, so the reckoning is read from the progress it printed.

This is one download from one site on one night. It shows that a segmented transfer works across the internet and stays with its source. It says nothing about throughput in general.

## 6. Performance measurements

### 6.1 Conditions

| | |
|---|---|
| Machine | Windows 11 Pro (Insider Preview 10.0.26340), i5-12500H with four performance cores (logical processors 0 to 7) and eight efficiency cores (8 to 15), 31.7 GiB of memory, on mains power |
| Drive | C:, NTFS, an NVMe drive with 132 GiB free at the start. Its fast cache runs out after some tens of GiB of writes, so the scenarios were run by separate calls of the script, with a pause of a minute after each that writes at full speed |
| Programs | Release builds. The test server in a process of its own, with one thread, and with eight where eight connections are fed at full speed |
| When | 2026-12-03. From 01:17 to 01:53 with the build of commit `f32c4a1`. From 02:31 to 02:44 the five scenarios in which the controller decides (`small`, `s3`, `s3-one`, `s4`, `large`) again, with the build of commit `7e7bdc5`, which counts a wait for the disk while it lasts (section 5.7, item 5); their rows of the first session are replaced. In the other scenarios the controller does not decide, and the change cannot show |
| Where the programs ran | Where the system put them, at the ordinary priority, as in Phase 4A |
| What else ran | The owner was using the machine. The system's processor load during each run is recorded with it: between 20 and 56 % |
| Checked for every run | The SHA-256 of the file against the server's; that the server saw no more connections at once than the ceiling in force; the bytes written against the size of the file. No run failed a check. No antivirus exclusion was added |

### 6.2 Transfers

Middle run, with the smallest and the largest in brackets.

| Scenario | File | Runs | MiB/s | Processor s per GiB | Peak private MiB | Threads | Connections at once | The server saw at once | Buffers used | System load % |
|---|---|---|---|---|---|---|---|---|---|---|
| `small` | 256 MiB | 3 | 403.8 (346.4–426.7) | 1.75 (1.19–2.38) | 5.24 (5.23–5.25) | 7 | 1 | 1 | 3 of 16 | 33 (30–55) |
| `plain` | 2 GiB | 3 | 562.9 (352.4–563.7) | 1.63 (1.48–1.73) | 18.30 (16.29–18.32) | 7 | 1 | 1 | 14–16 of 16 | 41 (36–45) |
| `tls` | 2 GiB | 2 | 179.9 (144.6–215.2) | 3.59 (3.50–3.69) | 6.10 (5.57–6.62) | 7–8 | 1 | 1 | 3–4 of 16 | 55 (55–55) |
| `plain-8` | 2 GiB | 3 | 515.1 (468.6–611.5) | 2.32 (2.09–2.43) | 16.12 (14.12–16.20) | 8 | 8 | 8 | 11–13 of 16 | 40 (39–47) |
| `tls-8` | 2 GiB | 3 | 352.1 (343.2–356.7) | 3.11 (2.69–3.22) | 14.77 (13.86–15.89) | 8 | 8 | 8 | 10–12 of 16 | 46 (35–47) |
| `tls-8-4t` | 2 GiB | 3 | 552.9 (488.1–582.1) | 3.91 (3.90–4.12) | 21.07 (21.02–21.11) | 12 | 8 | 8 | 16 of 16 | 49 (48–52) |
| `s3` | 2 GiB | 3 | 22.3 (21.8–22.3) | 2.04 (1.16–2.98) | 26.76 (25.04–27.81) | 8 | 16 | 16 | 21–24 of 48 | 28 (22–29) |
| `s3-one` | 64 MiB | 1 | 2.0 | 1.75 | 5.23 | 7 | 1 | 1 | 3 of 48 | 23 |
| `s4` | 1 GiB | 3 | 15.9 (15.8–15.9) | 1.06 (1.06–1.33) | 6.53 (6.53–7.52) | 8 | 2 | 2 | 4–5 of 16 | 22 (20–26) |
| `large` | 8 GiB | 2 | 348.2 (332.7–363.7) | 1.43 (1.35–1.50) | 18.33 (18.32–18.34) | 7 | 1 | 1 | 16 of 16 | 26 (26–27) |
| `held` | 256 MiB | 3 | 134.2 (132.8–147.2) | 4.12 (2.44–4.94) | 18.34 (18.33–18.34) | 7 | 1 | 1 | 16 of 16 | 40 (37–48) |
| `held-large` | 8 GiB | 1 | 148.0 | 2.09 | 18.35 | 7 | 1 | 1 | 16 of 16 | 26 |
| `held-8` | 256 MiB | 3 | 137.4 (132.4–139.7) | 3.19 (2.31–3.19) | 19.16 (19.11–19.20) | 8 | 8 | 8 | 16 of 16 | 36 (20–42) |
| `held-large-8` | 8 GiB | 1 | 124.6 | 2.89 | 19.18 | 8 | 8 | 8 | 16 of 16 | 47 |
| `net` | 4 GiB | 3 | 537.2 (432.2–692.6) | 1.12 (0.89–1.17) | 8.27 (7.26–9.26) | 7 | 1 | 1 | 5–7 of 16 | 54 (43–54) |
| `net-tls` | 4 GiB | 3 | 377.6 (329.9–382.7) | 2.02 (2.01–2.03) | 4.55 (4.54–4.59) | 7 | 1 | 1 | 2 of 16 | 42 (41–45) |
| `net-8` | 4 GiB | 3 | 762.6 (369.5–764.3) | 1.28 (1.28–2.43) | 13.14 (12.13–13.16) | 8 | 8 | 8 | 9–10 of 16 | 37 (36–56) |
| `net-tls-8` | 4 GiB | 3 | 461.3 (415.7–538.9) | 2.16 (1.83–2.34) | 13.82 (12.86–13.89) | 8 | 8 | 8 | 9–10 of 16 | 44 (42–47) |

| Scenario | What it is |
|---|---|
| `small`, `large` | A file as it comes: Balanced, the controller free |
| `plain`, `tls` | S2 held to one connection (`--max-connections 1`), plain and over TLS |
| `plain-8`, `tls-8`, `tls-8-4t` | S2 on a fixed eight connections: plain, over TLS with one thread for the sockets, and with four |
| `s3`, `s3-one` | The server limits each connection to 2 MiB/s. Performance mode, the controller free; and one connection alone |
| `s4` | The server limits all connections together to 16 MiB/s. Balanced, the controller free |
| `held`, `held-large`, `held-8`, `held-large-8` | Every write held back by 5 ms, so that the buffer pool is in full use: 256 MiB and 8 GiB, on one connection and on a fixed eight. Their throughput means nothing |
| `net`, `net-tls`, `net-8`, `net-tls-8` | Nothing written: what arrives is checked, moved through the buffer pool and let go. The engine before the disk |

In every run the file had the SHA-256 of what the server generated, or, where nothing was written, every byte was counted and every part of the file was asked for exactly once. Where a file was written, the bytes written were between 1.00000 and 1.00002 times its size. No run needed a retry.

The server alone, read by a client that throws everything away, at the start of the session: 552 to 620 MiB/s plain and 219 to 292 MiB/s over TLS, on one connection.

What limits each number:

- **At full speed with the disk, the disk.** `plain`, `plain-8` and `large` filled 11 to 16 of the 16 buffers: the connections waited for the writer. Eight connections are no faster than one (515 against 563 MiB/s), and they cost more processor time for the same bytes. The controller agrees: left to itself in `large` it stays on one connection, at first because the process already uses more than half a processor, later because the connection waits for the disk.
- **Over TLS, the processor,** on whichever cores the system gave the two programs that night (section 6.6). `tls` ran at a system load of 55 %, below what the server alone had reached.
- **In `s3` and `s4`, the server's limit,** by design.
- **The numbers of the four scenarios without the disk** are those of the engine and the server on the processors the system gave them. They are about half of what the same build does on the performance cores (sections 6.6 and 6.7).

### 6.3 The controller against a server

**S3: a server that limits each connection to 2 MiB/s.** Performance mode, which allows sixteen connections. All three runs went the same way, to the second:

| At | 3 s | 9 s | 15 s | 21 s | 27 s | 33 s | 39 s | 45 s |
|---|---|---|---|---|---|---|---|---|
| Connections aimed at | 2 | 4 | 6 | 8 | 10 | 12 | 14 | 16 |

Each addition was tried in one epoch and kept in the next: eight times "tried", eight times "kept", then "at the ceiling". From 46 s on the download had sixteen connections and 32.0 MiB/s, sixteen times what one connection gets (`s3-one`: 2.0 MiB/s). The 2 GiB took 92 to 94 s, 22 MiB/s over the whole file, where one connection would need 1,024 s. The server counted sixteen connections, sixteen at once, and each part of the file was asked for once. Peak private memory was 25.0 to 27.8 MiB with a pool of 48 MiB, of which 21 to 24 buffers were used.

**S4: a server that limits all connections together to 16 MiB/s.** Balanced. All three runs: a second connection tried at 3 s and taken back at 6 s, because the speed had not changed; nothing tried for the 30 s of the hold-down; tried again at 36 s and taken back at 39 s; the next hold-down is twice as long, and the file ended at 64 s within it. 15.8 to 15.9 MiB/s of the 16. Two connections at most, three opened in all. A connection that is taken back finishes what it had asked for, which is why the server still had two for a few seconds after each decision.

Both are what the tests show against a clock (`resource-manager`) and against the fault server with short epochs (`adaptive.rs`), here with the epochs of a product build.

### 6.4 Memory

The target (`performance.md` §1, as reworded by D22): the peak memory of one transfer never exceeds the buffer pool of its mode by more than 8 MiB, whatever the size of the file; and two transfers that both fill the pool differ by less than 8 MiB. Phase 4B measures it with eight connections as well (plan, §2.6, item 7).

| With the pool in full use (16 MiB) | 256 MiB | 8 GiB | Differ by | Over the pool |
|---|---|---|---|---|
| One connection | 18.33 to 18.34 MiB | 18.35 MiB | 0.01 MiB | 2.3 MiB |
| Eight connections | 19.11 to 19.20 MiB | 19.18 MiB | 0.02 MiB | 3.1 to 3.2 MiB |

- **The most any run took over its pool: 5.11 MiB**, eight connections over TLS on four threads (`tls-8-4t`, 21.02 to 21.11 MiB). Every run of section 6.2 is judged; the target holds in all of them.
- As the engine was first built, the same three measurements read 3.5 to 3.8 MiB over the pool with one connection, 6.7 to 8.1 MiB with eight, and 9.6 MiB over TLS on four threads: beyond the target. That is what decision D30 was for (section 6.7).
- Each further connection takes about 0.12 MiB. It took 0.48 MiB.
- With sixteen connections in Performance mode (`s3`) the peak was 27.8 MiB at most. The pool of that mode is 48 MiB, and S3 does not fill it: the server is the slow side. No run of this phase fills the pool of Performance with sixteen connections; reckoned from the numbers above it would be about 4 MiB over the pool.

### 6.5 Threads

The plan asked for a measurement to settle how many threads serve the sockets (§2.6, item 5): 2 GiB over TLS on eight connections, with one thread and with four.

| | MiB/s | Processor s per GiB | Peak private MiB | Threads |
|---|---|---|---|---|
| One thread (`tls-8`) | 352.1 (343.2–356.7) | 3.11 (2.69–3.22) | 14.77 (13.86–15.89) | 8 |
| Four threads (`tls-8-4t`) | 552.9 (488.1–582.1) | 3.91 (3.90–4.12) | 21.07 (21.02–21.11) | 12 |

Four threads deliver 57 % more and take 26 % more processor time for the same bytes and 6 MiB more memory, in part because the pool then fills. **The harness keeps one thread.** One thread decrypted 352 MiB/s where the system ran it that night, which is nearly 3 Gbit/s, and 787 MiB/s on the performance cores with nothing written (section 6.7). No line this project is likely to meet soon carries that over TLS to one machine, and the brief asks for no thread that is not needed. Where the limit of one thread lies is now known, and the question comes up again when the engine is a process of its own (Phase 7) and when Phase 10 tunes.

### 6.6 Against Phase 4A, and where a run takes place

The plan asks of S2 on one connection whether anything has become slower or heavier since Phase 4A. By the two records, it has:

| One connection, 2 GiB, with the disk | Phase 4A's record (2026-12-02) | This session |
|---|---|---|
| Plain: processor s per GiB | 0.77 to 1.02 | 1.48 to 1.73 |
| TLS: processor s per GiB | 1.46 to 1.56 | 3.50 to 3.69 |
| TLS: MiB/s | 329 to 347 | 145 to 215 |
| The server's own processor time, plain | 0.8 to 1.3 s | 2.3 to 2.4 s |
| The server's own processor time, TLS | 1.8 to 1.9 s | 7.0 to 7.3 s |

The last two rows are what gave it away: the test server is no part of the engine and sends the same bytes as then, and it took twice to four times its own time as well. Two measurements followed (`data/phase-4b/where-it-runs/summary.txt`).

**Phase 4A's program, run again.** The harness of Phase 4A as it was closed, built again from its commit, and the present one, in turns, in the same quarter of an hour, with the disk, where the system put them:

| | Phase 4A's program | The present one |
|---|---|---|
| Plain: processor s per GiB | 1.45 and 1.25 | 1.50 and 1.34 |
| Plain: MiB/s | 574 and 616 | 604 and 578 |
| TLS: processor s per GiB | 2.37 | 2.33 |
| TLS: MiB/s | 356 | 408 |

Run on the same night in the same way, Phase 4A's program takes what the present one takes, and half as much again as its own record says.

**The same program in three places.** The build of commit `f32c4a1`, 4 GiB with nothing written, three rounds:

| | Performance cores | Efficiency cores | Left to the system |
|---|---|---|---|
| TLS: MiB/s | 779, 768, 853 | 404, 417, 437 | 410, 420, 427 |
| TLS: processor s per GiB | 0.95, 0.88, 0.84 | 1.90, 1.64, 1.63 | 1.74, 1.87, 1.62 |
| Plain: MiB/s | 816, 968, 1071 | 791, 838, 806 | 688, 568, 842 |
| Plain: processor s per GiB | 0.59, 0.43, 0.38 | 0.67, 0.62, 0.59 | 0.77, 0.88, 0.65 |

Left to itself, the system ran the two programs that night as on the efficiency cores, where TLS runs at half the speed and twice the processor time of the performance cores. Where the runs of Phase 4A took place was not recorded.

What follows from the two:

- **Nothing has become slower or heavier on one connection since Phase 4A, but for what decision D30 costs.** Side by side with the disk the two programs take the same. Side by side on the performance cores with nothing written, Phase 4B as it stood before the buffer was limited could not be told apart from Phase 4A (plain 0.43 against 0.38 s per GiB with ranges that overlap widely, TLS 1.24 against 1.20). The limit then takes about a seventh from one plain connection above 1 GiB/s (section 6.7).
- **The processor time for a gibibyte says where a run took place as much as what the program does.** The records of two phases can be compared only if a program of the earlier phase is run again beside the later one. The measurement script can do that now.
- Why the system placed the runs differently on the two days is not known. Nothing was changed in its settings, by this project or for it.

### 6.7 The buffer a connection is read into (D30)

The question was put to the owner when the first runs of this phase showed eight connections at the edge of the memory target (`data/phase-4b/memory-with-eight-connections.txt`). The answer: "cap the buffer at 64 KiB and measure the cost with three runs each before keeping it." Everything about it is in `data/phase-4b/read-buffer/summary.txt`; in short:

- **What "64 KiB" turned out to mean.** The limit was first set with the setting the HTTP library names for it, its largest size. The test that was then written to hold the limit failed with the limit in place: the largest piece a body handed over was 122,880 bytes. The library reads into all the room its buffer has, and the buffer grows by steps of 8, 16, 32 and 64 KiB, each of which stays as room. As built, the same test saw 516,096 bytes. The library's exact size is one buffer of that size from the first read on: 65,536 bytes in the test. That is what the engine has now.
- **How the cost was measured.** With the disk it could not be: the drive's speed changed from run to run by more than the versions differ, and two comparisons were stopped. The build for measurements can now be told to write nothing, and the versions were run in turns on the performance cores.
- **What it saves.** With the pool in full use, eight connections are 3.2 MiB over the pool where they were 6.7 to 8.1 MiB, and one connection 2.3 MiB where it was 3.5 to 3.8.
- **What it costs.** Over TLS, and with eight connections, nothing that was measured. One plain connection above 1 GiB/s with nothing written is about 14 % slower (two sessions of ten and eight rounds: 0.87 and 0.86 of the throughput as built) and takes 11 to 16 % more processor time for the same bytes. The server waits for the client more often, because less is taken from the socket at a time.
- **The rule that was set before the runs** was to keep the limit unless a scenario lost more than 10 % by its medians with ranges that do not overlap, and to ask the owner in that case. By its letter nothing stops the limit: the ranges overlap. By its sense one scenario is beyond the line. So the limit is kept as it was decided, and the choice is put to the owner in section 7.1, with what two other sizes cost.
- **A consequence.** The head of an answer is read into the same buffer and has to fit into it: 64 KiB now, 408 KiB before. An answer with a larger head, or with more than the hundred header lines the library takes, is refused with `http_error` and not tried again. Before, it was tried again like a lost connection.

### 6.8 Against the targets

| Target (`performance.md` §1) | Measured in this phase | |
|---|---|---|
| Memory independent of file size | 256 MiB and 8 GiB with the pool in full use differ by 0.01 MiB on one connection and by 0.02 MiB on eight. The most over the pool in any run: 5.11 MiB, of 8 | **Met** with the buffer of D30. Not met as the engine was first built (section 6.4) |
| Engine memory below 100 MB | One download: 27.8 MiB at most, with sixteen connections in Performance mode. Three downloads at once were not measured: the harness runs one | Not judged yet |
| No unbounded tasks or threads | 7 or 8 threads in every run, 12 with four threads for the sockets. One task for each connection, never more connections than the ceiling | Holds for one download |
| 2–4 progress updates per second | At most four a second for a download with any number of connections: the board coalesces what the workers report (tests of Phase 4A, which pass unchanged) | Holds |
| No corrupted files | The SHA-256 of every file in every test that completes one and in every measured run | Holds |
| Idle CPU, GPU, a stable transfer across a reload | Not in this phase: the harness ends with its download and has no interface | Not measured |

### 6.9 Size, test time, and what was written

| | |
|---|---|
| `dlm-engine.exe`, release | 3,942,912 bytes. It was 4,229,120 at the end of Phase 4A: reqwest is gone, and eleven crates with it |
| The Rust tests | 797 in about a minute: 62 s in the last run of the checks |
| The measurement session | 37 minutes and about 72 GiB written; then 19 minutes and about 38 GiB for the scenarios that were measured again and for Phase 4A's program beside the present one |

**The measurements of this phase wrote about 175 GiB to the drive.** The plan said about 60, and the owner was told about 70 when the question of the buffer was put. Where it went:

| | GiB, about |
|---|---|
| First runs of the measurement script, which showed the question of the memory target | 15 |
| Two comparisons of the buffer with the disk, both stopped because they measured the drive | 40 |
| The memory runs of the comparisons that followed, which have to write | 10 |
| The session of the plan | 72 |
| Five scenarios again after the fix of section 5.7, item 5 | 26 |
| Phase 4A's program beside the present one | 12 |

The two stopped comparisons are what should not have happened: 40 GiB for numbers that could not be used. What came of them is the way of measuring without the disk, which the comparisons of sections 6.6 and 6.7 then used and which wrote nothing. The tests write as well, a few mebibytes for each test that completes a file, and are not in this count. Every measured file was deleted after its run. Free space on C: was about 138 GiB when the measurements of this phase began and is 129 GiB now; what is missing is in the build folder, which holds the programs that were set aside for the comparisons and the builds themselves.

## 7. Known issues

### 7.1 For the owner's decision: the size of the buffer a connection is read into

Decision D30 named 64 KiB and asked for its cost before it is kept. The cost is none in three of the four scenarios at full speed, and about a seventh of the throughput in the fourth. A larger buffer showed no cost there. What was measured (section 6.7; `data/phase-4b/read-buffer/summary.txt`, sections 7 to 9):

| Size | Eight connections, over the pool | One plain connection above 1 GiB/s, nothing written | TLS; eight connections | The largest head of an answer |
|---|---|---|---|---|
| **64 KiB**, as decided and as built | 3.2 MiB | About 14 % slower; 11 to 16 % more processor time for the same bytes | No cost measured | 64 KiB |
| 128 KiB | 3.7 MiB (one run) | No cost seen, in one session of eight rounds | Not measured | 128 KiB |
| 256 KiB | 4.8 MiB (one run) | No cost seen, in the same session | Not measured | 256 KiB |
| As first built | 6.7 to 8.1 MiB: beyond the target of 8 in one run of six, and by 1.6 MiB on four threads | The reference | The reference | 408 KiB |

- **What speaks for 64 KiB:** it is what was decided, it keeps the least memory, and what it costs shows only where one plain connection brings more than 1 GiB/s and nothing holds it up behind: no disk of this machine takes that, and with eight connections or over TLS the cost is not there.
- **What speaks for 128 KiB:** most of the saving, 3.2 of the 3.7 MiB in the runs of that session, and none of the cost that was measured. It also doubles the head of an answer the engine takes. For comparison, as their makers state it: Chromium takes heads of up to 256 KB, curl of up to 300 KB, and Cloudflare passes up to 128 KB of headers; a head of even 64 KiB is far from what a file server usually sends.
- **What is not known:** whether 128 KiB is free of cost in the three other scenarios, where it was not run, and anything about a real network. All of this is the loopback interface of one machine in use, where two sessions of ten rounds gave 1.10 and 0.87 for the same two programs.

**I recommend 128 KiB.** It is one number in `crates/network-manager/src/wire.rs` and one in the test that holds it. If the owner says so I change both, run the tests, measure `net`, `held`, `held-8`, `held-large-8` and `tls-8-4t` again, and bring this report and the documents into line. If the owner keeps 64 KiB, nothing changes and Phase 10 looks at the number again with the others.

### 7.2 For the owner to know

None of these needs a decision now.

1. **The measurements wrote about 175 GiB to the drive**, where the plan said 60 (section 6.9).
2. **Two numbers I chose** (section 1.3, item 2): the share of a processor above which the controller adds no connection, 0.25, 0.50 and 1.00 by mode, and the available memory below which it adds none, a twentieth. The first one matters on this machine: in these runs a download at more than about 350 MiB/s used more than half a processor, so in Balanced it stays on one connection whatever else is true. At that speed it does not need a second. On a slow machine the same rule could hold back a download that would gain from one; that is for Phase 10 to look at.
3. **exFAT and FAT32 were not tried on a real volume.** No stick was offered (D27). The fallback to one connection is tested with injected faults only.
4. **The desktop program on this machine is the build of 2026-12-02, 13:49.** It was running, so the build of these sources went into another folder for the audit (section 5.4). The audit shows that none of the five new calls to Windows is in the new build, and the program's own 42 tests pass on these sources. `pnpm build`, after the program is quit, puts the new build in its place.
5. **The engine counts its connections by their permits.** "Connections opened" and "at once" in a report are never less than a server saw, and more by every connection that was refused or given up before it was opened. Counting sockets was tried and taken back: the check that no server ever saw more than the engine accounts for needs the engine's number as an upper bound, and a server notices a closed connection late.
6. **A server that resets connections beyond its cap costs a download more than one that refuses them or answers `429`.** A reset is a failure like any other, so the controller halves what the download aims at, down to one, before it finds its way up again. Shown by test; the file is correct and the cap is never passed. For Phase 10.
7. **The last few mebibytes of a file come over fewer connections.** A part smaller than twice the smallest segment, 4 MiB, is not split. That is the design; it shows in short downloads.
8. **Which synchronised folders are recognised** (section 1.3, item 9), and that only OneDrive's could be tried against the real client.
9. **Numbers of different days cannot be compared on this machine** (section 6.6). A report that compares two versions has to run both in the same hour, and the script can do that now.
10. **A test of Phase 4A was made reliable by a change to the test server**, not to the test (section 5.7, item 1).
11. **Linux and macOS: not built, not run. CI: not run.** As before.

### 7.3 Other known issues

- **The first judgement of an added connection can be too kind.** It is compared with an epoch in which the first connection was still gathering speed (section 5.8). On a real path a second connection may then be kept that brings nothing. It costs one connection, never a wrong file. For Phase 10, with the controller's numbers; a first epoch that does not count would be one way.
- **While a file is given its length for a second connection, the supervisor of the download waits for the writer.** If the disk stands still at that moment, nothing is decided until it moves again, and a request to stop the download is carried out only then. The connections themselves stop reading at once.
- **An answer the HTTP library cannot read** as HTTP is still tried again like a lost connection, until the attempts are used up. Only the head that is too large fails at once. `http_error` is a borrowed code for it; a code of its own would be a change to the vocabulary of `ipc-protocol`.
- **Cool-downs and hold-downs only grow** within one download. The design names no way back, and none was built.
- **What a host has shown is kept in memory for the life of the engine.** The harness runs one download and ends, so it starts with no memory each time.
- **Not enforced yet:** the ceiling on active downloads (Phase 6, with the queues), and the speed limiter, whose share of an epoch the controller is always told as zero.
- **On Linux and macOS a volume says nothing** about sparse files to the engine: the calls of D26 are Windows'. A download there relies on the watch for writes that zero-fill. Not run.
- **The test server with several threads can count one connection too many at a moment**, and the measurement script allows for that. With one thread its count is exact. In this session no run needed the allowance.
- **Numbers from this machine wobble.** Two sessions of ten rounds gave 1.10 and 0.87 for the same two programs (section 6.7). A difference of less than about a tenth between two versions cannot be shown here while the machine is in use.
- Carried from Phase 4A and unchanged: proxy settings are ignored (4D); the origin mark exists on Windows only; no revocation check; a download that stops cannot be taken up again (4C).

## 8. Remaining tasks

### 8.1 The exit criteria of the plan

| Criterion (plan, §10) | State |
|---|---|
| The steps of section 5 are done and committed locally | Done, with the commit that carries this report |
| Format, lints, all Rust tests, the interface checks, the architecture check and the licence check pass on Windows | Pass (section 5.1) |
| Every test of Phase 4A passes, unchanged in what it asserts | Holds |
| Every case of section 7.2 passes, with the SHA-256 of every completed file | Holds (section 5.2) |
| In no test and no measured run did a server see more connections at once than the ceiling in force | Holds |
| The six scenarios of the controller pass as tests, and S3 and S4 show the same behaviour against a server | Holds (section 6.3) |
| The filesystem rows that can run here have run; every other row is listed as untested | Holds (section 5.6) |
| S2 with eight connections, S3, S4 and S6 are recorded, with their conditions | Recorded (section 6.2) |
| The memory target holds in every measured run, or section 11 has been followed | Both: as first built it did not hold, section 11 was followed, and with the buffer of D30 it holds in every run |
| Every privacy check of section 8 passes | Holds (section 5.3) |
| `dlm-engine.exe` matches its reviewed baseline, and the desktop program's baseline is unchanged | Holds (section 5.4) |
| The phase report is delivered | This document |

### 8.2 To close Phase 4B

1. The owner's review of this report.
2. The choice of section 7.1. If it is 128 KiB: the two numbers, the tests, five scenarios measured again, the documents.

### 8.3 Carried forward

| Item | To |
|---|---|
| CI on three systems; everything about Linux and macOS | When the private repository exists (D8) |
| exFAT and FAT32 on a real volume | When a stick is offered (D27) |
| The controller's numbers: the gain each mode asks for, the two vetoes, hold-downs and cool-downs, the first judgement of an addition, what a reset teaches; the size of the read buffer if it stays as it is | Phase 10 |
| The number of threads for the sockets | Phase 7, when the engine is a process of its own, and Phase 10 |
| Three downloads at once against the memory target of 100 MB; idle processor time | When something runs several downloads and stays running: Phases 4C to 6 |
| A code of its own for an answer that cannot be taken | With the vocabulary of Phase 4C or 5A |
| Proxies | Phase 4D |

### 8.4 Next

The plan of Phase 4C, pause, resume and crash recovery, for the owner's approval. Nothing of it is built before that.

## Data

Under `docs/reports/data/phase-4b/`:

| File | What it holds |
|---|---|
| `engine-runs.csv`, `engine-summary.json` | Every measured run of section 6.2, and the conditions of each part of the session |
| `engine-progress.csv`, `engine-decisions.csv` | For `s3`, `s4` and `large`: the connections and the bytes second by second, and every decision of the controller with the numbers it was made from |
| `engine-server-ceiling.csv` | The server alone |
| `read-buffer/summary.txt`, and the folders beside it | Decision D30: the two comparisons, the rounds of one plain connection, the other sizes |
| `where-it-runs/summary.txt`, `phase-4a-again/` | Section 6.6 |
| `memory-with-eight-connections.txt` | The first runs, which put the question of the memory target |
| `standstill-trace.txt` | Section 5.7, item 5: the measured run and the test before and after |
| `replaced-connection-trace.txt` | Section 5.7, item 4 |
| `second-volume.txt` | Section 5.6: the two tests on drive D: |
| `real-site-check.jsonl` | Section 5.8: every line the harness printed |
| `controller-proof.txt`, `segment-map-and-pool-proof.txt`, `unsafe-rule-proof.txt` | What the tests of the controller, of the map and the pool, and the rule on `unsafe` code reject when they are given something wrong |
