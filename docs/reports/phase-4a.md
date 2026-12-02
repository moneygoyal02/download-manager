# Phase 4A Report — Reliable HTTP and HTTPS Downloads

| | |
|---|---|
| Phase | 4A, as planned in `phase-4a-plan.md` |
| Date | 2026-12-02 |
| State | **Closed on 2026-12-02.** It was delivered with one exit criterion open: the memory target was not met as it was written. The owner decided that, and a question about the referrer, on the same day; section 9 records the answers and what followed. Built and tested on Windows |
| Commits | `9b2602c` to `e1af6e7` on `main`, and the commit that records the owner's review. Local only; nothing is pushed |
| Verified on | Windows 11, this development machine. Linux and macOS: not built, not run. CI: not run |

Everything below was actually run, and every number was actually measured, on the machine and under the conditions stated with it. Where something was not run, it says so.

## Summary

- **What exists.** `dlm-engine download <url> --dir <folder>` downloads a file: one file, over one connection, by HTTP or HTTPS. Behind that command are three new crates: the network layer, the write path, and the coordinator of one download. Every response is checked before a byte of it is written. An interrupted transfer continues from the last byte it received, where the server allows it. A file that changed on the server is fetched again from its first byte. Memory is bounded by a fixed pool of buffers. The finished file is verified by its size, or by a SHA-256 the user supplies, and is moved into place without replacing anything.
- **What does not exist.** More than one connection per download (Phase 4B). Pause, resume after the program has ended, and stored state (Phase 4C). The engine inside the desktop program: that program still cannot download, and its interface did not change (Phases 4C and 5B).
- **Tests.** 568 Rust tests pass. 133 of them run the engine against a server that misbehaves on purpose, and every file they complete has the SHA-256 of what the server generated. The built program passes 28 checks of its own, and its import table matches a baseline that was reviewed entry by entry.
- **The numbers, in short** (section 6; loopback interface, the machine in use). Plain HTTP: 398 MiB/s in the middle run of five, limited by the disk. HTTPS: 344 MiB/s, limited by the test server's own encryption. Processor time: 0.9 s per GiB plain, 1.5 s over TLS. Seven threads. Peak private memory: 20.4 MiB at most, for 2 GiB and for 8 GiB alike. The program is 4.0 MiB.
- **One target is not met as it is written.** `performance.md` says the peak memory of a 256 MiB and of an 8 GiB transfer must differ by less than 8 MiB. They differ by 13.1 MiB: 7.2 against 20.2. The size of the file is not the cause. The pool's buffers are allocated when they are first needed; the short transfer ends before it needs more than five of them, and the long one uses all sixteen. This is stop condition 6 of the plan, so the decision is the owner's (section 7.1).
- **The check against a real site** (decision D20) passed: the file the owner named, 102,651,904 bytes from `cdimage.ubuntu.com`, arrived in 17.2 s with the SHA-256 its publisher states. The engine connected to one address, the source's, and to nothing else (section 5.6).
- **Privacy.** Every check of the plan's section 8.1 passes. Nothing the engine did went anywhere but to the test servers and, once, to the address of D20. No privacy check failed at any point, so stop condition 4 did not arise. While writing this report I found the check on the engine's own record of its connections weaker than the plan's wording, and tightened it; nothing failed under the tighter check either (section 5.3).
- **With the owner:** two decisions, D22 (the memory target, section 7.1) and D23 (where the referrer may travel, section 7.2). And one thing to know about a file in the build folder (section 8.1).

## 1. What was implemented

### 1.1 The parts

| Part | What it does now |
|---|---|
| `network-manager` (new) | The only crate that can open a connection. An address must pass the URL rules first: `http` or `https`, at most 16 KiB, credentials taken out of it and held in memory. A request is a GET or a HEAD and has no body; the type has no other form. One HTTP client per download: HTTP/1.1, no proxy, no cookie store, no automatic redirects, no automatic decoding. Host names are resolved by the crate's own resolver, which applies the address policy of `security.md` §4 to the addresses actually used, by who asked: typed, captured, or redirected. Redirects are followed by hand, ten at most, each target checked like a first address; credentials never go to another origin and never from `https` to `http`. Parsers for `Content-Range`, `Content-Disposition`, validators, `Retry-After` and `Content-Encoding`. The response checks of `download-engine.md` §7. Errors sorted into the codes of §15. gzip and deflate decoding. Certificates checked by rustls against the system's list of authorities together with the built-in one (D19). A record of where a download reached out: every destination a request was sent towards, every address a host name led to, and the address every answer came from |
| `segment-manager` (new) | The write path, without network code. A fixed pool of buffers, a bounded queue, and one writer thread per download that writes at explicit offsets. When no buffer is free the socket is not read, so the sender is slowed by the network itself. Writes carry a generation number, and writes of an older generation are discarded. A file-sink interface that tests can make slow or make fail. The arithmetic of request spans. SHA-256 of a finished file |
| `download-engine` (new) | The coordinator of one download: the first request as the probe, the choice of mode, consecutive spans on one connection or one sequential stream, retries with backoff, `Retry-After`, a fresh start when the source changed, one new walk of the redirects when an address expired, the integrity level, finalisation. File naming and the sanitiser of `security.md` §5. Where the partial file lives. `inspect`, the advisory preflight. Events, with progress at most four times a second |
| `platform-services` (additions) | A file created exclusively and written at offsets; a move that never replaces an existing file, and never follows a link planted at the destination; the origin mark on Windows (`Zone.Identifier` with `ZoneId=3` and nothing else); the application's folder for partial files |
| `ipc-protocol` (additions) | The vocabulary of a download as types: 30 input and transfer error codes, download states, what a waiting download waits for, range support, identity strength, conflict policies, integrity levels. No method and no event was added. The TypeScript types are generated from them |
| `dlm-engine` (new, `apps/engine`) | The harness: `download` and `inspect` from the command line, events as text or as JSON lines, one exit code per kind of outcome. It is a test tool, not the application's command-line client |
| `test-support` (additions) | A content generator that derives every byte from its offset, so any range can be produced and any file verified without storing it. A fault-injection HTTP and HTTPS server, written by hand on TCP so that it can send what a correct server never would and shares no parsing code with the engine. Certificates made in memory. A listener that records anything that reaches it. The server also builds as a program of its own, for the scripts |
| `xtask` | The dependency and source rules extended to the new crates; two new checks (no program is built with a test hook; each library crate builds on its own); the audit of `dlm-engine` with its baseline; libraries that no program may link; lint bans on every way round a certificate check, each proved by a deliberate violation |
| Scripts (Windows) | A test of the built harness, a script that reads its sockets from outside while it downloads, and the measurement script |
| CI workflow | Extended for the engine on all three systems, including the Linux run without a route to the outside and the sandboxed macOS run. Not run: there is no remote repository |

### 1.2 What a download does

| The first response | Mode |
|---|---|
| `206` with a total size | Consecutive ranged requests on one connection until the file is complete. Integrity: `size_verified`, or `hash_verified` when a SHA-256 was supplied and matches |
| `206` without a total | The same, until the server reports the end |
| `200`, or a content encoding | One sequential stream. It cannot be continued: after an interruption it starts from zero |
| Anything else | The error table of `download-engine.md` §15 |

The harness has an exit code for each way a run can end:

| Outcome | Exit code | The file |
|---|---|---|
| Completed | 0 | In place under its final name, with the origin mark |
| Failed | 1 | Nothing under the final name. A partial file that holds data is kept; an empty one is removed |
| A decision is needed: the file exists, the address expired, credentials are required, the disk is full, the source keeps changing, a captured link leads into the local network | 3 | The partial file is kept. In this phase the decision cannot be answered; the run ends and says what is needed |
| The SHA-256 does not match | 4 | Kept as a partial file, never under its name |

Wrong usage is exit code 2. A download that the policy `skip` leaves alone ends with 0. Through the library a download can also be stopped, keeping its partial file; the harness has no way of asking for that before Phase 4C.

### 1.3 Where the build differs from the plan and the design

The plan's twelve approved differences (its §2.3) are built as approved. These came up while building. None changes what the phase is for; items 2, 4 and 10 are the ones worth a second look.

