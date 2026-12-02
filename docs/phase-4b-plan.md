# Phase 4B Plan — Adaptive Segmented Downloads

| | |
|---|---|
| Status | **Approved by the owner on 2026-12-02**, including section 2.6, with the answers recorded in section 14 (decisions D24 to D29 of `roadmap.md`). In progress |
| Revision | 2 (2026-12-02): the owner's answers recorded in section 14; sections 1 to 13 are the plan as it was presented and approved, unchanged. Revision 1 (2026-12-02): the plan as presented |
| Builds on | `roadmap.md` §4 (row 4B), `download-engine.md` §5, §6.2, §8.3 to §8.5, §12, §13 and §16, `performance.md`, `reports/phase-4a.md` |

## 1. Scope, conditions and order

### 1.1 What Phase 4B builds

The second part of the engine: one file over several connections, where several are worth having. A download still starts on one connection. It adds another only after a measured gain, splits the file by handing the part nobody has asked for yet to the new connection, writes every part to its final place in one partial file, and falls back to one connection in order wherever a server or a filesystem cannot be trusted with more. At the end of the phase `dlm-engine download <url>` uses as many connections as pay, and no more.

| # | Part | Where | Contents |
|---|---|---|---|
| 1 | Connections that are owned | `crates/network-manager` | A connection becomes a thing a worker holds: opened, used for one request after another, closed. How that is built is Decision A (section 2.1) |
| 2 | Connection manager | `crates/network-manager` | Permits: for the whole engine, for each host, for each download. A worker holds one of each for as long as it owns a connection. Shares between downloads by weight. What a host has shown, kept in memory: a ceiling learned from `429`, `503` or refused connections, its time to first byte, whether it handles ranges correctly |
| 3 | Segment map and shared pool | `crates/segment-manager` | The ordered list of segments with their cursors, the operations split, coalesce and reset, and the four invariants of `download-engine.md` §5, checked on every change in debug builds. The buffer pool becomes the engine's, shared by its downloads (section 2.6, item 1) |
| 4 | Workers and work stealing | `crates/download-engine` | One worker per connection. A worker that needs work takes the upper half of the largest part nobody has asked for yet, or retires when none is large enough. Nothing in flight is cancelled and no range is fetched twice. What 4A does for one connection now holds across several: a changed source stops them all and starts one new generation; an expired address is walked again once, for all; tags that differ between connections while size and date agree are the mirror exception |
| 5 | Allocation and fallback | `crates/platform-services`, `crates/download-engine` | What a volume can do, asked before the second connection writes: sparse files, free space, the largest file. The partial file is given its length and marked sparse where that is cheap. The first write beyond the end of the data is timed. Whatever fails these checks is downloaded on one connection, in order, and the report says why |
| 6 | Controller and modes | `crates/resource-manager` (new) | The state machine of `download-engine.md` §13 as written there, with a clock it is given, so that it is tested without a network. Economy, Balanced and Performance as sets of ceilings and budgets (§16). Vetoes: the pool running dry, the disk as the slow side, the process's own processor time, low system memory |
| 7 | Harness | `apps/engine` | `--mode`, `--max-connections`, and for measurements a fixed number of connections. The report and the progress lines show how many connections a download has |
| 8 | Test support | `tests/support` | The fault server learns to limit the rate of each connection and of all together, to cap the number of connections, to delay its answers, and to keep a record of every range it served and of how many connections were open at once |
| 9 | Checks | `xtask`, `scripts`, `.github/workflows/ci.yml` | The dependency rules for the new crate and the new direct dependencies; the rule for the one file that may contain `unsafe` (Decision C); the audit baseline of `dlm-engine` reviewed again; the socket script asserts the ceiling instead of "one" |

### 1.2 Not built in Phase 4B

| Item | Where it goes |
|---|---|
| Pause and resume across restarts, checkpoints, stored state, the overlap check | 4C, unchanged |
| Proxies | Decision B (section 2.2) |
| The ceiling on active downloads, queues, priorities | 6. In 4B the engine limits connections, not downloads; the weights that share connections between downloads are all equal until priorities exist |
| The speed limiter | 6. The controller's input "share of time spent waiting for the limiter" is zero until then |
| The engine's process priority in Economy mode | 7, when the engine is a process of its own. Until then it shares its process with the window |
| `fallocate` on Linux, `F_PREALLOCATE` on macOS, free space and volume facts on those systems | When CI can compile and test them. Until then they give a file its length the portable way, and the timed write is what guards them |
| Part files per segment with a final join | Phase 10 at the earliest, and only if benchmarks justify the extra disk writes (`download-engine.md` §8.3) |
| HTTP/2, HTTP/3 | Unchanged |
| Changes to the desktop program | None |

### 1.3 Conditions that continue to apply

The owner's conditions hold unchanged: no installation, elevated command or system setting change without explicit approval; the repository stays local; the nine old drafts stay untouched; branding and the project licence stay open; no interface polish before the engine works; only actual results are reported; the eight-point report follows the phase. When a privacy check fails I stop and ask before changing anything.

