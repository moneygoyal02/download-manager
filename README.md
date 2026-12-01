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

## Status

**Phase 3 (foundation and shell skeleton) is in progress.** Phases 1 and 2 were approved on 2026-12-01. What exists so far is the foundation the engine will plug into: the message protocol, per-user paths, the SQLite settings store, the command router, the development checks and a minimal interface. There is no download engine yet, the desktop shell has not been built, and nothing has been benchmarked. Progress, test results and the decisions currently with the owner are in [docs/phase-3-plan.md](docs/phase-3-plan.md), section 11.

| Item | State |
|---|---|
| Name, identifier, publisher | Placeholders until the owner confirms branding |
| Licence | Not decided. This repository grants no licence |
| Repository | Local only for now. Not published |
| Windows | Library crates, development checks and interface logic tests pass on the development machine. No runnable application yet |
| macOS, Linux | Not run. Counted as supported only after builds and tests have passed there |

## Working on it

Requirements: Rust 1.100.1 (pinned in `rust-toolchain.toml`), Node.js 22 and pnpm 12, and on Windows the MSVC build tools with a Windows SDK.

| Command | What it does |
|---|---|
| `cargo test --workspace` | Rust tests |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lints, including the restrictions on sockets, process starting and `unsafe` |
| `cargo xtask check-architecture` | Dependency rules, source rules, placeholder list, and a self-test that the restrictions reject what they should |
| `cargo xtask audit-binary engine-tests` | Compares what the engine-side program imports from the operating system with its reviewed baseline |
| `cargo xtask licenses` | Checks every third-party licence against the policy |
| `cargo xtask gen-types` / `check-types` | Regenerates or verifies the TypeScript types generated from the protocol |
| `pnpm install`, then `pnpm typecheck`, `pnpm lint`, `pnpm test` | Interface checks |

## Documents

| Document | Contents |
|---|---|
| [docs/roadmap.md](docs/roadmap.md) | Environment inspection, decision record, implementation order, phases with exit criteria, Definition of Done tracker |
| [docs/phase-3-plan.md](docs/phase-3-plan.md) | The current phase: owner conditions, installations, work breakdown, dependencies, tests, exit criteria, measurements, privacy checks, commitments, and progress so far |
| [docs/feature-spec.md](docs/feature-spec.md) | Feature inventory, expected behaviour, challenges, platform differences, stated limits |
| [docs/architecture.md](docs/architecture.md) | Processes and lifecycle, crates, interface, browser integration, media, platform services, testing, decisions, privacy requirements and how they are enforced |
| [docs/download-engine.md](docs/download-engine.md) | Engine internals: probing, segmentation, validation, write path and fallback, checkpoints, resume, adaptive connections, limiter, errors |
| [docs/api.md](docs/api.md) | Engine protocol and native-messaging protocol |
| [docs/database.md](docs/database.md) | SQLite schema and size limits, write pattern, migrations, recovery |
| [docs/security.md](docs/security.md) | Threats, controls, privacy, security tests |
| [docs/performance.md](docs/performance.md) | Targets, measurement definitions, benchmark scenarios, comparison protocol |

`docs/installation.md` is produced in Phase 12.