| # | Subject | The plan or the design says | Built | Why |
|---|---|---|---|---|
| 1 | A gzip file that the server also labels as gzip-encoded | Saved as it arrives when its content type is a gzip type | Also when its name ends in `.gz` or `.tgz` | A common server default sends `release.tar.gz` as `application/x-tar` with `Content-Encoding: x-gzip`. Unpacking it would save a different file under the same name, and its published checksum would never match. Browsers keep such a file as it is |
| 2 | A response that fails the range checks after part of the file is on disk | `download-engine.md` §15: retry, "then sequential mode or restart". §10: "ask before discarding partial data" | Nothing of the response is written. The same span is asked for again, twice. Then the download waits for the user with `range_invalid`. It goes on as one stream by itself only while nothing has been kept | The two passages disagree for this case, and I followed the one that never throws data away unasked |
| 3 | A part that runs beyond the requested end | The plan's test table lists it among the answers of which nothing is written | Accepted, and read only up to the requested end | `download-engine.md` §7 says so, and the table's wording was mine and too wide |
| 4 | The value of `Referer` | "The referrer", in the one retry after a `403` | The same one retry, with the value cut down as browsers cut it by default: the whole address of the page for the same origin, the origin alone for another origin, nothing from an `https` page to an `http` download. If that retry is redirected, the cut-down value goes along | It sends less than was approved, never more. A search term in the page's address has no business at a file server. What a redirect to another origin is told is part of the question in section 7.2 |
| 5 | The attempt limit | "A configurable total attempt limit" | Counts failures in a row without progress, 30 by default. Progress resets it. A stream that cannot be continued never has progress, so each of its failures counts | A total would end a long download over a poor connection that is still advancing |
| 6 | A file that keeps changing | Restart in a new generation | Three restarts by itself, then it waits for the user | Without a limit a file that changes every minute would be fetched for ever |
| 7 | A `416` without a size while the total is unknown | Not named | The end of the file, reported as `unverified` | It is how such a server says there is nothing more |
| 8 | An address that delivered data and then answers with a redirect | Not named | Treated as expired: walked again from the original address, once | A signed address that has run out is often answered that way |
| 9 | The stall timeout | 30 s without bytes | Also bounds the wait for the headers of a response | A server that accepts the connection and never answers would otherwise hang the download |
| 10 | Threads of the harness | Asynchronous workers: $\min(4,\ \text{logical cores})$ | One asynchronous thread, and at most eight blocking ones | See below |
| 11 | The policy `skip` | Not in the list of exit codes | State `stopped`, exit code 0 | The user chose it; nothing failed |
| 12 | A download whose handle nobody holds any more | Not named | Stops, keeping its partial file | Nothing should run that nobody can stop |
| 13 | A name that is too long | "Limit the name to 255 bytes, preserving the extension" | A double extension such as `.tar.gz` is kept whole | Cutting it to `.gz` would misname the file |
| 14 | The application's folder for partial files | `%LOCALAPPDATA%\dev.dlm.placeholder\partials` | `%LOCALAPPDATA%\dev.dlm.placeholder\data\partials`, beside the database. The harness reads the identifier from the shell's configuration file when it is built, so the placeholder is still defined in one place | It follows the folder layout of Phase 3 |
| 15 | Options of the harness | The list of the plan's §4.5 | Three more: `--partials-dir`; `--events none`, which prints only the final report; and, in the build for measurements only, `--trust-root` | The scripts need the first two. The third is how the TLS measurement trusts the test server's authority without a certificate ever being written to a file; a plain build refuses the option, and a check keeps the feature out of products |
| 16 | Scripts | `engine-measure.ps1` and `engine-network.ps1` | Also `engine-common.ps1` and `engine-harness-test.ps1` | "A download through the built program" (step 8) needed something that checks exit codes and what is left on disk |
| 17 | Order of commits | One commit per step | Steps 3 and 4, the two halves of `network-manager`, are one commit | The halves do not compile apart |
| 18 | Third-party crates in the engine's graph | 104 on Windows, 102 on Linux, 105 on macOS; 123 with tests | 116, 114 and 117; 136 with tests | Every planned crate is there. The twelve more are crates the workspace already had, which the engine uses through `ipc-protocol` and `platform-services` and for its JSON output; my trial manifest did not contain them. Section 5.5 |
| 19 | Disk writes of the measurements | About 41 GiB | About 45 GiB | The session of the plan wrote 40.75 GiB. Trial runs of the script before it wrote about 4.3 GiB more |

**Item 10, the threads.** The HTTP library hands a finished connection back to its pool from a task of its own. A request that is sent before that task has run finds the pool empty and opens a second connection beside the first. The session therefore lets the runtime run what is waiting before it sends anything. On a runtime with one asynchronous thread that closes the gap completely, which is why the harness has one; the plan's requirement that "the server counts one connection" then holds exactly, and did in every test and every measured run. The engine itself does not depend on it: one test runs a download on a runtime with several threads and gets the same file. On several threads a spare connection stays possible in a rare interleaving. I saw none in 8,000 spans on four threads, and cannot rule one out. This matters for Phase 4B, whose connection permits must count exactly: its plan has to choose between a connector layer of the project's own, which needs two small crates as direct dependencies that are in the graph already as parts of the HTTP library, and using that library one level lower.

Dependencies: all fourteen direct dependencies are in the versions of the plan's §6.1. Nothing was installed.

## 2. Files created

88 files since the commit that recorded the plan's approval (`d348b52`). The complete list is `git diff --stat d348b52 HEAD`; by part:

| Part | Files | What they are |
|---|---:|---|
| `crates/network-manager` | 23 | Its manifest; 21 source files: URL rules, address classes and policy, the resolver and the gate that judges its answers, request, session, redirect walk, response, five header parsers, the response checks, error classes, the decoder, the trust list, the connection record, helpers for tests; one file of integration tests. 5,235 lines of source and 873 of tests |
| `crates/segment-manager` | 7 | Its manifest; pool, writer, file sinks, spans, hashing. 1,334 lines |
| `crates/download-engine` | 22 | Its manifest; 11 source files: coordinator, naming, placement, files, inspect, rate, retry, clock, settings, types. 3,973 lines. Ten files of one integration test program, 4,817 lines |
| `crates/platform-services` | 3 | Files at offsets; the move that never replaces; the origin mark. 751 lines |
| `crates/ipc-protocol` | 1 | The vocabulary of a download |
| `packages/protocol` | 6 | The TypeScript types generated from that vocabulary |
| `apps/engine` | 5 | The harness: its manifest, arguments, the run, the output. 1,618 lines |
| `tests/support` | 7 | Content generator, fault-injection server, its sockets, test certificates, encoders for test bodies, catch-all listener, and the server as a program of its own |
| `scripts` | 4 | The three engine scripts and their shared helpers. 1,044 lines |
| `xtask` | 1 | The import baseline of `dlm-engine` on Windows, with the reason for every entry |
| `docs/reports` | 9 | This report and eight data files it cites |

The commits `9b2602c` to `0af8836` hold 106 files, 86 of them new, with 25,440 lines added and 159 removed. The commit of this report adds this file and the list of third-party packages, and changes 13 of the new files: two source files of `network-manager`, six files of the engine's tests, two scripts, and three data files that were taken again on the final build (sections 5.3 and 5.4).

## 3. Files modified

29, all of which existed before the phase began.

| File | What changed |
|---|---|
| `Cargo.toml`, `Cargo.lock` | Four new members and the dependencies of the plan's §6. The lockfile went from 465 to 528 packages: the four first-party crates and 59 third-party ones. None was removed |
| `clippy.toml` | Bans on every request method but GET and HEAD and on every way of attaching a body; bans on the six calls that accept an invalid certificate or host name or replace the certificate verifier |
| `.github/workflows/ci.yml` | The engine's checks on all three systems: the measurement feature, the audit of `dlm-engine`, the two scripts on Windows, the run without a route to the outside on Linux, the sandboxed run on macOS |
| `crates/ipc-protocol`: `src/error.rs`, `src/lib.rs`, `tests/wire_format.rs` | The input and transfer error codes; the new module; fixed-JSON tests for every new name |
| `crates/platform-services`: `src/lib.rs`, `src/paths.rs` | The new modules; the folder for partial files |
| `packages/protocol`: `src/generated/ErrorCode.ts`, `src/types.ts` | Generated from the Rust types |
| `tests/support`: `Cargo.toml`, `src/lib.rs` | The new modules and their test-only dependencies |
| `xtask`: `baselines/library-dependencies.txt`, `src/binary.rs`, `src/graph.rs`, `src/main.rs`, `src/selftest.rs`, `src/sources.rs`, `src/workspace.rs` | The reviewed third-party crates of the new library crates, with the features each may use; the audit of `dlm-engine`, with the certificate section and the refused libraries; the two new checks; 17 more deliberate violations |
| `xtask/src/process.rs` | In the commit of this report. A build that this tool started and a build by hand were not the same build for cargo, so each rebuilt the cryptography library and everything above it after the other, and the audit examined a program it had just linked anew. Fixed; section 5.4 |
| `README.md` | Status; how to run the harness and the three scripts; the report |
| `docs/roadmap.md` | Status, revision 8, the open decisions D22 and D23, the state of Phase 4A, the platform table and the Definition of Done tracker |
| `docs/download-engine.md` | What the build settled, each passage marked "as built in Phase 4A": the gzip rule, the first spans, what follows a failed check, how a `416` is read, when the pool's buffers are allocated, the limit on restarts, the header timeout, counting connections, the attempt limit, the referrer, the thread count |
| `docs/security.md` | How the ban on certificate bypasses is enforced; the referrer rule; the closed list of what a download sends |
| `docs/architecture.md` | Status; which crates exist; the state of the test layers; what Phase 4A added to each privacy layer |
| `docs/api.md` | The vocabulary types that now exist |
| `docs/performance.md` | Status only: where the engine's first measurements are, and that one target was not met and waits for D22. The target itself is unchanged |
| `docs/phase-4a-plan.md` | Status, and a new section 15 with the exit criteria as they stand and the differences. Sections 1 to 14 are untouched |

