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

**Phase 4D, proxies, was delivered and closed on 2026-12-04 ([docs/reports/phase-4d.md](docs/reports/phase-4d.md)). The plan of Phase 5A, local persistence and the engine behind the protocol, was approved on 2026-12-04 ([docs/phase-5a-plan.md](docs/phase-5a-plan.md)), and the phase is being built. Phase 4C, pause, resume and crash recovery, was delivered on 2026-12-03 ([docs/reports/phase-4c.md](docs/reports/phase-4c.md)). Phase 4B, more than one connection per download, was delivered and closed on 2026-12-03 ([docs/reports/phase-4b.md](docs/reports/phase-4b.md)). Phase 4A, the first part of the download engine, was closed by the owner on 2026-12-02 ([docs/reports/phase-4a.md](docs/reports/phase-4a.md)). All of it is built, tested and measured on Windows, on the development machine. The workflow's Windows job passed for the first time on 2026-12-04, its Linux and macOS jobs on 2026-12-06, and all three in one run the same day, which makes neither of those two systems supported (the table below).** Phase 3 (foundation and shell skeleton) is complete on Windows; the owner closed it on 2026-12-02. Phases 1 and 2 were approved on 2026-12-01.

What exists:

- **A download engine for one file**, as Rust crates and a command-line harness, `dlm-engine`. It fetches over HTTP and HTTPS, checks every response before a byte of it is written, continues after an interruption where the server allows it, starts over when the file on the server changed, keeps its memory bounded whatever the file size, verifies the size or a SHA-256 the user supplies, and never replaces an existing file unless told to ([docs/reports/phase-4a.md](docs/reports/phase-4a.md)). Since Phase 4B it fetches a file over several connections where that makes the download faster: it begins on one, a controller adds more only while they bring more speed and takes them away when a server pushes back or the disk is the slow side, and it stays on one connection where a volume or a server cannot do otherwise. Every result, the measurements and one verified download from a public site are in [docs/reports/phase-4b.md](docs/reports/phase-4b.md). Since Phase 4C a download can be paused and taken up again, by the same run of the program or by the next, and survives the program being ended by force: the harness keeps a record of each download in a local database, written only after the bytes it speaks of are on the disk. The tests ended the program by force 240 times and cut the power, in a model, 2,006 times; every file was completed correctly afterwards ([docs/reports/phase-4c.md](docs/reports/phase-4c.md)). Since Phase 4D the engine can be told which way its connections go: as the system's own proxy setting says, without a proxy, or through a proxy that is named, an HTTP proxy, an HTTP proxy that is reached over TLS, or a SOCKS5 proxy, with or without a user and a password, and with a list of hosts that are reached without it. With a proxy in force every connection of a download goes to the proxy and nowhere else, and the name of a source is not looked up on this machine; the engine's tests of the earlier phases pass through each kind of proxy as well ([docs/reports/phase-4d.md](docs/reports/phase-4d.md)).
- **The desktop program of Phase 3**: the message protocol, per-user paths, the SQLite settings store, the command router, a desktop shell with a tray icon, and an interface that offers two settings and a diagnostics panel ([docs/reports/phase-3.md](docs/reports/phase-3.md)).

What does not exist yet:

- **The desktop program cannot download anything.** The engine is not connected to it. It moves into the desktop program in Phase 5A, behind the protocol, and gets its interface in Phase 5B. The program was rebuilt and still contains no networking code.
- Proxy scripts (PAC) and the automatic detection of a proxy, SOCKS4, and a sign-in to a proxy by anything but a user and a password. A system that names a proxy script makes a download wait and say why; the engine never connects directly in a script's place. The system's proxy setting is read on Windows and on Linux, not on macOS. A proxy's password is kept in memory and asked for again after a restart, until the credential store of Phase 5A. Nothing has been tried against a real proxy: the proxies of the tests run on this machine.
- Queues, scheduling, browser integration and media handling (Phases 6 to 9).

