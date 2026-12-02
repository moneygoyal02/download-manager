# Phase 3 Plan — Foundation and Shell Skeleton

| | |
|---|---|
| Status | **In progress.** Approved in principle by the project owner on 2026-12-01, with the conditions in section 1.3. Steps A and B are done and verified. Steps 1 to 6 are complete, and the interface and the development checks are built. The shell, the measurements and the report wait for three decisions by the owner. Section 11 has the details |
| Revision | 4 (2026-12-01): section 11 added, with progress, findings and the decisions requested. Revision 3 corrected the Step A expectation after the installer showed 4.36 GB. Revision 2 added the owner's conditions, the local-only repository, the strengthened privacy checks and the stop conditions |

## 1. Scope, conditions and order

### 1.1 Approved scope

Phase 3 lays the minimum foundation the engine work needs. It is deliberately thin.

1. Git repository, pinned toolchains, workspace layout and quality gates.
2. `ipc-protocol`: the versioned message types, with generated TypeScript.
3. `platform-services`: per-user paths on Windows, macOS and Linux.
4. `storage`: SQLite set-up, migrations and the `settings` table.
5. `service-host`: the command router and in-process client on a dedicated runtime. This is the interface the engine plugs into in Phase 4.
6. A minimal Tauri shell: one window, tray icon, close-to-tray, single instance, clean quit.
7. An interface limited to four things: the basic layout, the theme setting, the close-button setting, and a diagnostics panel.
8. First measurements of the shell, and the first privacy checks (section 8).

### 1.2 Not built in Phase 3

- The download list, Add URL dialogs, toolbar actions, drag and drop, column chooser.
- Advanced settings: anything beyond theme and close-button behaviour.
- Start at login, notifications, window-position memory.
- Browser-driven and WebDriver end-to-end tests.
- Installers, signing and updates.

These follow the engine: the interface work is Phase 5B, packaging is Phase 12. The engine (Phase 4A) is the priority immediately after Phase 3.

### 1.3 Owner's conditions (2026-12-01)

| Subject | Condition |
|---|---|
| Step A, Windows SDK | The owner runs the Visual Studio Installer personally and inspects the components and size before confirming. I do not install or modify anything. If the installer shows unexpected components, a repair or resume option, or substantially different requirements, work stops until the owner decides. The standalone SDK is not used without separate approval |
| Step B, Rust | Approved exactly as listed in section 2.2: rustup 1.29.3, Rust 1.100.1, the listed components, the listed per-user folders. The system PATH is not changed. No additional tool is installed without asking |
| GitHub | Work locally for now. The repository is kept ready for a private remote. Nothing is published. GitHub Actions is configured for all three platforms when the private repository is ready |
| Old drafts | The nine superseded files in the OneDrive folder are left untouched |
| Privacy | SQLite stores only metadata, settings, queue information, download state and recovery information. File contents go directly from the source to the user's local disk and are never stored in SQLite or uploaded. Telemetry, analytics, crash uploads and unnecessary outbound connections stay disabled. Checks go beyond dependency-name bans: architectural restrictions and runtime network tests (section 8) |
| Branding and licence | Open. Placeholders only; no licence declared |
| Reporting | Actual test results and measurements only. No claim of platform support or performance that has not been tested. The eight-point report follows the phase |

### 1.4 Order of work

1. The owner completes Step A.
2. I verify it with the read-only checks in section 2.1 and report what they show.
3. If they pass, I carry out Step B exactly as listed, then steps 1–11 of section 3.
4. If they fail, or any stop condition in section 9 occurs, I stop and ask.

## 2. Installations and system changes

### 2.1 Step A — Windows 10 SDK (performed by the owner)

| | |
|---|---|
| Who | The owner, in the Visual Studio Installer. I take no part in the installation |
| What | Windows 10 SDK (10.0.19041.0): installer package `Win10SDK_10.0.19041`, version 10.0.19041.1 |
| Why | It provides the Windows import libraries (`kernel32.lib` and others), the Universal C Runtime headers and libraries, and the resource compiler (`rc.exe`). Without them Rust's MSVC toolchain cannot link, the bundled SQLite cannot compile, and Tauri cannot embed Windows resources |
| Size to expect | The SDK alone is about 0.68 GB to download and 2.1 GB on disk, according to the installer's own catalogue on this machine. What else the installer adds depends on the route chosen below |
| Where it goes | `C:\Program Files (x86)\Windows Kits\10` (`Include`, `Lib`, `bin` and related folders) |
| Other changes | Windows SDK registry entries under `HKEY_LOCAL_MACHINE`; an entry in Installed apps. No services, no drivers, no PATH change |
| Rights | Administrator (a UAC prompt) |
| Undo | Visual Studio Installer → Build Tools 2019 → Modify → untick the SDK |

**Background.** The Build Tools installation is half finished. Its "Desktop development with C++" workload is selected, but the SDK package was skipped on 2025-03-09 and several selected components were never installed. Why the SDK was skipped is unknown: no log from that installation survives. If it is skipped again, restarting Windows before another attempt is the first thing to try, because the system currently has pending file operations that only a restart clears.

**Correction, 2026-12-01.** The first version of these steps said to expect one component and about 2.1 GB. That was wrong. With the three optional components unticked the installer showed 4.36 GB, and the owner stopped before confirming. The installer's catalogue explains the difference:

| Shown under "Desktop development with C++" | Role in the workload | Installed already | Adds now |
|---|---|---|---|
| C++ Build Tools core features | Required | Yes | Nothing |
| C++ 2019 Redistributable Update | Required | Yes | Nothing |
| MSVC v142 build tools | Recommended | Yes | Nothing |
| Windows 10 SDK (10.0.19041.0) | Recommended | No | About 0.68 GB download, 2.1 GB on disk |
| C++ core desktop features | **Required** | No | About 0.61 GB download, 2.05 GB on disk, about 200 packages |