Not touched: the desktop program's source and interface, its import baseline, the licence policy, and the nine old drafts in the OneDrive folder.

## 4. Tests executed

All on Windows, on the source of the commit that adds this report. The harness is `target\release\dlm-engine.exe`, 4,230,656 bytes, SHA-256 `9055087bab3e7f22ad0590277e4b8fc8383403a2d183484a0473523ceb907151`, linked at 15:09. The measurements of section 6 and the download of section 5.6 were made an hour earlier with the build of commit `a04071a`, 4,230,144 bytes; the two differ by the change to the connection record that section 5.3 describes.

| Layer | What ran |
|---|---|
| Rust unit and integration tests | `cargo test --workspace`: eleven crates. The harness's tests a second time with its measurement feature, and the shell's a second time in the production configuration |
| Property tests | Twelve, inside that run: the `Content-Range` and `Content-Disposition` parsers and the decoder never panic and never accept what cannot exist; a sanitised name is one valid component on every system, and sanitising it again changes nothing; consecutive spans cover a file exactly once |
| Engine integration | One test program of 140 tests. 133 run the engine against the fault-injection server, over loopback TCP, plain and TLS, IPv4 and IPv6. Seven test the helpers of the tests themselves |
| The same, repeated | Sixty consecutive runs of the 135 tests the program had after step 9, to find tests that fail now and then; twenty consecutive runs of the final 140 |
| Static checks | `cargo fmt --check`; `cargo clippy --workspace --all-targets -- -D warnings`, and again for the harness with its measurement feature; TypeScript type-check; ESLint; Prettier |
| Interface tests | Unchanged from Phase 3, run again: 28 tests |
| Generated types | Regenerated and compared with the committed files |
| Architecture check | Fourteen checks. Every new rule was run against a deliberate violation, except the one that only compiles each crate on its own |
| Built-program audits | The import tables of `dlm-engine`, of the desktop program and of the engine-side test program, each against its reviewed baseline |
| Licence check | Every package of both lockfiles against the policy |
| Harness test | The built `dlm-engine` and the built test server, each in a process of its own: 28 checks of exit codes, files and reports |
| Socket readings | Windows asked, about once a second, which sockets the running harness has, during a download of 25 s |
| Measurements | Fourteen transfers and six ceiling runs (section 6) |
| A real site | One download by hand from the address of decision D20 |

Not run: anything on Linux or macOS; the CI workflow, and with it the run without a route to the outside and the sandboxed run; a complete network capture, which needs elevation. The desktop program's smoke test and isolation self-test were not repeated; section 7.3, item 4, says why.

## 5. Test results

### 5.1 Checks

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Clean, and clean again for the harness with its measurement feature. This is also where the restrictions are enforced: no socket and no name lookup outside the two listed files, no request but GET and HEAD, no request body, no way round a certificate check, no starting of programs, no `unsafe`, no unfinished code |
| Rust tests, `cargo test --workspace` | **568 passed, 0 failed.** `dlm-desktop` 42, `dlm-engine` 23, `download-engine` 195 (55 unit, 140 in the integration program), `ipc-protocol` 21, `network-manager` 118 (96 unit, 22 integration), `platform-services` 32, `segment-manager` 20, `service-host` 17, `storage` 13, `test-support` 37, `xtask` 50. Phase 3 ended with 146 |
| The harness's tests with its measurement feature | 23 passed |
| The shell's tests in the production configuration | 42 passed |
| The engine's test program, repeated | Sixty consecutive runs of the 135 tests it had after step 9: all 8,100 executions passed, in 386 s. Twenty consecutive runs of the final 140: all 2,800 passed, in 136 s |
| Interface tests, type-check, ESLint, Prettier | 28 tests passed in 4 files; clean |
| `cargo xtask check-types` | The 26 generated files are up to date |
| `cargo xtask check-architecture` | **14 checks pass**, with 25 deliberate violations of the lint rules compiled and refused |
| `cargo xtask audit-binary engine` | Passes (section 5.4) |
| `cargo xtask audit-binary desktop` | Passes against its **unchanged** baseline: 26 libraries, no networking library and no networking function |
| `cargo xtask audit-binary engine-tests` | Passes: 14 libraries, no networking |
| `cargo xtask licenses` | Passes: every package meets the policy (section 5.5) |
| Harness test, `scripts\engine-harness-test.ps1 -Profile release` | **28 of 28 checks pass** (`data/phase-4a/engine-harness-test.txt`) |
| Socket readings, `scripts\engine-network.ps1 -Profile release` | **9 of 9 checks pass** (section 5.3) |
| Linux, macOS, CI | Not run |

The fourteen architecture checks. Checks 3 and 4 are new. Checks 6 to 8 look at the desktop program alone, which did not change.

| # | Check | What it looked at |
|---|---|---|
| 1 | First-party crates depend on each other only as the architecture allows | 11 crates. New: no crate that handles file content can reach `storage` |
| 2 | Library crates are built from reviewed third-party crates only | 8 crates, 183 third-party crates, every feature, every platform. Network-capable libraries are in `network-manager` and nowhere else: `hyper`, `hyper-util`, `mio`, `reqwest`, `rustls`, `schannel`, `security-framework`, `socket2`, `tokio-rustls` |
| 3 | No program is built with test hooks | `dlm-desktop` and `dlm-engine`: neither is built from the test helpers, or with a feature that exists for tests |
| 4 | Each library crate builds on its own | 7 crates |
| 5 | No telemetry, analytics or crash-upload package in either lockfile | 483 Rust and 417 JavaScript package names |
| 6 | Network-capable libraries in the desktop shell are the recorded ones | Unchanged: `tokio`, `mio` and `socket2` on Windows and macOS, six more on Linux |
| 7 | The shell's window is granted the bridge and nothing else | Unchanged |
| 8 | The WebView is created in one place and started without a route to the network | Unchanged |
| 9 | Platform conditions stay inside `platform-services` and the shell's platform module | 114 Rust files, 35 conditions |
| 10 | Lint exceptions are exactly the listed ones | Three files: the resolver of `network-manager`, the one place where a host name is looked up; the loopback sockets of the test server; the development tool, which starts cargo |
| 11 | Interface code uses no network API and names no remote address | 48 files: the six new generated type files among them |
| 12 | Tests keep their files inside the build folder | 106 Rust files |
| 13 | Temporary names appear only where they are expected | The display name, the identifier and the codename |
| 14 | The restrictions reject each violation they are meant to reject | 25 violations compiled in a scratch crate and refused, where Phase 3 had 8. The 17 new ones: four ways of opening a socket or looking up a name through the runtime; seven ways of building a request that is no GET or HEAD, or that has a body; six ways round a certificate check |

What the harness test covers, in the built program: a download completes with exit code 0, and the file has the SHA-256 of what the server generated; the final report names the outcome, the size and the integrity level; the harness reached out to the test server and to nothing else; the folder holds the finished file and nothing else; a matching checksum gives `hash_verified`; redirects are followed; a checksum that does not match exits with 4 and leaves the file under its partial name; a missing file exits with 1 and leaves nothing behind; eleven redirects, a reset with no retries allowed, a file larger than `--max-bytes` and a destination that does not exist each exit with 1 and their code; a request for credentials exits with 3; an existing file exits with 3 and is left as it was, with `skip` it exits with 0 and nothing is downloaded, with `rename` the new file gets a number; four kinds of wrong command line exit with 2 and print the usage, `--trust-root` in a plain build among them; `inspect` reports name and size; and over all of it the server received 43 requests, every one a GET or a HEAD without a body.

### 5.2 The cases of the plan

The plan's section 7.2 lists the cases of `architecture.md` §13 that one connection can show. All pass. A case counts as passed only if the outcome is the stated one and, where a file is completed, its SHA-256 equals the generator's.

