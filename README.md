# Download Manager (working title: `dlm`)

A cross-platform desktop download manager with a native Rust engine, planned on Tauri 2, React and TypeScript, for Windows, macOS and Linux.

It is an independent project. Its feature set is informed by the publicly documented behaviour of Internet Download Manager (IDM); it contains no IDM code, assets or branding.

## Where your data lives

The application keeps two different things, in two different places.

| | Downloaded files | Local database |
|---|---|---|
| What it is | The actual contents of the files you download | Application metadata and state |
| Contains | The file bytes, exactly as received from the source | URLs, file names, sizes, status, progress markers, queue information, settings and recovery information |
| Where | The folder you choose, on your own local storage | A SQLite file in the application's per-user data folder on the same computer |
| How it gets there | Written directly by the engine, from the source server to your disk | Written by the application as downloads are added and progress is checkpointed |
| Stored in the database? | Never. File contents do not pass through the database | — |
| Sent anywhere? | Never uploaded | Never copied, synchronised or sent anywhere |

There is no account, no sign-in and no project server. Downloads go straight from their source to your computer. The application contains no telemetry, analytics or crash-upload component.

One thing on screen is not the application's own code. The window is drawn by the operating system's WebView. The application starts it without a route to the network and tests that the page inside cannot reach anything. On Windows, however, Microsoft's WebView2 runtime keeps a connection of its own to a Microsoft server while the window is open, and no setting was found that stops it. It ends when the window is closed; the application's own process makes no connection at all. The measurements are in [docs/reports/phase-3.md](docs/reports/phase-3.md). Whether the interface can be run without any network access at the level of the operating system is to be investigated when the engine becomes a process of its own (Phase 7).

## Status

**Phase 4B, more than one connection per download, was delivered and closed on 2026-12-03 ([docs/reports/phase-4b.md](docs/reports/phase-4b.md)); it is built, tested and measured on Windows only. Phase 4C, pause, resume and crash recovery, was approved on 2026-12-03 and is being built ([docs/phase-4c-plan.md](docs/phase-4c-plan.md)). Phase 4A, the first part of the download engine, is complete on Windows; the owner closed it on 2026-12-02 ([docs/reports/phase-4a.md](docs/reports/phase-4a.md)).** Phase 3 (foundation and shell skeleton) is complete on Windows; the owner closed it on 2026-12-02. Phases 1 and 2 were approved on 2026-12-01.

What exists:

- **A download engine for one file**, as Rust crates and a command-line harness, `dlm-engine`. It fetches over HTTP and HTTPS, checks every response before a byte of it is written, continues after an interruption where the server allows it, starts over when the file on the server changed, keeps its memory bounded whatever the file size, verifies the size or a SHA-256 the user supplies, and never replaces an existing file unless told to ([docs/reports/phase-4a.md](docs/reports/phase-4a.md)). Since Phase 4B it fetches a file over several connections where that makes the download faster: it begins on one, a controller adds more only while they bring more speed and takes them away when a server pushes back or the disk is the slow side, and it stays on one connection where a volume or a server cannot do otherwise. Every result, the measurements and one verified download from a public site are in [docs/reports/phase-4b.md](docs/reports/phase-4b.md). Since Phase 4C a download can be paused and taken up again, by the same run of the program or by the next, and survives the program being ended by force: the harness keeps a record of each download in a local database, written only after the bytes it speaks of are on the disk. The tests ended the program by force 240 times and cut the power, in a model, 2,006 times; every file was completed correctly afterwards ([docs/reports/phase-4c.md](docs/reports/phase-4c.md)).
- **The desktop program of Phase 3**: the message protocol, per-user paths, the SQLite settings store, the command router, a desktop shell with a tray icon, and an interface that offers two settings and a diagnostics panel ([docs/reports/phase-3.md](docs/reports/phase-3.md)).

What does not exist yet:

- **The desktop program cannot download anything.** The engine is not connected to it. It moves into the desktop program in Phase 5A, behind the protocol, and gets its interface in Phase 5B. The program was rebuilt and still contains no networking code.
- Proxies (Phase 4D). Every connection is direct, and proxy settings are ignored.
- Queues, scheduling, browser integration and media handling (Phases 6 to 9).

| Item | State |
|---|---|
| Name, identifier, publisher | Placeholders until the owner confirms branding |
| Licence | Not decided. This repository grants no licence |
| Repository | On the development machine and, since 2026-12-03, on GitHub, where the owner put it |
| Windows | The desktop program builds, starts and passes its tests on the development machine, including the smoke test and the page isolation self-test in the real WebView; the owner confirmed the visual checks. The engine and its harness pass their tests, the audit of the built program and the scripts below. The workflow on GitHub has not passed: at its first run all three jobs failed while their tools were set up, before anything was compiled (`docs/roadmap.md`, D39). It is repaired as work of its own |
| macOS, Linux | Not built and not run on any machine seen so far, the engine included; the workflow on GitHub has not got as far as building there. The page is not yet cut off from the network there. Counted as supported only after builds and tests have passed on each |

## Working on it

Requirements: Rust 1.100.1 (pinned in `rust-toolchain.toml`), Node.js 22 and pnpm 12, and on Windows the MSVC build tools with a Windows SDK.

| Command | What it does |
|---|---|
| `cargo test --workspace` | Rust tests |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lints, including the restrictions on sockets, process starting and `unsafe` |
| `cargo xtask check-architecture` | Dependency rules, source rules, the one file that may contain `unsafe` code, the shell's configuration, placeholder list, and a self-test that the restrictions reject what they should |
| `cargo xtask audit-binary engine-tests` | Compares what the engine-side program imports from the operating system with its reviewed baseline |
| `cargo xtask audit-binary desktop` | The same for the desktop program as last built. With `--at <file>`, for a build that was made into another folder: a program that is running cannot be replaced by a new build |
| `cargo xtask audit-binary engine` | The same for `dlm-engine` as last built: sockets are expected, the system's own HTTP stacks must be absent |
| `cargo build --release --package dlm-engine` | Release build of the harness: `target/release/dlm-engine` |
| `cargo xtask licenses` | Checks every third-party licence against the policy |
| `cargo xtask gen-types` / `check-types` | Regenerates or verifies the TypeScript types generated from the protocol |
| `pnpm install`, then `pnpm typecheck`, `pnpm lint`, `pnpm test` | Interface checks |
| `pnpm build` | Release build of the desktop program: `target/release/dlm-desktop` |
| `pnpm dev` | Development build with the interface served from this machine and reloaded on change |

The harness downloads files and reports what happened. It is a test tool for the engine, not the application's command-line client, which comes in Phase 5A.

```text
dlm-engine download <url> --dir <folder> [--name <file name>] [--sha256 <hex>]
                          [--on-conflict ask|rename|overwrite|skip] [--referrer <url>]
                          [--max-bytes <n>] [--max-attempts <n>] [--events text|json|none]
                          [--partials-dir <folder>]
                          [--mode economy|balanced|performance] [--max-connections <n>]
                          [--data-dir <folder>] [--checkpoint-interval <ms>] [--control stdin]
dlm-engine resume <id> | --all  --data-dir <folder> [--start-over] [--on-conflict <policy>]
                          [--mode <mode>] [--max-attempts <n>] [--events text|json|none]
                          [--checkpoint-interval <ms>] [--control stdin]
dlm-engine list --data-dir <folder> [--events text|json]
dlm-engine inspect <url> [--events text|json]
```

`--mode` chooses the ceilings and budgets the engine keeps to; Balanced is the default. A download begins on one connection in every mode and gets another only while that makes it faster. `--max-connections` lowers the ceiling for one download; with `1` the file comes over one connection. The final report says how many connections the download had at once at most, how many it opened in all, and why it stayed on one if something decided that it must. Both numbers count a connection from the moment the download has leave to open it, so they are never less than a server saw.