### 1.4 Order of work

1. The owner answers section 2.
2. I record the answers in `roadmap.md` and bring the other documents into line (section 13).
3. The steps of section 5, each ending in a commit.
4. If a stop condition of section 11 occurs, I stop and ask.

## 2. What I need from the owner

Five decisions, and approval of the plan with the differences in 2.6. My recommendation is given with each. Decisions A and C are the ones that change something the project has had until now.

### 2.1 Decision A — how the engine holds a connection

Phase 4A found that the HTTP library in use, reqwest, does not let its user own a connection. It keeps a pool of its own. Whether a request travels on the connection that just became free or on a new one is decided inside the pool, and a new one is opened when the pool's own housekeeping has not caught up. With one connection per download that could be worked around. Phase 4B's whole subject is how many connections there are.

I looked at what reqwest offers for this (its `connector_layer`, read in the source of the locked version 0.13.5): a layer may time or limit the act of connecting, but the destination and the connection it is handed are opaque. It cannot see where a connection goes, cannot keep hold of it, and is not told when it closes.

| | Option 1: stay with reqwest | Option 2: use hyper directly |
|---|---|---|
| What it is | reqwest stays. Every worker gets a client of its own, so that its pool holds that worker's connection only | hyper is the library reqwest itself is built on. The engine opens the TCP connection, does the TLS handshake with rustls, and speaks HTTP/1.1 over it through hyper. No pool exists; a worker has a connection because it opened one |
| "A worker holds a permit for as long as it owns a connection" (`download-engine.md` §12) | Cannot be built as written. A permit can cover the moment of connecting, not the life of a connection, because the library does not say when a connection ends | Built as written: the permit lives and dies with the connection |
| The number of connections | Exact only while everything runs on one thread and the library's internals stay as they are today. A second connection beside a worker's first stays possible, and cannot be refused | Exact by construction |
| The address really connected to | Known when an answer arrives | Known when the connection exists, so the engine's record of where it reached out is complete at that moment |
| Code that becomes ours | None | Opening a connection and its timeouts, about a third of `network-manager`: five files. Redirects, the response checks, the parsers, the address rules and the decoder do not depend on reqwest and stay as they are |
| Dependencies | Unchanged | `reqwest` leaves, with eleven crates that only it needs. Nothing new joins: `hyper`, `hyper-util`, `http`, `http-body-util`, `tokio-rustls` and `tower-service` are in the program today as parts of reqwest, in the same versions. Tried in a throw-away manifest, offline: it builds with what is installed, and the engine's graph goes from 116 third-party crates to 104 on Windows |
| What leaves the audit | Nothing | Windows' own certificate verifier. It is linked today because reqwest links it, and has to be explained as "never called". With reqwest gone I expect its seven functions to leave the import table; the audit after the change will show whether they do |
| A request without a body | Enforced by lint bans on reqwest's methods | Enforced by a type: the body of every request is one that cannot carry anything. The bans move to the corresponding calls |
| Proxies, later | Built into reqwest | The same connectors reqwest uses are available one level down, in `hyper-util`; two small crates return for them |
| Risk | The engine's central promise rests on a workaround and on the internals of a library that updates on its own schedule | More code of our own in the most sensitive crate. The 159 tests of Phase 4A that talk over real sockets, 137 of the engine and 22 of the network layer, do not care which library sends the bytes, and must all pass unchanged; that is the safety net |

**I recommend option 2.** It would change an approved decision, AD-05 in `architecture.md` §16, which chose reqwest over "hyper directly" because redirect, proxy and resolver hooks are available. What has been learned since: redirects are followed by hand in any case, because every hop has to be checked; the resolver hook and the proxy connectors exist one level down as well; and what AD-05 did not weigh is who owns a connection, which Phase 4A found to be the library and not the engine. The brief names both libraries as candidates. The engine is asked never to open a connection it does not need, and to prove it; with option 1 it could only make that likely.

### 2.2 Decision B — when proxies are built

The roadmap puts proxies in 4B. I propose to move them.

- **In 4B, as its last steps:** a proxy the user names (HTTP, and SOCKS5), and the system's proxy. The system's setting has to be read per operating system: from the registry on Windows, from a system framework on macOS, from the environment on Linux. That takes either two crates that are new to the project, or more code in the one place where `unsafe` is allowed. A proxy's password would be held in memory for one run, because the place for stored secrets does not exist before Phase 5A.
- **In a short phase of their own after 4C, "4D" (recommended):** the same work, with the stored settings of 4C to put a proxy into.

My reasons. Nothing in 4B's exit criteria needs a proxy. A proxy changes which address the engine connects to and where names are resolved, so the address rules, the record of connections and their tests need a second form; that deserves its own review and should not ride along with the largest change the engine has seen. And the owner's order puts adaptive segmentation third and pause, resume and recovery fourth; proxies are not on that list.

Until then every connection stays direct, and proxy settings and proxy environment variables stay ignored, as today.

### 2.3 Decision C — the first `unsafe` code, in one file