| Item | State |
|---|---|
| Name, identifier, publisher | Placeholders until the owner confirms branding |
| Licence | Not decided. This repository grants no licence |
| Repository | On the development machine and, since 2026-12-03, on GitHub, where the owner put it |
| Windows | The desktop program builds, starts and passes its tests on the development machine, including the smoke test and the page isolation self-test in the real WebView; the owner confirmed the visual checks. The engine and its harness pass their tests, the audit of the built program and the scripts below. The Windows job of the workflow on GitHub passed for the first time on 2026-12-04, every step of it, the smoke test and the page isolation self-test included. In the run of 2026-12-06 it failed in one test of the engine's tests through a proxy, by a moment the test did not wait for; the test was repaired, nothing of the engine was changed, and the next run passed on all three systems (`docs/roadmap.md`, D39) |
| macOS, Linux | Not supported. The two jobs of the workflow passed for the first time on 2026-12-06, and again the same day in the run that carries everything up to step 4 of Phase 5A: on each system everything is built, and the interface checks, all Rust tests, the engine's tests through each kind of proxy and without a network, the project's rules and the audits of the built programs pass. What no job holds has not run on either: the scripts on the built harness, the smoke test, the page isolation self-test, the kill loop and every measurement. A job that passes is not support. The page is not yet cut off from the network on either system, and macOS lacks more: the system's proxy setting is not read there, and a finished file gets no origin mark (`docs/roadmap.md`, D39 and section 5) |

## Working on it

Requirements: Rust 1.100.1 (pinned in `rust-toolchain.toml`), Node.js 22 and pnpm 12, and on Windows the MSVC build tools with a Windows SDK.

| Command | What it does |
|---|---|
| `cargo test --workspace` | Rust tests |
| `cargo test --package download-engine --test engine --test resumption`, with the environment variable `DLM_TESTS_THROUGH_A_PROXY` set to `http`, `socks5` or `https` | The engine's two test programs once more, with a proxy of that kind between every engine and its servers. The proxy wants a user and a password. What a test asserts stays what it is; where a download reached out is judged by the proxy's own record, and no name may have been looked up on this machine. Eight tests cannot run through a proxy, as a whole or in one case, and say why in their source |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lints, including the restrictions on sockets, process starting and `unsafe` |
| `cargo xtask check-architecture` | Dependency rules, source rules, the one file that may contain `unsafe` code, the shell's configuration, placeholder list, and a self-test that the restrictions reject what they should |
| `cargo xtask audit-binary engine-tests` | Compares what the engine-side program imports from the operating system with its reviewed baseline |
| `cargo xtask audit-binary desktop` | The same for the desktop program as last built. With `--at <file>`, for a build that was made into another folder: a program that is running cannot be replaced by a new build |
| `cargo xtask audit-binary engine` | The same for `dlm-engine` as last built: sockets are expected, the system's own HTTP stacks must be absent |
| `cargo build --release --package dlm-engine` | Release build of the harness: `target/release/dlm-engine` |
| `cargo xtask kill-loop [--rounds <letters>] [--results <file>]` | Ends the built harness by force while it downloads, again and again, and checks every file, every record and what each forced end cost. Seven rounds, A to G, 280 forced ends in all; round G goes through a proxy |
| `cargo xtask licenses` | Checks every third-party licence against the policy |
| `cargo xtask gen-types` / `check-types` | Regenerates or verifies the TypeScript types generated from the protocol |
| `pnpm install`, then `pnpm typecheck`, `pnpm lint`, `pnpm test` | Interface checks |
| `pnpm build` | Release build of the desktop program: `target/release/dlm-desktop` |
| `pnpm dev` | Development build with the interface served from this machine and reloaded on change |

The harness downloads files and reports what happened. It is a test tool for the engine, not the application's command-line client, which comes in Phase 7.

```text
dlm-engine download <url> --dir <folder> [--name <file name>] [--sha256 <hex>]
                          [--on-conflict ask|rename|overwrite|skip] [--referrer <url>]
                          [--max-bytes <n>] [--max-attempts <n>] [--events text|json|none]
                          [--partials-dir <folder>]
                          [--mode economy|balanced|performance] [--max-connections <n>]
                          [--proxy <address>|system|none] [--proxy-bypass <list>]
                          [--data-dir <folder>] [--checkpoint-interval <ms>] [--control stdin]
dlm-engine resume <id> | --all  --data-dir <folder> [--start-over] [--on-conflict <policy>]
                          [--mode <mode>] [--max-attempts <n>] [--events text|json|none]
                          [--proxy <address>|system|none] [--proxy-bypass <list>]
                          [--checkpoint-interval <ms>] [--control stdin]
dlm-engine list --data-dir <folder> [--events text|json]
dlm-engine inspect <url> [--events text|json] [--proxy <address>|system|none]
                          [--proxy-bypass <list>]
```