With `--data-dir` the download is put on record in that folder: a SQLite database with what was asked for, what the server showed of the file, and which parts of the file are on the disk for sure. It holds no byte of the file and no credentials. Every ten seconds, thirty in the Economy mode, the file is put on the disk and the record brought up to date, in that order. A run that is told `pause`, `stop` or `quit` on its standard input (`--control stdin`), or that gets Ctrl+C, ends in order with exit code 5; one that is ended by force leaves a record that is at most one such interval behind. `resume` takes a download up from what is on record, in the same run of the program or in the next: it asks the server for the bytes that are missing, checks first that the file there is still the same one, and starts over if it is not. `list` shows what is on record. Without `--data-dir` nothing is stored between runs.

Exit codes: `0` completed (or skipped, when that policy was chosen), `1` failed, `2` wrong usage, `3` a decision is needed (the file exists, the address expired, credentials are required), `4` the checksum did not match, `5` paused, stopped or ended in order before the file was complete. It connects to the source of the download, and to wherever that source redirects it, and to nothing else. Its final report lists every address it connected to. The page named with `--referrer` is not sent unless the server refuses the first request without it; everything a download sends is listed in [docs/download-engine.md](docs/download-engine.md), section 4.4.

On Windows, nine scripts work on the built programs. None needs elevation. The first three open the desktop program's window; the last five run `dlm-engine` against a test server on this machine and put their files below `target\tmp`.

| Script | What it does |
|---|---|
| `scripts\smoke-test.ps1` | Start, close to tray, second launch, settings, quit |
| `scripts\isolation-test.ps1 [-NetworkLog]` | Proves in the real WebView that the page cannot reach the network |
| `scripts\measure.ps1` | Start-up times, and what the program uses while idle; about 40 minutes |
| `scripts\clean-dev-data.ps1 [-Remove]` | Lists or removes what the development build has stored |
| `scripts\engine-harness-test.ps1 [-Profile release]` | Every kind of outcome of the built harness: exit codes, the file's SHA-256, what is left behind; two downloads side by side, one that adds a connection by itself and one held to a single connection; and a download with a data folder that is paused by a word, taken up, ended by force and taken up again, after which a download of 256 MiB may make the database 64 KiB larger and no more |
| `scripts\engine-network.ps1 [-Profile release] [-Ceiling <n>]` | Asks Windows which sockets the running harness has, once held to one connection, once under a ceiling, and once with a data folder, paused half way and taken up by the next run: every connection goes to the source, there are never more than the ceiling at once, and it listens on nothing |
| `scripts\engine-measure.ps1 [-Scenarios <list>] [-OutputFolder <folder>]` | Throughput, processor time, memory, threads, bytes written and connections, for one connection and for several, with the connections a download had second by second and every decision about them; checks the ceilings on connections and the memory target of `docs/performance.md`. About half an hour and about 72 GiB of disk writes. Without `-OutputFolder` the scenarios it runs replace their rows in `docs\reports\data\phase-4b`; `-Scale 0.03 -Runs 1` tries the script with small files. Four scenarios that write nothing (`net`, `net-tls`, `net-8`, `net-tls-8`) run only when they are named. `-HarnessFolder`, `-Append`, `-Processors` and `-Priority` measure the programs of another version in turns with the present ones, on chosen processors: two versions can only be compared in the same hour |
| `scripts\engine-measure-records.ps1 [-Scenarios <list>] [-OutputFolder <folder>]` | What the records cost a download: how long the writer stands still for each checkpoint, at the product's interval at full speed and from a server that sends 32 MiB a second, and at an interval of a second; how long a pause takes until every connection is closed and until it is on record, and how long the next run takes to its first new byte, with a strong entity tag and with the comparison of an overlap; the peak memory of a download with records, with the buffer pool in full use; and three downloads taken up at once. It uses the build for measurements, which writes down the time of every sync and of every write to the records (`--timings`), and the test server's list of its connections and requests with their times. About 41 GiB of disk writes. Without `-OutputFolder` the scenarios it runs replace their rows in `docs\reports\data\phase-4c`; `-Scale 0.125 -Runs 1` tries the script with small files |
| `scripts\engine-restart-test.ps1 -Step before`, then `-Step after` | A download across a restart of Windows, which no test can produce. The first step starts the test server on a fixed port and a slow download with a data folder; the person at the machine restarts Windows; the second step starts the server again, takes the download up and checks the file, the record and what the server was asked for. The result goes to `docs\reports\data\phase-4c\restart-test.txt` |