| Case | What the tests show | Tests |
|---|---|---|
| Range | With a total: complete on one connection in several spans, and the server counted one connection. Total unknown: followed until the server reports the end. Smaller than the first span, exactly one span, and empty in each way a server can say so: complete after one response | 18 in `transfer.rs`, among them a file of 32 MiB with the settings a product build starts with, IPv6, a host name resolved by the engine's own resolver, a server that closes after every answer, and four downloads at the same time |
| No range | A `200` becomes one sequential stream, marked as not resumable. No length at all: complete, integrity `unverified` | 3 |
| Ignored range | A claim of `Accept-Ranges` changes nothing | 1 |
| Wrong `Content-Range` | At the start: nothing written, the file fetched as one stream, or `range_invalid` from a server that answers everything with a part. In the middle: nothing written, asked again, then left to the user. A part that runs beyond the request is cut at the requested end | 5. Items 2 and 3 of section 1.3 |
| Short body | Continued from the last byte written, with no byte missing or doubled; a stream that cannot be continued starts over. Bytes beyond the declared length are not taken | 4 |
| Resets | At several offsets, each continued on a new connection; before any byte of the answer; refused connections and a name that does not resolve are retried with growing waits and fail at the limit with the last error | 8, with the attempt-limit rules |
| Stalls | Noticed at the stall timeout, the connection replaced, the file complete; a server that never answers is given up | 2. These wait for real, under a second each |
| Throttling | Followed at the server's pace, and the pool never grows past its size. A slow disk, injected, holds the download back from the other side without more memory | 2 |
| `429` and `503` | `Retry-After` obeyed in seconds and as a date, capped at one hour; the ordinary waits without it | 4 |
| Other statuses | `404` and `410` fail after one request; `403` after one, or after one retry with the referrer; `401` waits for the user, and credentials in the address open the file; `500`, `502`, `504` are retried; other statuses fail with their number, `408` is retried | 8 |
| Changing ETag | New content between two spans: fetched again from the first byte in a new generation, and the file equals the new content exactly. A tag of its own per answer with the same size and date: continues, identity drops to weak. A `200` to a later span: its body is not read | 8 in `source.rs`, with a change of size alone, a change without a strong tag, and a file that keeps changing |
| Expiring URL | A `403` or `410` after bytes arrived: the redirects are walked again from the original address once, then the transfer continues, or the run ends needing a decision with the partial file kept | 3, and a `404` in the middle |
| Redirects | All five statuses with relative targets, later spans go to the final address; ten hops are followed and eleven are not; a loop; no usable target; another scheme; a public host redirecting into the local network; link-local addresses refused before anything is sent; credentials not sent to another origin, and a redirect from `https` to `http` refused while they are in use | 15 in `redirects.rs` |
| Missing HEAD | `405`, `403`, `501` or no size: `inspect` falls back to a GET for one byte and reports what the server claims and what it does, apart | 9 in `inspect.rs` |
| Forced content encoding | gzip and deflate undone and saved as one stream; a part that arrives encoded is thrown away; Brotli fails before anything is written; a damaged or cut encoded body never becomes a file | 6 |
| Bad certificates | Self-signed, expired, for another host, from an unknown authority: `tls_error` after exactly one attempt, no retry, no wait, nothing written, and the server never saw a request. A valid chain completes with TLS 1.2 alone, TLS 1.3 alone and both | 3 |
| Further cases | Every form of `Content-Disposition`, traversal attempts, reserved device names, disguised extensions; an existing destination under each conflict policy; a destination that appears during the transfer; a destination in a synchronised folder; a full disk, a refused write, a failed sync and a disk that fails on the last bytes, all injected; a matching and a mismatching SHA-256; the size cap; a stop in mid-transfer, while waiting, and by dropping the handle | 26 in `destination.rs` |

Repeating the test program before the measurements found two tests that failed now and then. Both were assumptions of the tests about timing, not faults of the engine. One read the server's counter of failed handshakes a moment before the server had counted. The other expected one connection after a `200` whose body the engine does not read; whether the HTTP library can reuse that connection depends on whether the rest of a small body had already arrived, so the count is one or two, and the test now says so. After those two corrections came the sixty clean runs.

### 5.3 Privacy checks

The checks of the plan's section 8.1, in its order.

| Layer | Check | Result |
|---|---|---|
| 1 Restrictions | Only `network-manager` can open a connection | Holds. The lint is clean in every crate; the exceptions are exactly the two new named files and the development tool's (check 10); each ban is proved by a refused violation (check 14) |
| 1 | No upload can be written | Holds. The request type has two forms, GET and HEAD, and no field for a body. The HTTP client is private to its crate. Inside the crate the seven ways of writing another request are refused by lint, each proved |
| 1 | `unsafe` stays forbidden in every crate | Holds. Phase 4A needed none, the file and origin-mark code included |
| 1 | File content cannot reach the database | Holds. No engine crate depends on `storage`, and a test hands the rule such a dependency and requires the refusal |
| 2 Dependency graph | `network-manager` is the only library crate with a network library | Holds (check 2). Every other crate is judged with that crate's subtree left out, and each is compiled on its own (check 4) |
| 2 | The reviewed lists | 183 third-party crates are recorded for the eight library crates, with the features of `tokio` and `windows-sys` that each may use |
| 2 | Test code stays out of products | Holds (check 3) |
| 3 Built program | What `dlm-engine.exe` imports | Matches its baseline; the system's HTTP stacks are absent. The desktop program's baseline is unchanged (section 5.4) |
| 4 Runtime | Method check | In every test and in both scripts the servers received nothing but GET and HEAD requests without a body. The test server fails a test by itself if it saw anything else, even when the test forgets to ask |
| 4 | Connection record | Compared with the test servers in 130 of the 133 tests that run the engine. The other three get no record back, because the handle is dropped or a preflight fails; they check at the server what arrived. See below |
| 4 | Headers | Every request the servers received carried `Host`, `Accept: */*`, `Accept-Encoding: identity` and `User-Agent: dlm/0.1.0`, and beyond those only `Range`, `If-Range`, `Authorization` and `Referer`, each only when the table of the plan's section 4.2 says so. A server that set a cookie with every answer got none back |
| 4 | Canary values | The address and the credentials of a download arrived at its source with every request. The name the user chose, the destination folder, the user's and the machine's name and the path of the user's profile appeared in nothing that was sent. A second listener heard nothing. What the engine reports about itself, for logs and for an interface, contains neither the password nor the query string |
| 4 | A third party | A source that redirects the download to another origin: that origin received the request for its own address and six headers, and nothing else. No credentials in any form, nothing of the address the download started from, no file name. One of the six is the referrer, because the source had demanded it and the request that carried it was the one redirected: cut down, as for any other origin, to the origin of the page the link was found on. The test now asserts every line that arrived. Section 7.2 asks whether that is wanted |
| 4 | No side connection while a certificate is checked | A certificate that names a revocation list, a revocation responder and an issuer address, all pointing at a second listener. Accepted in one run and refused, as expired, in another: the listener heard nothing either time |
| 4 | Credentials stay with their origin | Holds, in the redirect tests of section 5.2 |
| 4 | Nothing else is written | While it runs, a download has exactly one file, its partial file; at the end exactly one, the final file. Nothing of it appears in the system's temporary folder or in the folder the program was started in. A destination in a synchronised folder never holds the partial file |
| 4 | The built program | Windows was asked 24 times in 25 s which sockets the running harness had. Every reading showed one connection, to the test server. No listening socket and no datagram socket in any reading. What the engine wrote down agrees with what Windows showed (`data/phase-4a/engine-network.json`) |

**The connection record, tightened with this report.** The plan says that every engine test asserts that the addresses the engine connected to are exactly the test server's. When I compared that sentence with the test code for this report, two things fell short of it.

1. The engine's record has three parts: the destinations it was asked for, the addresses host names led to, and the addresses answers came from. A connection that was opened and never answered is not in the third part, since nothing answered, and the common check did not compare the first part, because that part also listed destinations the address rules had refused and nothing was sent to. So a connection to an address written into a URL, tried and never answered, would have passed the check unseen.
2. Twelve of the 133 tests that run the engine did not make the comparison. They checked something narrower, such as that no request had arrived at the server.

Both are corrected in the commit of this report. The record now lists a destination only when a request is really sent towards it, so a refused address is no longer in it and a silent one still is; an IPv6 address is written so that it reads back as an address. The common check compares all three parts. Nine of the twelve tests now make it; the other three receive no record to compare. Five new tests check the check: one hands it a record it must accept, four a record of each kind it must reject. The two scripts compare the first part as well.

Nothing failed under the tighter check: no test had in fact reached out to anything it should not have. I report it because the check was weaker than the plan said, not because anything leaked.

**What the plan's section 8.2 said this phase cannot verify, as it stands:**

- A reading of the sockets about once a second can miss a connection shorter than that. A complete capture needs an elevated trace, which was not run.
- The Linux run without a route to the outside and the sandboxed macOS run are in the workflow file and have never been executed.
- What a name lookup sends is decided by the operating system and the user's network settings. In the download of section 5.6 Windows looked up one name, the source's.
- The scan of the database for file content has nothing to scan before Phase 4C. The engine crates cannot reach the database at all.