Until now no crate of this project contains `unsafe` code, and the compiler is set to refuse it everywhere. `architecture.md` has always named the one place where it may appear: `platform-services`, where calls to the operating system live. Phase 4B is the first to need it. Five things have no safe form in Rust's standard library on Windows:

| Call | For |
|---|---|
| `GetVolumeInformationByHandleW` | Whether the volume of the partial file supports sparse files, and which filesystem it is, which gives the largest file it can hold |
| `DeviceIoControl` with `FSCTL_SET_SPARSE` | Marking the partial file sparse. Without it NTFS writes zeros from the end of the data to wherever a second connection writes first, and a segmented download stalls for as long as that takes |
| `GetDiskFreeSpaceExW` | The free-space check before a file is given its length |
| `GetProcessTimes` | The controller's veto when the engine itself uses too much processor time |
| `GlobalMemoryStatusEx` | The controller's veto when the system is short of memory |

What I propose:

- One file, `crates/platform-services/src/windows.rs`, holds all five. Each is wrapped in a function that is safe to call, with the reason written beside the call, and each has a test.
- `unsafe` stays forbidden in every other crate and in every other file of that crate. `cargo xtask check-architecture` gets the rule "exactly this file", proved like the others with a deliberate violation.
- The functions come from `windows-sys`, which is in the program already. Only the features it is built with grow, and they are recorded in the reviewed list.
- None of the five opens a connection, reads a file's content or starts a program.

The alternative is a third-party crate that wraps such calls. It would add dependencies and contain the same `unsafe` code, written by someone else and for more purposes than these. Doing without the calls is not an option for the first two: segmented writing on NTFS depends on them.

On Linux and macOS the counterparts are written when CI can compile and test them, and need no `unsafe` code of our own.

### 2.4 Decision D — which filesystems can be tested here

The owner's condition on the partial-file strategy (D4) is that it is tested on different filesystems and keeps a reliable fallback. This machine has two volumes, both NTFS, and the session cannot create others without elevation, which I will not ask for.

| Filesystem | Can run here | What I need |
|---|---|---|
| NTFS, drive C: | Yes | Nothing. Scratch folders in `target\tmp`, as always |
| NTFS, a second volume: drive D: | Yes | **Permission** to create one scratch folder, `D:\dlm-test-scratch`, during the tests and remove it afterwards. It lets the tests cover a partial file on another volume than its destination, and facts kept per volume. At most 1 GiB at a time. Without permission those cases are tested by injection only |
| exFAT, FAT32 | Only with a USB stick | **Optional:** a stick the owner formats as exFAT and plugs in, and later once more as FAT32. I write into one scratch folder on it and nothing else. These are the two filesystems where the fallback must take over, so a real run would be worth having. Without a stick they stay untested |
| ReFS, an SMB share; ext4, XFS, Btrfs, tmpfs on Linux; APFS, HFS+ on macOS | No | CI. Reported as untested until it exists |

Where a real volume is missing, the fallback is still tested: a volume that reports no sparse files, a first write that takes too long, and an allocation that fails are all injected, on NTFS. What is then not shown is how a real exFAT or FAT32 volume behaves.

### 2.5 Decision E — one segmented download from a real site

As in Phase 4A, every automated test talks to servers on this machine. I propose to repeat the one check by hand against the address of decision D20, the Ubuntu mini ISO, this time with the Balanced defaults but **at most four connections** to that host, out of consideration for a server that is not ours. It would show what the controller does on a real link, whatever that is: it may well stay at one or two connections. One run, the hash verified, the connections logged.

- **Yes:** I run it once after the tests pass and report the outcome.
- **No:** the report says that segmentation was tested against local servers only.

### 2.6 Where this plan differs from the approved design, or settles what it left open

Approving the plan approves these.

| # | Subject | The approved documents say | Phase 4B does | Why |
|---|---|---|---|---|
| 1 | Whose the buffer pool is | `performance.md` §2 gives the engine a buffer budget of 16 MiB in Balanced mode. Phase 4A built one pool per download, which was the same thing while there was one download | One pool for the engine, of the mode's size. Each active download is guaranteed two buffers; the rest go to whoever needs them. Buffers are still allocated only when first needed (D22) | Otherwise five downloads in Performance mode could hold 240 MiB of buffers, and the engine's memory target would mean nothing |
| 2 | The ceiling on active downloads | Part of the modes (`download-engine.md` §16) | Not enforced in 4B | It is admission, which belongs to the queues of Phase 6. The harness runs one download |
| 3 | Connections that are kept | "Idle connections are closed after 30 s, and the pool is emptied when the last download for a host ends" (§12) | With owned connections (Decision A, option 2) there is no idle pool. A connection is closed when its worker retires | Simpler, and nothing stays open that nobody uses. Keeping a connection for the next download from the same host can be added when measurements show a gain |
| 4 | What a host has shown | "In memory, expiring" (§12) | As written: for the life of the engine process, never stored. The harness, which runs one download and ends, starts with no memory each time | — |
| 5 | Threads | Asynchronous workers: $\min(4,\ \text{logical cores})$ (§16). The harness of 4A uses one, for a reason that Decision A removes | Decided by measurement: 2 GiB over TLS on eight connections is run with one thread and with four, and the report says which the harness keeps and why | One thread serves many sockets well; decryption is the work that may need more |
| 6 | Synchronised folders | "OneDrive, Dropbox, iCloud Drive and similar" (§8.4), placed in 4B by the plan of 4A | Dropbox, iCloud Drive and Google Drive are recognised by the markers and folders their clients document. Only OneDrive is installed here, so the others are tested with planted markers and reported as not tried against the real client | — |
| 7 | The memory ceiling | "Never exceeds the buffer pool of its mode by more than 8 MiB" (`performance.md` §1, as reworded by D22), measured with one connection | Measured again with eight. Each connection has state of its own, which `performance.md` §2 lists as "to be measured". If eight connections take a download past the ceiling for that reason, I stop and ask; I do not tune the number away | See section 11 |

