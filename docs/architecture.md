# Architecture

| | |
|---|---|
| Phase | 2 — Architecture |
| Status | Approved by the project owner on 2026-12-01, with the conditions recorded in `roadmap.md` §2. Built so far, and verified on Windows only: the foundation and shell of Phase 3, the single-connection engine of Phase 4A and the segmented, adaptive engine of Phase 4B (`reports/`). Phase 4B was delivered on 2026-12-03 and awaits the owner's review |
| Revision | 6 (2026-12-02): section 18.3 as it stands after the engine began to open its connections itself (Phase 4B, step 2). Revision 5 (2026-12-02): decision AD-05 revised and rule 10 of section 4 made exact, by the owner's decisions D24 and D26 on the plan of Phase 4B. Both are built. Revision 4 (2026-12-02): what Phases 3 and 4A put in place (sections 4, 13 and 18.3). Revision 3 (2026-12-01) added the privacy enforcement layers of section 18.3; revision 2 the owner's decisions and section 18 |
| Working title | `dlm` (placeholder until the owner confirms branding; see `roadmap.md` §2.2) |
| Companion documents | `feature-spec.md`, `download-engine.md`, `api.md`, `database.md`, `security.md`, `performance.md`, `roadmap.md`, `phase-3-plan.md`, `phase-4a-plan.md` |

## 1. Goals and constraints

**Primary objective:** the highest practical download throughput per unit of CPU, memory, GPU and disk activity.

Constraints that shape every decision:

- The engine is a native Rust component with no dependency on the UI.
- Every displayed value comes from real engine activity. Features that are not implemented or not possible on a platform are reported as such.
- All state survives a crash, and a completed file is never silently wrong.
- OS-specific code is confined to one crate.
- Nothing privileged is installed, and background execution is the user's choice.
- There is no account, no project server and no telemetry. Everything the application knows stays on the user's machine.

Section 15 maps each of the brief's eighteen non-negotiable requirements to a mechanism and a test. Section 18 does the same for the owner's privacy and resource requirements.

## 2. System overview

```text
+----------------------------- user session ------------------------------+
|                                                                          |
|  Browser (Chrome / Edge / Firefox)           Desktop shell (Tauri 2)     |
|  +------------------+                        +----------------------+    |
|  | Extension (MV3)  |                        | WebView: React UI    |    |
|  +--------+---------+                        +----------+-----------+    |
|           | native messaging (stdio)                    | 1 command, 1 channel
|  +--------v---------+                        +----------v-----------+    |
|  | dlm-bridge       |                        | Rust core: tray,     |    |
|  | (one per message)|                        | windows, notifier    |    |
|  +--------+---------+                        +----------+-----------+    |
|           |            engine protocol (local IPC)      |                |
|           +------------------------+--------------------+                |
|                                    |                                     |
|                         +----------v-----------+                         |
|                         | Engine               |                         |
|                         | downloads, queues,   |                         |
|                         | scheduler, media jobs|                         |
|                         +---+-------+-------+--+                         |
|                             |       |       |                            |
|                       SQLite DB  partial   child processes               |
|                                  files     (yt-dlp, ffmpeg, ffprobe)     |
+--------------------------------------------------------------------------+
```

In Stage A (section 3.2) the engine box lives inside the shell's Rust core; from Stage B it is its own process.

## 3. Process model and lifecycle

### 3.1 Processes

| Process | Binary | Lifetime | Contains |
|---|---|---|---|
| Shell | `dlm-desktop` | While the user wants a window or tray icon | Tray, windows, WebView host, notifications. In Stage A also the engine |
| WebView | OS WebView (WebView2, WKWebView, WebKitGTK) | Only while a window exists | React UI |
| Engine | `dlm-engine` (Stage B) | While downloads, queues or schedules need it | Engine services and the IPC server |
| Bridge | `dlm-bridge` | One browser message | Native-messaging host, stateless |
| Tools | `yt-dlp`, `ffmpeg`, `ffprobe`, a JavaScript runtime | One job | Media extraction and processing |
| CLI | `dlm` | One command | Scripting and tests |

### 3.2 Two stages, one interface

- **Stage A (Phases 3–6).** The engine library runs inside the shell's Rust process on its own Tokio runtime.
- **Stage B (from Phase 7).** The engine runs as `dlm-engine`. The shell, the CLI and the bridge are IPC clients.

The step between them is small by construction. Clients use an `EngineClient` trait with two operations, `request` and `subscribe`, carrying the envelopes in `api.md`. In Stage A the transport is an in-memory channel; in Stage B it is a named pipe or Unix socket. No business logic sees the difference, and the in-memory client remains as a test fixture afterwards.

**Why Stage A already meets "downloads survive frontend reload and window closure".** In Tauri the Rust core and the WebView are different operating-system processes. Reloading the page, a renderer crash, or destroying the window does not stop the Rust process that hosts the engine.

**What Stage A cannot do.** Keep downloading after the shell itself quits, or run without a desktop session. Both need Stage B, which Phase 7 requires anyway: the browser starts the bridge whether or not a window exists, and the bridge must reach an engine.

### 3.3 Three distinct user actions

| Action | Effect |
|---|---|
| **Close window** (default: close to tray) | The window and its WebView are destroyed, releasing the WebView's memory. Shell, tray and engine continue. A setting keeps the window loaded for instant reopening instead (that setting is not built in Phase 5B: `roadmap.md`, D85) |
| **Minimise** | The page stays loaded but unsubscribes from progress and statistics. The engine is unaffected |
| **Quit** (tray or menu) | Stage A: confirm if transfers are active, checkpoint, exit; downloads resume at next launch. Stage B: choose "Quit and pause downloads" or, if background downloading is enabled, "Quit and keep downloading" |
| **Stop engine** (Stage B) | Checkpoint, close files, exit the engine. Always explicit |

An engine running with no shell posts OS notifications for completions and failures, and exits by itself once no download is active, no queue is running and no schedule is enabled.

### 3.4 Start at login and background service

Both are off by default and are separate settings: "Open at login (in the tray)" and "Run the engine in the background at login".

| Platform | Mechanism |
|---|---|
| Windows | Per-user start-up entry or logon task. Not a Windows Service: services run outside the user's session and need elevation |
| macOS | User LaunchAgent, started on demand through its socket where practical |
| Linux | systemd user unit with socket activation where systemd is present; XDG autostart entry otherwise |

Schedules fire only while the engine is running. With background start disabled, a schedule whose time passes while the engine is not running is handled by the missed-run rule in section 6.2 at the next start. Registering wake-ups with the OS scheduler is a possible later addition.

### 3.5 Single instance and version skew

- The engine holds an exclusive lock file in the data directory and owns the IPC endpoint. A second engine exits immediately.
- A second launch of the shell focuses the existing window and forwards its arguments (Tauri single-instance plugin).
- After an update, the shell's handshake detects an engine with an incompatible protocol, asks it to checkpoint and exit, and starts the new one.

### 3.6 Shutdown

Graceful path: stop admitting work, cancel workers, final checkpoint, truncate the WAL, exit; bounded to a few seconds. Session end (logoff, shutdown) arrives through a platform shutdown signal and takes the same path. Abrupt termination is always safe because of the checkpoint ordering in `download-engine.md` §9.

## 4. Workspace and crate boundaries

```text
download-manager/
├── apps/
│   ├── desktop/              React UI (src/) and Tauri shell (src-tauri/)
│   ├── engine/               dlm-engine: headless engine process and test harness
│   ├── cli/                  dlm: command-line client
│   └── browser-extension/    src/ plus chrome/, edge/, firefox/ manifests
├── crates/
│   ├── ipc-protocol/         message types, error codes, versioning
│   ├── platform-services/    every OS-specific adapter, behind traits
│   ├── storage/              SQLite: migrations, repositories, writer thread
│   ├── network-manager/      HTTP client, URL policy, connection manager, limiter
│   ├── segment-manager/      segment map, buffer pool, writers, checkpoints
│   ├── resource-manager/     modes, budgets, metrics, adaptive controller
│   ├── download-engine/      coordinators, engine service, recovery
│   ├── queue-manager/        queues, priorities, admission
│   ├── scheduler/            persistent schedules
│   ├── media-manager/        media sources, playlists, job orchestration
│   ├── browser-bridge/       dlm-bridge: native-messaging host
│   └── service-host/         wires services together, routes commands, IPC server
├── media/
│   ├── ffmpeg-worker/        FFmpeg / FFprobe process control, progress, limits
│   └── metadata/             media metadata model and parsing
├── packages/
│   └── protocol/             TypeScript types generated from ipc-protocol
├── tests/
│   ├── support/              fault-injection server, deterministic data generator
│   ├── integration/
│   ├── performance/
│   └── cross-platform/
├── docs/
├── scripts/
└── README.md
```

Crates and packages are created when their first real code is written. No empty placeholders are added for later phases. After Phase 4A these exist: `apps/desktop`, `apps/engine`, `crates/ipc-protocol`, `crates/platform-services`, `crates/storage`, `crates/service-host`, `crates/network-manager`, `crates/segment-manager`, `crates/download-engine`, `packages/protocol`, `tests/support`, and the development tool `xtask`. Phase 4B added `crates/resource-manager`.

Additions to the structure suggested in the brief, and why:

| Addition | Reason |
|---|---|
| `apps/engine`, `apps/cli` | The engine must be runnable and testable without any UI |
| `crates/service-host` | One place wires the engine, queues, scheduler and media together, so those crates do not depend on each other in a cycle |
| `packages/protocol` | The desktop UI and the extension share generated types |
| `tests/support` | Shared fault-injection server, a proxy for the tests (HTTP, HTTPS and SOCKS5, since Phase 4D) and data generator |

Dependency rules, enforced in CI:

1. `ipc-protocol` depends on nothing else in the workspace.
2. `platform-services`, `storage`, `network-manager`, `segment-manager` and `resource-manager` are leaves. They may use `ipc-protocol` and `platform-services` only.
3. `download-engine` composes the leaves. `queue-manager`, `scheduler` and `media-manager` reach it through traits.
4. Only `service-host` knows every service. Only `apps/*` and `browser-bridge` contain a `main`.
5. Nothing under `crates/` or `media/` may depend on Tauri or any UI or windowing library.
6. `cfg(target_os)` appears only in `platform-services` and in the shell's own `platform` module, which holds the window and tray differences that need Tauri types.
7. Only `network-manager` may use an HTTP, TLS or socket client library. No other first-party crate may name one as a dependency or use one in code. Local IPC endpoints belong to `platform-services`. Network-capable libraries that arrive only through the desktop framework are listed with the reason, audited in the built program and covered by runtime tests.
8. No telemetry, analytics or crash-upload dependency is allowed in the Rust or JavaScript dependency graphs.
9. Only `platform-services`, `media-manager` and `ffmpeg-worker` may start another program.
10. `unsafe` code is forbidden everywhere but in one file, `crates/platform-services/src/windows.rs`. That file may make nine named calls to Windows and no others; each is behind a function that is safe to call. A tenth call, or a second file, needs a decision of the owner (`roadmap.md`: decision D26 lists the first five, built in Phase 4B; D41 added the sixth in Phase 4D, `RegGetValueW`, which reads a value of the user's settings and writes nothing; D50 added three in Phase 5A, with which Windows seals the key of the stored credentials for the user, opens it again, and takes back the memory in which the two hand out their result). The compiler refuses `unsafe` in every other crate and in every other file of that crate, and `cargo xtask check-architecture` holds the one file to its form: every `unsafe` block is one of the nine calls and nothing else, each call is made in one place, and nothing is called, dereferenced or computed inside a block. One block is of a second form, by a decision of its own (D65): `std::slice::from_raw_parts_mut` over two names, the address and the length of what a data-protection call has just handed out. The check allows that block once, in that form, and nothing else of its kind.
11. `storage` does not depend on any crate that handles file content, and its public functions accept typed metadata only.

Rules 7 to 11 are enforced by the compiler and by lint configuration as well as by graph checks. Section 18.3 describes the layers.

As built in Phase 4C (`roadmap.md`, D31): the engine writes the records of its downloads through an interface of its own, in typed values, because no crate that handles the content of files may reach `storage`. The harness `dlm-engine` is the one program that joins that interface to the database (`apps/engine/src/records.rs`); no crate below the harness may name `storage`, and `cargo xtask check-architecture` checks it. In 5A the join moves into `service-host`, and the engine with it; until then the desktop program contains no networking code.

Decided on 2026-12-04 with the plan of Phase 5A (`phase-5a-plan.md`; `roadmap.md`, D50 to D56), not yet built:

- **Who knows the engine and the database. Built in step 1 (2026-12-04).** The join is `crates/service-host/src/records.rs`, moved from the harness unchanged, with its seven tests. `service-host` is the only crate that names both `download-engine` and `storage` (rule 4); the harness reaches the database through the names that module passes on and no longer names `storage` itself; and no crate below `service-host` may name `storage`. `cargo xtask check-architecture` holds all three, and one of its own tests is the harness made to depend on `storage`.
- **When the desktop program gets the engine.** From step 1 to step 10 `service-host` reached `download-engine` through a feature of its own, `engine`. The harness asked for it; the desktop program did not before step 11 of the plan. Until then the program that `pnpm build` makes contained no networking code, and its dependency lists and its import baseline stood as reviewed: after step 1 the check of the shell's libraries read as before, 241 crates on Windows with `mio`, `socket2` and `tokio` as the only network-capable ones. At step 11 both were reviewed anew, and the feature went ("The engine inside the desktop program", below).
- **What the move did to the harness.** It links `service-host` now: 7,612,416 bytes in a release build where it had 7,432,704, and the same functions of Windows as before, by its import audit.
- **The download service. Built in step 5 (2026-12-07).** The part of `service-host` that answers the requests about downloads and runs them (`src/downloads`; `download-engine.md` §2; `api.md` §1.9) existed only with the feature `engine` until step 11, and is part of every host since. The host holds the lock of the data folder for as long as it lives, so that two engines never work on the same records (section 3.5), and its runtime drives input and output, which the engine's connections need. A host without the feature did neither: it answered those requests as methods it did not serve, took no lock, and its runtime drove no socket; the workflow tested that host in a step of its own until the feature went. The crate still names no socket: `network-manager` opens every connection.
- **Rule 10 names nine calls and one read. Built in step 7 (2026-12-07).** The key of the stored credentials is sealed by Windows (`security.md`, section 8), with three more calls in the one file that may hold `unsafe` code: `CryptProtectData`, `CryptUnprotectData` and `LocalFree` (D50). The two data-protection calls hand out their result in memory the system allocates, as an address and a length, and reading those bytes is an unsafe operation that is no call to Windows, which the rule did not allow. The owner decided how it is done (D65): one block of a second fixed form, `std::slice::from_raw_parts_mut(address, length)`, in one function of that file; safe code copies the bytes into memory that is wiped when it is let go of, wipes the system's copy, and gives the memory back with `LocalFree`. The check allows the nine calls by name, each in one place, and that read once, with two names as its arguments; a second read, the same function by another path, another function that reads memory, a dereference, or an argument that is computed fails it. Ten breaches of the form are refused in its self-test, and three were put into the file itself on purpose and refused.
- **Stored credentials. Built in step 7 (2026-12-07).** Three pieces, each where the rules put it. `storage` seals and opens (`src/cipher.rs`, `src/secrets.rs`): it is handed a key and typed fields, and holds the only code that names the cipher. Until step 11 it was built with the cipher by a feature of its own, `secrets`, which brought `ring` and `zeroize` into the crate and which the service host asked for together with the download engine, so that the desktop program was built without it for as long as it was built without the engine; since that step the cipher is part of the crate. `service-host` says who keeps the key (`src/keeping.rs`: a trait, the keeper of the system, and the keeper that keeps nothing), asks for it when it starts, and has the download service store and take up what belongs to a download (`src/downloads/secrets.rs`). `platform-services` holds what the system offers (`src/keys.rs`): on Windows the key is sealed by the system's data protection for the user, with the three calls of the item above, and kept as the file `secrets.key` in the application's data folder, written whole or not at all; on macOS and on Linux the same code says that there is no store. Until step 11 it was behind a feature of that crate as well, `secrets`, which brought `zeroize` and the declarations of the three calls. `ring`, `untrusted`, `getrandom` and `zeroize`, and the crates that are in the graph with them for other platforms, moved from the list of what only `network-manager` may be built from to the list for every library crate (`xtask/baselines/library-dependencies.txt`): they are the same versions that do the cryptography of TLS, and none of them can open a connection or start a program. No program imports a function it did not import before: the harness reaches the engine's records and not its service, the desktop program was built without the engine then, and the audits of the three programs passed against their baselines unchanged. The functions that seal enter a baseline with the first program that starts the service: the desktop program in step 11, where they have a section of their own, and `dlm-engine serve` in step 12.
- **Digests. Built in step 9 (2026-12-07).** Each piece where the rules put it (D53; `download-engine.md` §11). `ipc-protocol` defines the six algorithms and the one way a digest is written (`src/digest.rs`): types and pure functions, as that crate holds them, used by every crate above it. `network-manager` reads what a server states of its file, with every other header (`src/headers/digests.rs`), into an algorithm and its bytes; it computes nothing. `segment-manager` computes: one pass over the file for as many algorithms as are asked for (`src/hash.rs`), built from `sha2`, which it had, and from `md-5`, `sha1` and `crc`, which are new and are on the list of reviewed crates with `crc-catalog`, the tables of `crc`: arithmetic on bytes that are handed to them, with no code that opens a connection, reads a file or starts a program, and no build script. `download-engine` decides which digest counts and compares. `service-host` finds the line of a file in the text of a checksum file the user supplies (`src/downloads/checksums.rs`), and answers the digest of a completed file on request, which `platform-services` lets it read only where a plain file of the recorded length is under the name (`files::is_the_plain_file`). No crate was given a new dependency on another crate of the project, and `storage` still takes typed values and looks into no digest.
- **Snapshots, and a database that is moved aside. Built in step 10 (2026-12-08).** Each piece where the rules put it (`database.md` §8.1 and §8.2). `storage` makes a snapshot, says which are there by their names, keeps three, and takes the snapshots along when it moves a database aside (`src/snapshots.rs`, `src/health.rs`): it names its own folder beside the database and no other, and is handed the moment, so that it reads no clock. `service-host` decides when: its download service asks for a snapshot at its start, beside its task, where the settings say so (`src/downloads/mod.rs`, `settings.rs`), and its router says what opening the database found, in `engine.info` and to a session that begins to follow the downloads (`src/router.rs`). `ipc-protocol` has the setting, the field and the event as types. No crate was given a new dependency, on a crate of the project or on any other, and no function of a system is called that was not called before: the copy is SQLite's own, on the connection that writes. A host without the download engine, which the desktop program was until step 11, made no snapshot; it did say a database that was moved aside.
- **The engine inside the desktop program. Built in step 11 (2026-12-08).** The three features are gone: `engine` of `service-host`, and `secrets` of `storage` and of `platform-services`, which it asked for. Every host has the download engine, the cipher and the keeping of the key, and the shell's own code is what it was (`phase-5a-plan.md` §4.9): the program that `pnpm build` makes holds the engine because `service-host` does. What was reviewed for it, each part before it was recorded:
  - *The libraries of the shell* (`xtask/baselines/shell-network-libraries.txt`; section 18.3, layer 2). The shell is built from 277 crates on Windows where it was 241, from 344 on Linux and from 281 on macOS. The network-capable ones that are new are `hyper`, `hyper-util`, `rustls` and `tokio-rustls` on every system, `schannel` on Windows and `security-framework` on macOS. For each, on each of the four targets, the graph was read the other way round: every path to it leads through `network-manager`, and none through a library of the desktop framework. They are recorded as the engine's, and a rule came with them: in the shell a library of the engine may be built with no feature beyond those that were reviewed for `network-manager`, which are written in the list of the library crates and in no second place. Tokio is pinned in the shell's own record as before, and gained `macros`, the `select!` of the engine.
  - *Who asks tokio for its networking.* Through its feature `engine` the service host had asked tokio for `net`, for the part of its runtime that drives connections. The rule that only `network-manager` may ask for that feature read the lines of the dependencies and not the tables of features, and did not see it. It reads both now (`xtask/src/graph.rs`). The service host asks for none of it: its runtime switches on what tokio was built with, and the networking is there because `network-manager` is part of every host.
  - *What the built program imports* (section 18.3, layer 3). On Windows the program takes three more libraries, `ws2_32.dll`, `crypt32.dll` and `bcrypt.dll`; 17 socket functions and 7 functions of the certificate stores, which are those of the engine's own program and no others; and the two functions with which Windows seals the key of the stored credentials. `listen` and `accept` are not among them, and no library that is refused is linked. The program has 16,876,544 bytes where it had 12,054,528.
  - *The programs that are audited.* The audit of built programs had a third program beside the desktop program and the harness: the tests of the service host, which held no download engine and stood for the engine-side crates that open no connection. With the engine in every host that program opens connections. Its place is taken by two that cannot: the unit tests of `storage` and those of `platform-services`, each built by itself. They are held to more than a baseline: a networking function or a function of a certificate in one of them fails the audit whatever the baseline says.
  - *What the program does when it is left alone* (section 18.3, layer 4; `reports/data/phase-5a/desktop-with-the-engine`). The measurement of Phase 3 was repeated on the rebuilt program, on Windows, on the development machine while it was in use: ten minutes each with the window open, minimised and closed to the tray. The program's own process, which holds the engine, had no connection and no listening socket in any of 3,846 readings of the system's list of sockets; it used 0.003 % of one processor core with the window open and no measurable processor time in the two other states, and 9.0 MB of memory of its own in each, where the program without the engine had 8.5 to 8.6 MB; in the tray it is one process with 29 threads, as before. The WebView's own connection to a server of its maker is what it was (`roadmap.md`, D18): seen with the window open, gone with the window. No download ran, since the window cannot add one; what the engine does with one is measured on the harness.
  - *The tests of the build that is gone.* Three tests of the service host held a host without the engine to what it said: that it refuses the sixteen methods of the downloads and the two topics as not served, and that it has no settings of an engine and takes none. They went with that build. What they asked beside the refusal is asked of the host there is: every one of the sixteen methods is refused before the handshake, refused to a role that may not call it, and held to its parameters before anything is done; a word that is no topic is a malformed request, and a refused request subscribes to nothing.
- **`dlm-engine serve`. Built in step 12 (2026-12-08).** The download service of the desktop program on a data folder of its own, speaking the protocol on its standard input and output (`phase-5a-plan.md` §4.10; `api.md` §1.10; D52). Each piece where the rules put it:
  - *The protocol over lines* is `service-host`'s (`src/lines.rs`): it reads request envelopes, one a line, hands each to the router before it reads the next, waits for the answers side by side, and writes answers and events, one a line. It is the only new code that knows the envelopes, and `service-host` knew them already. Reading and writing are done on two threads of their own, and the answers are waited for on the thread that serves, on a runtime of one thread: nothing of it runs on the engine's runtime, which stays the engine's (section 3.1), and no feature of the runtime library was added for it, since the standard input and output are read and written as the standard library does it.
  - *The harness* starts the host and hands over its two streams (`apps/engine/src/serve.rs`). It depends on `service-host`, `download-engine` and `platform-services`, as before, and names neither `ipc-protocol` nor `storage`; the rule of the crates did not change. The other commands of the harness are what they were and call the engine directly: the measurements of Phases 4A to 4D are made with them.
  - *The router* got two small things for it (`src/router.rs`). A session can be bound to one role by the way it came: whoever comes through `serve` is the program that started it and has the role `cli`, and asking for another is refused (D75; `api.md` §1.5). And whoever hosts the engine can ask it to end in order while the sessions stay, so that the end of the input of `serve` is what `engine.shutdown` with `pause_all` is: the downloads at work are queued again, what that does to them is said to the client, and then the program ends. The desktop program uses neither: its sessions have the role they ask for, and it ends its host as before.
  - *What the program is now.* `serve` starts the whole host, so the harness holds the router, the download service, the log and the keeping of the key: 10,539,008 bytes in a release build on Windows, where the build for measurements of two days before, which had none of that, has 7,729,152. Its imports are what they were, with two more: the two functions with which Windows seals and opens the key of the stored credentials for the user (`CryptProtectData`, `CryptUnprotectData`), which the desktop program imports since step 11. They were reviewed and recorded in the baseline of the harness (section 18.3, layer 3). The baselines for Linux and macOS have no such store and are expected to stand as they are; the workflow says whether they do.
  - *What it does not do.* It listens on nothing, has no endpoint, and connects for the downloads it is given and for nothing else: `scripts\engine-network.ps1` asks Windows for its sockets before it is given a download, while four are fetched and after they are there (section 18.3, layer 4).
  - *Round H of the kill loop* (`xtask/src/killloop/service.rs`; section 13) ends it by force with four downloads on record and at most three at work, and asks every start after a kill, in the protocol, what it has on record.
- **`apps/cli`,** the `dlm` client, is created in Phase 7 (D52), with the endpoint that a client needs to reach an engine that is running.

## 5. Download engine

Specified in `download-engine.md`. In one paragraph: every download starts on one connection whose first request doubles as the capability probe; ranges are split dynamically by handing unrequested tails to new connections; connections are added only after a measured gain; all segments write to one partial file at their final offsets through a fixed buffer pool that provides backpressure; progress is recorded only after the data is synced; resume revalidates the source and restarts from zero when it changed.

## 6. Queues, scheduler and limits

### 6.1 Queues

- Every download belongs to exactly one queue; a default queue always exists.
- A queue has a priority, a maximum number of simultaneous downloads (1 means sequential), an optional speed limit, and a running or idle state that is persisted.
- **Admission.** Whenever a slot frees, the next download is chosen from running queues by queue priority, then download priority, then position, subject to the queue's limit and the global limit from the resource mode.
- **Manual start.** Starting a download by hand bypasses queue order but still counts against the global limit; if no slot is free it waits at the front.
- **Recovery.** Queues that were running when the engine stopped resume at the next start.

### 6.2 Scheduler

- Schedules are rows in SQLite with a start time, an optional stop time, a recurrence (once, daily, selected weekdays), target queues, and actions.
- Start actions: start the queues, set a speed limit, set a resource mode. Stop actions: stop the queues, clear the limit.
- On completion: nothing, quit the app, sleep, or shut down. Sleep and shutdown are opt-in per schedule and show a 60-second cancellable countdown.
- Times are local wall-clock times, converted to instants with the system time zone at evaluation, which keeps daily schedules correct across daylight-saving changes. A time that does not exist on a given day fires at the next valid minute; a repeated time fires once.
- **Missed runs.** If the engine starts or the machine wakes inside a schedule's window, the start action runs immediately. If the window has passed, the run is skipped and logged.
- The timer lives in the engine and is described in `download-engine.md` §17. No frontend timer is involved.

### 6.3 Bandwidth

Global, queue and download limits are enforced by the hierarchical limiter in `download-engine.md` §14.

## 7. Storage

Specified in `database.md`: SQLite in WAL mode, one writer thread, migrations, and a write pattern in which progress reaches the database only at checkpoints.

## 8. Desktop UI

### 8.1 Stack

React, TypeScript, Vite and Tailwind CSS, TanStack Table and TanStack Virtual for the list, and a small Zustand store. Dialogs use the browser's own `<dialog>` element, which is accessible by itself; Radix UI primitives are added for menus and tabs when the interface needs them (Phase 5B). Icons are individual inline SVGs. Exact versions are pinned when the workspace is created.

Decided on 2026-12-11 with the plan of Phase 5B (`phase-5b-plan.md` §2.7; `roadmap.md`, D85): the list is built without TanStack Table, TanStack Virtual and Radix UI, and without any new package of the interface. Rows have one height, so the part of the list that is on screen is arithmetic on the scroll position, and sorting and filtering are the engine's; a menu is a list of buttons with the keyboard handling of its role. If a step shows that this costs more than it saves, the package is named to the owner first.

### 8.2 Layout

Navigation sidebar (the views listed in the brief plus custom categories), toolbar, search field, download table, a details panel for the selection, and a status bar with totals, current speed, resource mode and optional resource indicators. Dialogs: Add URL, Add multiple URLs, queue manager, scheduler, media selection, settings with twelve pages.

### 8.3 Rules that keep the UI cheap

1. Rows live in a store keyed by download id. A row component subscribes to its own row only.
2. The list is windowed twice: the engine returns only the rows for the current filter, sort and scroll position, and the table renders only visible rows.
3. A progress event patches three numbers per affected row. Visible active rows re-render at most four times per second.
4. When the window is hidden or minimised the page unsubscribes from progress and statistics and runs no timers.
5. No continuous animation: progress bars change width without transitions, there are no perpetual spinners, and no blur or shadow effects on scrolling content. The reduced-motion preference is respected.
6. The UI shows only what the engine's capability list contains. Missing features are disabled with the reason.

**As built in step 3 of Phase 5B** (`phase-5b-plan.md` §4.2 and §4.3; `roadmap.md`, D88). The page's data about the downloads is in `apps/desktop/src/state/`, and none of it needs a component: the tests of it run without a document.

- **Rule 1.** Rows are held by the number of their download, and whoever shows one row is told of that row and of no other (`keyed.ts`). The numbers of the downloads at work are held the same way, apart from the rows: three numbers a download, as the engine last sent them, and nothing is computed between two messages. The numbers of at most 64 downloads are kept, those that were named last.
- **Rule 2, the engine's half.** The page holds one window of the list, at most 500 rows around what is looked at, with the count of all that match and the order of the window as numbers (`listStore.ts`). It asks for another window when fewer than a hundred rows are held beyond what is looked at on a side where the list goes on. The engine sorts, filters and counts; the page does none of the three. The table's half of the rule is built in step 4, below.
- **What an event does.** A changed row that is held is replaced at once. The window is read again when a download was added or removed, when a row changed its state, the value the list is sorted by or what the text is looked for in, and for every change of a download whose row is not held. The counts are read again when a download was added, removed or changed its state. Both are read **at most twice a second**, however many events arrive: the first at once, the next no sooner than half a second after it began, one reading at a time (`reader.ts`). A thousand events in a second cost three readings of each. A page at rest has no timer.
- **Answers and events travel separately.** An answer for a list that was left is dropped. A row that the engine told of while a window was being read keeps what it was told when the answer comes, which may have been made before the change, and the window is read once more.
- **Rule 4.** While the page cannot be seen it follows neither the numbers nor the downloads: the engine is told to stop sending both, in one request (`events.unsubscribe`), and makes no numbers for it. It reads nothing and keeps no timer. When it is seen again it follows first and reads the list and the counts then, so that no change falls between the two. The numbers of before are forgotten. The settings are followed throughout, as the theme is the page's own.
- **Who tells the page that it cannot be seen.** The page asks its document (`bridge/pageVisibility.ts`). On Windows the document does not know by itself: WebView2 lives in a child window, which hears nothing when the window around it is minimised, and Microsoft leaves it to the host to say so. Measured on the built program before anything was done about it: the page of a minimised window was handed the numbers of a download four times a second. So the shell hides the WebView of a window that is minimised and shows it when the window is back (`window.rs`, `follow_minimising`), and the document then reports what is so. With it: nothing at all was handed to a minimised window, the download went on, and the keys were on the same button of the page when the window was back (`scripts/desktop-e2e.ps1`). A window that is closed has no page. Not held: a window that is covered by others or is on another desktop still counts as seen; and on macOS and Linux the shell does nothing of this, because nothing was measured there (`roadmap.md` §2.1).
- **When the engine says that events were lost** (`api.md` §1.11), nothing the page holds is known to be right: the numbers are forgotten, the list and the counts are read again, by the same rule of twice a second, and the settings are read again.
- **The engine in the tests** (`test/fakeEngine.ts`) keeps to the same rules: one handshake, events only for a topic that is followed, a list as a window of what matches in the order asked for. Its answers are declared by the generated types, so a method whose declaration changes no longer fits until the file follows.
- **The first thing that shows any of it** is the status bar: how many downloads are at work and how many wait, as the engine counts them, and the rate of those its last message named, added up. Where a count failed it says so and why, in place of numbers that may no longer hold. Only the state of the engine is announced to a screen reader; the counts and the rate change too often for that.

**As built in step 4 of Phase 5B** (`phase-5b-plan.md` §4.2; `roadmap.md`, D89). The list is in `apps/desktop/src/list/`: the table and its rows, the groups beside it, the search field, and what is said of a list that is being read, could not be read or holds nothing.

- **Rule 2, the table's half.** Every row is 28 pixels high, so which rows are on screen is arithmetic on how far the table is scrolled (`DownloadsTable.tsx`). The document holds the rows that are on screen and six beside them on each side, whatever the list holds: 26 rows in the window as the program opens it, with a hundred downloads on record and with 100,000, and 32 in the middle of a list (`scripts/desktop-e2e.ps1`). The table tells the store which rows are looked at, and the store asks the engine for another window when they come near the edge of what it holds. A row whose window has not arrived yet has its place and its number among the rows, and says that it is being read. A list is laid out to a million rows at the most: a document cannot be made taller than a browser lets an element be, some thirty-three million pixels, and a million rows are below that. A longer list says so, and a group or a search makes it shorter.
- **Rule 1, in the table.** A row reads the row of its own download and the numbers of its own download, and is drawn again when one of the two changes (`DownloadRow.tsx`, `useKeyed.ts`). The table is drawn again when the order of the window changes, and not when a row does.
- **Rule 3.** A row at work shows what the engine last sent for it, which is ahead of the record: how much is there, the rate and the connections. The per cent is cut and not rounded, so nothing is at a hundred before all of it is there. The time left is what is missing divided by the engine's own rate, and is not shown without a size or without a rate. A row at rest shows its record, whatever was sent for an earlier run. Nothing is computed between two messages, so a row at work is drawn as often as the engine sends, at most four times a second (`cells.ts`).
- **Rule 5.** The bar of a row changes its width without a transition. That a list is being read is said in words, and only when the engine has taken longer than 300 ms over it: it answers in a few, and a note that came and went with every answer would be all that is seen of it.
- **Nothing moves while another list is read.** Another group, another sort or another search gives up what was held of the list before, at once (step 3). The table keeps its height meanwhile and its rows come back into it; the line that says how many a search found keeps its place, without a number until there is one. Only a list that is known to hold nothing is as high as its heads, with the reason below them: that nothing is on record, that no download is in the group, or that none has the text.
- **Sorting, searching and the groups are requests.** The head of a column the engine has a key for is a button: pressed once it has the list sorted by that column, in the direction in which what is looked for stands first; pressed again it turns the list round; pressed a third time it gives the list its own order back, the newest first (`columns.ts`). The search asks when the typing has paused for a third of a second, or at once at Enter, and takes 256 characters at the most; the page says how many downloads were found. The groups are sets of states with the engine's counts: the page adds up the states of a group and counts no rows.
- **Columns.** Ten: name, size, progress, speed, time left, state, added, completed, connections, address. The first six are shown while nothing else is remembered, and are as wide together as the list is in the window the program opens with. Which are shown, in which order and how wide is read from what the interface remembers (`interface` in the settings, `api.md` §1.11); the controls that change it come with the settings pages, in step 9.
- **A download that has no name yet.** The engine has the name of a file once the user or a server named it, which for a download that never started is not yet. Until then the list calls it by the end of its address, read as text, without characters that are not drawn or that turn round the direction of what follows them; the whole address is the tip of the cell. The engine sorts such downloads by an empty name, in the order they were added in (`roadmap.md` §2.1).
- **Text is text.** Everything a row shows is text: a name, a type or an address that a server wrote as markup is shown as its characters. A lint rule refuses the ways in which a component could hand the document markup (`eslint.config.js`), and a test shows a name that is written as markup (`phase-5b-plan.md` §8, check 7).
- **Names in the document.** The table, each row, the head of each column and the status bar have a name in the document (`downloads-grid`, `downloads-row-<place>`, `downloads-head-<column>`, `status-bar`), so that a script finds them whatever they say. The rate of a download stands in its row and in the status bar.

**As built in step 5 of Phase 5B** (`phase-5b-plan.md` §4.4; `roadmap.md`, D90). The commands for the downloads are in `apps/desktop/src/list/` (the toolbar, the two menus, the question, what is offered and why) and in `apps/desktop/src/state/` (what is selected, how a command is sent, what is said).

- **Downloads are selected by their numbers, never by their places** (`selectionStore.ts`). A list is read again while it is looked at, and a place holds another download afterwards. Up to a thousand are selected one by one, as many as one request names, each with its row as the engine last told it, so that the page knows what a command would do to a download that has left the rows it holds. Beyond that, **everything the list holds as it is asked for** is selected as one thing, without a number for each: also the rows the page has never read. While everything is selected no row is taken out one by one. Another group or another text gives the selection up, since a command must not reach what nobody sees; another sort keeps it. A download that is taken off the record is selected no longer.
- **What a command is for:** what is selected, and where nothing is selected, the download the keys are on, whose row is marked at all times (section 8.4).
- **What is offered** follows the table of `api.md` §1.9 (`commands.ts`, `offers.ts`): a command is offered when it does something for at least one of the downloads it would be for. One that is not offered stays a button that can be reached, says why, and is not sent when it is pressed all the same. For everything a group holds the engine's counts decide; with a text that is searched for the page cannot know, offers the command, and the question says how many downloads it is for. The engine decides what a command does; the page decides only what it offers.
- **How a command is sent** (`commandRunner.ts`). For downloads that are named: at once, in requests of at most a thousand numbers. For everything: the part of the list is walked in portions of 500 without its rows being shown, with the states in which the command does something and the text, the oldest first, so that a download added meanwhile stands behind everything. A command takes most downloads out of the states it asked for, which moves the others forward: the same place is read again after each portion, a download is told a command once, and where a portion holds nothing but downloads that were told already the walk moves on behind them. One command is carried out at a time, and none is offered meanwhile. What the engine refused is shown above the list until it is dismissed: how many, and why, by the state the downloads are in, or in the engine's own words; the first twenty reasons are kept and the rest counted.
- **A question first, where a command removes or is for everything** (`CommandDialog.tsx`, `useCommands.ts`). A command for everything says first how many downloads it is for, which the engine counts, and has nothing to say yes to where that is none. **A removal asks one question with two answers of their own:** the button takes the records off the list, and a box says whether the files of the completed downloads are deleted with them. The box is made anew, empty, every time the question is asked; nothing ticks it but the user, and nothing keeps what it was. "Clear completed" takes the records of all completed downloads off the list, whatever is selected or shown, has no box, and never asks for a file to be deleted (`phase-5b-plan.md` §8, check 6). When a command for everything is done, nothing is selected.
- **Where the commands stand.** Above the list, in a line that is there whatever is selected, so that selecting a row moves no row: Start, Pause, Resume, Stop and Remove as buttons, and Copy address and Clear completed behind a last button, More. The menu of a row, at a right click or at the menu key, has the first five and Copy address, for what is selected; a row outside the selection is selected by itself first. Beside the commands the line says how many downloads are selected, and has a button that selects everything the list shows and one that selects nothing. The line takes the place of two rows: the document holds 24 rows in the window as the program opens it, and 30 in the middle of a list.
- **Copy address** puts the addresses of the selected downloads on the clipboard, one to a line, and is not offered for everything. One file names the clipboard of the document, to write a text to it (`bridge/clipboard.ts`); a lint rule keeps every other file from naming it and that file from reading it (`eslint.config.js`). The system WebView lets a page write while its window has the keys, which it has when a user asks; where it refuses, the page says why.
- **On the built program** (`scripts/desktop-e2e.ps1`): a download at work is paused, resumed, stopped and started through the window, and while it is paused its server is asked for nothing and hands over not a byte; of two completed downloads that are removed, the file whose box was ticked is gone and the other is where it was; and a thousand downloads that a search found are stopped and then removed, with 100,000 on record: stopped 0.7 to 1.0 s after the press of the button and removed after 0.7 s, the question and its answer included.

### 8.4 Accessibility and appearance

Everything is reachable from the keyboard. The virtualised table uses grid semantics with row counts and indices. Dialogs manage focus. State changes are announced to screen readers; progress ticks are not. Light and dark themes follow the OS preference with a manual override. All strings are externalised from the start; v1 ships English.

**As built in step 4 of Phase 5B** (`phase-5b-plan.md` §4.11; `roadmap.md`, D89):

- **The table is a grid** that says how many rows it has in all and the number of each row and of each cell, so that a screen reader says the place of a row among all of them, also of a row that has just been read. The table itself has the focus, one stop for the Tab key, and names the row the keys are on. The arrows move by a row, Page Up and Page Down by what is on screen, Home and End to the first and the last row, with the control key or without; they move through all rows, also those that are not in the document yet, and the table scrolls no further than it takes to show the row. A click puts the keys on a row. The row the keys are on follows its download when the list is read again and the download stands elsewhere; where the download is gone, the keys stay at the place. The row is marked at all times and outlined while the table has the focus.
- **What Windows tells a screen reader of it** is held on the built program, through the interface a screen reader uses (`scripts/desktop-e2e.ps1`): the table says how many rows it has, whatever part of them is in the document; given the keys, it is the row that reports them, and it is the same row after the window was minimised and brought back; the head of a column says whether the list is sorted by it, ascending or descending; and the table is called by the group it shows.
- **The heads** of the columns the list can be sorted by are buttons, reached with the Tab key. **The groups** beside the list are buttons whose names carry their counts, "Paused 12", and the one that is shown is marked as the current page. **The search** is a search field with a name.
- **What changes often is announced to nobody.** The bar of a row is for the eye and has no role; its number stands beside it as text, and is read by whoever goes to the row. Of the status bar only the state of the engine is announced (step 3).
- **Not built in that step:** Space to select, Delete to remove and the announcement of a change of state, which came with the commands of step 5, below; and Enter for the details, which comes with step 7.

**As built in step 5 of Phase 5B** (`phase-5b-plan.md` §4.4 and §4.11; `roadmap.md`, D90):

- **Selecting with the keys and the mouse.** Space selects the row the keys are on, or takes it out of the selection; the keys that move select on their way while the shift key is held, from where a row was last chosen by itself; Ctrl+A selects everything the list holds; Escape selects nothing. A click selects a row and no other, with the control key one more or one fewer, with the shift key a range. Delete asks to remove what is selected, and the menu key, or Shift+F10, opens the commands at the row the keys are on. A row says whether it is selected, and the table that several can be.
- **The commands are a toolbar:** one stop for the Tab key, and the arrows, Home and End move among its buttons. A command that is not offered is marked as such and is not taken out of reach: it can be reached with the keys, says why it is not offered as its description and as its tip, and says it aloud when it is pressed. **A menu** takes the keys when it opens, moves with the arrows, Home and End, closes at Escape, at the Tab key and at a click beside it, and gives the keys back to where it was asked from. The button More says whether its menu is open, and closes it when it is pressed again.
- **The question** is the browser's own dialog, which keeps the focus inside. The keys begin on the answer that changes nothing.
- **What is said to whoever listens and does not look** (`announcer.ts`, `Announcements.tsx`): what a command did, "Pause: done for 1 download."; why a command that was pressed is not offered; and the state a download has come to, for a download that is followed, which is one that is selected or has the keys. Changes are gathered for half a second: of a download that passed through three states only the last is said, and of more than three downloads how many changed and to what. The numbers of a download are said to nobody, and nothing is said of a download nobody follows: its row says it to whoever goes there. The texts stand in a part of the document that is not drawn, a log, which keeps the last four; a timer runs only while something waits to be said, and a page that cannot be seen forgets what waited.
- **What Windows tells a screen reader of it**, held on the built program (`scripts/desktop-e2e.ps1`): the commands are a toolbar with a name; a command that is not offered is reported as not enabled, with the reason as its help text; a row can be selected and says whether it is; the button More opens and closes its menu at "expand" and "collapse", and the lines of the menu say the same of themselves as the buttons; the question is a window that is called by what it asks, its box is a check box that says whether it is ticked, and what the page says can be read line by line. Through that interface a row is selected alone: the page takes "add to the selection" for a click, so whoever cannot use the keys selects several with the button that selects everything a search or a group shows.
- **Not built yet:** Enter for the details of a download, which come with step 7.

### 8.5 Tauri integration

- **Commands.** One command carries engine requests and one channel carries events, both using the envelopes in `api.md`. A handful of shell-only commands cover window and tray behaviour.
- **Capabilities.** The window is granted those commands, the folder picker and window controls. It has no general filesystem, shell or HTTP permission (`security.md` §10). Decided for Phase 5B (`phase-5b-plan.md` §4.7): five commands of the shell join the five of Phase 3, for choosing a folder, for opening a file or its folder by the number of a download, for what the shell has to tell the page, for the answer to a quit, and for loading the page again; nothing of Tauri's own is granted. The last of them, `shell_reload`, is built since step 2 of that phase, so six commands are granted today (`api.md` §1.1); its button is in the diagnostics view until the settings have their Advanced page.
- **Diagnostic arguments.** Five arguments exist for the test and measurement scripts, and are honoured only when the environment sets `DLM_DIAGNOSTICS=1`: an ordinary launch cannot switch them on, and a launch that is handed to the running program is read without them. Three are of Phase 3: `--timing-report <file>`, `--isolation-test <port>` and `--isolation-report <file>`. Two are of step 2 of Phase 5B (`phase-5b-plan.md` §4.10). `--folders <folder>` keeps everything a run writes below that folder: `data`, `logs` and `cache`, with the files of the WebView in the cache, and `downloads` as the folder the interface proposes. Such a run asks the system for none of the folders of its user; one file of the shell, `folders.rs`, is the only one that asks at all, a test holds its one function to that, and a rule of `cargo xtask check-architecture` holds the rest of the shell to the file. The folder is named by its whole path. A launch whose `--folders` names none does nothing and ends with exit code 2: it must not go on in the folders of the user instead. What is still read in every run is the environment, for the folders a cloud client synchronises, which is how the engine keeps its database out of them. `--delivery-report <file>` has the shell count what it hands to its windows of the engine's events, by name and by second, and how often a page asked for its events, and write that to the file when the program ends; a run that was not asked counts nothing.
- **Tray.** Show, pause all, resume all, speed-limit toggle, mode, quit. The tooltip shows a summary updated at most once per second while transfers are active. Decided for Phase 5B (D85): the summary is counts, how many downloads are at work and how many wait, and no speed, so that the shell follows no progress while there is no window; "pause all" and "resume all" are done by the shell as a client of the engine, in portions, without a word of their own. The speed-limit toggle comes with the limits of Phase 6.
- **Plugins.** Single-instance, dialog, notification, opener, and updater in Phase 12. Decided on 2026-12-11: the dialog plugin in Phase 5B, for choosing a folder, called by a command of the shell (D80); no opener plugin, since a file is opened by a call of `platform-services` (D81); the notification plugin in Phase 12, with the installer (D82).
- **Linux.** The tray is not available on every desktop. When the app cannot confirm a tray is visible, the close button minimises instead of hiding, and a second launch always re-opens the window.

### 8.6 Sequencing

Under the owner's priorities the interface is built in two steps. Phase 3 delivers only a skeleton: the layout frame, a settings dialog on real persisted settings, and a diagnostics panel. The download list, dialogs, toolbar actions and remaining settings pages are built in Phase 5B on top of the working engine (`roadmap.md` §3). No interface polish precedes a working engine.

## 9. Browser integration

### 9.1 Parts

1. **Extension.** One TypeScript code base built into three packages with their own manifests. Manifest V3 everywhere: a service worker in Chrome and Edge, an event page in Firefox.
2. **Bridge.** `dlm-bridge`, a small executable started by the browser for each message. It validates input and talks to the engine with the restricted `browser` role.
3. **Registration.** Per-user native-messaging manifests written by the app (registry keys on Windows, JSON files on macOS and Linux) when the user enables integration for a browser, and removed when they disable it.

### 9.2 Capture flow

```text
1. The browser starts a download and tells the extension
   (Chrome/Edge: downloads.onDeterminingFilename; Firefox: downloads.onCreated).
2. The extension applies its rules: integration enabled, http(s) GET, file type and
   minimum size, excluded sites.
3. The extension sends "capture" to the bridge and waits briefly.
4. The bridge validates the message and calls bridge.capture on the engine.
5. Accepted      -> the extension cancels and erases the browser's download.
   Anything else -> the browser's download continues untouched.
```

The browser's download is cancelled only after the app has accepted it.

Other entry points: context-menu items for a link, a selection and "all links on this page" (using `activeTab` and `scripting` at the moment of the click), and a popup showing connection status with an on/off switch.

### 9.3 Browser differences

| | Chrome | Edge | Firefox |
|---|---|---|---|
| Background | Service worker | Service worker | Event page |
| Hand-off event | `onDeterminingFilename`: name, type and size are known | Same | `onCreated` only: name and size can be incomplete, so the engine's own probe fills them in |
| Host manifest caller list | `allowed_origins` | `allowed_origins` | `allowed_extensions`, with a fixed add-on id |
| Media button on YouTube pages | Not accepted by the Chrome Web Store | To be checked at submission | To be checked at submission |

Other Chromium browsers (Brave, Vivaldi, Chromium) can use the Chrome package with their own host-manifest locations; that is planned after v1.

### 9.4 Permissions

Install-time: `downloads`, `contextMenus`, `nativeMessaging`, `storage`, `activeTab`, `scripting`, and no host permissions.

Optional, requested when the user enables the feature:

- **Use my browser session** (`cookies` plus host access): needed for downloads behind a login. Without it such downloads are refused by the server, and the extension leaves them to the browser.
- **Detect media in the active tab**: off by default.

### 9.5 Limits

- A link that works only once may already be used up by the browser's own request before hand-off.
- Downloads started by a form POST, and `blob:` or `data:` URLs, stay in the browser.
- Browsers installed as Snap or Flatpak packages may be unable to start a native-messaging host.
- Firefox is not installed on the development machine; Firefox work needs it.

## 10. Media manager and FFmpeg worker

### 10.1 Tools

| Tool | Role | Distribution |
|---|---|---|
| yt-dlp | Metadata, formats, playlists; downloader for sources that need it | Not bundled. Installed on request from the official release with checksum verification, or the user's existing copy is used |
| FFmpeg, FFprobe | Merge, remux, convert, probe, thumbnails | Same. The on-request build is an LGPL build |
| JavaScript runtime (Deno) | Required by yt-dlp for some sites, including YouTube | Same |

Nothing from these projects is linked into the application. Each runs as a child process.

### 10.2 Flow

```text
URL -> media.probe -> title, creator, thumbnail, duration, real format list
    -> user selects format(s), or audio only
    -> transfer (native engine or delegated, section 10.3)
    -> merge / remux by stream copy if the selection needs it
    -> optional conversion, only when the user asked for it
    -> completed item in Videos or Music with stored metadata
```

- The format list is exactly what the source reports. Sizes marked approximate by the source are shown as approximate.
- If the tools are missing, the media views say so and offer installation.

### 10.3 Native and delegated transfers

| Source reports | Transfer | Shown as |
|---|---|---|
| A plain range-capable HTTPS file, on a source verified to work this way | Native engine (segmented, limited, checkpointed) | Normal download |
| Manifest-based streams (HLS, DASH), or a site with special delivery rules such as YouTube | Delegated to yt-dlp's downloader, with real progress parsed from its output | Download labelled "handled by yt-dlp" |

Consequences of delegation, stated plainly: such downloads do not use the adaptive controller; their speed limit is fixed when they start and re-applied by a brief pause and resume when the limit changes; resume follows the tool's own rules. They still count against connection and active-download budgets. Moving more sources to the native engine is Phase 10 work, source by source, after tests.

### 10.4 Processing

- **Remux before transcode.** If the chosen streams already fit the requested container, they are copied without re-encoding: no quality loss and little CPU. Re-encoding happens only on an explicit request, never automatically.
- **Honest format lists.** Conversion targets offered are those the installed FFmpeg reports as supported encoders. An LGPL build has no libx264 or libx265, so H.264/H.265 software encoding is offered only if the user supplies a build that includes it or a hardware encoder is present.
- **Worker.** Jobs run in a queue separate from downloads, with their own concurrency and thread limits from the resource mode, at reduced process priority. Progress comes from FFmpeg's machine-readable progress output against the duration from FFprobe.
- **CPU limits.** A hard cap is applied where the platform has one (Windows job objects; Linux control groups where the session allows it). macOS has no hard cap, so priority alone applies there.
- **Cancellation and cleanup.** The whole process tree is terminated on cancel and when the engine exits. Output is written to a temporary file and renamed on success; temporary files are removed on failure, on cancel and by a start-up sweep of the app's own job directory.
- **Large files.** Probing reads container headers. Nothing loads a media file into memory.

### 10.5 Playlists and mixes

- A playlist import stores name, creator, item count and every entry in original order. The user selects items, queues them, and the playlist tracks which are done. An interrupted playlist continues with the remaining selected items.
- Long mixes are ordinary large downloads plus chapter metadata when the source has it. Splitting by chapter is an explicit stream-copy action.
- Thumbnails are downloaded or generated one at a time, only for items that have been displayed, into a size-capped cache.

### 10.6 Scope and policy

- Media features are for content the user has the right to download: their own uploads, openly licensed or public-domain material, and sources that permit downloading. The Media settings page asks the user to acknowledge this before first use.
- YouTube's Terms of Service restrict downloading to cases the service expressly authorises or its rights holders permit. The app does not check rights and cannot; responsibility stays with the user.
- DRM-protected streams are not supported and no circumvention will be built.
- The Chrome Web Store does not accept extensions that download YouTube videos. The store build therefore offers no media action on YouTube pages; pasting a URL into the desktop app is unaffected.
- This is an engineering position, not legal advice. Licensing and store terms should be confirmed by the project owner before public distribution.

## 11. Platform services

All OS-specific code sits behind traits in `platform-services`.

| Trait | Windows | macOS | Linux |
|---|---|---|---|
| `Paths` | Local app data; Known Folders | `~/Library` Application Support, Caches, Logs | XDG data, config, cache, state and runtime directories |
| `FileAllocator` | Sparse flag after capability check | `F_PREALLOCATE`, `ftruncate` | `fallocate`, sparse fallback |
| `AtomicFs` | Move without replace; reparse-point checks | Exclusive rename; no-follow opens | Exclusive rename with a hard-link fallback; no-follow opens |
| `OriginTagger` | Mark of the Web written directly, zone only, since Phase 4A. The Attachment Execution Services call (registered scanner, source address in the mark) is decided in Phase 11 | Quarantine attribute, when CI can test it | Origin extended attributes, when CI can test them |
| `IpcTransport` | Named pipe with explicit access control | Unix socket with peer credentials | Unix socket with peer credentials |
| `SecretStore` | Credential Manager | Keychain | Secret Service, in-memory fallback |
| `Autostart`, `ServiceLifecycle` | Start-up entry or logon task | LaunchAgent | systemd user unit, XDG autostart |
| `ShutdownSignal` | Console control and session-end messages | Signals | Signals |
| `Notifications` | Toast | User notifications | Desktop notification service |
| `PowerManager` | Keep-awake request; sleep and shutdown | Power assertion; sleep and shutdown | Session inhibitor; sleep and shutdown through the login manager |
| `ProcessControl` | Job objects, priority classes, CPU rate cap | Process groups, background quality of service | Process groups, niceness, control groups where delegated |
| `SystemMetrics` | Process and system counters; GPU counters | Process counters; GPU not available | Process counters; GPU vendor-dependent |
| `BrowserRegistrar` | Registry keys per browser | Manifest files per browser | Manifest files per browser |

Where a platform cannot provide something, the trait returns "unsupported" with a reason and the UI shows it.

## 12. Resource monitor and observability

- **Monitor.** Engine CPU and memory, disk and network throughput, active connections, workers and downloads. Sampled once per second and only while the panel is open. GPU use is shown on Windows and reported as unavailable elsewhere until a reliable source exists.
- **Controller inputs.** While downloads are active the resource manager samples process CPU and system memory every few seconds for its vetoes. Nothing is sampled when idle.
- **Logging.** Structured logs through `tracing` to a rotated, size-capped local file. URLs are logged without query strings.
- **History.** User-visible events are stored in the `events` table.

## 13. Testing

| Layer | What | Runs on |
|---|---|---|
| Unit | Range maths with property tests, header parsers, sanitiser, limiter with paused time, controller scenarios, schedule computation including daylight-saving cases, retry classification | All three OSes in CI |
| Fuzz | `Content-Disposition` and `Content-Range` parsers, file-name sanitiser, IPC and native-messaging frames | Linux, nightly |
| Engine integration | Real transfers against a local fault-injection server: range and no range, ignored range, wrong `Content-Range`, short body, resets, stalls, throttling per connection and overall, `429`/`503` with `Retry-After`, changing ETag, expiring URL, redirects, missing HEAD, forced content encoding, bad certificates | All three OSes |
| Large files | Multi-gigabyte generated streams verified by hash without storing a source file; memory flatness | Nightly |
| Crash recovery | `dlm-engine` killed at random points and restarted until the download completes; final hash must match | All three OSes, nightly loop |
| Disk faults | Injected write failures in unit tests; a real size-limited volume | Injected: all. Real volume: Linux |
| Filesystems | Allocation strategy, segmented writes, fallback to sequential mode, and resume after a kill, on every filesystem in `download-engine.md` §8.5 | NTFS on the development machine; the rest on CI runners using virtual disks, loop-mounted images or disk images |
| Privacy | The runtime tests of section 18.3: method check at the test server, connection log, no-route and sandboxed runs, canary values, page isolation self-test, idle silence, database content scan, data-folder growth | As listed in section 18.3: Windows first; Linux and macOS when CI exists |
| Frontend | Vitest for stores and components; Playwright against the UI with a mocked engine. Decided on 2026-12-11 (D79): no Playwright. The mocked engine is the fake engine of the Vitest tests, held to the generated types; layout, scrolling and focus are tested on the built program | All |
| Desktop end-to-end | WebDriver through `tauri-driver`: add, pause, resume, reload the page mid-download, close the window mid-download. Decided on 2026-12-11 (D79): through UI Automation instead, as the smoke test since Phase 3, with nothing installed: a script drives the release program against the engine's test server, on folders of its own. Since step 2 of Phase 5B the script exists as a frame, `scripts\desktop-e2e.ps1`, which the steps of the phase fill, and every script that starts the desktop program runs it on a folder of its own below `target\tmp\desktop-runs` and checks at its end that the application's folder of the user is as it was | Windows and Linux. Tauri has no WebDriver support on macOS, so macOS relies on the mocked-engine UI tests, the engine suite and a manual checklist. Decided (D79): Windows in Phase 5B; on Linux the built program is not started before that system has its page isolation |
| Extension | Unit tests; browser-driven tests of capture, fail-open and limits with the real bridge | Chrome and Edge on Windows and Linux; Firefox once installed |
| Performance | Scenarios in `performance.md` | Reference machines; results recorded per phase |

The fault-injection server generates content from the byte offset, so any range can be produced and any file verified without storage.

A passing run on one OS is never taken as evidence for another: the engine suite runs on each.

State after Phase 4A, on Windows only (`reports/phase-4a.md`):

- The unit and engine-integration layers exist for single-connection and for segmented transfers: 193 engine cases against the fault-injection server after Phase 4B, and every case that completes a file compares its SHA-256 with the generator's. Of the filesystem layer, NTFS has run on two drives and the fallback to one connection is shown by injected faults (`reports/phase-4b.md` §5.6). The crash-recovery layer belongs to Phase 4C.
- The crash-recovery layer is a command of the development tool, `cargo xtask kill-loop`, written in Rust so that one loop can run on every system of the workflow. It ends the built harness by force again and again and judges every file by the test server's own program. Beside it stands a model of a power cut, a file sink that forgets whatever was not synced, because a program that is ended by force loses nothing the system has already taken (`phase-4c-plan.md` §7.3 and §7.4; `roadmap.md`, D36). Built in Phase 4C and run on Windows: 240 forced ends and 2,006 power cuts (`reports/phase-4c.md`, sections 5.2 and 5.3). Phase 4D added a round through a proxy (round G, 40 forced ends), and step 12 of Phase 5A a round of the service (round H, 40 forced ends): what is ended there is `dlm-engine serve` with four downloads on record and at most three at work, and every start after a kill is asked in the protocol what it has on record (`phase-5a-plan.md` §7; `reports/data/phase-5a/kill-loop-h.txt`). In the workflow the loop is a job that is started by hand, and has not run there.
- Fuzz targets wait for the Linux CI; property tests of the parsers, the name sanitiser and the range arithmetic stand in for them (`phase-4a-plan.md` §2.3, item 12).
- The large-file layer has run by hand, as the 2 GiB and 8 GiB measurements of the report. It is not a nightly job yet, because no CI has run.
- Disk faults are injected through the file-sink interface. The real size-limited volume is a Linux job.
- Nothing has run on Linux or macOS.

## 14. Build, CI, packaging and licensing

- **Tooling.** Cargo workspace and pnpm workspace in one repository. Toolchain pinned with `rust-toolchain.toml`. `rustfmt`, `clippy` with warnings denied, ESLint with accessibility rules, Prettier, TypeScript in strict mode.
- **CI.** GitHub Actions (decision D8). Work was local until 2026-12-03, when the owner put the repository on GitHub; what the workflow's first run showed has not been read yet (`roadmap.md` §2.1). A matrix of Windows, macOS (Apple Silicon; Intel added for packaging) and Linux runs formatting, lints, unit and integration tests, the frontend and extension tests, and dependency audits. Nightly jobs run large-file, crash-loop, disk-fault, filesystem and fuzz tests. Windows and Linux run on every push; macOS ran on merges to the main branch and on demand, and since 2026-12-07 it runs on demand only, when the workflow is started by hand (`roadmap.md`, D67), because at GitHub's listed prices a macOS minute costs about ten times a Linux minute in a private repository. A platform is reported as verified only after its jobs have passed there (`roadmap.md` §5).
- **Packages.** Windows: NSIS per-user installer (no elevation), MSI optional. macOS: universal app in a DMG, hardened runtime, notarisation-ready, distributed outside the App Store because the app spawns tools and writes to arbitrary folders. Linux: AppImage, DEB and RPM.
- **Cross-compilation.** macOS bundles cannot be built on Windows and Linux packages need Linux. All three come from CI runners, not from the development machine.
- **Signing.** Windows and macOS signing need certificates and an Apple developer account that only the project owner can provide (Phase 12).
- **TLS provider.** According to its build documentation, the HTTP stack's default cryptography provider needs CMake and NASM to build on Windows, and this machine has neither. The plan is to start with the alternative provider that builds with the MSVC toolchain alone, confirm that when the workspace is created, and compare the two in Phase 10.
- **Third-party licences.** A notices file is generated from the dependency graph and CI enforces a licence allow-list (`cargo xtask licenses`; the policy is `xtask/baselines/licences.txt`). FFmpeg and yt-dlp are credited in the About dialog with links to their sources. The project's own licence is undecided (decision D9); until it is, the allow-list contains only licences that suit both a proprietary and an open-source outcome (`roadmap.md` §2.3).

## 15. Requirement traceability

| # | Requirement (brief §2) | Mechanism | Verified by |
|---|---|---|---|
| 1 | Engine independent of the frontend | Engine crates have no UI dependency; `dlm-engine` and `dlm` run without a window | CI dependency rule; engine suite runs headless |
| 2 | Asynchronous network operations | Tokio with an async HTTP client; no blocking network calls | Code review rule; lint for blocking calls in async code |
| 3 | Downloads continue when minimised | The engine does not depend on window state; minimising only drops subscriptions | End-to-end test |
| 4 | Downloads survive frontend reload and window closure | The engine runs in the Rust core or its own process, never in the page | End-to-end reload and close tests |
| 5 | Recovery after application or system restart | Checkpoint ordering, start-up recovery, optional start at login | Kill-and-restart loop |
| 6 | Stream to disk | Fixed buffer pool with backpressure | Memory-flatness test with multi-gigabyte streams |
| 7 | Adaptive connection counts | Controller driven by measured gain, with hysteresis | Controller scenario tests; throttled-server benchmark |
| 8 | Media processing never blocks downloads | Separate child processes with their own limits and lower priority | Throughput measured with a conversion running |
| 9 | Negligible GPU use | The engine links no graphics code; the UI has no continuous animation | Dependency check; GPU counters on Windows |
| 10 | Resource use measured and optimised | Benchmark scenarios and per-phase reports | `performance.md` reports |
| 11 | Supported extension APIs only | `downloads`, `contextMenus`, native messaging; no request interception | Manifest review; store submission |
| 12 | Progress reflects backend activity | Progress events carry engine counters; the UI does not interpolate | Stall test: displayed speed falls to zero when the server stalls |
| 13 | File integrity verified | Integrity levels with reference digests where available | Corruption-injection tests |
| 14 | All download states persisted | Transactional state transitions | Restart test for every state |
| 15 | No fake processing or progress | Capability-driven UI; tests use real transfers | Review at every phase gate |
| 16 | Automated tests for major operations | Test layers in section 13 | CI gates |
| 17 | Platform code behind abstractions | `platform-services` traits | CI rule on `cfg(target_os)` |
| 18 | Unsupported functionality reported honestly | Capability list and `unsupported` errors with reasons | UI tests for missing capabilities |

## 16. Decisions

AD-01 to AD-14 were approved by the project owner on 2026-12-01. AD-15 to AD-17 record the owner's additional requirements from the same review. AD-05 was revised by the owner on 2026-12-02 (decision D24 of `roadmap.md`); its history is below the table.

| ID | Decision | Alternatives considered | Reason |
|---|---|---|---|
| AD-01 | Engine as a library with a message API; in-process first, own process from Phase 7 | Separate process from the first day | Follows the brief; the boundary is real from the start and IPC is needed by Phase 7 regardless |
| AD-02 | One partial file with positional writes | One file per segment, joined at the end | No rebuild pass, half the disk writes, half the peak disk use |
| AD-03 | Dynamic segmentation by stealing unrequested tails, with bounded request spans | Fixed split into N parts up front | Connections are reused, nothing is aborted, parts stay balanced as conditions change |
| AD-04 | Start with one connection and grow on measured gain | A fixed count such as 8 or 16 | The brief forbids unnecessary connections; many servers gain nothing from more |
| AD-05 | hyper used directly, with rustls; HTTP/1.1. The engine opens every connection itself and owns it (revised 2026-12-02) | reqwest, which is built on hyper and keeps a pool of connections of its own; HTTP/2 multiplexing; libcurl bindings | The engine must never open a connection it does not need, and must be able to prove it: a permit has to live exactly as long as its connection, and that needs a connection the engine holds itself. Parallel HTTP/2 streams share one connection's limits |
| AD-06 | rusqlite with bundled SQLite on a single writer thread | SQLx | Fits the single-writer design; same SQLite version everywhere |
| AD-07 | Sync file data, then record progress | Record first; never sync | The record can never claim bytes that are not on disk |
| AD-08 | Named pipe / Unix socket with OS access control, JSON frames | Localhost HTTP or WebSocket; gRPC | No listener reachable from browsers or other users; negligible encoding cost at these rates |
| AD-09 | Stateless bridge started per message | Persistent native-messaging port | No resident process, and the extension's service worker is not kept alive |
| AD-10 | Media through external tools as child processes | Linking FFmpeg libraries; writing site extractors | Isolation, licence separation, and extractors that the upstream project keeps current |
| AD-11 | Tools installed on request or user-provided, not bundled | Bundling in the installer | Smaller installer, simpler licence position, and yt-dlp must be updated often anyway |
| AD-12 | List queries answered by the engine in windows | Loading the whole history into the page | Memory stays flat with large histories |
| AD-13 | Progress coalesced to 2–4 messages per second, none without a visible subscriber | Per-chunk events | Meets the brief's update target and costs nothing when hidden |
| AD-14 | TypeScript types generated from Rust | Hand-written duplicates | UI and extension cannot drift from the engine |
| AD-15 | No accounts, no project servers, no telemetry; all state is local | Cloud sync, usage analytics, crash upload | Owner requirement; removes whole classes of privacy risk and any cloud dependency |
| AD-16 | Outbound network access is confined to one crate | Any crate may use an HTTP client | Makes "nothing else is transmitted" something CI can check |
| AD-17 | Sequential in-order writing is the always-available fallback, chosen by declared capability and by observed behaviour | Assuming positional and sparse writes work everywhere | Owner condition on AD-02 |

**History of AD-05.** As approved on 2026-12-01 it read: "reqwest with rustls; HTTP/1.1 for segmented transfers", with "hyper directly" among the alternatives, for the reason that "redirect, proxy and resolver hooks are available". Phase 4A was built on it. That phase found what the decision had not weighed: reqwest decides inside its own pool whether a request travels on an existing connection or opens a new one, so the engine could not own a connection, could not count its connections exactly, and could not tie a permit to the life of a connection (`reports/phase-4a.md`). Of the hooks the decision named, redirects are followed by hand in any case, because every hop is checked, and the resolver hook exists one level down as well. The owner decided for hyper directly on 2026-12-02 (`phase-4b-plan.md` §2.1, option 2), and step 2 of that plan built it: `network-manager` opens a socket, adds TLS with rustls and hands the connection to hyper in one file, and a connection is a value that is closed the moment it is dropped. reqwest is gone from the engine, and with it eleven more crates on Windows, among them the one that linked Windows' own certificate verifier into the program. Every test of Phase 4A passes unchanged in what it asserts.

## 17. Risks

| Risk | Effect | Mitigation |
|---|---|---|
| Only Windows can be exercised on the development machine | macOS and Linux defects found late | CI on all three from Phase 3; Docker for local Linux engine runs |
| Media sites change often | Media features break between releases | yt-dlp is updatable independently of the app; delegated mode by default |
| Store review of the extension | Rejection or forced feature removal | Minimal permissions; no YouTube action in store builds; policies re-read before submission |
| Adaptive controller tuning | Too timid or too aggressive on real networks | Pure state machine with scenario tests; thresholds tuned on benchmarks in Phase 10 |
| Signing and notarisation | Installers trigger OS warnings | Unsigned builds are usable for testing; signing needs the owner's certificates |
| The development machine's Build Tools are half-installed and its compiler dates from 2019 | Nothing builds until the Windows SDK is added; a later native dependency may need a newer compiler | Exact installation list in `phase-3-plan.md` §2; a new exact request if more is needed |
| CI allowance in a private repository | macOS jobs use the monthly allowance quickly | macOS on merges and on demand; build caching; superseded runs cancelled |
| Branding and licence still open | Identifiers or licence terms fixed too early | Placeholders defined in one place and checked by CI; nothing registered outside the app's folder before Phase 7 (`roadmap.md` §2.1, §2.2) |
| Linux desktop variety | Tray and native messaging behave differently across distributions and packaging formats | Capability checks, documented limits, fallback behaviours |

## 18. Privacy and resource requirements

These requirements were set by the project owner on 2026-12-01 and are mandatory. They rank with the non-negotiable requirements in section 15.

### 18.1 Requirements, mechanisms and tests

| ID | Requirement | Mechanism | Verified by |
|---|---|---|---|
| PR-1 | Works without any account, login or sign-up | There is no account system and no feature is gated behind one | Review at every phase gate |
| PR-2 | Downloads transfer directly from their source to the user's local disk | The engine connects only to a download's own hosts and their redirects, or through a proxy the user configured. There is no relay | Connection log in every engine test; no-route and sandboxed runs |
| PR-3 | Downloaded and partial files are never uploaded | The network layer can build only GET and HEAD requests without a body. There is no upload code path and no project server to upload to | Request type with two variants; method check at every test server; rules 7 and 9 in section 4 |
| PR-4 | File contents are never stored in a remote database or cloud storage | No backend exists. Partial files are kept out of cloud-synchronised folders (`download-engine.md` §8.4) | Review; partial-file placement test |
| PR-5 | SQLite stays local and holds only metadata, settings, queue information, download state and recovery information. File contents are never stored in it | The storage layer accepts typed metadata only and every column is size-limited (`database.md` §1, §3.1). File bytes go from the network to the destination file and nowhere else (`download-engine.md` §8.6). The database file lives in the per-user data folder and is never copied or synchronised by the application. The one copy the application makes of it is its snapshot, since step 10 of Phase 5A: beside the database, in the same folder, and nowhere else (`database.md` §8.1) | Storage API and schema tests; database content scan and growth bound after test downloads; database path test; a listing of everything a run of the service created |
| PR-6 | URLs, file names, local paths, cookies, credentials and browsing history are never sent to analytics services | No telemetry, analytics or crash-upload component exists in the application, the engine or the extension. The page cannot make network requests. Logs stay local | Canary values; page isolation self-test; idle silence; built-program audit; ban lists as a backstop |
| PR-7 | No cloud dependency for core download functionality | Everything except the transfer itself works offline. No licence server, remote configuration or feature flags | The whole engine suite passes in a run that has no route to the outside |
| PR-8 | Efficient use of CPU, memory, network and disk | `download-engine.md` §8, §12, §13, §14 | `performance.md` scenarios |
| PR-9 | Idle CPU and memory as low as reasonably possible | No timers when idle (`download-engine.md` §17); the WebView is released when the window closes | Scenario S1 |
| PR-10 | No unnecessary background processes, polling, threads or connections | Fixed small thread pools; event-driven design; a bridge process that exists only for one message; an engine that exits when it has nothing to do | Idle inventory in S1: processes, threads, sockets, wake-ups |
| PR-11 | Economy, Balanced and Performance modes | `download-engine.md` §16 | Mode tests in Phase 4B |

Section 18.3 describes how these are enforced and tested.

### 18.2 Every outbound connection the application can make

| Connection | When | What is sent | Control |
|---|---|---|---|
| The download's source hosts and their redirects | A download or preflight the user started | The request for that file: its URL and headers, plus that site's cookies or credentials only if the user provided them. `download-engine.md` §4.4 lists every header | Per download |
| The DNS server of the user's own connection | Before the first connection to a host that is given by name | The host name, asked by the operating system on the engine's behalf. Which server is asked, and how, is the operating system's and the network's setting | Inherent in connecting to a named host |
| A proxy | Only when the user named one, or the system's setting names one and the engine follows the system (built in Phase 4D; the default on Windows and Linux) | The same requests, through the proxy and to nothing else; the names of the sources, which the proxy looks up. For an `https` source the proxy sees the name and the port and not the content. The proxy's user and password, to the proxy only | Settings |
| A media site, through yt-dlp | A media URL the user submitted | The tool's requests to that site | Per item |
| Tool release hosts | The user chose to install or update yt-dlp, FFmpeg or the JavaScript runtime | A request for the release file | Per action |
| An update server | Only if update checks are enabled. They are off until the owner decides (`roadmap.md` §2.1) | Application version and platform | Setting |

Nothing else. The browser extension makes no network requests of its own and talks only to the local bridge.

Two points of plain disclosure:

- The operating system's WebView is a system component. The application loads only bundled content in it and starts it without a route to the network, but it does not control everything the WebView runtime does on its own account. Measured in Phase 3 on Windows (`reports/phase-3.md`): while the window is open, Microsoft's WebView2 runtime keeps a connection of its own to a Microsoft server. It is made outside the WebView's network code, so none of the measures in section 18.3 reaches it, and no setting was found that stops it. It ends when the window closes, because the WebView's processes end with the window. The runtime's other requests that were seen, to Microsoft's configuration service and for updates to its components, go through the WebView's network code and are stopped. The application's own process has no connection at any time. The owner decided on 2026-12-02 how to treat the one that is not stopped (`roadmap.md`, D18): it is accepted and stated plainly, and at Phase 7 it is investigated whether the interface process can run without network access at the level of the operating system.
- Development builds run a local development server on the loopback interface. Release builds have no listening socket.

### 18.3 How the requirements are enforced and verified

Lists of banned package names are the weakest control and are kept only as a backstop. The requirements rest on four layers. Each one fails a build or a test on its own.

#### Layer 1 — Restrictions enforced by the compiler and the platform

| Restriction | Enforced by | Effect |
|---|---|---|
| Socket, DNS and HTTP types can be used only inside `network-manager` | Lint configuration that rejects those types and functions everywhere else. An exception can be granted only to a file named in a short list that the checks compare against | First-party code cannot open a connection anywhere else |
| Another program can be started only from `platform-services`, `media-manager` and `ffmpeg-worker` | The same lint, applied to process-starting types | No crate can hand data to an external program such as a command-line HTTP client |
| `unsafe` code exists in one file, `crates/platform-services/src/windows.rs`, and is nine named calls to Windows and one read of what two of them hand out (`roadmap.md`: D26, built in Phase 4B; D41, built in Phase 4D; D50 and D65, built in Phase 5A) | The workspace forbids `unsafe`, which a crate cannot switch off for itself. That one crate has lint tables of its own, the workspace's with `unsafe` denied in place of forbidden, so that the one file can allow it; the compiler still refuses it in every other file of the crate. The architecture check compares the tables with the workspace's key by key, refuses the word `unsafe` in the code of any other file, and requires that every `unsafe` block in the one file is one of the nine calls and nothing else, each made in one place, with nothing called, dereferenced or computed inside it, or the one read, made in one place, whose arguments are two names. Each part is proved with a deliberate violation | Operating-system networking calls cannot be made around the lint: none of the nine opens a connection, reads the content of a file or starts a program, the one that reads the user's settings cannot write them, and a tenth call, or a second read, fails the check |
| A request is a GET or a HEAD and has no body | The HTTP library is private to `network-manager`, whose request type has exactly two variants. Since Phase 4B the body of every request has a type that cannot hold a byte: it is fixed in the one function that hands a connection to the HTTP library, so a request with content does not compile. In every crate a lint refuses the calls that give a request another method, the library's body types that hold bytes, and a second place that hands a connection over | No other crate can write an upload request, and the network crate itself cannot either |
| A connection exists only because the engine opened it for a request (Phase 4B) | One file names a socket and opens every connection, `network-manager/src/wire.rs`, the listed exception to the lint. A connection is a value its user owns and is closed when that value is dropped; nothing keeps connections in the background, and the library's client with a pool of its own is refused by lint | The number of connections is exact, and none stays open that nobody uses |
| A certificate check cannot be switched off or replaced (Phase 4A) | Lint bans, in every crate, on rustls' two entry points for putting another verifier in its place. Since Phase 4B these are the only way there would be: the HTTP client that had switches of its own for it is gone, and Windows' own verifier is no longer in the program | No code path accepts a certificate that fails the check |
| No program is built with a test hook (Phase 4A) | The features that let a test trust its own certificate authority, treat a loopback address as public or wrap the partial file are refused in the dependency graph of every program | A product build cannot be made to trust a test certificate |
| `storage` accepts typed metadata only and does not depend on any crate that handles file content | Its public functions and its dependency list | File content cannot be handed to the database layer |
| Every database column that takes outside input has a size limit | Table constraints (`database.md` §3.1) | The database cannot hold file content even by mistake |
| SQLite cannot load extension libraries | A compile-time option, checked by a `storage` test and visible in the built-program audit | The storage layer contains no code that loads a library into the process |
| The page cannot reach a remote address | Content-security policy; no network, shell or file plugin granted to the window; navigation away from the bundled page, new windows, downloads and device permissions refused. The window is created in one place in code, never from the configuration file | Interface code is told what it may load |
| The WebView has no route to the network | It is started with a proxy address at which nothing can listen (loopback included), with name resolution switched off, and with peer connections forbidden to send UDP except through that proxy. The bundled page and the bridge are answered by the shell before a request reaches the network. Windows only so far; see the note below | A request the policy did not stop still has nowhere to go |
| Interface code cannot call network APIs | Lint rule against `fetch`, `XMLHttpRequest`, `WebSocket`, `EventSource`, `WebTransport`, `RTCPeerConnection` and `sendBeacon` | Caught before review |
| The extension cannot reach a remote address (Phase 7) | No host permissions; an extension content-security policy with no remote source | It can talk only to the local bridge |

Why the WebView needs measures of its own. The policy and the refusal of navigations were the whole of the first design. The page isolation self-test (layer 4) showed that on WebView2 they are not enough: a navigation that the shell refused still sent its request, a connection hint and a refused frame or form still opened a connection, and a peer connection sent UDP datagrams, which no policy directive governs. Each measure in the second row was added because the test showed what the others left open:

| Measure | Stops | Does not stop |
|---|---|---|
| Proxy address that leads nowhere (`--proxy-server`, with `<-loopback>` in the bypass list) | Everything the WebView's network code sends over TCP, the runtime's own requests included | UDP from a peer connection |
| No name resolution (`--host-resolver-rules`) | Every lookup, and every direct connection, since an address is "resolved" as well. A second, independent stop for TCP | UDP from a peer connection to an address |
| Peer connections only through the proxy (the profile setting `webrtc.ip_handling_policy`) | UDP from a peer connection | Nothing else; it is the only measure for this |

The third measure is a setting in the WebView's own profile, written before the WebView starts, because WebView2 offers no argument and no function for it. It is the one measure with no second line behind it, so the self-test is run on every release, and a WebView2 runtime that stopped honouring the setting would fail it. On macOS and Linux none of the three exists yet: their WebView is a different engine, and the counterparts have been neither built nor tested. Those systems stay unsupported until the self-test passes there (`roadmap.md` §5).

#### Layer 2 — Rules on the resolved dependency graph

- Built on its own, no first-party crate other than `network-manager` may pull in a network-capable library. This is computed from the resolved graph for each crate, not read from a manifest. Since Phase 4A every other library crate is judged with `network-manager`'s subtree left out, and each library crate is also compiled on its own, so that it cannot lean on a feature that another crate switched on.
- The check is a closed list, not a list of forbidden names. Each library crate may be built only from third-party crates that were reviewed and recorded in `xtask/baselines/library-dependencies.txt`, for every feature and every platform. Where a crate's features decide what it can do (`tokio`, `windows-sys`), the reviewed features are recorded too. An unknown crate fails the check whatever it is.
- What a crate asks of such a library is read from its manifest as well, because in a graph the features of a library are those of every crate that asks for it. Since step 11 of Phase 5A that means the line of the dependency and the crate's own table of features: `tokio/net` in a feature asks tokio for its networking as the line would. Until then only the line was read, and `service-host` had asked for `net` through a feature without the rule seeing it.
- The network-capable libraries of the desktop shell are listed with the reason for each, per system the shell is built for, in `xtask/baselines/shell-network-libraries.txt`: those that arrive through the desktop framework and, since step 11 of Phase 5A, those of the download engine, which is inside the shell since then. Tokio's features are recorded there as well. A change fails the check until it has been reviewed. The engine's libraries are held to more: in the shell each may be built with the features that were reviewed for `network-manager` and no others, and since those are written in the list of the library crates alone, a feature beyond them cannot be recorded for the shell. The desktop framework can therefore not switch on a server in the HTTP library, or another provider of cryptography in the TLS library, of the engine it is built with.
- The shell's configuration is checked against the reviewed one: the content-security policy directive by directive, the single capability, the absence of configured windows and plugins. The capability file must grant exactly the shell's own commands. One source file may create the window, and it must start the WebView through the function that isolates it.
- Ban lists for telemetry, analytics and crash-upload packages remain as a backstop.

#### Layer 3 — Audit of the built programs

Each built executable is scanned for the operating-system networking functions it imports, and the result is compared with a recorded baseline for that program. The bridge must import none. The engine may use sockets but not the system HTTP stacks. No program may be linked against one of those, with one exception that the owner decided on 2026-12-06 (`roadmap.md`, D58): the desktop program on Linux is linked against libsoup, the HTTP library inside WebKitGTK, because Tauri's WebView layer needs its types there. The audit allows that library for that program on that system and refuses it everywhere else. Any new import fails the check until it has been reviewed. This examines what was actually built, whatever the manifests say.

As recorded for `dlm-engine` on Windows (`xtask/baselines/imports/engine.windows-x86_64.txt`), reviewed again entry by entry in Phase 4B: 17 socket functions, none of them `listen` or `accept`, so no socket of the program can receive a connection; 7 functions of the system's certificate library, all of which read the list of trusted authorities; no function that starts a program. In Phase 4A there were seven more certificate functions, those of Windows' own verifier, which the HTTP client linked and the engine never called. They left the program with that client, so "never called" no longer has to be argued: no function that builds or checks a certificate chain is imported. A runtime test still shows that nothing is contacted while a certificate is checked. Eight libraries are refused for every program whatever a baseline says: Windows' HTTP stacks (WinHTTP, WinINet, URLMon, HTTP.sys, Web Services, WebSocket, MsQuic) and the library with which Windows fetches certificates and revocation lists. Until step 11 of Phase 5A the desktop program imported no networking function.

The baseline also records every library the program is linked against, and the imports that start another program or load code at run time. Those last two are the routes an import table cannot follow, so they are listed with their reasons and left to the runtime tests.

Since Phase 4D the baseline has a sixth section, for every function of the registry a program imports. The engine reads the user's proxy setting there (`roadmap.md`, D41), with one function that reads a value and cannot write one: `RegGetValueW` is the whole section for `dlm-engine`. A function that opens a key for writing, sets or deletes a value would be a difference from the baseline and fail the audit until it has been reviewed. For the desktop program the section lists four functions, all of which read, that it has imported since Phase 3 for the window library's dark mode and for Microsoft's WebView2 loader; they are listed since the section exists.

Since step 11 of Phase 5A the baseline has a seventh section, for the functions with which a system seals data for the user of the machine or keeps a secret for that user: the data protection of Windows and its credential manager, the keychain of macOS, and on Linux the libraries of the desktop's secret service, recorded as a whole. On Windows the functions that seal sit in the library of the certificate stores, and on macOS the keychain sits in the framework of the certificates, so a function is asked whether it is of this kind before it is taken for one of a certificate. The section came with the first program that keeps the key of the stored credentials (`roadmap.md`, D50): a program that can ask the system for a secret it keeps shows that in its list, and which ones.

**The desktop program with the engine inside** (step 11 of Phase 5A; `xtask/baselines/imports/desktop.windows-x86_64.txt`, reviewed entry by entry before it was recorded). Three libraries are new: `ws2_32.dll`, `crypt32.dll` and `bcrypt.dll`, the last for the random numbers of the cipher. Of the network it imports 17 socket functions, and of the certificate stores 7 functions, which read the list of trusted authorities: both are the functions of the engine's own program and no others, which a test of the audit tool holds the two baselines to. `listen` and `accept` are not imported, so no socket of the program can receive a connection, and no function that builds or checks a certificate chain is. The new section holds two functions, `CryptProtectData` and `CryptUnprotectData`, and nothing of the credential manager. The functions that start a program, that load code and that read the registry are the ones the program had; `RegGetValueW`, which the window library imported already, is now also what the engine reads the user's proxy setting with. What the program does with all this while it is left alone is measured from outside (layer 4, idle silence).

**Programs of crates that open no connection.** Two more programs are audited, and they are held to more than a baseline: the unit tests of `storage`, linked into one program with SQLite, the cipher and `ipc-protocol`, and the unit tests of `platform-services`. Each is built by itself, so that it holds nothing a crate beside it in the workspace switched on. A networking function in one of them, or a function of a certificate, fails the audit and cannot be recorded; the one thing they may have is the four socket functions with which Rust's standard library starts a program on Linux, a pair of sockets between a parent and its child. As recorded on Windows: the program of `storage` is linked against no networking library and no certificate library, and loads no library but the one Rust's standard library loads to print a backtrace, which is how the audit shows that SQLite is built without the loading of extensions (layer 1); the program of `platform-services` imports the two functions that seal, the one function that reads the registry, and nothing of the network, which is what the one file with `unsafe` code amounts to when it is looked at from outside. Until step 11 one program stood in their place, the tests of the service host, which had no download engine inside then; with the engine in every host that program opens connections.

**Baselines for a system this machine cannot build for.** A baseline is recorded by the tool on the system it is for. Where that is a runner of the workflow, the audit prints the whole file as it would record it, both when no baseline is there and, since step 11, when the one that is there is not what the program imports; it goes on the summary page of the run, and from there into the repository with its reasons. A file that was written by hand instead, from baselines that were recorded and from what was reviewed of a change, says so in its second line and is on a list in the tool (`xtask/src/binary.rs`, `WRITTEN_BY_HAND`); it counts as unconfirmed until an audit has passed on its system, and that audit says that it confirms it. Six files were written this way for step 11: the desktop program and the two programs above, each for Linux and for macOS. The three for Linux were what that system records: the job of the workflow audited against them in the run of `5a0817f` and passed (2026-12-08), and they carry the line of a recorded baseline since. The three for macOS wait for a run of that job, which is started by hand. A test of the tool holds every file of the folder to the form in which the tool writes one, and to what its program may hold.

#### Layer 4 — Runtime network tests

| Test | Shows | Runs |
|---|---|---|
| Method check: every test server fails the suite if it receives anything other than a GET or a HEAD without a body | Nothing is uploaded (PR-3) | Every engine test, each OS |
| Connection record: the network layer writes down every destination a request is sent towards, every address a host name led to, and the address every answer came from. Each test that gets the record back compares all three parts with its test servers; a connection that was tried and never answered is in the first part. Since Phase 4B the engine opens its connections itself, and the record has a fourth part: the address of every connection, written down at the moment the connection exists and before anything is sent on it. The tests compare that part as well, and require that every answer came on a connection the record says was opened | Direct transfer with no third party (PR-2, PR-6) | Every engine test, each OS |
| No-route run: the whole engine suite runs in a network namespace that has only a loopback interface, with every connection attempt traced | No hidden destination and no cloud dependency (PR-6, PR-7) | Linux |
| Sandboxed run: the same suite with the operating system's sandbox denying non-local network access | The same | macOS |
| Process-tree capture: every connection made by the application's processes during idle and during a test download | The same, including the shell and the system WebView | Windows. Sampling without elevation on the development machine; a complete capture needs elevation and runs in CI, or locally only with the owner's approval |
| Canary values: unique strings placed in the URL, the credentials, the referrer, the file name and the local folder of a test download, with the test server and a catch-all listener recording everything they receive. Cookies join them when the engine can send one (Phase 7) | The address and the credentials reach the source and nothing else; the file name, the folder and the names of the user and the machine go nowhere (PR-6) | Every run of the engine's tests, each OS. Windows so far |
| Header table: the names of all headers the test server receives are compared with the documented table (`download-engine.md` §4.4) | Nothing is sent that is not listed (PR-6) | Every engine test, each OS. Windows so far |
| Certificate check: a test certificate names a revocation list, a revocation responder and an issuer address that all point at a catch-all listener, once in a certificate that is accepted and once in one that is refused | Checking a certificate contacts nobody (PR-2, PR-6) | Every run of the engine's tests |
| Sockets of the running harness: Windows is asked about twice a second which connections, listening sockets and datagram sockets `dlm-engine` has while it downloads, once held to one connection and once under a ceiling of four; the test server's own count of connections is checked beside it (`scripts\engine-network.ps1`) | Seen from outside the program: every connection goes to the source, there are never more at once than the ceiling, and it listens on nothing (PR-2, PR-10) | Windows. Sampling: a connection shorter than the time between two readings can be missed by Windows, not by the server's count |
| Through a proxy (Phase 4D): the connection record has a fifth part, which of the destinations were asked for through a proxy and through which. For those, the record must name the proxy and nothing else: every socket went to the proxy, and nothing was looked up here. The proxy of the tests keeps a record of its own: what it was asked for, by name or by address, with which sign-in, and where it connected. A test compares both, and the header table at the sources shows that nothing meant for the proxy reached one | With a proxy in force every connection goes to the proxy and nowhere else, a source's name is not looked up here, and the proxy's user and password reach the proxy only (PR-2, PR-6) | Every test of a download through a proxy, each OS. Windows so far |
| The engine's tests once more through a proxy: with `DLM_TESTS_THROUGH_A_PROXY` set to `http`, `socks5` or `https`, every lab of the two test programs of the engine starts a proxy that wants a user and a password and gives it to its engines as their setting. What a test asserts stays what it is; where a download reached out is judged by the proxy's record, and the resolver of every lab must have been asked for no name at all. A test that cannot run through a proxy says why where it makes its lab | What a source may do to a download, it may do through a proxy, and none of it opens a way beside the proxy (PR-2, PR-6) | Each kind in every run of the workflow, each OS. Windows so far: 182 of 219 and 77 of 81 tests go through the proxy |
| Sockets of the running harness through a proxy: the script that asks Windows for the sockets of `dlm-engine` runs one download through an HTTP proxy with a sign-in, the server by a name only the proxy knows, and one with the system's own setting | Seen from outside the program: connections to the proxy and to nothing else, never more than the ceiling; with the system's setting, no connection the engine does not say it made (PR-2) | Windows |
| Page isolation self-test: inside the real WebView the page tries twenty ways of causing a request against listeners on the loopback interface, for TCP and for UDP: fetch, XMLHttpRequest, WebSocket, EventSource, beacon, image, media, script, style sheet, worker, connection and fetch hints, a peer connection, WebTransport, frame, pop-up, form, a link, a navigation, and one attempt that uses names instead of addresses. The listeners must see nothing at all. In a second run the WebView's own network log is read as well, which also shows a name lookup: no lookup, no connection attempt, nothing sent | The page cannot transmit (PR-6) | Every platform the shell runs on. Windows so far |
| Idle silence: no listening socket and no connection from the application's own process during ten idle minutes in each window state. The WebView's processes are sampled the same way and reported separately | No background traffic (PR-9, PR-10) | Every platform |
| Database content scan: byte sequences sampled from each downloaded file are searched for in the database and its journal, and database growth is held under a fixed bound | File content never enters SQLite (PR-5) | Every engine test that completes a download |
| Data-folder growth: during a large download the application's own folders grow only within the database and log bounds | No second copy of file content exists (PR-3, PR-4) | Large-file tests |

#### When each layer starts

| Phase | Added |
|---|---|
| 3 | Layer 1 for the crates that exist; layer 2; the layer 3 baseline for the shell; the page isolation self-test and idle silence on Windows |
| 4A | Request type, connection log, method check, canary values; the no-route and sandboxed runs once CI exists. The engine does not open the database in this phase, so there is nothing for the content scan to read; instead the dependency rules keep the engine crates away from `storage`, and a test checks that a download creates no file but its own. **In place and passing on Windows since 2026-12-02** (`reports/phase-4a.md` §5.3), together with what the build added: the header table, the certificate-check test, the lint bans on every way round a certificate check, the rule against test hooks in programs, the audit baseline of `dlm-engine` and the socket readings of the running harness. The no-route and sandboxed runs are written into the workflow and have not run |
| 4B | Delivered on 2026-12-03 (`reports/phase-4b.md` §5.3); every check of its plan passes on Windows. In place since step 2 (2026-12-02): connections the engine opens and owns, with the one file that may name a socket; the request body type that cannot hold a byte; the lint bans moved from the old HTTP client to the calls that matter now, each proved with a deliberate violation (29 in all); the fourth part of the connection record; the audit baseline of `dlm-engine` recorded anew. The test server counts how many connections are open at the same moment, and the tests of the network layer require that a session working through its requests never has two. Since step 3: no connection without a permit of the engine's connection manager, held for exactly as long as the connection exists; the ceilings for the engine, for a host and for a download hold under contention and across downloads. Since step 4: the one file with `unsafe` code and the rule that keeps it the only one, tried against the real repository with four deliberate violations (`reports/data/phase-4b/unsafe-rule-proof.txt`). Since step 10: every test that completes a download also requires that its servers counted no more connections than the download accounts for, in all and at once, with several connections as with one; the table of headers, the canary values and the certificate check hold on every connection. At the end of the phase the desktop program, built from the same sources, matches its unchanged baseline |
| 4C | Database content scan, from the first phase in which the engine writes to the database |
| 4D | Proxies (`reports/phase-4d.md`): the fifth part of the connection record; the second gate, which looks up the names of a session's proxies and no other name; the proxy of the tests with its own record; the engine's tests once more through each kind of proxy; the socket readings and the kill loop through a proxy; the registry section of the import audit; three mistakes made on purpose, each found by tests: the proxy's sign-in sent to a source, a source's name looked up here, and a source connected to directly although a proxy is in force |
| 5A, step 11 | The engine inside the desktop program: the shell's libraries reviewed and recorded with the engine's, and held to the features of the engine; the rule on who asks tokio for its networking, which now reads the tables of features too; the seventh section of the import audit; the desktop program's baseline with the engine's functions, on Windows; two audited programs that may import nothing of the network; the idle measurement of Phase 3 repeated on the program with the engine inside (`reports/data/phase-5a/desktop-with-the-engine`): in ten minutes each with the window open, minimised and closed to the tray, Windows showed no socket of the program's own process in any of 3,846 readings, and the page isolation self-test passed on the rebuilt program with the WebView's own network log read. The baselines of step 11 for Linux and macOS were written by hand; those for Linux were confirmed by the workflow's run of `5a0817f`, those for macOS wait for an audit on that system |
| 7 | Bridge audit with an empty allow-list; extension policy |
| 8, 9 | The process-start restriction exercised by the media tools; FFmpeg run without network protocols |

#### Limits of these checks

- A runtime test shows that nothing was observed in the cases tested. The layer 1 restrictions are what make the property structural.
- A lookup of a name that does not go through the engine's gate is in no record of the engine. The tests see one because their resolver writes down what it is asked; a built program uses the system's resolver, and there such a lookup would only show in a trace of the name traffic. That no code path makes one is a property of the source, held by the lint that lets one file name a socket and by the mistake made on purpose in Phase 4D.
- The system WebView is an operating-system component with behaviour of its own. It is measured and reported, and reduced with launch options where they have a measurable effect. What the launch options cannot reach is stated in section 18.2.
- The measures that isolate the WebView are settings of someone else's program. They hold for the runtime version they were tested with; the self-test is what shows whether they still hold.
- Media tools contact the site the user submitted. That site is the download source.
- A complete network capture needs elevation on Windows. Without the owner's approval or CI, the Windows result comes from sampling and is reported as such.