### 5.4 What the built harness imports

`dlm-engine.exe` is linked against 17 system libraries (`data/phase-4a/engine-audit.txt`, and the baseline with its reasons in `xtask/baselines/imports/engine.windows-x86_64.txt`).

| Section of the baseline | Imports | What they are |
|---|---|---|
| Networking | 18 functions of `ws2_32.dll` | Creating a socket, connecting, sending, receiving, options, closing, and `getaddrinfo`, which is reached from the one permitted place. **`listen` and `accept` are not imported**: no socket of this program can receive a connection. `bind` is there because the HTTP library gives an outgoing socket a local port before it connects |
| Certificates | 14 functions of `crypt32.dll` | Seven read the user's and the system's list of trusted authorities, for decision D19. Seven belong to Windows' own certificate verifier, which the HTTP library links for clients that are given no TLS set-up. The engine always gives its own, so that code never runs; the test of section 5.3 shows that nothing is contacted while a certificate is checked |
| Starting a program | None | |
| Loading code at run time | `GetProcAddress`, `LoadLibraryA` | Rust's standard library looks up optional Windows functions |

Eight libraries are refused for every program of this project, whatever a baseline says: Windows' own HTTP stacks (`winhttp`, `wininet`, `urlmon`, `httpapi`, `webservices`, `websocket`, `msquic`) and `cryptnet`, with which Windows fetches certificates and revocation lists. A connection through one of them would pass by the engine's address rules and its record. None is linked.

The desktop program was rebuilt (`pnpm build`). It is 11,567,616 bytes, 2,560 more than at the end of Phase 3: its own source did not change, but two crates it is built from did, `ipc-protocol` and `platform-services`. It passes its audit against the baseline of Phase 3 without a change: 26 libraries, no networking library, no networking function.

**A build is now the same build whoever asks for it.** While preparing this report I noticed that the harness had a new link time after every audit. Cargo tells a program it runs where that program's manifest is, in an environment variable. The development tool passed that on to the cargo it starts, the cryptography library's build script watches that variable, and so a build through the tool and a build by hand each looked changed to the other: the library and everything above it were compiled again, and the harness linked again. The audit therefore examined a fresh link of the right source, never the file that had been measured. Nothing was wrong with what it found. It is fixed in the tool, which no longer passes on what cargo says about the tool itself. Checked: build by hand, audit, build by hand again, and the file kept its hash and its time. All results in this section are for the file named in section 4.

### 5.5 Dependencies and licences

| | Packages | Shipped | Build-time | Development | Not built |
|---|---:|---:|---:|---:|---:|
| Rust | 517 | 342 at most | 68 | 28 | 79 |
| JavaScript | 367 | 5 | — | 362 | — |

- Every package meets the policy, and none waits for a decision. The full list, from the resolved graphs, is `data/phase-4a/third-party-packages.md`.
- The lockfile gained 59 third-party packages and lost none. 20 are shipped: the TLS library and what it needs, among them `ring`, `rustls`, `rustls-webpki`, `rustls-native-certs` and the built-in list of authorities, `webpki-roots`; and two small ones, `httpdate` for dates in headers and `unicode-normalization` for file names. 23 are for tests only: test certificates, their parsers, and property tests. 16 are never built on any system this project builds for.
- 23 packages that were already in the lockfile are now shipped: the HTTP library and its parts, which were listed before only for a part of the desktop framework that this project does not use, and SHA-256, which had been needed only at build time.
- Licences of the 20 new shipped packages: MIT or Apache-2.0 in their usual combinations for 13; ISC for `rustls-webpki` and `untrusted`; Apache-2.0 and ISC for `ring`; BSD-3-Clause for `subtle`; MIT or Apache-2.0 together with Unicode-3.0 for `unicode-normalization`; MIT for `schannel`; and CDLA-Permissive-2.0 for `webpki-roots`, which the owner accepted with D19. A second package under that licence, `webpki-root-certs`, is in the lockfile and is never built.
- `option-ext`, under MPL-2.0 and accepted unmodified by D16, is now part of the harness as well as of the desktop program, through `platform-services`.
- All fourteen direct dependencies are in the versions of the plan. One crate behind them differs from the planned graph: my trial had resolved `http` 1.6.0 as a second version beside the 1.5.0 that was already locked; the real lockfile kept the one it had.
- Third-party crates in the engine's own graph, counted as the plan counted them: 116 on Windows, 114 on Linux, 117 on macOS, and 136 on Windows with tests, where the plan said 104, 102, 105 and 123. Every planned crate is there. The twelve more were in the workspace before the phase: `serde` with its two parts, `serde_json`, `memchr`, `zmij`, `thiserror` with its macro, `directories`, `dirs-sys`, `option-ext` and `tracing-attributes`. The engine has them through `ipc-protocol`, through `platform-services` and for its own JSON output, and the manifest I counted from did not contain those.
- No second TLS library, no HTTP/2 library: the graph contains neither `aws-lc`, nor OpenSSL, nor `h2`.
- "At most", as in Phase 3: the tool reads cargo's merged graph and counts some build-time packages as shipped. The notices would list more than is needed, never less.

### 5.6 The check against a real site

Decision D20: one download by hand from the address the owner named. It ran once, at about 14:15, with the plain release build and no option that a user would not have.

```text
dlm-engine download https://cdimage.ubuntu.com/ubuntu-mini-iso/releases/noble/release/ubuntu-mini-iso-24.04.5-mini-iso-amd64.iso
           --dir target\tmp\d20-real-site --events json
           --sha256 d528bd5a55e287430cf2848a3e2a1799fb4c9737e1b2737c0d55913b65cda3cb
```

| | |
|---|---|
| Outcome | Exit code 0, `completed`. Nothing on standard error |
| File | 102,651,904 bytes in 17.2 s: 5.7 MiB/s on average, and 7.0 to 7.5 MiB/s once under way |
| Integrity | `hash_verified`: the SHA-256 of the file is the one given on the command line. Windows' own `Get-FileHash` gives the same value |
| The published value | I did not fetch it from this machine, which would have been a second connection. It comes from a web search that cites the publisher's `SHA256SUMS` file and two mirrors |
| How it went | Ranged, identity `strong`, 4 requests, no retry, no fresh start, 2 of the 16 buffers used |
| Asked for | `cdimage.ubuntu.com:443` |
| The name led to | `91.189.91.124`, `185.125.190.40`, `185.125.190.37` |
| Connected to | **`91.189.91.124:443`, and nothing else** |
| Certificate | Accepted by rustls against 112 built-in authorities and 47 from the system's lists |
| On disk | One file in the folder. It carries the mark of a downloaded file, `ZoneId=3`, and nothing about its source |
| Afterwards | The file was deleted. The events are kept in `data/phase-4a/real-site-check.jsonl` |

This is one download from one site on one day. It shows that a transfer works across the internet with a certificate from a public authority. It says nothing about throughput in general.

## 6. Performance measurements

These are measurements of one connection on the loopback interface, taken while the machine was in use. They show what the engine itself costs per byte and how much memory it holds. They say nothing about speed over a real connection, where the network is the limit, and nothing about more than one connection, which does not exist yet.

### 6.1 Conditions

| | |
|---|---|
| When | 2026-12-02, 14:02 to 14:06 for the transfers and 14:09 for the server's ceiling, local time |
| Program | Release build (optimised, link-time optimisation, symbols stripped) of commit `a04071a`: `dlm-engine.exe`, 4,230,144 bytes. For the TLS runs, the same source built with the measurement feature, which can be told to trust the test server's authority for one run. Not signed |
| Test server | The fault-injection server as a release program of its own, so that what it costs is not counted as the engine's |
| Machine | Windows 11 Pro Insider Preview 10.0.26340; 12th Gen Intel Core i5-12500H, 16 logical processors; 31.7 GiB of memory; on mains power |
| Connection | The loopback interface |
| Disk | Drive C:, NTFS, the drive the system runs from; 145.4 GiB free |
| What else was running | **The machine was in use.** Its total processor load during the runs was between 24 % and 49 %. No antivirus exclusion was added, so every file was written under the installed real-time protection |
| Settings | The defaults a product build starts with: a pool of 16 buffers of 1 MiB; spans from 1 MiB to 256 MiB |

How it was measured (`scripts/engine-measure.ps1`):

- **Time** is taken by the harness itself, from the start of the download to its end: connecting, the transfer, the sync of the file to the disk, the move into place and the origin mark. Starting and ending the process are outside it.
- **Processor time** and **memory** are the process's own counters, read from Windows after it has exited. Memory is given as peak private bytes, the most the process had committed for itself at any moment, and as peak working set.

