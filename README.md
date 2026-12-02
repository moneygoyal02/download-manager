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

**Phase 3 (foundation and shell skeleton) is complete on Windows; the owner closed it on 2026-12-02. Phase 4A, the first part of the download engine, is planned in [docs/phase-4a-plan.md](docs/phase-4a-plan.md) and waits for the owner's approval.** Phases 1 and 2 were approved on 2026-12-01. What exists is the foundation the engine will plug into, and a window around it: the message protocol, per-user paths, the SQLite settings store, the command router, a desktop shell with a tray icon, and an interface that offers two settings and a diagnostics panel. **There is no download engine yet: the program cannot download anything.** What was built, every test result, the measurements and the owner's review are in [docs/reports/phase-3.md](docs/reports/phase-3.md).

| Item | State |
|---|---|
| Name, identifier, publisher | Placeholders until the owner confirms branding |
| Licence | Not decided. This repository grants no licence |
| Repository | Local only for now. Not published |
| Windows | Builds, starts and passes its tests on the development machine, including the smoke test and the page isolation self-test in the real WebView. The owner confirmed the visual checks. CI has not run |
| macOS, Linux | Not built and not run. The page is not yet cut off from the network there. Counted as supported only after builds and tests have passed on each |

## Working on it

Requirements: Rust 1.100.1 (pinned in `rust-toolchain.toml`), Node.js 22 and pnpm 12, and on Windows the MSVC build tools with a Windows SDK.

| Command | What it does |
|---|---|
| `cargo test --workspace` | Rust tests |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lints, including the restrictions on sockets, process starting and `unsafe` |
| `cargo xtask check-architecture` | Dependency rules, source rules, the shell's configuration, placeholder list, and a self-test that the restrictions reject what they should |
| `cargo xtask audit-binary engine-tests` | Compares what the engine-side program imports from the operating system with its reviewed baseline |
| `cargo xtask audit-binary desktop` | The same for the desktop program as last built |
| `cargo xtask licenses` | Checks every third-party licence against the policy |
| `cargo xtask gen-types` / `check-types` | Regenerates or verifies the TypeScript types generated from the protocol |
| `pnpm install`, then `pnpm typecheck`, `pnpm lint`, `pnpm test` | Interface checks |
| `pnpm build` | Release build of the desktop program: `target/release/dlm-desktop` |
| `pnpm dev` | Development build with the interface served from this machine and reloaded on change |

On Windows, four scripts work on the built program. None needs elevation; the first three open its window.

| Script | What it does |
|---|---|
| `scripts\smoke-test.ps1` | Start, close to tray, second launch, settings, quit |
| `scripts\isolation-test.ps1 [-NetworkLog]` | Proves in the real WebView that the page cannot reach the network |
| `scripts\measure.ps1` | Start-up times, and what the program uses while idle; about 40 minutes |
| `scripts\clean-dev-data.ps1 [-Remove]` | Lists or removes what the development build has stored |

## Documents

| Document | Contents |
|---|---|
| [docs/roadmap.md](docs/roadmap.md) | Environment inspection, decision record, implementation order, phases with exit criteria, Definition of Done tracker |
| [docs/phase-4a-plan.md](docs/phase-4a-plan.md) | The next phase as planned, waiting for approval: scope, the decisions needed, dependencies and licences, work breakdown, tests, privacy checks, measurements, exit criteria, stop conditions |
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