`--mode` chooses the ceilings and budgets the engine keeps to; Balanced is the default. A download begins on one connection in every mode and gets another only while that makes it faster. `--max-connections` lowers the ceiling for one download; with `1` the file comes over one connection. The final report says how many connections the download had at once at most, how many it opened in all, and why it stayed on one if something decided that it must. Both numbers count a connection from the moment the download has leave to open it, so they are never less than a server saw.

`--proxy` says which way the connections of a run go. `system` follows the system's own setting and is the default where the engine reads that setting, on Windows and on Linux: a setting it cannot follow, such as a proxy script, makes the download wait and say why, and a system that is only set to detect a proxy automatically, as Windows is when it is installed, is followed without a proxy, with a note in the report. `none` goes to the source, whatever the system is set to. An address goes through that proxy: `http://host:port`, `https://host:port` for TLS to the proxy, or `socks5://host:port`, with a user and a password in front of the host where the proxy wants them (`http://user:password@host:port`). They are kept in memory for the run, sent to the proxy and to nobody else, and never printed or put on record; other programs of the same user can read a command line. To an HTTP or a SOCKS5 proxy a user and a password cross the network unencrypted, and the harness says so before such a run: only a proxy that is reached over TLS hides them. `--proxy-bypass` goes with a proxy that is named and lists the hosts that are reached without it: names, domains (`.example.org`), patterns (`*.example.org`), addresses, ranges (`10.0.0.0/8`) and `<local>` for names without a dot. Which way a download goes is said for the run and is not on record: a download that is taken up goes the way that run is told. With a proxy in force every connection goes to the proxy, the name of a source is left to the proxy to look up, and the final report says which destination went through which proxy.

With `--data-dir` the download is put on record in that folder: a SQLite database with what was asked for, what the server showed of the file, and which parts of the file are on the disk for sure. It holds no byte of the file and no credentials. Every ten seconds, thirty in the Economy mode, the file is put on the disk and the record brought up to date, in that order. A run that is told `pause`, `stop` or `quit` on its standard input (`--control stdin`), or that gets Ctrl+C, ends in order with exit code 5; one that is ended by force leaves a record that is at most one such interval behind. `resume` takes a download up from what is on record, in the same run of the program or in the next: it asks the server for the bytes that are missing, checks first that the file there is still the same one, and starts over if it is not. `list` shows what is on record. Without `--data-dir` nothing is stored between runs.