## 3. Installations, downloads and what is written

### 3.1 Installations

**None.** No tool, no SDK component, no global package.

### 3.2 Downloads

**None expected.** Every crate the phase needs is in the lockfile and in cargo's cache already. I resolved the graph of option 2 in a throw-away manifest with cargo's offline switch, so nothing could be fetched, and built it once; the manifest and its build output are deleted. If the owner decides for proxies in 4B, and for the two crates that read the system's proxy, those would be new, and I would show their licences before adding them.

### 3.3 What tests and measurements write

| What | Where | Size |
|---|---|---|
| Test files | Scratch folders in `C:\download-manager\target\tmp`, removed by each test | A few MiB each; some segmented cases up to 64 MiB |
| With permission (Decision D) | `D:\dlm-test-scratch`, and a scratch folder on a USB stick | At most 1 GiB at a time, removed afterwards |
| Measurement files | `target\tmp`, each deleted as soon as its run is verified | Up to 8 GiB at a time. About 60 GiB written over the whole session (section 9) |
| Results | `C:\download-manager\docs\reports\data\phase-4b\` | Small text files |

Nothing is written to the system's temporary folder. C: has 151 GiB free today; I stop if it falls below 30 GiB.

### 3.4 Network use during the phase

| Who | Connects to | When |
|---|---|---|
| Every test and every measurement | This machine only: `127.0.0.1` and `::1` | Always |
| The harness, once, by hand | The address of decision D20, on at most four connections | Only if the owner says yes to Decision E |
| cargo | crates.io | Not expected. Only if a crate turns out to be missing from the cache, and I would say so |

Nothing else.

### 3.5 What is not changed

The system PATH, firewall rules, antivirus exclusions, services, scheduled tasks, start-up entries, the system's certificate store, the desktop program and its interface, and the nine old drafts.

## 4. How it works, in brief

### 4.1 A segmented download from start to finish

1. The download begins exactly as in 4A: one connection, the first request is the probe. Only a `206` with a valid `Content-Range` and a total size allows more than one connection.
2. Before anything is written beyond the first connection's own data, the volume is asked what it can do (section 4.3). If it is suitable, the partial file is given its full length and marked sparse.
3. The file is one segment, owned by the first worker. The worker asks for one span after another, as in 4A.
4. At each epoch the controller decides whether another connection may be tried (section 4.4). If so, the connection manager is asked for a permit of each kind. If it grants them, a new worker opens a connection.
5. The new worker needs work. It takes the upper half of the largest part of the file that nobody has asked for yet, provided that part is at least twice the smallest segment, which is 2 MiB. The owner of the lower half is not interrupted: only bytes beyond its current span change hands.
6. Every worker writes through the shared pool to the one writer of the download, each at its own offsets. A worker that finds no free buffer does not read its socket.
7. A worker that reaches the end of its segment asks for work again, or retires when no part is large enough to split. Near the end of a file the number of connections falls by itself.
8. Each response passes the checks of `download-engine.md` §7, as in 4A, and now on each connection. A failure on one connection is retried on that segment with backoff; the others go on. A changed source stops every worker, and one new generation starts on one connection.
9. When every segment is complete: sync, the size check, SHA-256 if one was supplied, the move into place, the origin mark. A file that was written in parts is checked to be covered exactly once before it is called complete.

### 4.2 Connections and permits

| Permit | Counts | Default in Balanced |
|---|---|---|
| Engine | All connections of all downloads | 16 |
| Host | Connections to one scheme, host and port | 8 |
| Download | Connections of one download | 8 |

- A worker takes one permit of each kind before it opens a connection and gives them back when the connection is closed. No permit, no connection.
- With several downloads the engine's budget is shared by weight, $cap_d = \max\bigl(1,\ \lfloor C_{engine} \cdot w_d / \sum w \rfloor\bigr)$. A download above its share gives a connection up at the end of a span; nothing is aborted. All weights are equal until Phase 6.
- A host that answers `429` or `503`, or refuses connections, gets a ceiling below what it was just given, which expires after the controller's cool-down.
- The fault server counts how many connections are open at once. Every test asserts that this never exceeded the ceiling in force.

### 4.3 Allocation, and the fallback

The choice is made per volume, in the order of `download-engine.md` §8.5:

| Step | On Windows | Outcome |
|---|---|---|
| The file fits | Free space against the total plus a reserve of 200 MiB; the total against the largest file the filesystem holds | `disk_full` or `fs_too_large`, before any second connection |
| The volume says it can | The sparse-file flag of the volume | Without it: sequential mode |
| Length and sparse mark | Set on the partial file | Any failure other than a full disk or a refusal: sequential mode |
| The first write beyond the end of the data | Timed. Far longer than a write of that size should take is the mark of zero-filling | Sequential mode, and the volume is treated as unsuitable for the rest of the session |

Sequential mode is what 4A built: one connection, in order, no preallocation. Dropping to it keeps the data written from the start of the file, discards the little that was written elsewhere, and collapses the map to one segment. The report and the events say which step decided.

### 4.4 The controller and the modes

The controller is the state machine of `download-engine.md` §13, without changes: it decides at epoch boundaries, grows 1, 2, 4, then by two, judges every increase by the gain it brought against the threshold of the mode, takes a failed increase back and waits longer before the next, halves on errors at once, and never grows because the processor has time to spare. Its inputs in 4B: the smoothed rate of the download and of each connection, errors in the epoch, time to first byte, bytes left, the share of time the workers waited for a buffer, and the four vetoes of section 1.1.

| Parameter | Economy | Balanced (default) | Performance |
|---|---|---|---|
| Connections per download; per host; for the engine | 2; 2; 4 | 8; 8; 16 | 16; 16; 32 |
| Starting connections | 1 | 1 | 1 |
| Required gain $g_{min}$ | 0.60 | 0.35 | 0.15 |
| Epoch | 5 s | 3 s | 3 s |
| Buffer pool of the engine; buffer | 4 MiB; 256 KiB | 16 MiB; 1 MiB | 48 MiB; 1 MiB |
| Progress events | 2 per second | 4 per second | 4 per second |

These are the approved initial values. Phase 10 tunes them.

### 4.5 The harness

```text
dlm-engine download <url> --dir <folder> [the options of Phase 4A]
                          [--mode economy|balanced|performance]
                          [--max-connections <n>]