$$\text{CPU seconds per GiB} = \frac{t_{user} + t_{kernel}}{\text{bytes} / 2^{30}}$$

- **Threads** are counted five times a second while the process runs; the table gives the most that were seen.
- **Bytes written** are everything the process wrote, to the file and to anything else.
- Every file was compared with the SHA-256 of what the server generated, then deleted before the next run.

### 6.2 Transfers

Lowest, middle and highest run of each scenario.

| Scenario | Runs | MiB/s | CPU seconds per GiB | Peak private memory, MiB | Peak working set, MiB | Buffers in use at most, of 16 | Requests |
|---|---:|---|---|---|---|---|---|
| 256 MiB, plain HTTP | 3 | 460 / 500 / 574 | 0.88 / 1.00 / 1.06 | 6.42 / 7.16 / 9.16 | 15.1 / 15.7 / 17.0 | 3, 3, 5 | 93 to 116 |
| 2 GiB, plain HTTP (S2, one connection) | 5 | 274 / 398 / 706 | 0.77 / 0.88 / 1.02 | 16.20 / 19.85 / 20.36 | 24.9 / 28.8 / 29.5 | 12, 16, 16, 16, 16 | 105 to 126 |
| 2 GiB, HTTPS (S2 over TLS) | 3 | 329 / 344 / 347 | 1.46 / 1.48 / 1.56 | 8.19 / 8.36 / 8.67 | 17.6 / 18.1 / 18.4 | 3, 4, 4 | 133 to 159 |
| 8 GiB, plain HTTP (S6) | 3 | 345 / 384 / 394 | 0.76 / 0.85 / 0.97 | 20.21 / 20.22 / 20.23 | 29.3 / 29.3 / 29.5 | 16, 16, 16 | 107 to 167 |

In all 14 runs:

| | |
|---|---|
| Hash | The SHA-256 of the file equalled the generator's. Integrity as the engine reported it: `size_verified` |
| Connections | One, counted by the server |
| Retries | None |
| Threads | 7 at most |
| Bytes written | The size of the file and between 777 and 851 bytes more: the origin mark and the final report. Written over size: 1.00000 |
| Write operations | One for each mebibyte, and two or three more: 258 for 256 MiB, 2,050 or 2,051 for 2 GiB, 8,194 or 8,195 for 8 GiB |
| Processor time by kind | Plain, in the 2 GiB and 8 GiB runs: 0.13 to 0.30 s per GiB in user mode and 0.60 to 0.81 s in kernel mode. TLS: 0.60 to 0.64 s in user mode and 0.82 to 0.91 s in kernel mode. In the 256 MiB runs the fixed cost of starting the program weighs more, which is why they show 1.0 s per GiB |
| Share of one processor core during the transfer | Plain 2 GiB: 25 % to 53 %. TLS: 50 %. 8 GiB: 29 % to 36 % |

What the test server can deliver, read by a client that throws everything away (2 GiB, three runs each):

| | MiB/s, lowest / middle / highest | Server's processor time | The discarding client's |
|---|---|---|---|
| Plain HTTP | 1,447 / 1,551 / 1,645 | 1.09 to 1.34 s | 0.22 to 0.23 s |
| HTTPS | 401 / 434 / 548 | 2.47 to 3.64 s | 1.17 to 1.56 s |

### 6.3 What limits each number

- **Plain HTTP is limited by the disk.** The server can send four times faster than the engine saved. In four of the five 2 GiB runs and in all three 8 GiB runs the pool was in full use, which means the writer was the slow side and the socket was made to wait. The first 2 GiB run, at 706 MiB/s with 12 buffers, went mostly into the system's write cache; the later ones, between 274 and 503 MiB/s, waited for the disk. The time includes the final sync, as it must: a download is not finished while its bytes are only in a cache.
- **HTTPS is limited by the test server.** The engine reached 329 to 347 MiB/s where the server delivers 401 to 548 MiB/s to a client that does nothing with the bytes, and the pool held three or four buffers, so the disk was waiting for the network. These runs say more about the test server's encryption than about the engine.
- **Where the processor time goes.** Most of it is the operating system's: receiving from the socket and writing to the file. The engine's own share, in user mode, is about 0.2 s per GiB plain. TLS adds about 0.4 s per GiB of decryption. As the design says, each byte is copied once in user space, from the HTTP library's chunk into a pooled buffer.
- **Requests.** A fast transfer begins with a run of 1 MiB requests, because the rate is first known after a quarter of a second. That is why a 2 GiB file took over a hundred requests where about ten would do at the longest span. On the loopback interface a request costs almost nothing; the download of section 5.6 needed four. Phase 10 tunes this.
- **The spread** between runs is the machine in use and the state of the write cache. I report the range, not only the middle.

### 6.4 Against the targets

| Target (`performance.md` §1) | Result |
|---|---|
| Memory independent of file size: peak engine memory for a 256 MiB and an 8 GiB transfer differs by less than 8 MiB | **Not met as written.** Peak private memory 7.16 MiB against 20.22 MiB, the middle of three runs each: $\lvert 20.22 - 7.16 \rvert = 13.06\ \text{MiB}$. By working set it is 13.7 MiB. Section 7.1 |
| The same question asked of two transfers that both fill the pool | 2 GiB: 19.82 to 20.36 MiB in the four runs with 16 buffers in use. 8 GiB: 20.21 to 20.23 MiB. Four times the size, and less than 0.5 MiB apart |
| Bounded memory whatever the file size | Holds in every run: peak private memory is about 4 MiB and one more for each buffer in use, 20.36 MiB at the most. Peak private memory less the buffers in use was 3.4 to 4.4 MiB in the eleven plain runs and 4.4 to 5.2 MiB over TLS |
| Engine memory below 100 MB with three active downloads | Not measured: the harness runs one download and exits. One download: 20.4 MiB private at its peak, 29.5 MiB of working set. Three pools in full use would be 48 MiB of buffers |
| No unbounded tasks or threads | One download: 7 threads at most. The case of a thousand queued downloads belongs to Phase 6 |
| No corrupted files | Every completed file in every test, in all 14 measured runs and in the download from a real site had the expected SHA-256 |
| Idle processor use, progress rate, start-up, the cost of a checkpoint | Not applicable to a program that downloads one file and exits. They come with the engine as a running service in Phases 4C and 5 |

### 6.5 Build, size and test time

| What | Measured |
|---|---|
| Release build of `dlm-engine` from nothing, with every crate already downloaded | 67.8 s, in a scratch build folder that was removed afterwards. 345 MiB of build output |
| Release build of `dlm-engine` after a change to `network-manager` | 19.7 s |
| Release build of the desktop program (`pnpm build`) | 170 s |
| `cargo test --workspace`, already built | 21 s in the last run, of which the test programs themselves take 15 s. The engine's 140 tests take 6.4 s |
| `cargo xtask check-architecture` | 9 to 12 s |
| `dlm-engine.exe` | 4,230,656 bytes as delivered, 4,230,144 as measured. Not signed, no installer |
| `dlm-desktop.exe` | 11,567,616 bytes |
| Build output, `target` | 9.4 GiB: debug 7.7 GiB, release 1.7 GiB. It was 5.0 GiB before the phase |
| Cargo's crate cache | 825 MiB, as when the plan was written: nothing was downloaded during the phase |
| Free space on C: | 152.8 GiB after the phase |

## 7. Known issues

### 7.1 For the owner's decision: the memory target (D22)

**The facts.** `performance.md` §1 defines "memory independent of file size" as: the peak engine memory of a 256 MiB and of an 8 GiB transfer differs by less than 8 MiB. Measured: 7.16 MiB and 20.22 MiB, 13.06 MiB apart. The target is not met as it is written, and meeting it is an exit criterion of this phase.

**The cause.** The pool has 16 buffers of 1 MiB, and the engine allocates each one the first time it is needed and keeps it until the download ends. How many are needed depends on whether the disk keeps up, not on the size of the file. The 256 MiB transfer is over in half a second and ends before more than three to five buffers have been in use. The 2 GiB and 8 GiB transfers outrun the disk, fill the pool and stay there. In all 14 runs the peak is the same sum: about 4 MiB, and 1 MiB for each buffer in use.

What the target is meant to guarantee does hold: memory does not grow with the file. An 8 GiB transfer needs no more than a 2 GiB one, and nothing can take a download past its pool. But that is my reading of the target's purpose, and the text says something else. The plan's stop condition 6 covers exactly this: an exit criterion that could be met only by weakening it. So I changed nothing and ask.

**The options.**