Exit codes: `0` completed (or skipped, when that policy was chosen), `1` failed, `2` wrong usage, `3` a decision is needed (the file exists, the address expired, credentials are required, the system's proxy setting cannot be followed), `4` the checksum did not match, `5` paused, stopped or ended in order before the file was complete. Without a proxy it connects to the source of the download, and to wherever that source redirects it, and to nothing else; with a proxy in force, to the proxy and to nothing else. Its final report lists every address it connected to. The page named with `--referrer` is not sent unless the server refuses the first request without it; everything a download sends is listed in [docs/download-engine.md](docs/download-engine.md), section 4.4.

On Windows, ten scripts work on the built programs. None needs elevation. The first three open the desktop program's window; the last six run `dlm-engine` against a test server on this machine and put their files below `target\tmp`.

| Script | What it does |
|---|---|
| `scripts\smoke-test.ps1` | Start, close to tray, second launch, settings, quit |
| `scripts\isolation-test.ps1 [-NetworkLog]` | Proves in the real WebView that the page cannot reach the network |
| `scripts\measure.ps1` | Start-up times, and what the program uses while idle; about 40 minutes |
| `scripts\clean-dev-data.ps1 [-Remove]` | Lists or removes what the development build has stored |
| `scripts\engine-harness-test.ps1 [-Profile release]` | Every kind of outcome of the built harness: exit codes, the file's SHA-256, what is left behind; two downloads side by side, one that adds a connection by itself and one held to a single connection; and a download with a data folder that is paused by a word, taken up, ended by force and taken up again, after which a download of 256 MiB may make the database 64 KiB larger and no more. Since Phase 4D also downloads through the test proxy, which runs as a third program: through an HTTP proxy that wants a user and a password and through a SOCKS5 proxy, where every connection must go to the proxy, the name of the source must be left to the proxy, and the user and the password must be in nothing the harness prints; and one download that follows the proxy setting of the machine, which the script reads and does not change. Every other download of the script says `--proxy none` |
| `scripts\engine-network.ps1 [-Profile release] [-Ceiling <n>]` | Asks Windows which sockets the running harness has, once held to one connection, once under a ceiling, and once with a data folder, paused half way and taken up by the next run: every connection goes to the source, there are never more than the ceiling at once, and it listens on nothing. Since Phase 4D also once through the test proxy, with the server by a name that only the proxy knows, where every connection Windows shows must go to the proxy and none to the server; and once with the proxy setting of the machine, where every connection must go where the engine says it went |
| `scripts\engine-measure.ps1 [-Scenarios <list>] [-OutputFolder <folder>]` | Throughput, processor time, memory, threads, bytes written and connections, for one connection and for several, with the connections a download had second by second and every decision about them; checks the ceilings on connections and the memory target of `docs/performance.md`. About half an hour and about 72 GiB of disk writes. Without `-OutputFolder` the scenarios it runs replace their rows in `docs\reports\data\phase-4b`; `-Scale 0.03 -Runs 1` tries the script with small files. Four scenarios that write nothing (`net`, `net-tls`, `net-8`, `net-tls-8`) run only when they are named. `-HarnessFolder`, `-Append`, `-Processors` and `-Priority` measure the programs of another version in turns with the present ones, on chosen processors: two versions can only be compared in the same hour |
| `scripts\engine-measure-records.ps1 [-Scenarios <list>] [-OutputFolder <folder>]` | What the records cost a download: how long the writer stands still for each checkpoint, at the product's interval at full speed and from a server that sends 32 MiB a second, and at an interval of a second; how long a pause takes until every connection is closed and until it is on record, and how long the next run takes to its first new byte, with a strong entity tag and with the comparison of an overlap; the peak memory of a download with records, with the buffer pool in full use; and three downloads taken up at once. It uses the build for measurements, which writes down the time of every sync and of every write to the records (`--timings`), and the test server's list of its connections and requests with their times. About 41 GiB of disk writes. Without `-OutputFolder` the scenarios it runs replace their rows in `docs\reports\data\phase-4c`; `-Scale 0.125 -Runs 1` tries the script with small files |
| `scripts\engine-measure-proxy.ps1 [-Scenarios <list>] [-OutputFolder <folder>]` | What a proxy between the engine and its source costs the engine: processor time, memory and threads for 2 GiB over TLS on one connection and on eight, directly and through each kind of proxy; the time to a first answer; and the peak memory with the buffer pool in full use. It checks every file, that neither the server nor the proxy saw more connections at once than the ceiling in force, that a run through a proxy opened no connection to anything else and looked nothing up on this machine, and the memory target. The proxy is the proxy of the tests: the numbers say what the engine costs beside it, not what a proxy costs. About 3 GiB of disk writes. Without `-OutputFolder` the results go to `docs\reports\data\phase-4d`; `-Scale 0.1 -Runs 1` tries the script with small files |
| `scripts\engine-restart-test.ps1 -Step before`, then `-Step after` | A download across a restart of Windows, which no test can produce. The first step starts the test server on a fixed port and a slow download with a data folder; the person at the machine restarts Windows; the second step starts the server again, takes the download up and checks the file, the record and what the server was asked for. The result goes to `docs\reports\data\phase-4c\restart-test.txt` |

## Documents

| Document | Contents |
|---|---|
| [docs/roadmap.md](docs/roadmap.md) | Environment inspection, decision record, implementation order, phases with exit criteria, Definition of Done tracker |
| [docs/phase-5a-plan.md](docs/phase-5a-plan.md) | Phase 5A as approved: the engine behind the protocol inside `service-host`, the rest of the record, answers to a download that waits, stored credentials, digests a server states; the six decisions and the owner's answers to them, the differences from the approved documents, work breakdown, tests, privacy checks, measurements, exit criteria, stop conditions |
| [docs/reports/phase-4d.md](docs/reports/phase-4d.md) | The Phase 4D report: proxies as built, where the build differs from the plan, the tests, the tests of the earlier phases through each kind of proxy and the two older faults of the engine they found, privacy checks, what a proxy costs the engine, what the phase wrote to the disk against what was planned, and the decisions the owner took |
| [docs/phase-4d-plan.md](docs/phase-4d-plan.md) | Phase 4D as approved: proxies; the five decisions and the owner's answers to them; the way of a request, the address rules and the record of connections with a proxy between; work breakdown, tests, privacy checks, measurements, exit criteria, stop conditions |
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