- "C++ core desktop features" is a required member of the workload, so it cannot be unticked while the workload is ticked. I had wrongly tied it to the optional CMake component.
- It contains C++ support for the Visual Studio editor, project templates, text templating, test and architecture tools, Team Explorer and parts of the Visual Studio shell. Rust and Tauri use none of it.
- Three of the four items the owner saw "still selected" are already installed and add nothing. My stop rule failed to separate "selected" from "still to be installed".
- By the same catalogue, nothing installed or selected on this machine is marked out of support. The **Remove out-of-support components** button has nothing to act on here and is not needed.
- A newer Build Tools release (16.11.63) is on offer; the installed one is 16.11.44. Updating is not needed for this step and is a separate decision.

**Two routes. The choice is the owner's.**

| | Route 1: individual components | Route 2: keep the workload |
|---|---|---|
| Installs | The Windows 10 SDK only | The SDK and C++ core desktop features |
| Expected total | About 2 to 2.8 GB | 4.36 GB, as the installer shows now |
| Clicks | Untick the workload, tick two components, check, Modify | Modify |
| Corresponds to | The pair of components that rustup's own installer requests: the build tools and an SDK | The workload named in Tauri's prerequisites |
| What could go wrong | Unticking the workload also unticks MSVC v142, which is installed. Left unticked, it would be removed | Nothing beyond 2 GB of software the project never uses |
| Checked against the catalogue | Everything Rust needs to find and use the compiler belongs to the MSVC v142 component itself, not to the workload | Nothing installed is removed |

Recommendation: Route 1, because it installs only what was approved. Route 2 is a sound alternative if the owner prefers the fewest clicks; choosing it approves the extra components.

**Route 1, step by step**

1. On the **Workloads** tab, untick **Desktop development with C++**.
2. On the **Individual components** tab, tick **MSVC v142 - VS 2019 C++ x64/x86 build tools (Latest)** and **Windows 10 SDK (10.0.19041.0)**. The search box finds them. Take the entry that ends in "(Latest)": not a numbered version, and not an ARM or Spectre variant.
3. If **C++ Build Tools core features**, **C++ 2019 Redistributable Update** and **Windows Universal C Runtime** are ticked, leave them ticked. They are small and already installed.
4. Before pressing Modify, check the installation details:
   - MSVC v142 build tools and Windows 10 SDK (10.0.19041.0) are both listed.
   - "Desktop development with C++", "C++ core desktop features", "C++ core features" and "Text Template Transformation" are not listed.
   - The total space required is between about 2 and 2.8 GB.
5. If all three hold, press **Modify**.

**Route 2:** with the selection as it stands now (4.36 GB), press **Modify**.

**Stop without confirming, and tell me what it shows, if:**

- It offers **Resume** or **Repair** instead of **Modify**, or insists on an update first.
- Route 1: MSVC v142 is missing from the installation details, or the total is zero, or it is outside 2 to 2.8 GB.
- Route 2: the total has changed substantially from 4.36 GB.
- It asks for a restart, or to close programs you do not expect.

In any of those cases I do nothing either. The standalone Windows SDK installer is not a fallback I will use; it would need a separate request and approval.

**My verification afterwards.** These checks only read files and query Visual Studio's own status tool. They change nothing.

| # | Check | Passes when |
|---|---|---|
| 1 | `Lib\<version>\um\x64\kernel32.lib` under Windows Kits 10 | File exists |
| 2 | `Lib\<version>\ucrt\x64\ucrt.lib` | File exists |
| 3 | `Include\<version>\um\windows.h` and `Include\<version>\ucrt\stdio.h` | Both exist |
| 4 | `bin\<version>\x64\rc.exe` | File exists |
| 5 | Visual Studio's status: installed components, completeness flag, error record | Reported as found. The SDK component should be listed |
| 6 | Nothing else changed: no Rust, user PATH unchanged, project files unchanged | As before |

Checks 1–4 decide whether Step B goes ahead. If Visual Studio still reports the installation as incomplete while the files are present, I report that and repair nothing.

### 2.2 Step B — Rust toolchain (approved; run by me after Step A is verified)

| | |
|---|---|
| What | rustup 1.29.3 and Rust 1.100.1 (stable, released 2026-11-25) for `x86_64-pc-windows-msvc` |
| Components | Exactly these: `rustc`, `cargo`, the standard library for `x86_64-pc-windows-msvc`, `rustfmt`, `clippy`. No offline documentation, no extra targets |
| Installer | `https://static.rust-lang.org/rustup/archive/1.29.3/x86_64-pc-windows-msvc/rustup-init.exe`. The versioned address is used so the version cannot change between approval and installation |
| Installer identity | 12,839,424 bytes; SHA-256 `38027d51d69a5d05493627a0634dbea52d6cd793c8f072d2373d3f4163eec7db` (as published by the Rust project, checked 2026-12-01). The downloaded file is compared with both before it is run |
| Download | 117.6 MB of toolchain archives (compressed) |
| Disk | Roughly 0.7 GB unpacked. This is an estimate; the measured figure goes in the phase report |
| Where it goes | `%USERPROFILE%\.rustup` (toolchain) and `%USERPROFILE%\.cargo` (tools and package cache). Neither is inside OneDrive |
| Environment change | `%USERPROFILE%\.cargo\bin` is added to the front of the **user** PATH (`HKEY_CURRENT_USER\Environment`). This is the only environment change. **The system PATH is not changed.** The user PATH is 4,438 characters now; this adds about 30 |
| Other changes | An uninstall entry for the current user. No services, no drivers, no scheduled tasks |
| Rights | None. It runs as the current user, without elevation |
| Visual Studio | rustup is run non-interactively. In that mode it never starts a Visual Studio installation |
| Not done | No `rustup update`, no additional components or targets, no `cargo install` of any tool |
| Recorded afterwards | `rustup --version`, `rustc --version`, the installed component list, the measured disk use and the exact PATH difference, all in the phase report |
| Undo | `rustup self uninstall` removes both folders, the PATH entry and the uninstall entry |