| | Option | What it takes | What it costs |
|---|---|---|---|
| A | Keep the engine as built and restate the target as what it guarantees | A new wording in `performance.md`. For example: "Peak engine memory of one transfer never exceeds the buffer pool of its mode by more than 8 MiB, whatever the file size; and two transfers that both fill the pool differ by less than 8 MiB." Both parts hold in today's data: the highest peak was 20.36 MiB against a limit of 24, and the two sizes that filled the pool were 0.4 MiB apart. I would add one measurement, a 256 MiB transfer held back so that it fills the pool, to compare the original two sizes like with like | The first target of the project to be reworded after a measurement. A download that never needs its pool keeps using less memory than one that does |
| B | Allocate the whole pool when a download starts | A small change to the pool, and a repeat of the measurements | The text is met: every download then peaks near 20 MiB. A small or slow download holds up to 13 MiB more than it uses, for its whole life, and three of them hold 48 MiB in buffers alone |
| C | A smaller pool, for example 4 MiB | A change of a default that the approved design sets at 16 MiB, and a repeat of the measurements | The difference falls below 8 MiB because the pool does. Less room between the network and a disk that pauses, so the sender is held back sooner |

**My recommendation is A.** The brief asks for bounded, reusable buffers and for unused ones to be released, and for memory to be kept as low as reasonably possible. Taking memory early only so that two numbers lie closer together goes against that. Under B the target is met by using more memory, under C by giving up something the design chose for a reason. This is an engineering reading; whether a written target may be reworded after a measurement is the owner's call.

### 7.2 For the owner's decision: the referrer (D23)

This does not stand in the way of closing the phase. The engine does what was approved. Two things about the referrer turned up while building, and both are better decided than left.

**The first, a limit.** As approved, the engine sends `Referer` in one situation: a server refuses the first request with `403`, a referrer was supplied, and the request is tried once more with it. The requests that follow do not carry it. A server that demands the referrer with every request, as file hosts with protection against deep links do, therefore delivers the first span and refuses the second. The engine takes a `403` after data for an expired address, asks again at the original address, is refused again, and stops as `url_expired` with the partial file kept. Such a download cannot complete today unless the whole file fits into the first megabyte.

Proposal: once a server has shown that it needs the referrer, the same cut-down value goes with the later requests of that download to that origin. Nobody learns anything new by it: that server has received the value once already. It widens the plan's table of headers, which is why I ask.

**The second, a choice already made in the code.** If the one retry that carries the referrer is redirected, the cut-down value goes along to the redirect's target, also when that is another origin. The other origin is then told the origin of the page the link was found on, and never the page's path or query. A browser does the same, and protection against deep links often sits exactly there, at the content server a download page redirects to. The stricter alternative is to drop the referrer at the first redirect to another origin. Such downloads would then fail where a browser succeeds.

| | Question | My recommendation |
|---|---|---|
| a | May the referrer stay for the later requests of a download whose server demanded it? | Yes |
| b | May it go along when that request is redirected to another origin, cut down to the origin of the page? | Yes, as built |

In this phase a referrer exists only when someone passes `--referrer` to the harness. From Phase 7 the browser supplies one with most captured downloads, and Phase 4B multiplies the requests of a download, so the answer is needed before the 4B plan.

### 7.3 Other known issues

| # | Issue | Consequence | What happens next |
|---|---|---|---|
| 1 | Linux and macOS are not built and not run | No claim is made for either. The origin mark exists on Windows only. Two privacy runs, without a route to the outside and in a sandbox, are written and have never executed | CI, when the private repository exists |
| 2 | An expired address that answers `200` with a web page instead of a refusal looks like a changed file | The download starts over and saves the page under the file's name, and reports the fresh start. A SHA-256 supplied by the user catches it; without one nothing does | Proposed for Phase 4C, where expiry is handled across restarts: a change of media type to a web page is treated as expiry |
| 3 | Exact connection counts rest on the harness having one asynchronous thread (section 1.3, item 10) | Correct today. Not enough for Phase 4B, whose permits must count connections on several threads | The 4B plan chooses the mechanism and names any dependency it needs |
| 4 | The desktop program's smoke test and isolation self-test were not repeated on the rebuilt program | The owner's own instance was running, and the program allows one instance. The shell's own source did not change, and the rebuilt program passes its audit against the unchanged baseline | I run both when the owner has quit that instance (section 8.1) |
| 5 | The measurements were taken while the machine was in use, and the plain result is the disk's | Throughput varies by a factor of 2.6 between runs. Processor time and memory per process are not affected | Repeat on an idle machine when one is available; Phase 10 is the benchmark phase |
| 6 | The TLS result is bounded by the test server | The engine's own ceiling over TLS is not known | A faster TLS sender for the benchmark phase |
| 7 | Socket readings are samples, about one a second | A connection that opens and closes between two readings could be missed. A complete capture needs elevation and was not run | CI, or locally with the owner's approval |
| 8 | Certificates are not checked for revocation, and a server that sends an incomplete chain fails | Accepted with D19 | None planned |
| 9 | HTTP/1.1 only, no proxy, gzip and deflate only | As approved in the plan's §2.3. A server that offers only HTTP/2, or that applies Brotli unasked, fails with a clear error | Proxies in 4B; the others when a need is shown |
| 10 | A decision cannot be answered | The harness ends with exit code 3, says what is needed and keeps the partial file | The protocol methods of Phase 4C |
| 11 | A stream that cannot be continued starts from zero after every interruption | A large file from a server without ranges, over a poor connection, may never complete; it fails at the attempt limit | Inherent in such a server. The interface says so before the user relies on it (5B) |
| 12 | Synchronised folders: only OneDrive is recognised | A partial file in a Dropbox or iCloud folder would be uploaded while it grows | 4B, as approved |
| 13 | On Windows a refused connection takes about two seconds to be reported, on the loopback interface | Retries against a closed port are slow; the test that does it uses three attempts | Observation only |
| 14 | A connection that is reset can lose bytes the server had sent just before | None for correctness: the engine continues from the last byte it received, and the hash matches | Observation only |
| 15 | Windows builds are not byte-for-byte reproducible | Two links of the same source have the same size and different hashes. I take the linker's time stamp to be the cause and have not examined it | Looked at when releases are signed (Phase 12) |
| 16 | `scripts\engine-measure.ps1` writes into `docs\reports\data\phase-4a` unless told otherwise | Running it again replaces the data this report cites | From 4B on the script takes the phase's folder as a required argument |
| 17 | The CI workflow names its actions by version tag, and has never run | As in Phase 3 | Pinned to commit identifiers when the repository is created |

Still open from Phase 3 and untouched by this phase: the system WebView's own connection (D18, with its investigation at Phase 7), page isolation on macOS and Linux, the missing licence texts in the notices, and the shell's 29 idle threads.

## 8. Remaining tasks

### 8.1 To close Phase 4A

1. **The decision of section 7.1 (D22).** If it is A, I reword the target, take the one extra measurement and close the phase. If it is B or C, I change the pool, repeat the measurements of section 6 and report again.
2. **A file to know about.** To rebuild the desktop program for its audit, cargo had to write a new `target\release\dlm-desktop.exe`, and the owner's running instance (started at 08:55) had the old one open. I renamed the old file to `target\release\dlm-desktop.in-use-20261202-134634.exe`, which Windows allows for a running program, and left the running instance alone. It is still that older build. The renamed file can be deleted once that instance has quit; nothing else refers to it.
3. **When that instance has quit:** I run `scripts\smoke-test.ps1` and `scripts\isolation-test.ps1 -NetworkLog` on the rebuilt desktop program and add the result here.

### 8.2 Carried forward

| Task | When |
|---|---|
| The decision of section 7.2 (D23) | Before the Phase 4B plan is approved |
| How connections are counted exactly on several threads | The Phase 4B plan |
| An expired address that answers with a web page | Phase 4C |
| Fuzz targets for the parsers; the run without a route to the outside; the sandboxed run; the import baselines of `dlm-engine` on Linux and macOS; the origin mark on those systems | When CI exists |
| The scan of the database for file content | Phase 4C, the first phase in which the engine writes to the database |
| The scanner call of Windows' Attachment Execution Services | Phase 11, as planned |
| Tuning of every default, the first spans among them; a repeat on an idle machine; a faster TLS sender | Phase 10 |
| A complete network capture | CI, or locally with approval |
| Everything carried forward from Phase 3 (`reports/phase-3.md` §8.2) | Unchanged |
| Branding (D2) and the project licence (D9) | Unchanged: before Phase 7, and before anything is shared |

### 8.3 Next

Phase 4B: adaptive segmentation. More than one connection per download, added only when a measured gain justifies it; the connection manager; proxies; the resource modes; allocation strategies and the filesystem checks. As before, I show the plan first, with any dependency and its licence and anything that would need installing, and write no code for it until the owner has approved it.

## Data

Everything this report cites is in `docs/reports/data/phase-4a/`.