## Documents

| Document | Contents |
|---|---|
| [docs/roadmap.md](docs/roadmap.md) | Environment inspection, decision record, implementation order, phases with exit criteria, Definition of Done tracker |
| [docs/reports/phase-4c.md](docs/reports/phase-4c.md) | The Phase 4C report: pause, resume and recovery as built, where the build differs from the plan, the tests, the kill loop and the power cuts, privacy checks, what the records cost, and the decisions the owner took on the way |
| [docs/phase-4c-plan.md](docs/phase-4c-plan.md) | Phase 4C as approved: pause, resume and crash recovery; the five decisions and the owner's answers to them; how the record and the file are kept in step; work breakdown, tests, the kill loop, privacy checks, measurements, exit criteria, stop conditions |
| [docs/reports/phase-4b.md](docs/reports/phase-4b.md) | The Phase 4B report: what the engine does with several connections, where the build differs from the plan, tests and results, what repeating the tests and measuring found, privacy checks, measurements, the one choice for the owner |
| [docs/phase-4b-plan.md](docs/phase-4b-plan.md) | Phase 4B as approved: several connections per download, the five decisions and the owner's answers to them, work breakdown, tests, privacy checks, measurements, exit criteria, stop conditions |
| [docs/reports/phase-4a.md](docs/reports/phase-4a.md) | The Phase 4A report: what the engine does, where the build differs from the plan, tests and results, privacy checks, measurements, the two questions for the owner |
| [docs/phase-4a-plan.md](docs/phase-4a-plan.md) | Phase 4A as approved, its outcome and the owner's review: scope, the owner's decisions, dependencies and licences, work breakdown, tests, privacy checks, measurements, exit criteria, stop conditions |
| [docs/phase-3-plan.md](docs/phase-3-plan.md) | Phase 3 as planned: owner conditions, installations, work breakdown, dependencies, tests, exit criteria, measurements, privacy checks, commitments, and what happened along the way |
| [docs/reports/phase-3.md](docs/reports/phase-3.md) | The Phase 3 report: what was built, tests and results, measurements, known issues, remaining tasks |
| [docs/feature-spec.md](docs/feature-spec.md) | Feature inventory, expected behaviour, challenges, platform differences, stated limits |
| [docs/architecture.md](docs/architecture.md) | Processes and lifecycle, crates, interface, browser integration, media, platform services, testing, decisions, privacy requirements and how they are enforced |
| [docs/download-engine.md](docs/download-engine.md) | Engine internals: probing, segmentation, validation, write path and fallback, checkpoints, resume, adaptive connections, limiter, errors |
| [docs/api.md](docs/api.md) | Engine protocol and native-messaging protocol |
| [docs/database.md](docs/database.md) | SQLite schema and size limits, write pattern, migrations, recovery |
| [docs/security.md](docs/security.md) | Threats, controls, privacy, security tests |
| [docs/performance.md](docs/performance.md) | Targets, measurement definitions, benchmark scenarios, comparison protocol |

`docs/installation.md` is produced in Phase 12.