dlm-engine inspect <url>
```

`--max-connections` lowers the ceiling of the mode for this download; 1 gives the behaviour of Phase 4A. The build for measurements gets one more option, a fixed number of connections with the controller switched off, so that "eight connections at full speed" can be measured as such. The final report lists the most connections the download had at once, the connections it opened in all, and why it ran in sequential mode if it did.

## 5. Work breakdown

Each step ends with a commit and is not followed by the next until its checks pass: format, lints with warnings as errors, all tests, the architecture check and the licence check.

| # | Step | What is built | Checked by |
|---|---|---|---|
| 1 | Test support | Limits per connection and in total, a cap on connections, delayed answers, the record of ranges served and of connections open at once | Its own tests with a plain socket client: each limit holds within a stated tolerance; the record agrees with what the client asked for |
| 2 | Owned connections | Decision A. With option 2: connecting, TLS, the handshake, timeouts, the classification of failures, the record at connect time; reqwest removed; the lint bans moved | **Every test of Phase 4A passes without a change to what it asserts.** The audit baseline of `dlm-engine` is recorded anew and reviewed entry by entry |
| 3 | Connection manager | Permits, shares, what a host has shown | Table tests for the arithmetic; tests under contention; a permit is never outlived by its connection, shown with connections that fail at every stage |
| 4 | Volume facts | Decision C: the one file with `unsafe`, its five functions, and the rule that keeps it the only one | Tests on NTFS: the flag is read, a file is marked sparse and a write at a high offset returns at once; free space agrees with what Windows reports; the rule rejects a second file |
| 5 | Segment map and pool | Split, coalesce, reset; the invariants; the pool shared between downloads | Property tests: any sequence of operations leaves the file covered exactly once; no cursor moves backwards; a download never starves below its guaranteed buffers |
| 6 | `resource-manager` | The modes; the controller with an injected clock | The six scenarios of `download-engine.md` §13 as tests, each asserting the sequence of targets |
| 7 | Workers | Several workers on a fixed number of connections; work stealing; allocation; the fallback; changed source, expiry and the mirror exception across connections | The segmented cases of section 7.2 with the controller switched off |
| 8 | The controller connected | Epochs, probing, vetoes, the modes | The controller cases of section 7.2 against the fault server |
| 9 | Harness | The options of section 4.5 | Argument tests; the harness script with several connections |
| 10 | The full test set | Every case of section 7.2, the filesystem rows that can run, the privacy checks of section 8; the test program repeated to find tests that fail now and then | All pass; in every completed download the SHA-256 equals the generator's |
| 11 | Audit and scripts | The audit, the socket script with a ceiling, the measurement script with the new scenarios, the workflow file | The desktop program's baseline is unchanged |
| 12 | Measurements | Section 9, and the check of Decision E if approved | Raw data and summary under `docs/reports/data/phase-4b/` |
| 13 | Report | `docs/reports/phase-4b.md` in the eight-point format; the documents brought up to date | Delivered to the owner |

If the owner keeps proxies in 4B, they are two more steps before the measurements.

## 6. Dependencies

With option 2 of Decision A:

| Crate | Version | Licence | Change |
|---|---|---|---|
| `reqwest` | 0.13.5 | MIT OR Apache-2.0 | **Removed** from `network-manager` |
| `hyper` | 1.13.0 | MIT | Becomes a direct dependency of `network-manager`. Features: `client`, `http1` |
| `hyper-util` | 0.1.21 | MIT | The same. For its connector and its adapter between tokio and hyper |
| `http`, `http-body-util` | 1.5.0, 0.1.5 | MIT OR Apache-2.0; MIT | The same. Request and response types; reading a body |
| `tokio-rustls` | 0.26.6 | MIT OR Apache-2.0 | The same. Until now a direct dependency of `test-support` only |
| `tower-service` | 0.3.3 | MIT | The same. The interface the connector is called through |
| `windows-sys` | The version already in the program | MIT OR Apache-2.0 | A direct dependency of `platform-services`, with the features for the five calls of Decision C |

- **Nothing is new to the lockfile.** Every crate above is in the program today, in this version, as a part of reqwest.
- Twelve crates leave the engine's graph on Windows: `reqwest`, `hyper-rustls`, `rustls-platform-verifier`, `tower`, `tower-http`, `tower-layer`, `sync_wrapper`, `ipnet`, `base64`, `bitflags`, `log` and `slab`. 116 become 104; on Linux 114 become 102, on macOS 117 become 106.
- The new crate `resource-manager` needs nothing from outside the workspace beyond what the others already use.
- With option 1 nothing changes here.

The licences are as each crate declares them; `cargo xtask licenses` judges the real graph again at every step.

## 7. Tests

Everything below runs on Windows, on this machine. On Linux and macOS nothing runs until CI exists.

### 7.1 Layers

| Layer | Covers |
|---|---|
| Unit and property tests | The segment map; the arithmetic of permits and shares; the controller; the pool under several downloads; the five Windows functions |
| Engine integration | Real transfers over several connections against the fault server (7.2) |
| Regression | Every test of Phase 4A, unchanged in what it asserts |
| Harness | The built program with several connections, each outcome with its exit code |
| Rules | The architecture check, with a deliberate violation for each new rule |
| Built-program audit | `dlm-engine.exe` against its new baseline; `dlm-desktop.exe` against its unchanged one |
| Runtime privacy tests | Section 8 |

### 7.2 Cases

A case passes only if the outcome is the stated one, the SHA-256 of a completed file equals the generator's, and the server never saw more connections at once than the ceiling in force.

| Subject | What the server does | What must happen |
|---|---|---|
| Segmented, plain | Honours ranges | Complete over a fixed 2, 4 and 8 connections. Every byte range is asked for once and no range twice; the map covered the file exactly |
| Work stealing | Honours ranges, connections of unequal speed | A fast connection that finishes takes work from the slowest one's unrequested part. Nothing in flight is cancelled |
| The end of a file | A file a little larger than the smallest segment | No split; the download stays on one connection |
| Ranges that cannot be trusted | Answers a second connection with `200`, with the wrong range, or with a wrong total | Nothing of it is written; the download goes on with the connections that work, or drops to one. The host is remembered as unreliable with ranges |
| A reset on one connection | Resets one of several, several times | That segment continues from its last byte on a new connection; the others never stop |
| A stall on one connection | One connection stops sending | Replaced at the stall timeout; its unrequested part can be taken by others meanwhile |
| A cap on connections | Refuses, or answers `429` or `503`, beyond three | The download settles at or below three, and does not keep trying a fourth while the ceiling it learned lasts |
| A limit per connection | 2 MiB/s for each | The controller grows to the ceiling within a few epochs |
| A limit in total | 8 MiB/s for all together | The controller tries a second connection, sees no gain, takes it back, and waits longer before it tries again |
| A fast server and a slow disk | Sends at full speed; the disk is held back | No growth: the disk is the slow side |
| Changing source | New content while four connections run | Every worker stops; one new generation; the file equals the new content exactly |
| The mirror exception | A different tag on each connection, same size and date | Continues; identity drops to weak |
| Expiring address | The signed address runs out while four connections use it | One new walk of the redirects for all; every worker goes on from its own cursor at the new address |
| The referrer | A server that demands it on every connection | Every connection carries it, as decided in D23 |
| Several downloads | Two and four at once, from one host and from different hosts | The engine's and the host's ceilings hold across them; each gets its share; the pool is shared and none starves |
| Each mode | — | The ceilings and budgets of section 4.4 are the ones in force |
| A volume without sparse files | Injected; real with a stick (Decision D) | Sequential mode from the start, a correct file, and the reason in the report |
| A write that zero-fills | Injected | Dropped to sequential mode in mid-transfer; the data from the start of the file is kept; a correct file |
| A file too large, a disk too full | Declared size beyond the limit or the free space | `fs_too_large` or `disk_full` before a second connection opens |
| Sparse on NTFS | Real, on C: and with permission on D: | The partial file is sparse while it grows; the finished file has every byte |
| Stopped | Stopped with four connections running | All connections closed within a moment; the partial file kept |

### 7.3 Time in tests

The controller is tested with a clock it is given. The cases that need the real passing of time, the limits per connection and in total, are few and take a few seconds each; they run in every test run. Longer runs of the same kind belong to the measurements.

## 8. Privacy checks

Phase 4B opens more connections, so the checks on where they go matter more. What changes:

| Layer | Check | How |
|---|---|---|
| 1 Restrictions | `unsafe` in one file only | Decision C: the compiler setting stays for every crate; the one exception is a named file, compared with a list by the architecture check and proved with a deliberate violation |
| 1 | No upload can be written | With option 2 the body of a request has a type that cannot carry anything, and the calls that could change that are banned by lint in every crate, each ban proved |
| 1 | A certificate check cannot be switched off or replaced | The bans of Phase 4A stay; with option 2 the system's own verifier is no longer in the program at all |
| 2 Dependency graph | `network-manager` is still the only crate with a network library | The reviewed lists are updated for the new direct dependencies; `resource-manager` is recorded with none |
| 3 Built program | What `dlm-engine.exe` imports | A new baseline, reviewed entry by entry. It must still contain no `listen` and no `accept`, and none of the system's HTTP stacks |
| 4 Runtime | The record of connections | With option 2 an address is written down when the connection to it exists. Every test compares the record with its servers, as since Phase 4A, and now also the number of connections with what the servers counted |
| 4 | Never more connections than permits | Counted by the server in every test, and by Windows in the socket script |
| 4 | Headers | The table of `download-engine.md` §4.4 holds on every connection |
| 4 | Canary values, the certificate check, nothing else written | The tests of Phase 4A, run with several connections |
| 4 | The built program | The socket script: every connection goes to the test server, never more than the ceiling at once, and it listens on nothing |

What Phase 4B cannot verify is what Phase 4A could not: a connection shorter than the sampling interval, the two CI runs, and what a name lookup sends.

## 9. Measurements

All on this machine, release build, on mains power, with the test server in a process of its own. The owner uses the PC during work, so the conditions of each run are recorded and the spread is reported with the middle value.

| Scenario (`performance.md` §4) | Set-up | Runs |
|---|---|---|
| S2, one connection | 2 GiB over plain HTTP, and over TLS, at full speed: has anything become slower or heavier since Phase 4A? | 3 and 2 |
| S2, eight connections | The same with a fixed eight connections. Over TLS once with one asynchronous thread and once with four (section 2.6, item 5) | 3 plain, 3 over TLS |
| S3 | The server limits each connection to 2 MiB/s; a 2 GiB file; the controller free up to 16 connections. How far and how fast it grows, against one connection at the same limit | 3, and one short run on one connection |
| S4 | The server limits all connections together to 16 MiB/s; a 1 GiB file. That the controller does not keep connections that bring nothing | 3 |
| S6 | One 8 GiB file with the defaults | 2 |
| The memory target | 256 MiB and 8 GiB with the pool in full use, as in the closing of Phase 4A, and every other run of this table against the ceiling | 3 and 1 |

Recorded for each run, as in Phase 4A: time and throughput, processor time and from it the cost of a gibibyte, peak private memory and peak working set, threads, bytes written against the file size, the hash. New: the connections opened and the most at once, counted by the server; and for S3 and S4 the number of connections at each epoch.

Disk writes for the whole session: about 60 GiB, never more than 8 GiB on disk at once. S3 and S4 are slow by design; the session takes about a quarter of an hour.

## 10. Exit criteria

Phase 4B is complete on Windows when all of these hold:

- [ ] The steps of section 5 are done and committed locally.
- [ ] Format, lints, all Rust tests, the interface checks, the architecture check and the licence check pass on Windows.
- [ ] Every test of Phase 4A passes, unchanged in what it asserts.
- [ ] Every case of section 7.2 passes, and in every test that completes a download the SHA-256 of the file equals the generator's.
- [ ] In no test and no measured run did a server see more connections at once than the ceiling in force.
- [ ] The six scenarios of the controller pass as tests, and S3 and S4 show the same behaviour against a server.
- [ ] The filesystem rows that can run here have run. Each either passes segmented mode or falls back with a correct file. Every other row is listed as untested.
- [ ] S2 with eight connections, S3, S4 and S6 are recorded, with their conditions.
- [ ] The memory target holds in every measured run, or section 11 has been followed.
- [ ] Every privacy check of section 8 passes.
- [ ] `dlm-engine.exe` matches its reviewed baseline, and the desktop program's baseline is unchanged.
- [ ] The phase report is delivered.

Carried forward, not claimed: the CI workflow has not run, and Linux and macOS are "not run".

## 11. Risks and stop conditions

| Risk | Consequence | Response |
|---|---|---|
| Replacing the HTTP library changes behaviour that Phase 4A relied on | A failure classified differently, a timeout that fires elsewhere | Every test of 4A must pass unchanged. A test that can only pass by changing what it asserts is reported, not edited |
| Several workers on one file | A byte written twice, or never | The map's invariants are asserted on every change; property tests; every completed file is hashed; the server's record shows each range asked for once |
| The controller against a real server is slower to judge than against a clock | A scenario that passes as a test and wavers in a measurement | Both are reported. The controller's numbers are initial values for Phase 10, and I do not tune them in this phase to make a run look better |
| Connection state with eight or sixteen connections | The memory ceiling of D22, measured with one connection, is exceeded | **I stop and ask.** The buffers each connection keeps can be bounded, and I would say by how much before doing it |
| Timing in tests with real rate limits | Tests that fail now and then | Wide margins; the test program is repeated before the measurements, as in Phase 4A |
| NTFS is the only filesystem here | The fallback is shown by injection only | Decision D; untested rows are listed as untested |
| The PC is in use | Noisy numbers | Conditions recorded, runs repeated, spread reported |

**I stop and ask before continuing if:**

1. Any step would need an installation, an elevated command or a change to a system setting. None is planned.
2. A crate beyond section 6 would be needed, or a version outside the lockfile.
3. `unsafe` code would be needed anywhere but in the one file of Decision C, or a sixth call in it.
4. Any command would write outside the locations of section 3.
5. A privacy check fails, a server sees more connections than the ceiling, or the engine connects to anything but the test servers or the address approved under Decision E. I stop before changing anything.
6. A test of Phase 4A could pass only by changing what it asserts.
7. A rule of `download-engine.md` or `security.md` cannot be built as written.
8. An exit criterion could only be met by weakening it.
9. Free space on C: falls below 30 GiB.

## 12. Commitments

No unapproved change will be made. Specifically:

- No engine code for Phase 4B is written until this plan is approved.
- Nothing is installed, no elevated command is run, and no system setting is changed.
- No test or measurement contacts an address outside this machine. The only exception is the single download of Decision E, and only if the owner says yes.
- Nothing is written to drive D: or to a USB stick unless the owner says so under Decision D.
- The desktop program stays as it is, without networking code.
- No git remote is configured; nothing is pushed or published.
- The nine old drafts are left untouched.
- Branding stays on placeholders and no licence is declared.
- The phase report states what was actually tested and measured, on Windows, and nothing more.

## 13. Documents and lists brought into line after approval

Nothing below is changed before the owner has answered.

| Document | Change |
|---|---|
| `roadmap.md` | Decisions A to E recorded; the rows of 4B and, if Decision B says so, a new row 4D for proxies; a new revision |
| `download-engine.md` | §2: the HTTP client as decided under A. §8.1: whose the pool is. §12: connections that are owned, no idle pool, proxies as decided. §16: what the modes enforce in 4B, and the threads |
| `architecture.md` | §4: `resource-manager` exists; rule 10 names the one file. §16: decision AD-05 as decided under A, with its history. §18.3: what 4B adds to each layer |
| `security.md` | §3: how "no request body" and "no bypass" are enforced after Decision A |
| `performance.md` | Nothing before the measurements |
| `xtask/baselines` | The reviewed dependencies of `network-manager`, `platform-services` and `resource-manager`; the import baseline of `dlm-engine` when step 2 has been built |

## 14. The owner's answers

Given on 2026-12-02. Sections 1 to 13 are left as they were presented; where a section offers a choice, this section says which one holds.

| Decision | Answer | Recorded as | What follows from it |
|---|---|---|---|
| A (section 2.1) | **Option 2**: hyper directly in place of reqwest, so that connections and permits match one to one | D24 | Decision AD-05 of `architecture.md` §16 is revised. The dependencies of section 6 apply as written there. Step 2 of section 5 is the port, and every test of Phase 4A must pass unchanged in what it asserts |
| B (section 2.2) | **Proxies move to a Phase 4D after 4C** | D25 | No proxy code in 4B. Every connection stays direct; proxy settings and proxy environment variables stay ignored. The two extra steps mentioned under section 5 do not exist |
| C (section 2.3) | **Approved**: only the five calls of `windows-sys`, only in `crates/platform-services/src/windows.rs`, enforced by `cargo xtask check-architecture` | D26 | Step 4 of section 5. A sixth call or a second file is stop condition 3 of section 11 |
| D (section 2.4) | **Approved**: `D:\dlm-test-scratch` may be created and removed, holding at most 1 GiB at a time. The line about a USB stick was left as the template text | D27 | The cases with a second volume run on drive D:. **No stick has been offered**, so exFAT and FAT32 are tested by injected faults only and are reported as untested on real volumes. I ask once more when step 10 is reached; a stick offered then is used as section 2.4 describes |
| E (section 2.5) | **Yes**: one run of the Ubuntu mini ISO with the Balanced defaults, capped at four connections, once the tests pass | D28 | Done by hand in step 12, with `--max-connections 4`; reported with its connections and its hash |
| The plan, with section 2.6 | **Approved** | D29 | The seven differences of section 2.6 hold |