| File | What it is |
|---|---|
| `engine-runs.csv` | The 14 measured transfers of section 6.2, one row each, with every counter |
| `engine-server-ceiling.csv` | The six runs of the test server against a client that discards |
| `engine-summary.json` | Conditions, and lowest, middle and highest value of every column for each scenario |
| `engine-network.json` | The socket readings of the running harness, on the final build |
| `engine-harness-test.txt` | The 28 checks of the built harness, on the final build |
| `engine-audit.txt` | The audit of `dlm-engine.exe`, on the final build |
| `real-site-check.jsonl` | The events of the download of section 5.6, as the harness printed them |
| `third-party-packages.md` | Every third-party package with its licence and its role |
| `planned-dependencies.md` | The dependency graph as planned, written before the phase began |

## 9. The owner's review (2026-12-02)

Sections 1 to 8 are the report as it was delivered. This section records what the owner answered, and what was done about it.

| Item | Answer | What follows |
|---|---|---|
| The memory target (section 7.1, D22) | Option A: keep the engine as built, reword the target as a ceiling that does not depend on file size, and add one measurement that compares the two sizes like with like | Section 9.1. With the target in its new wording the last exit criterion is met |
| May the referrer stay for the later requests of a download whose server demanded it? (section 7.2, a) | Yes | Built and tested: section 9.2 |
| May it go along a redirect to another origin, cut down to the origin of the page? (section 7.2, b) | Yes, as built | No change to the code. The rule is now written down in one place, `download-engine.md` §4.4 |

**Phase 4A is closed, verified on Windows only.** Linux, macOS and CI remain "not run".

### 9.1 The memory target, reworded and measured like with like

The target in `performance.md` §1 now reads: the peak engine memory of one transfer never exceeds the buffer pool of its mode by more than 8 MiB, whatever the file size; and two transfers that both fill the pool differ by less than 8 MiB.

The second part needs a 256 MiB transfer that fills its pool, which it does not do by itself on this disk. So the disk was made the slow side on purpose. The build for measurements has a second option, `--hold-writes`, which makes every write to the file wait first; a plain build refuses it, like `--trust-root`. Both sizes were then run with the same build and the same wait of 5 ms.

| | |
|---|---|
| When | 2026-12-02, 16:04 to 16:05, on the machine and under the conditions of section 6.1; total processor load 18 % to 27 % |
| Program | The build for measurements of the closing source, 4,233,728 bytes |
| Disk writes | 8.75 GiB |

| Transfer, every write held back by 5 ms | Runs | Buffers in use at most, of 16 | Peak private memory, MiB | Peak working set, MiB |
|---|---:|---|---|---|
| 256 MiB | 3 | 16, 16, 16 | 20.32, 20.23, 20.30 | 29.07, 29.45, 29.15 |
| 8 GiB | 1 | 16 | 20.23 | 29.47 |

Every file had the SHA-256 of what the server generated, over one connection, with 7 threads at most. The throughput of these runs, about 150 MiB/s, is what the wait leaves and means nothing.

| Part of the target | Measured | Result |
|---|---|---|
| No transfer exceeds its buffer pool by more than 8 MiB | Over all 18 measured transfers, the highest peak was 20.36 MiB with a pool of 16: $20.36 - 16 = 4.36\ \text{MiB}$ | Met |
| Two transfers that both fill the pool differ by less than 8 MiB | 256 MiB and 8 GiB, the middle run of each: $\lvert 20.23 - 20.30 \rvert = 0.07\ \text{MiB}$ | Met |

The comparison the first wording named, the two sizes as they ran, is still 13.06 MiB and is no longer judged: it measures how far the pool filled.

`scripts\engine-measure.ps1` has the two new scenarios, `held` and `held-large`, and judges the target in its new wording over every row the output folder holds. The four new rows are in `engine-runs.csv` beside the fourteen of section 6.2, which are unchanged.

### 9.2 The referrer, as decided

The rule, in full in `download-engine.md` §4.4:

- A referrer that was supplied is not sent unless a server refuses the first request without it.
- From that retry on it goes with every request of the same download: every span, a new walk from the original address when the address has expired, and the first request after a fresh start.
- Its value is cut down as a browser cuts it by default, for each destination anew, and it follows a redirect in that form, also to another origin.

What changed in the code is small: the coordinator remembers that a server asked, and no longer takes the referrer off the requests that follow.

| Test | Shows |
|---|---|
| `a_server_that_wants_the_referrer_with_every_request_delivers_the_whole_file` | The case of section 7.2: one refusal at the start, then every span is served. Before, this download ended as an expired address after its first megabyte |
| `a_refusal_at_the_start_is_tried_once_more_with_the_referrer_which_then_stays` | The first request goes without it; every later one carries the cut-down value |
| `a_referrer_that_no_server_asked_for_is_never_sent` | A supplied referrer stays on this machine while no server refuses |
| `an_address_that_expires_is_renewed_with_the_referrer_its_server_asked_for` | A signed address that runs out twice: each new walk from the original address carries the referrer, and the transfer goes on in one generation |
| `a_download_that_starts_over_keeps_the_referrer_its_server_asked_for` | After the file changed on the server, the new start is not refused first |
| `every_request_carries_exactly_the_headers_of_the_table` | The table of headers, with `Referer` now on the later spans as well |

To see that these tests test the new rule, I put the old behaviour back for one run: exactly five of them failed, and nothing else.

One limit stays, and is listed in `download-engine.md` §19: the referrer is used only when a server refuses the first request. A server that lets the first request pass and demands the referrer later is still taken for one whose address has expired.

The table of everything a download sends now lives in `download-engine.md` §4.4, since it is no longer the table the plan was approved with; the plan keeps its own as it was.

### 9.3 The closing build

| Check | Result |
|---|---|
| Format, lints (also for the harness with its measurement feature), type-check, ESLint, Prettier | Clean |
| Rust tests, `cargo test --workspace` | **573 passed, 0 failed.** `dlm-desktop` 42, `dlm-engine` 24, `download-engine` 199 (55 unit, 144 in the integration program), `ipc-protocol` 21, `network-manager` 118, `platform-services` 32, `segment-manager` 20, `service-host` 17, `storage` 13, `test-support` 37, `xtask` 50 |
| The engine's test program | 144 tests: 137 run the engine, and 134 of those compare the engine's record of its connections; 7 test the helpers. Twenty consecutive runs: all 2,880 executions passed, in 152 s |
| The harness's tests with its measurement feature; the shell's in the production configuration; interface tests | 24; 42; 28. All pass |
| `cargo xtask check-types`, `check-architecture`, `licenses` | 26 generated files up to date; 14 checks pass; every package meets the policy. No dependency was added or changed |
| `cargo xtask audit-binary engine`, `desktop`, `engine-tests` | All pass against their baselines, which did not change |
| Harness test and socket readings on the built program | 28 of 28; 9 of 9, with one connection in each of 47 readings over 25 s |

The harness as it stands: `target\release\dlm-engine.exe`, 4,229,120 bytes, SHA-256 `ef0eca21ab5be8df935e4cf2d351cd72cf58d9a1eb0290c159a2d8ca62ea3aba`, linked at 16:12.

Data added at closing, in `docs/reports/data/phase-4a/`:

| File | What it is |
|---|---|
| `engine-runs.csv`, `engine-summary.json` | Four more rows, the held transfers of section 9.1, and their summary. The summary also holds the target as it is judged now |
| `engine-audit-closing.txt`, `engine-harness-test-closing.txt`, `engine-network-closing.json` | The audit, the harness test and the socket readings of the closing build. The files without `closing` in their names are those of the report as delivered |

### 9.4 The last items of section 8.1

When the phase was closed, the owner's instance of the desktop program, started at 08:55, was still running. So the renamed file `target\release\dlm-desktop.in-use-20261202-134634.exe` was still in use by it, and the smoke test and the isolation self-test of the rebuilt desktop program had not been repeated.

Later the same day the owner reported having quit that instance and approved the tests and the deletion. The instance was in fact still in the tray: by its default setting, closing the window leaves the program running. I ended it with the program's own `--quit`, which closed it cleanly: exit code 0, no process left, no write-ahead log left. Then, on the rebuilt program, `dlm-desktop.exe`, 11,567,616 bytes, SHA-256 `a19a7c2bfced200c9f5bab2751f6ff5219730201d4173bb8de7402dba0d32ae7`:

| Test | Result | Output |
|---|---|---|
| Smoke test | **26 of 26 checks pass** | `data/phase-4a/desktop-smoke-test-closing.txt` |
| Page isolation self-test, with the WebView's own network log | **14 of 14 checks pass.** Nothing reached the listeners. In the network log: no name looked up, no connection attempted, nothing sent on any socket; five requests reached the network layer and all five failed there | `data/phase-4a/desktop-isolation-closing.txt` |

The renamed file is deleted. Nothing of section 8.1 is open any more.

Next is Phase 4B. Its plan comes first, and no code for it is written until the owner has approved the plan.