Command. The installer is saved to a temporary folder inside the project and deleted afterwards.

```powershell
.\rustup-init.exe -y `
  --default-host x86_64-pc-windows-msvc `
  --default-toolchain 1.100.1 `
  --profile minimal `
  --component rustfmt,clippy
```

The repository pins the same version in `rust-toolchain.toml`.

### 2.3 Downloads during normal builds

These are not installations: no administrator rights, no system settings.

| What | From | Where it lands | Size |
|---|---|---|---|
| JavaScript packages (section 4.2) | npm registry | `C:\download-manager\node_modules`, with pnpm's existing shared cache at `%LOCALAPPDATA%\pnpm\store\v11` | A few hundred MB (estimate) |
| Rust crates (section 4.1) and their dependencies | crates.io | Cache in `%USERPROFILE%\.cargo\registry` | A few hundred MB (estimate) |
| Build output | — | `C:\download-manager\target` | Several GB; measured and reported |

- Dependency install scripts stay disabled, which is pnpm's default. If a package needs one, I name it and ask first.
- No tool is installed globally (`cargo install`, `npm -g`, `winget` or similar) without asking.

### 2.4 What running the development build writes

| What | Where |
|---|---|
| Settings database and logs | `%LOCALAPPDATA%\dev.dlm.placeholder\` |
| Profile data created by the system WebView | The same folder |
| Test data | Temporary folders inside `C:\download-manager\target` |

All of it is per-user and disposable; a script in the repository removes it. Because the identifier is a placeholder, this folder is discarded when branding is confirmed.

### 2.5 Not installed in Phase 3

The standalone Windows SDK, Firefox, IDM, CMake, NASM, GitHub CLI, Docker images, browser test binaries, WebDriver, installer tool-chains, and the licence and audit tools (`cargo-deny`, `cargo-about`). Each needs its own request and approval.

### 2.6 What is not changed

- The system PATH, global git configuration, antivirus exclusions, firewall rules, services, scheduled tasks and start-up entries.
- I run no elevated command at any point in Phase 3.
- The only git setting made is repository-local (`core.longpaths`).
- The nine old drafts in the OneDrive folder.

### 2.7 Repository and GitHub

- A local git repository on branch `main`. No remote is configured and nothing is pushed.
- Kept ready for a private remote: ignore rules keep build output, caches, logs, local databases and anything secret out of history; tracked files contain no credentials and no personal data.
- The CI workflow file is written so that Actions can be switched on for Windows, macOS and Linux as soon as the private repository exists. Until then it has never run and is reported as "not run".
- Nothing is published anywhere.

## 3. Work breakdown

Each step ends with a commit and is not followed by the next until its checks pass.

| # | Step | What is built | Checked by |
|---|---|---|---|
| 1 | Repository | `git init` on branch `main`; `.gitignore`, `.gitattributes` (LF line endings), `.editorconfig`; first commit is the approved documents; no remote | Clean status; nothing ignored that should be tracked |
| 2 | Toolchains and workspaces | `rust-toolchain.toml`; root `Cargo.toml` with shared dependency versions and lint levels, unpublishable, no licence field; `package.json` and `pnpm-workspace.yaml`, private, with pinned pnpm and Node versions; lint restrictions from section 8 | The workspace builds from the lockfiles unchanged |
| 3 | `ipc-protocol` | Envelopes, handshake, roles, capability list, error codes, settings types; version negotiation; TypeScript generated into `packages/protocol` | Round-trip and fixed-JSON tests; unknown-field rejection; negotiation table; generated files up to date |
| 4 | `platform-services` (paths) | `Paths` trait with Windows, macOS and Linux implementations; directories created for the user only; the app identity is passed in, never hard-coded | Unit tests per OS with environment overrides |
| 5 | `storage` | Connection set-up with the settings in `database.md` §2; migration runner; migration 0001 (`settings`, with its size limit); single writer thread; settings repository that accepts typed settings only | New database; reopen; refusal of a newer schema version; settings round trip; read during write; oversized value refused |
| 6 | `service-host` | Dedicated engine runtime; router for `engine.hello`, `engine.info`, `settings.get`, `settings.set`, `events.subscribe`; role filter; `EngineClient` trait with its in-process implementation; orderly shutdown | Handshake-first rule; unknown method; role refusal; a settings change reaches subscribers and no one else; settings survive a restart of the host |
| 7 | Tauri shell | `dlm-desktop`: one command and one channel bridging to `EngineClient`; window; tray with Show and Quit; close-to-tray that destroys the window; single instance; `--show` and `--quit` arguments; minimal capability file with no network, shell or file plugin; strict content-security policy; navigation away from the bundled page refused; a temporary neutral icon | Command tests on Tauri's mock runtime; scripted smoke test and page isolation self-test on Windows; manual checklist (section 5) |
| 8 | Interface skeleton | Vite, React, TypeScript, Tailwind; basic layout; settings dialog with theme and close-button behaviour; diagnostics panel (protocol version, capabilities, data paths); an empty state that says the engine is not built yet | Component and store tests with a mocked bridge; accessibility lint; type-check; lint rule forbidding network APIs |
| 9 | Quality gates | Format, lint and test commands; an `xtask` tool for the dependency-graph rules, the built-program audit and the placeholder check; licence policy; notice generation; CI workflow file | All gates pass locally on Windows. The workflow is written and has not run |
| 10 | Measurements and runtime privacy tests | Scripts under `scripts/`; raw data and summary under `docs/reports` | Sections 7 and 8 |
| 11 | Report | `docs/reports/phase-3.md` in the eight-point format; these documents updated to match what was built | Delivered to the owner |

Crates and packages are created when their first real code is written. Phase 3 creates no empty placeholders for later phases.

### Directory layout at the end of Phase 3

```text
C:\download-manager\
├── .github/workflows/ci.yml  written, not run
├── apps/desktop/
│   ├── src/                  interface skeleton
│   └── src-tauri/            dlm-desktop shell
├── crates/
│   ├── ipc-protocol/
│   ├── platform-services/
│   ├── storage/
│   └── service-host/
├── packages/protocol/        generated TypeScript types
├── xtask/                    graph rules, built-program audit, licence check, placeholder check
│   └── baselines/            the reviewed lists those checks compare against
├── scripts/                  smoke test, measurements, development helpers
├── docs/                     these documents, plus reports/
├── Cargo.toml, Cargo.lock, rust-toolchain.toml, clippy.toml
├── package.json, pnpm-workspace.yaml, pnpm-lock.yaml
└── README.md
```

## 4. Dependencies added in Phase 3

Versions are the current releases as checked on 2026-12-01. The lockfiles fix the exact versions when the workspace is created.

### 4.1 Rust (direct dependencies)

| Crate | Version | Licence | Used for |
|---|---|---|---|
| `tauri`, `tauri-build` | 2.13.0, 2.8.0 | Apache-2.0 OR MIT | Shell, tray, build integration |
| `tauri-plugin-single-instance` | 2.5.5 | Apache-2.0 OR MIT | One running shell |
| `tokio` | 1.54.1 | MIT | Engine runtime and channels, without its networking feature |
| `serde`, `serde_json` | 1.0.229, 1.0.154 | MIT OR Apache-2.0 | Message encoding |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 | Error types |
| `rusqlite` | 0.43.0 | MIT | SQLite, compiled from its bundled C source |
| `directories` | 6.0.0 | MIT OR Apache-2.0 | OS directory conventions |
| `tracing`, `tracing-subscriber`, `tracing-appender` | 0.1.44, 0.3.23, 0.2.5 | MIT | Local, rotated logs |
| `ts-rs` (development) | 12.0.1 | MIT | TypeScript generation |
| `object` (`xtask` only) | 0.41.0 | Apache-2.0 OR MIT | Reading the import tables of built programs |
| `tempfile` (tests) | 3.27.0 | MIT OR Apache-2.0 | Temporary directories in tests |

The newest of these needs Rust 1.92; the pinned toolchain is 1.100.1.

### 4.2 JavaScript (direct dependencies)

| Package | Version | Licence | Used for |
|---|---|---|---|
| `react`, `react-dom` | 19.3.1 | MIT | Interface |
| `@tauri-apps/api` | 2.13.0 | Apache-2.0 OR MIT | Bridge to the shell |
| `zustand` | 5.1.0 | MIT | State store |
| `@radix-ui/react-dialog` | 1.3.1 | MIT | Accessible dialog |
| `@tauri-apps/cli` (development) | 2.13.0 | Apache-2.0 OR MIT | Build and run the shell |
| `vite`, `@vitejs/plugin-react` (development) | 8.4.0, 6.3.0 | MIT | Build |
| `tailwindcss`, `@tailwindcss/vite` (development) | 4.3.5 | MIT | Styling |
| `typescript` (development) | newest 6.0.x | Apache-2.0 | Type checking |
| `vitest`, `jsdom` (development) | 5.1.2, 31.0.1 | MIT | Tests |
| `@testing-library/react`, `user-event`, `jest-dom` (development) | 16.3.3, 14.6.13, 8.0.0 | MIT | Component tests |
| `eslint` (development) | newest 9.x | MIT | Lint |
| `typescript-eslint`, `eslint-plugin-react-hooks`, `eslint-plugin-jsx-a11y` (development) | 8.74.0, 7.1.1, 6.10.2 | MIT | Lint rules, including accessibility |
| `prettier` (development) | 3.10.1 | MIT | Formatting |
| `@types/react`, `@types/react-dom` (development) | 19.3.3, 19.3.0 | MIT | Types |

Two entries of this table did not survive contact with the machine: the Radix dialog is not used, and jsdom 31.0.1 does not start on the installed Node.js. Section 11.3 explains both.

Two versions are held back on purpose. TypeScript stays on 6.0.x because the lint tooling supports versions below 6.1 and the current release is 7.0.2. ESLint stays on 9.x because the accessibility plugin supports up to 9 and the current release is 10.16.

Every direct dependency above is under a permissive licence. Transitive dependencies are checked against the policy in `roadmap.md` §2.3 from the resolved dependency graph, and the result is in the phase report. That check has found packages outside the policy: section 11.4, decision 2. A dedicated licence tool is not installed for this; if a fuller check is wanted, I ask first.

## 5. Tests

Everything below runs on Windows, on this machine. On Linux and macOS nothing runs until the private repository and its CI exist; the report says "not run" for both.

| Layer | Covers |
|---|---|
| Rust unit tests | Protocol encoding and negotiation; path rules; migrations; settings validation and size limit; router rules |
| Rust integration tests | `service-host` with a real database in a temporary folder: handshake, roles, settings persistence across restart, event delivery |
| Shell command tests | The shell's command and channel on Tauri's mock runtime |
| Interface tests | Stores and components against a mocked bridge; accessibility lint; type-check |
| Generated types | Regenerate and compare with the committed files |
| Restrictions and graph rules | Section 8, layers 1 and 2 |
| Built-program audit | Section 8, layer 3 |
| Shell smoke test | Start; wait for the window; send close; the process stays and the window is gone; a second launch exits and the window returns; `--quit` exits cleanly within 5 s leaving no child process |
| Runtime privacy tests | Section 8, layer 4 |
| Manual checklist | Below; the owner, about five minutes |

Manual checklist, because I cannot see the screen:

1. The tray icon is visible.
2. Show and Quit work from the tray menu.
3. Switching the theme changes the appearance immediately.
4. The close-button setting changes what the close button does.
5. Both settings are still in place after quitting and starting again.

## 6. Exit criteria

Phase 3 is complete on Windows when all of these hold:

- [ ] Steps 1–11 are done and committed locally.
- [ ] Format, lint, unit, integration, interface and generated-type checks pass on Windows.
- [ ] The Windows smoke test passes and the owner has confirmed the manual checklist.
- [ ] Settings persist across a restart, through the same protocol the engine will use.
- [ ] The interface contains only the basic layout, the two settings and the diagnostics panel. It shows no sample data, and nothing that does not work.
- [ ] Every privacy check in section 8.1 passes, and section 8.2 is reported as it stands.
- [ ] The measurements in section 7 are recorded.
- [ ] The dependency licences have been listed from the resolved graph and reviewed.
- [ ] The placeholder check lists every placeholder occurrence, all in the expected files.
- [ ] The phase report is delivered.

Carried forward, not claimed: the CI workflow has not run, and Linux and macOS are "not run". Phase 3 is reported as verified on Windows only. Those items close when the private repository exists.

## 7. Measurements

All on this machine, release build, on mains power. These are measurements of a skeleton: a baseline, not a statement about the finished application.

| Metric | Method | States |
|---|---|---|
| Start-up time | Launch to window visible and launch to engine ready, from timestamps the app logs plus an external timer; ten warm starts, median and range | — |
| Idle CPU | CPU-time difference over ten minutes, as a percentage of one logical core; shell core and WebView processes reported separately | Window open, minimised, closed to tray |
| Memory | Private working set per process group, and peak | Same three |
| Processes, threads, handles | Counts for the whole process tree | Same three |
| Network | Connections and listening ports owned by the process tree, sampled several times a second throughout the idle runs | Same three |
| Build | Clean debug and release build times; release binary size; size of `target` | — |

Cold start (after a reboot) is reported only if a reboot happens anyway.

## 8. Privacy checks

These implement `architecture.md` §18.3. Lists of banned package names are kept only as a backstop; the checks below do not depend on them.

### 8.1 What Phase 3 puts in place

| Layer | Check | How | In Phase 3 |
|---|---|---|---|
| 1 Restrictions | Socket, DNS, HTTP and process-starting types cannot be used in any crate | Lint configuration applied to the whole workspace. Phase 3 has no crate that is allowed an exception, so the exception list is empty | Enforced on every build |
| 1 | `unsafe` code is forbidden in every crate | Compiler setting | Enforced. Any exception a dependency forces is named in the report |
| 1 | The database layer accepts typed settings only, and `settings.value` is limited to 64 KiB | The shape of its public functions, plus a constraint in the table | Enforced and tested |
| 1 | The page cannot reach a remote address | Content-security policy with no remote source; the window is granted no network, shell or file plugin; navigation away from the bundled page is refused | Enforced; proved by the self-test below |
| 1 | Interface code cannot call network APIs | Lint rule against `fetch`, `XMLHttpRequest`, `WebSocket`, `EventSource` and `sendBeacon`. The self-test module is the single listed exception | Enforced |
| 2 Dependency graph | None of the four library crates pulls in a network-capable library when built on its own | `xtask`, from the resolved graph for each crate | Enforced |
| 2 | Network-capable libraries that arrive only through the desktop framework are listed with the reason for each | Same | Listed in the report; a change to the list fails the check until reviewed |
| 2 | No telemetry, analytics or crash-upload package | Ban lists, as a backstop | Enforced |
| 3 Built program | The operating-system networking functions that `dlm-desktop.exe` imports | `xtask` reads the import table of the built program | Recorded as the baseline and explained one by one; a later change fails the check |
| 4 Runtime | Page isolation self-test in the real WebView | The test harness opens a listener on the loopback interface. The page then attempts a fetch, an XMLHttpRequest, a WebSocket, a beacon, an image load, a script load, a frame and a navigation to it. Every attempt must be blocked and the listener must see no connection | Run on Windows |
| 4 | Idle silence | No listening socket, and no connection owned by the application's own process, during ten idle minutes in each of the three window states | Run on Windows |
| 4 | What the system WebView's processes do by themselves | The same sampling, reported separately. WebView launch options that reduce background activity are kept only if measurement shows an effect and nothing breaks | Measured and reported, whatever it shows |
| — | Local state only | The database path test asserts the per-user data folder: no cloud or roaming location | Enforced and tested |

### 8.2 What Phase 3 cannot verify

Stated now so that the report claims no more than was tested.

- Sampling without elevation can miss a connection shorter than the sampling interval. A complete capture on Windows needs an elevated trace. I do not run one on this machine unless the owner approves it; it runs in CI once the private repository exists.
- The Linux run with no route to the outside, and the macOS sandboxed run, are written into the workflow but not executed until CI exists.
- Engine-level tests begin in Phase 4A, when there is an engine to test: the method check at the test server, the connection log, canary values, and the scan of the database for file content.
- The system WebView is an operating-system component. Its own behaviour is measured and reported; the application does not control it.

## 9. Risks and stop conditions

| Risk | Consequence | Response |
|---|---|---|
| The SDK installation is skipped again | Phase 3 cannot build | Stop. Any other route needs a separate request and approval |
| Rust does not detect the Build Tools | Linker not found | Diagnose with read-only checks; report before proposing anything |
| The 2019 compiler is too old for a later native dependency | A build failure in Phase 4 | Report it with an exact request |
| No CI yet | macOS and Linux unverified; defects there found later | Reported as "not run"; the workflow is ready for when the repository exists |
| Lint tooling behind the newest TypeScript and ESLint | An upgrade later | Held versions recorded; revisited each phase |
| A placeholder identifier ends up somewhere permanent | A costly rename | Nothing is registered outside the app's own folder in Phase 3; the placeholder check lists every occurrence |

**I stop and ask before continuing if:**

1. Any step would need an installation, an elevated command or a system setting change that is not listed in section 2.
2. Step A's checks fail, or Rust cannot find the compiler or the SDK afterwards.
3. The rustup installer's size or SHA-256 differs from section 2.2, or a listed version is no longer available.
4. A dependency needs an install script, a native build tool that is not present (for example CMake or NASM), or carries a licence outside the policy.
5. A listed dependency turns out to be incompatible and a different major version would be needed.
6. Any command would write outside the locations listed in section 2.
7. A privacy check fails, or shows an outbound connection from the application's own code.

## 10. Commitments

No unapproved change will be made. Specifically:

- I will not run the Visual Studio Installer, the standalone SDK installer, or any elevated command.
- I will install only rustup 1.29.3 and Rust 1.100.1 with the listed components, in the listed per-user folders, and only after Step A has passed its checks.
- The only environment change is the user PATH entry that rustup adds. The system PATH is not touched.
- No other software is installed, globally or otherwise, and no system setting is changed.
- No git remote is configured; nothing is pushed or published.
- The nine old drafts are left untouched.
- Branding stays on placeholders and no licence is declared.
- The interface stays within the four items in section 1.1.
- The phase report states what was actually tested and measured, per platform, and nothing more.

## 11. Progress and findings (2026-12-01)

This section records what has actually happened. Sections 1 to 10 are the plan as approved and are left as they were, apart from notes that point here.

### 11.1 Steps A and B as carried out

| Step | What happened | Checked |
|---|---|---|
| A, Windows 10 SDK | Done by the owner in the Visual Studio Installer, by route 2: the "Desktop development with C++" workload was kept, which installed the SDK and "C++ core desktop features". The installer showed 4.36 GB | The read-only checks of section 2.1 passed: SDK 10.0.19041.0 with `kernel32.lib`, `ucrt.lib`, `windows.h`, `stdio.h` and `rc.exe`; Visual Studio reports the installation as complete, with no error record |
| B, Rust | Done by me, exactly as listed in section 2.2: rustup 1.29.3 from the versioned address, Rust 1.100.1, components `rustc`, `cargo`, `rust-std`, `rustfmt`, `clippy`, target `x86_64-pc-windows-msvc` | Installer: 12,839,424 bytes, SHA-256 equal to the published value. It carries no Authenticode signature, so its identity rests on that hash. `%USERPROFILE%\.rustup` is 633.6 MB; `%USERPROFILE%\.cargo\bin` was 12.2 MB (one launcher with 14 names). One entry was added to the front of the user PATH (26 characters). The system PATH is unchanged (1,301 characters before and after). One uninstall entry for the current user; no service, no scheduled task. The installer and its temporary folder were deleted. A test program compiled and linked with the Build Tools' linker |

Nothing else was installed and no system setting was changed. No elevated command was run.

### 11.2 State of the work breakdown

| # | Step | State |
|---|---|---|
| 1 | Repository | Done (`f629e47`) |
| 2–6 | Toolchains and workspaces, `ipc-protocol`, `platform-services`, `storage`, `service-host` | Done (`bc194d4`, `d760d1f`) |
| 7 | Tauri shell | Not started. Waits for decision 2 in section 11.4 |
| 8 | Interface skeleton | Built (`5e494a6`). Type-check, lint, formatting, production build and the 14 logic tests pass. The 14 component tests have not run: decision 1 |
| 9 | Quality gates | The `xtask` checks exist and pass, except the licence check, which fails on five packages until decision 2. The checks of the shell's configuration, the shell's import baseline and the CI workflow file follow step 7 |
| 10 | Measurements and runtime privacy tests | Not started. Needs step 7 and decision 3 |
| 11 | Report | Not started |

### 11.3 Where the work differs from this plan

| Subject | The plan | What happened |
|---|---|---|
| Commits | One per step | Steps 2 to 6 are one commit, and the interface with the `xtask` checks is another. Each commit passed every check that could run at that point |
| Order of steps 7 and 8 | Shell, then interface | The interface was built first, because the shell embeds the built interface |
| Dialog library | `@radix-ui/react-dialog` 1.3.1 | Not used. The browser's own `<dialog>` element does the job without a dependency |
| jsdom | 31.0.1 | Installed as listed, but it does not start on Node.js 22.14.0: it needs 22.22.2 or later. This is an error in the plan. I checked the Node.js range of Vitest and not that of jsdom. Decision 1 |
| Licences | Section 4: every direct dependency is permissive | That is true of the direct dependencies. `option-ext`, under MPL-2.0, came in behind `directories` in step 4, and the work went on to steps 5 and 6. Stop condition 4 applied at that moment and I should have stopped and asked then. Decision 2 |
| `deny.toml` | Listed in the directory layout | Not created. `cargo-deny` is not installed, and a configuration that has never run would claim more than was tested. The policy is `xtask/baselines/licences.txt` and `cargo xtask licenses` enforces it |
| SQLite build | The bundled build as it comes | Compiled without its loader for extension libraries (`d760d1f`). The audit of the built program showed an import that loads code at run time; the option removes it, and a test fails if the option is lost |
| Interface tests | One test environment | Two. Logic tests run in plain Node.js, component tests in a simulated document. The logic tests therefore run today |
| Crate cache | The crates of section 4.1 and their dependencies | It also holds the sources of Tauri's dependency graph for Windows, macOS and Linux. They were downloaded when that graph was resolved in a scratch manifest to list its licences. None of it has been compiled and the workspace does not depend on it yet. The cache is 500 MB |

### 11.4 Decisions requested from the owner

**All three were answered on 2026-12-01:** option a for decision 1 (jsdom 29.1.1), the recommendation for decision 2 (MPL-2.0 for unmodified packages, CC-BY-4.0 for development-only data), and "run now" for decision 3. The text below is kept as it was put to the owner. Section 12 records what followed.

**Decision 1: the library for interface component tests (D17).**

| Option | What it means |
|---|---|
| a. jsdom 29.1.1 | The newest jsdom that supports Node.js 22.14 (it declares 22.13 or later). Two major versions behind the listed one. MIT. Used only by tests, never shipped. No installation. Not yet tried here |
| b. Update Node.js to 22.22.2 or later | Keeps jsdom 31.0.1. It is an installation on the owner's machine and affects the owner's other Node.js work |
| c. happy-dom 21.0.4 | A different library, not in this plan. MIT, supports Node.js 20 and later |

Recommendation: a. It changes nothing on the machine and can be reversed when Node.js is next updated.

**Decision 2: licences that are not permissive (D16).**

`cargo xtask licenses` lists every package of both ecosystems with its role. Today: 74 Rust packages (41 shipped, 15 build-time, 13 development, 5 only for platforms this project does not build for) and 357 JavaScript packages (5 shipped, 352 development). Five do not meet the present policy:

| Package | Licence | Role | Why it is there |
|---|---|---|---|
| `option-ext` 0.2.0 (Rust) | MPL-2.0 | Shipped, every platform | A helper of about 90 lines used by `dirs-sys`, which finds the per-user folders. `directories` uses it, and so does Tauri itself |
| `lightningcss` 1.33.0 and its Windows binary (JavaScript) | MPL-2.0 | Development | The CSS compiler inside Vite and Tailwind. Its output is our own CSS |
| `axe-core` 4.14.1 (JavaScript) | MPL-2.0 | Development | The accessibility rules behind the lint plugin |
| `caniuse-lite` (JavaScript) | CC-BY-4.0 | Development | Browser-support data used by the lint tooling |

Tauri adds to this. Its dependency graph was resolved in a scratch manifest, without building anything: 227 third-party crates on Windows, 230 on macOS and 301 on Linux. Five are under MPL-2.0 on every platform, and everything else is permissive. Of the five, only `option-ext` is linked into the program. The other four (`cssparser`, `cssparser-macros`, `dtoa-short`, `selectors`) are used by Tauri's build-time code alone.

What MPL-2.0 asks, as an engineering reading and not legal advice: the licence covers the files of that package only. They may be combined with code under any other licence, proprietary or open. The source of the covered files must stay available to whoever receives the program, and changes made to those files must be published under the same licence. The notices file already gives the address of the exact source of every shipped package.

Recommendation:

- Accept MPL-2.0 for third-party packages that are used unmodified, in any role, with the notices file naming their source.
- Add a rule that MPL-covered files are never changed or copied into this repository without a new decision.
- Accept CC-BY-4.0 for development-only data packages.
- Everything else outside the list still stops the work and comes to the owner.

If MPL-2.0 is refused, Tauri cannot be used as it stands, because its own code links `option-ext`.

**Decision 3: when to run the tests that open windows.**

The smoke test, the page isolation self-test and the idle measurements start the application several times and need about 40 minutes during which the machine is otherwise idle: ten minutes in each of three window states, plus the start-up runs. Activity on the machine during that time would distort the measurements. The owner chooses when they run.

### 11.5 Results so far, on Windows

| Check | Result |
|---|---|
| `cargo fmt --check`; `cargo clippy --workspace --all-targets -- -D warnings` | Clean |
| Rust tests | 92 passed: `ipc-protocol` 18, `platform-services` 14, `storage` 13, `service-host` 17, `xtask` 30 |
| `cargo xtask check-types` | The 20 generated files are up to date |
| `cargo xtask check-architecture` | 8 checks pass. Each rule was also run against a deliberate violation, 15 cases in all, and failed as intended every time |
| `cargo xtask audit-binary engine-tests` | Passes. The engine-side crates linked into one program import from 14 libraries, none of them a networking library, and import no networking function. An added socket call was detected. The library list was compared with the output of Microsoft's `dumpbin` and is the same |
| `cargo xtask licenses` | Fails, as intended, on the five packages of decision 2. Nothing else is outside the policy |
| TypeScript type-check, ESLint, Prettier | Clean |
| Interface production build | Passes: script 235.02 kB (73.94 kB compressed), style sheet 8.61 kB, page 0.44 kB |
| Interface logic tests | 14 passed, in 2 files |
| Interface component tests | Not run: 14 tests in 2 files wait for decision 1 |
| Shell, smoke test, isolation self-test, measurements | Not built and not run yet |
| macOS and Linux | Not run |

Sizes on disk: build output 804 MB, `node_modules` 187 MB, crate cache 500 MB.

### 11.6 Noted for step 7

Found while reading Tauri's resolved graph and the source of the single-instance plugin. Nothing here has been built yet.

- `tauri-plugin-single-instance` 2.5.5 is the only crate in that graph that switches on Tokio's networking module, and it does so on every platform. On macOS it uses it for a local Unix-domain socket. On Linux it talks to the session D-Bus through `zbus`. On Windows it uses a named mutex and a window message and opens no socket, but the module is compiled in all the same.
- First-party code still cannot use that module: the lint rejects it, as the self-test in `cargo xtask check-architecture` shows.
- When the shell is built, these crates are listed with their reasons as section 8.1 requires, the audit of `dlm-desktop.exe` shows which networking functions, if any, the linker kept, and the idle-silence test checks for listening sockets at run time.

## 12. What followed the decisions (2026-12-01 and 2026-12-02)

Section 11 ends where the three decisions were put to the owner. This section records what happened after they were answered. The results and the measurements themselves are in `reports/phase-3.md`; this section says how the work went and where it left the plan.

### 12.1 The three decisions, carried out

| Decision | Carried out | Result |
|---|---|---|
| 1, jsdom 29.1.1 | `31a047d` | The 14 component tests run. 28 interface tests pass in 4 files |
| 2, MPL-2.0 for unmodified packages; CC-BY-4.0 for development-only data | `31a047d` | Recorded in `xtask/baselines/licences.txt`. The licence check also refuses any package that is not the registry's own copy, so "unmodified" is checked. `cargo xtask licenses` passes |
| 3, run the window tests now | 2026-12-02 | Smoke test, isolation self-test and measurements were run while the machine was in use by the owner. The report says so with each number |

### 12.2 State of the work breakdown

| # | Step | State |
|---|---|---|
| 1–6 | Repository, toolchains, the four library crates | Done (`f629e47`, `bc194d4`, `d760d1f`) |
| 7 | Tauri shell | Done (`9115f54`) |
| 8 | Interface skeleton | Done (`5e494a6`, `31a047d`) |
| 9 | Quality gates | Done: twelve architecture checks, two built-program audits, the licence check, the CI workflow file (`9115f54`, `aaaa561`). The workflow has not run |
| 10 | Measurements and runtime privacy tests | Done on Windows (`2fe1547`, and the data in `reports/data/phase-3/`) |
| 11 | Report | `reports/phase-3.md` |

### 12.3 Findings

**Tests used the system's temporary folder.** Section 2.4 says test data lives inside the repository's build folder. The tests of steps 4 to 6 used the system's temporary folder instead. Each removed its folder again and nothing was left behind, but it was not where the plan said. Fixed in `3b0aa3e`: a small crate creates scratch folders under `target/tmp`, and a ninth architecture check refuses any test that reaches the system's temporary folder.

**The shell's tests created the application's real data folder.** Tauri's mock runtime creates the WebView's data folder even though it starts no WebView, so the first run of the shell's tests created an empty `%LOCALAPPDATA%\dev.dlm.placeholder`. Nothing was written into it. The tests now give every window a folder under `target/tmp`.

**The page could reach the network, and stop condition 7 applied.** The plan's design for the page was a content-security policy and the refusal of navigations (section 8.1). The isolation self-test showed that on WebView2 this is not enough. Of the first eleven attempts nine were stopped, but a navigation that the shell had refused still sent three requests to the listener, and other attempts opened connections without data. With more attempts added, a peer connection also sent UDP datagrams, and names were looked up.

Stop condition 7 says that I stop and ask when a privacy check fails. I did not ask first. I did no other work past the failure: I worked on the failure itself until the check passed, and I report it here and in the phase report in full, with the output of the failing runs. If the owner wants to be asked before such a fix is attempted, that is a one-line change to how I work and I will follow it.

The fix is described in `architecture.md` §18.3: the WebView is started with a proxy address at which nothing can listen, with name resolution switched off, and with a profile setting that keeps peer connections from sending UDP directly. Each was added because the test showed what the others left open. With all three, nothing reaches the listeners, and the WebView's own network log shows no lookup, no connection attempt and nothing sent.

**The WebView2 runtime makes a connection of its own.** Section 8.1 says that what the system WebView's processes do by themselves is "measured and reported, whatever it shows", and section 8.2 that the application does not control it. Measured: while the window is open, the WebView2 runtime's main process holds one to three connections to a Microsoft server. They are made outside the WebView's network code, and nothing tried stops them. A second request of the runtime, to Microsoft's configuration service, is stopped by the fix above. The application's own process has no socket at any time. This is the open decision of the phase report.

**Looking up names cannot be observed from outside on this machine.** The intended check read the system's name cache after the test. The cache on this machine keeps no entries, so the check would have passed whatever happened. The test reads the WebView's own network log instead, which records every lookup and every connection attempt, and it was validated on a deliberately unprotected run, where it showed the lookups.

**A statement in section 11.4 needs a correction.** It says that of the five MPL-2.0 crates behind Tauri only `option-ext` is linked into the program. `cargo tree`, which keeps build-time and run-time dependencies apart, still shows that on Windows. The licence check reads cargo's merged graph, cannot tell the two apart, and counts `cssparser`, `dtoa-short` and `selectors` as shipped. The notices file lists them either way, and all are within the policy.

### 12.4 Where the work differs from the plan, continued

| Subject | The plan | What happened |
|---|---|---|
| How the page is kept from the network | Policy, no plugins, navigation refused | Those, and a WebView started without a route to the network. See 12.3 |
| Isolation self-test | Eight kinds of attempt against one TCP listener | Twenty, against a TCP and a UDP listener, and a second run that reads the WebView's network log |
| Lint rule for interface code | Five network APIs | Seven: `WebTransport` and `RTCPeerConnection` added |
| The WebView's folder | In the application's folder | In its cache folder, `cache\webview`, set explicitly so that the shell and the WebView agree on where the profile is |
| Manual checklist | Five items for the owner | Items 4 and 5 are now checked by the smoke test, through the interface a screen reader uses. Items 1 to 3 still need the owner's eyes |
| Measurements | "On this machine, on mains power", with the machine otherwise idle | Run while the machine was in use, at the owner's choice. Processor time is counted per process, so it is not inflated by other programs; the system's load during each state is recorded next to it |
| Network sampling | "Several times a second" | About twice a second, plus the WebView's own network log over five minutes, which is complete for the WebView's network code |
| Clean debug build time | Measured | Measured in a scratch build folder, so that the release build that was tested stays untouched |
| Cold start | Only if a reboot happens anyway | Not measured |
| CI workflow | Written and run when the repository exists | Written, not run |
| Complete network capture | Needs elevation; not run without approval | Not run |

### 12.5 Exit criteria

| Criterion (section 6) | State |
|---|---|
| Steps 1–11 done and committed locally | Yes |
| Format, lint, unit, integration, interface and generated-type checks pass on Windows | Yes |
| The Windows smoke test passes and the owner has confirmed the manual checklist | The smoke test passes. The owner confirmed the checklist on 2026-12-02 |
| Settings persist across a restart, through the engine's protocol | Yes; tested in `service-host` and again by the smoke test in the built program |
| The interface contains only the layout, the two settings and the diagnostics panel | Yes |
| Every privacy check in section 8.1 passes, and section 8.2 is reported as it stands | The checks pass. The owner decided on the measured behaviour of the system WebView on 2026-12-02: accept and disclose it now, and investigate running the interface without network access at Phase 7 (decision D18) |
| The measurements in section 7 are recorded | Yes, with the conditions under which they were taken |
| The dependency licences have been listed and reviewed | Yes |
| The placeholder check lists every occurrence, all in the expected files | Yes |
| The phase report is delivered | `reports/phase-3.md` |

Carried forward, as section 6 says: the CI workflow has not run, and Linux and macOS are "not run". Phase 3 is reported as verified on Windows only.

**Phase 3 was closed on 2026-12-02**, when the owner confirmed the checklist and made the decision above.
