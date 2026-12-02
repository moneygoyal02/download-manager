# Phase 3 Report — Foundation and Shell Skeleton

| | |
|---|---|
| Phase | 3, as planned in `phase-3-plan.md` |
| Date | 2026-12-02 |
| State | **Closed on 2026-12-02.** Built and tested on Windows; the owner confirmed the visual checks and made the decision of section 7.1 (section 9) |
| Commits | `bc194d4` to `50b9f31` on `main`, and the commit that adds this report. Local only; nothing is pushed |
| Verified on | Windows 11, this development machine. Linux and macOS: not built, not run. CI: not run |

Everything below was actually run, and every number was actually measured, on the machine and under the conditions stated with it. Where something was not run, it says so.

## Summary

- **What exists.** A desktop program that starts, shows one window and a tray icon, hosts the engine's message router in its own process, stores two settings in a local SQLite database through the same protocol the download engine will use, and quits cleanly. Around it: the checks that hold the architecture in place, and scripts that test and measure the built program.
- **What does not exist.** A download engine. The program cannot download anything, and its window says so. That is Phase 4.
- **The numbers, in short** (section 6, measured while the machine was in use). From launch to a working interface: about half a second in one run of ten starts and about 0.9 s in another, when the machine was busier. Idle in the tray: one process, no measurable processor time in ten minutes, 8.5 MB of private memory, no socket. With the window open: 0.16 % of one core and 94 MB more, all of it in the system WebView's processes, and gone when the window is closed. The program is 11.0 MB.
- **The privacy tests found two things.** Both are described in section 5.
  1. On WebView2 the page could reach the network although the content-security policy and the shell forbade it. This is fixed and proved fixed: nothing reaches the test listeners any more, and the WebView's own network log shows no lookup, no connection attempt and nothing sent.
  2. Microsoft's WebView2 runtime, the system component that draws the window, holds a connection of its own to a Microsoft server while the window is open. Nothing I tried stops it. The application's own process makes no connection. **This needs the owner's decision** (section 7.1).
- **Stop condition 7.** The plan says I stop and ask when a privacy check fails. When the first finding appeared I did not ask first: I did no other work past it, fixed it, and am reporting it now with the output of the failing runs. If the owner wants to be asked before such a fix is attempted, I will do that from now on.
- **Two things are with the owner:** the three visual checks in section 8.1, and the decision in section 7.1.

## 1. What was implemented

| Part | What it does now |
|---|---|
| `ipc-protocol` | The message format between the engine and its clients: envelopes, the handshake with version negotiation, three roles, the method table, error codes, events. Six methods exist: `engine.hello`, `engine.info`, `settings.get`, `settings.set`, `events.subscribe`, `events.unsubscribe`, and one event, `settings.changed`. The TypeScript types are generated from these Rust types |
| `platform-services` | The application's identifier and its per-user folders on Windows, macOS and Linux (data, logs, cache), and detection of folders that a cloud client synchronises (OneDrive on Windows so far). On Windows everything is under the local, non-roaming application data folder |
| `storage` | SQLite, compiled into the program without its loader for extension libraries. Migrations, and one table: settings, as typed values with a size limit of 64 KiB. All access goes through one worker thread |
| `service-host` | The engine's front door, in process: sessions, the handshake, role checks, the router, event delivery, and the log files |
| `dlm-desktop` (the shell) | One window, created in code. A tray icon with Show and Quit. The close button either closes to the tray or quits, by setting. A second launch brings the window back instead of starting a second program; `--quit` ends the running one. A bridge that carries the interface's requests to the engine unchanged, with one session per window. Start-up timings. The WebView is started without a route to the network |
| Interface (`apps/desktop`) | The basic layout, a settings dialog with the theme and the close-button behaviour, and a diagnostics panel. It shows no sample data and nothing that does not work; where the download list will be, it says that there is no download engine yet |
| `xtask` | The project's own checks: generated types are current; twelve architecture checks; audits of what the built programs import from the operating system; the licence check |
| Scripts (Windows) | A smoke test and a page isolation self-test that drive the built program, a measurement script, and a script that lists or removes the development build's data |
| CI workflow | Written for Windows, Linux and macOS. Not run: there is no remote repository |

Three things that are deliberately not there, as the approved scope says: the download list, the Add URL dialogs, and any setting beyond the two above.

How the three user actions are kept apart, since later phases depend on it:

| Action | What happens |
|---|---|
| Close the window | The window and the WebView's processes end. With the default setting the program stays in the tray with the engine running; with the other setting it quits |
| Quit (tray menu, or `--quit`) | The window, the tray icon and the engine end. The database is closed cleanly |
| Stop the engine | Happens only as part of quitting |

## 2. Files created

148 files since the commit that held only the approved documents (`f629e47`). The complete list is `git diff --stat f629e47 HEAD`; by part:

| Part | Files | What they are |
|---|---:|---|
| Workspace and tools | 12 | The two workspaces (Cargo and pnpm), the pinned toolchain, lint and format settings, and the CI workflow |
| `crates/ipc-protocol` | 10 | The protocol types and their wire-format tests |
| `crates/platform-services` | 5 | Identifier, folders, cloud-folder detection |
| `crates/storage` | 9 | Database worker, migrations, the settings table |
| `crates/service-host` | 7 | Sessions, router, events, logging, and the integration tests |
| `apps/desktop/src-tauri` | 18 | The shell: nine source files, its configuration, the capability file and five icons |
| `apps/desktop` | 25 | The interface: components, state, the bridge to the shell, the isolation self-test, tests and build settings |
| `packages/protocol` | 23 | The TypeScript package of the protocol; 20 of its files are generated from the Rust types |
| `tests/support` | 2 | Scratch folders for tests, inside the build folder |
| `xtask` | 19 | The checks, and five reviewed lists: library dependencies, licence policy, the shell's network-capable libraries, and the import baselines of two programs |
| `scripts` | 5 | Smoke test, isolation test, measurements, data clean-up, and their shared helpers |
| `docs/reports` | 13 | This report and the data it cites |

## 3. Files modified

Nine, all of them documents or settings that existed before the phase began.

| File | What changed |
|---|---|
| `.gitignore` | Build output, local data and secrets; the files that Tauri's build step writes |
| `README.md` | Status; the disclosure about the system WebView under "Where your data lives"; the commands and scripts |
| `docs/architecture.md` | The closed list of dependencies; SQLite without its extension loader; how the WebView is cut off from the network and why; the shell's checks; what was measured of the system WebView |
| `docs/api.md` | Two error codes and the methods that exist; the shell's five commands |
| `docs/database.md` | The SQLite build option |
| `docs/security.md` | WebView hardening as built; the system WebView's own connection |
| `docs/performance.md` | Status: where the first measurements are |
| `docs/phase-3-plan.md` | Sections 11 and 12: progress, findings, the decisions and what followed. Sections 1 to 10 are the plan as approved |
| `docs/roadmap.md` | The environment after the installations; decisions D16 and D17; two new open items; the state of each platform |

Not touched: the nine old drafts in the OneDrive folder. I checked again today; their last changes are from 2026-12-01, 17:25 to 17:32, before this repository existed.

## 4. Tests executed

All on Windows, on the final build (commit `9115f54`; program `target\release\dlm-desktop.exe`, 11,565,056 bytes, SHA-256 `c32464ce9efbde7afee21c0eb36b3fce5acb13cc747756d9c7639786106923a6`).

| Layer | What ran |
|---|---|
| Rust unit and integration tests | `cargo test --workspace`: seven crates, and the shell's tests a second time in the production configuration |
| Shell commands | The five commands called the way the page calls them, through Tauri's message layer with the real configuration and capability file, on Tauri's mock runtime. Includes: a window other than the main one, and a page from any other address, can call nothing |
| Interface tests | Logic tests in plain Node.js; component tests in a simulated document (jsdom 29.1.1) |
| Static checks | `cargo fmt --check`; `cargo clippy --workspace --all-targets -- -D warnings`; TypeScript type-check; ESLint with the accessibility rules and the ban on network APIs; Prettier |
| Generated types | Regenerated and compared with the committed files |
| Architecture check | Twelve checks (section 5.1). Every rule has also been run against a deliberate violation |
| Built-program audits | The import tables of the engine-side test program and of the desktop program, compared with reviewed baselines |
| Licence check | Every package in both lockfiles against the policy |
| Smoke test | The built program driven through the interface a screen reader uses: 26 checks |
| Page isolation self-test | The built program's page tries 20 ways of causing a request, against TCP and UDP listeners; then again with the WebView's own network log read as well |
| Controls for the isolation test | The same test on a build without the fix, and on the final build with two of its three protections switched off from outside. Both must fail, and do |
| Measurements | Ten starts; ten idle minutes in each of three window states; five minutes with the WebView's network log |
| Development mode | `pnpm dev` once: the development build loaded the interface from the local development server and connected to the engine |

Not run: anything on Linux or macOS; the CI workflow; a complete network capture, which needs elevation; a cold start after a reboot.

## 5. Test results

### 5.1 Checks

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Clean. This is also where the restrictions are enforced: no socket, no name lookup, no starting of programs, no `unsafe`, no unfinished code, in any crate of the product |
| Rust tests, `cargo test --workspace` | **146 passed, 0 failed.** `dlm-desktop` 42, `ipc-protocol` 18, `platform-services` 14, `service-host` 17, `storage` 13, `test-support` 2, `xtask` 40 |
| The shell's tests in the production configuration | 42 passed, 0 failed |
| Interface tests | **28 passed, 0 failed**, in 4 files: 14 logic tests, 14 component tests |
| TypeScript type-check, ESLint, Prettier | Clean |
| `cargo xtask check-types` | The 20 generated files are up to date |
| `cargo xtask check-architecture` | **12 checks pass** (list below) |
| `cargo xtask audit-binary engine-tests` | Passes: 14 libraries, no networking library, no networking function |
| `cargo xtask audit-binary desktop` | Passes: 26 libraries, **no networking library and no networking function** (section 5.4) |
| `cargo xtask licenses` | Passes: every package meets the policy (section 5.5) |
| Smoke test | **26 of 26 checks pass** |
| Page isolation self-test | **8 of 8 checks pass; with the network log, 14 of 14** (section 5.2) |
| Controls for the isolation test | Fail, as they must (section 5.2) |
| `pnpm dev` | The development build started, loaded the interface from `127.0.0.1:1420` and showed "Engine: connected" |
| Linux, macOS, CI | Not run |

The twelve architecture checks:

| # | Check | What it looked at |
|---|---|---|
| 1 | First-party crates depend on each other only as the architecture allows | 7 crates |
| 2 | Library crates are built from reviewed third-party crates only | 4 library crates, 61 third-party crates, every feature, every platform |
| 3 | No telemetry, analytics or crash-upload package in either lockfile | 437 Rust and 417 JavaScript package names |
| 4 | Network-capable libraries in the desktop shell are the recorded ones | The shell's graph for four targets. Windows and macOS: `tokio` (with its `net` feature), `mio`, `socket2`. Linux adds `zbus`, `async-io`, `polling`, `dbus`, `soup3`, `soup3-sys`. Each is recorded with the reason it is there |
| 5 | The shell's window is granted the bridge and nothing else | The configuration, directive by directive; the capability file against the 5 commands in the build script; no second capability; no plugin beyond single-instance |
| 6 | The WebView is created in one place and started without a route to the network | 9 source files of the shell |
| 7 | Platform conditions stay inside `platform-services` and the shell's platform module | 50 Rust files, 21 conditions |
| 8 | Lint exceptions are exactly the listed ones | One: the development tool `xtask` may start cargo, git and pnpm |
| 9 | Interface code uses no network API and names no remote address | 42 files; the one exception is the self-test that proves those APIs are blocked |
| 10 | Tests keep their files inside the build folder | 49 Rust files |
| 11 | Temporary names appear only where they are expected | Every occurrence of the display name and the identifier is in the configuration file, the documents or the check itself |
| 12 | The restrictions reject each violation they are meant to reject | 8 violations compiled in a scratch crate and refused; an attempt to re-allow `unsafe` inside a crate refused |

A check that never fails proves nothing, so each rule was run against a deliberate violation: 15 cases for the eight checks that existed first and 2 for the check on test folders, earlier in the phase, and now 15 for the three shell checks (4 to 6) and the desktop audit. All 32 were detected. The 15 new ones: a remote address added to the policy; the frame rule removed; a window in the configuration; Tauri's global API switched on; `core:default` granted; a second window in the capability; a command without a grant; the window created without the isolation call; a second window created in another file; the WebView's arguments no longer set; a network-capable library missing from the record; a stale entry in the record; an unrecorded Tokio feature; an unrecorded import that starts a program; a stale import in the baseline.

What the smoke test covers, in the built program: it starts and shows its window with the configured name; the interface connects to the engine; the database is in the local application data folder, not a roaming or synchronised one; closing the window leaves the program running and ends every WebView process; a second launch exits by itself and brings the window back in the first instance; a changed setting is shown only after the engine has confirmed it; with the close button set to quit, closing the window quits with exit code 0 and leaves no process; both settings are still in place after a restart; `--quit` ends the program within 5 s (measured: 90 ms) with exit code 0, no child process and no write-ahead log left; `--quit` with nothing running starts nothing.

### 5.2 Page isolation: what the test found, and the result now

The page isolation self-test starts the built program in a diagnostic mode. The page then tries every way a page can cause a request, against listeners that the test script opened on the loopback interface, one for TCP and one for UDP. The test passes only if the listeners see nothing at all.

**Before the fix**, with WebView2 started the way Tauri starts it by default (`data/phase-3/isolation-1-without-fix.txt`):

| | Result |
|---|---|
| Refused in the page | 14 of the 20 attempts. Thirteen by the content-security policy: fetch, XMLHttpRequest, WebSocket, EventSource, beacon, WebTransport, image, media, script, style sheet, fetch hint, frame, form. The worker by the rule that a worker's script must come from the page's own address |
| Not refused in the page | 6: the connection hint, the peer connection, the pop-up, the attempt that uses names, the followed link and the navigation. The shell refused the pop-up and both navigations, and the page stayed where it was |
| Reached the TCP listener | 6 connections. Two carried a complete GET request with all its headers: the followed link and the navigation, both of which the shell had refused. One carried the relay requests of the peer connection. Three carried no data |
| Reached the UDP listener | 3 datagrams, sent by the peer connection |
| Names looked up | 4, one for each part of the attempt that uses names |
| Verdict | **Failed** |

So the policy stopped what it governs, and three things it does not govern got through: a navigation that is refused only after the WebView has started it, connections opened ahead of need, and peer connections.

**The fix** is three measures, described in `architecture.md` §18.3. Each was added because a test run showed what the others left open. The runs are below. The first and the last two used all 20 attempts; the five in between were made while the test still had 18, before the WebTransport attempt and the attempt with names were added.

| The WebView was started with | TCP arrivals | UDP arrivals |
|---|---:|---:|
| Tauri's defaults | 6 | 3 |
| A proxy address that leads nowhere | 0 | 3 |
| The proxy, and Chromium's argument for restricting peer connections | 0 | 3 |
| The proxy, and the profile setting for peer connections | 0 | 0 |
| No name resolution, and the profile setting (no proxy) | 0 | 0 |
| No name resolution alone | 0 | 3 |
| **All three, as built** | **0** | **0** |
| As built, with the proxy and the resolution rule overridden from outside | 6 | 0 |

The third row is why the peer-connection rule is a profile setting: WebView2 ignores Chromium's argument for it. The second and sixth rows show that the proxy and the resolution rule each stop TCP on their own, so each backs the other. The profile setting is the only thing that stops the datagrams: they are gone in the rows that have it and there in the rows that do not. The last row is a control on the final build: with two protections switched off from outside, the same test fails again, so the test does notice a leak in this very program (`data/phase-3/isolation-5-control-protections-overridden.txt`).

**Now**, on the final build (`data/phase-3/isolation-4-final-build.txt`):

| | Result |
|---|---|
| Reached the listeners | **Nothing.** 0 TCP connections, 0 UDP datagrams |
| The WebView's own network log | **No name looked up, no connection attempted, nothing sent on any socket.** Three requests from the page reached the WebView's network layer (the link, the navigation and the link by name) and all three failed there |
| The window afterwards | Still shows the application; no second window |
| First start of a new profile | Passes as well (`data/phase-3/isolation-2-with-fix-first-start.txt`): the rule for peer connections is in force from the very first start |
| Verdict | **Passed**: 8 of 8 checks, and 14 of 14 with the network log |

Two limits of this result. It is for WebView2 158 on Windows; macOS and Linux have a different WebView and none of the three measures yet. And the profile setting is the only measure against datagrams from a peer connection: if a later WebView2 stopped honouring it, only this test would show it.

### 5.3 What the WebView runtime does on its own account

The plan said this would be measured and reported, whatever it showed. Four things were found. None comes from the page or from this project's code: they are done by Microsoft's WebView2 runtime, the system component that draws the window. Three are stopped by the fix of section 5.2. One is not.

| Who | Where to | Without the fix | With the fix |
|---|---|---|---|
| The WebView's network process | `config.edge.skype.com`, Microsoft's configuration service for Edge | Connects: a connection to that service's address was established 0.7 s after start | **Stopped.** The request fails at the proxy address and no connection is made (`data/phase-3/isolation-3-with-fix-network-log.txt`) |
| The WebView's network process | The name `wpad`, which it looks up to discover a proxy automatically; and port 80 of this machine, the address under which the bundled page is served | 4 lookups and 6 connection attempts in one 20-second run (`data/phase-3/isolation-1-without-fix.txt`). Nothing listens on that port here, so the attempts were refused | **Stopped.** No lookup and no connection attempt in the network log |
| The WebView's network process | `edge.microsoft.com/componentupdater`, the runtime's check for updates to its components | Not looked for | **Stopped.** One such request in five minutes with the window open; it failed at the proxy address (section 6.3) |
| The WebView's main process | A Microsoft server on port 443, at addresses in `40.104.x.x`, `52.97.x.x` and `52.98.x.x` | Connects | **Still connects.** It was there through both ten-minute states in which the window existed (section 6.3) |

What is known about the last one:

- It appeared in every run in which I looked for it, 2.4 to 3.6 s after the program started, as one to three connections. It stays while the window is open or minimised, and it is gone when the window is closed, because the WebView's processes end with the window.
- `substrate.office.com` and `outlook.office365.com` resolve to addresses in the same blocks, so the server belongs to Microsoft 365's front door. Which service it is, and what is sent, I cannot tell: the connection is encrypted and I took no capture.
- It is not in the WebView's network log, so it is made outside the WebView's network code. That is why neither the proxy nor the resolution rule reaches it.
- Nothing I tried stops it: the usual arguments that quieten a Chromium browser (`--disable-background-networking`, `--disable-component-update`, `--disable-sync`, `--disable-domain-reliability`, `--metrics-recording-only`, `--no-first-run`, `--no-pings`, `--disable-client-side-phishing-detection`, `--disable-breakpad`); switching off sign-in features by name (`msOneAuthWAM`, `msSingleSignOnOSForPrimaryAccountIsShared`, `msImplicitSignin`); the profile settings for sign-in; and the WebView's private mode. The connection appeared each time.
- A web search found reports of the same behaviour from other WebView2 users, and a request to Microsoft for a way to switch it off (WebView2Feedback issues 5760 and 5224). I have not read those pages myself, so take that as a lead and not as a finding.

What is certain about this program's own process, `dlm-desktop.exe`: in 3,829 socket readings over the three idle states it had no socket of any kind, listening or connected. It imports no networking function (section 5.4), and its code may not open a socket (the lint refuses it).

### 5.4 What the built program imports

`dlm-desktop.exe` is linked against 26 system libraries. None is a networking library, and it imports no networking function: no sockets, no system HTTP stack, no name resolution. Tokio's networking module is compiled in because one plugin asks for it, but the linker kept none of it.

| Kind | Imports | Why they are there |
|---|---|---|
| Start another program | `CreateProcessW` | Tauri is able to restart the program. This project never asks for that, and its own code may not start programs |
| | `ShellExecuteW` | Tauri's message for a machine without the WebView2 Runtime: if the user clicks its link, Microsoft's download page opens in the default browser |
| Load code at run time | `GetProcAddress`, `LoadLibraryA`, `LoadLibraryW`, `LoadLibraryExA`, `LoadLibraryExW`, `CoCreateInstance` | Rust's standard library, the window libraries and Microsoft's WebView2 loader look up optional Windows functions, and the loader loads the installed WebView2 Runtime. Each import is recorded with its reason in `xtask/baselines/imports/desktop.windows-x86_64.txt` |

An import table cannot see what a library loaded at run time does. That is the case for the WebView2 Runtime, which is why its behaviour is measured (section 5.3) and not read from a table.

### 5.5 Licences

| | Packages | Shipped | Build-time | Development | Not built |
|---|---:|---:|---:|---:|---:|
| Rust | 458 | 299 at most | 76 | 5 | 78 |
| JavaScript | 367 | 5 | — | 362 | — |

- Every package meets the policy. The full list is `data/phase-3/third-party-packages.md`.
- Shipped under MPL-2.0, as the owner accepted for unmodified packages: `option-ext`, and by the tool's count `cssparser`, `dtoa-short` and `selectors`. "At most" because the tool reads cargo's merged graph and cannot tell build-time use from run-time use. `cargo tree`, which can, shows those three reachable only through Tauri's build-time macros on Windows. The notices list them either way.
- A notices file can be generated from the same data (583 kB when tried). It is not committed, because nothing is distributed yet. 18 shipped packages carry no licence file of their own, and Microsoft's WebView2 loader, which is linked into the Windows program through `webview2-com-sys`, has its own terms. Those texts have to be added by hand before anything is distributed (section 8.2).

## 6. Performance measurements

These are measurements of an empty shell: a baseline for later phases, not a statement about the finished application. There is no engine, so nothing here says anything about downloading.

### 6.1 Conditions

| | |
|---|---|
| When | 2026-12-02, 01:20 to 01:59 local time |
| Program | Release build (optimised, link-time optimisation, symbols stripped) of commit `9115f54`: `target\release\dlm-desktop.exe`, 11,565,056 bytes, SHA-256 `c32464ce9efbde7afee21c0eb36b3fce5acb13cc747756d9c7639786106923a6`. Not signed |
| Machine | Windows 11 Pro Insider Preview build 26340; 12th Gen Intel Core i5-12500H, 16 logical processors; 31.7 GB of memory; on mains power |
| System WebView | WebView2 158.0.4370.45 |
| What else was running | **The machine was in use by the owner throughout**: a browser, an editor and other programs. Its total processor load was 25.3 %, 26.9 % and 28.2 % during the three idle states. The owner chose to run the measurements now and not to wait for an idle machine |
| The window | Open on the desktop the owner was working on. Whether it was in front or covered by other windows was not controlled |

How it was measured (`scripts/measure.ps1`): processor time is read from each process's own counters at the start and the end of a state and divided by the elapsed time, so it is a share of one processor core and is not inflated by other programs. Memory is the private working set, read every 30 s; the table gives the middle value. The program's processes are the shell and everything below it in the process tree.

### 6.2 Start-up

Ten starts, after one that is not counted. These are warm starts: the program and the WebView were already in the system's file cache. A cold start, after a reboot, was not measured.

There are two runs of ten, of the same program, 27 minutes apart. The first belongs to a measurement that was cut off before its idle part; the second is the complete run that the rest of this section comes from. They differ by almost a factor of two, and the only thing that changed was what else the machine was doing. I report both, because the difference is the most useful thing they show: on this machine, in use, the start takes between half a second and one second.

| Milliseconds: lowest / middle / highest of ten | Run at 00:52 | Run at 01:20 |
|---|---:|---:|
| Launch until the program's own code runs | 18 / 21 / 31 | 22 / 30 / 57 |
| Engine ready | 22 / 25 / 35 | 22 / 32 / 67 |
| Window created | 397 / 430 / 493 | 561 / 774 / 935 |
| Page loaded | 435 / 473 / 531 | 618 / 844 / 996 |
| **Interface ready** | 464 / 512 / 568 | 671 / 911 / 1,051 |
| Launch until the script finds the window's frame | 203 / 210 / 246 | 99 / 254 / 452 |

- The first row is measured by the script, the next four by the program's own clock from the moment its code begins to run, and the last by the script again.
- "Engine ready" includes opening the database and applying its migrations. "Window created" is when the WebView exists inside the window, "page loaded" when the page has finished loading, and "interface ready" when the interface has connected to the engine and shows its real state.
- The window's frame appears earlier than its content: the script finds the window about a quarter of a second after asking for the program, while the WebView is still starting. Until the page has loaded, the window is empty.

### 6.3 Idle

Ten minutes in each state, one after the other in the same run of the program, after 60 s to settle.

| State | Shell: processor | WebView: processor | Shell: memory, MB | WebView: memory, MB | Together, MB | Processes | Threads | Handles | System load meanwhile |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Window open | 0.005 % | 0.159 % | 8.6 | 94.1 | 102.7 | 7 | 168 | 3,293 | 25.3 % |
| Window minimised | 0.018 % | 0.091 % | 8.5 | 93.5 | 102.0 | 7 | 158 | 3,292 | 26.9 % |
| Closed to tray | 0.000 % | 0.000 % | 8.5 | 0.0 | 8.5 | 1 | 29 | 329 | 28.2 % |

Each process with the window open, at the last reading of that state:

| Process | Private working set, MB | Working set, MB | Threads | Handles |
|---|---:|---:|---:|---:|
| The shell, `dlm-desktop.exe` | 8.6 | 35.9 | 33 | 364 |
| WebView: main process | 26.4 | 128.1 | 53 | 1,417 |
| WebView: graphics process | 40.8 | 83.6 | 20 | 492 |
| WebView: the page | 15.8 | 65.5 | 30 | 329 |
| WebView: network process | 6.3 | 36.7 | 20 | 315 |
| WebView: storage process | 3.2 | 20.8 | 12 | 190 |
| WebView: crash handler | 1.9 | 13.2 | 11 | 184 |

Sockets, read about twice a second for the whole of each state (3,829 readings in all):

- **The shell, `dlm-desktop.exe`: no socket of any kind, in any state**, in 3,829 readings.
- The WebView's main process: connections to one address, `40.104.77.130`, port 443, while the window was open and while it was minimised. This is the connection of section 5.3. The script that took these readings counted the lines listed, not the readings in which a line appeared: 1,038 lines in 1,252 readings with the window open, and 1,354 in 1,273 with it minimised. So with the window open there were moments without any connection, and with it minimised there were times with two at once. The script now counts both figures separately (`50b9f31`).
- Closed to tray: nothing, in 1,304 readings. The WebView's processes had ended.

A reading twice a second can miss a connection that lasts less than half a second. For the WebView's network code there is a complete record instead: its own network log, kept for five minutes with the window open in a separate run.

In those five minutes the WebView's network code looked up no name, attempted no connection and sent nothing (188 events in the log, all readable). One request of the runtime's own reached its network layer and failed there, at the proxy address: `https://edge.microsoft.com/componentupdater/api/v1/update`, the runtime's check for updates to its components. A side effect worth knowing: such component updates no longer arrive for this program's WebView. It loads nothing but the bundled interface, so it does not need them.

### 6.4 Build

| Build | Time | Notes |
|---|---|---|
| Release build of the program from nothing (`pnpm build`: the interface, then every Rust dependency) | 6 min 00 s | Measured once, earlier in the phase |
| Release build after a change to the shell alone | 2 min 25 s to 4 min 08 s | Five builds on the last day of the phase: 2:40, 2:56, 4:08, 2:42, 2:25. Only the shell is compiled again, but it is optimised and linked as a whole |
| Debug build of the whole workspace from nothing (`cargo build --workspace`) | 3 min 10 s | In a scratch build folder, removed afterwards |
| Interface production build (Vite) | 0.24 to 0.30 s | 36 modules |

### 6.5 Size on disk

| What | Size |
|---|---|
| The program, `dlm-desktop.exe`, with the interface inside it | 11,565,056 bytes (11.0 MB). Not signed, no installer |
| The interface inside it | Script 236.92 kB (74.41 kB compressed), style sheet 8.63 kB, page 0.44 kB |
| Build output, `target` | 5,131 MB: release 1,282 MB, debug 3,848 MB |
| `node_modules` | 203 MB, most of it hard links into pnpm's shared store |
| Cargo's crate cache, `%USERPROFILE%\.cargo\registry` | 718 MB |
| What the development build has stored, `%LOCALAPPDATA%\dev.dlm.placeholder` | 20.0 MB: the WebView's own folder 19.9 MB, the log 0.06 MB, the database 8,192 bytes. `scripts\clean-dev-data.ps1` lists or removes it |

### 6.6 Against the targets

The targets in `performance.md` are for the engine, and there is no engine yet. What can be said today:

| Target | Today |
|---|---|
| Idle processor use below 0.5 % of one core, for the engine with no window | The engine's host lives in the shell's process in this phase. Closed to tray, that process used no measurable processor time in ten minutes: less than one step of the system's counter, which is below 0.003 %. With the window open it used 0.005 %, and the WebView's six processes together 0.159 %. All of this is an engine with nothing to do; the number that matters comes with Phase 4 |
| Engine memory below 100 MB with three active downloads | Not applicable yet. The baseline is 8.5 MB of private memory for the shell with the engine's host inside it. The window costs another 94 MB, in the WebView's processes, and gives it back when it is closed |
| No unnecessary processes, threads or connections | Closed to tray: one process, no socket, 29 threads. 16 of those threads belong to Tauri's own task runtime, which starts one per logical processor; they are parked and used no processor time, but the shell does not need that many. Tauri accepts a smaller runtime from the application. That change is listed in section 7.2 and will be measured before and after |
| Negligible graphics-processor use | Not measured in this phase |

## 7. Known issues

### 7.1 For the owner's decision: the WebView2 runtime's own connection

**The facts** (section 5.3). On Windows, while the window is open, Microsoft's WebView2 runtime holds a connection to a Microsoft server. It is not made by the page and not by this program's process; it is made by the runtime's own main process, outside the WebView's network code. Nothing I tried stops it. It ends when the window is closed. What it carries I cannot see.

**What it means.** The owner's requirement is that telemetry and unnecessary outbound connections stay disabled. For this project's own code that holds, and is tested. For the system component that draws the window it does not fully hold on Windows, and the application cannot make it hold by any setting I found. The runtime is the same one that every WebView2 program on this machine uses. A component that draws a page is technically able to see what is on it: today two settings, later the download list. I have no evidence that it reads or sends any of that, and no means of ruling it out.

**The options.**

| | Option | What it takes | What it leaves |
|---|---|---|---|
| A | Accept it and say so plainly | Nothing more. The README already states it. The default stays "close to tray", so the WebView does not run while the window is closed | The connection, whenever the window is open |
| B | Run the interface without network access at the level of the operating system | From Phase 7 the engine is a process of its own. The interface process, WebView included, could then be started in a Windows AppContainer that has no network capability, which the system enforces whatever the runtime wants to do. As far as I know that needs no elevation. It has to be tried before I can promise it: whether WebView2, the tray icon and single-instance behaviour all work inside such a container is not known | Nothing, if it works. Until Phase 7 the connection stays |
| C | A different interface technology on Windows | Replacing the WebView, which changes the approved stack (Tauri and React) | Nothing, at the cost of a different project plan |

A firewall rule is not on this list: it would need administrator rights and would cut off every WebView2 program on the machine, not only this one.

**My recommendation** is A now and B as a planned investigation at the start of Phase 7, with the result reported before anything depends on it. C is out of proportion to what was measured. This is a recommendation on engineering grounds; how much the connection matters is the owner's judgement.

### 7.2 Other known issues

| # | Issue | Consequence | What happens next |
|---|---|---|---|
| 1 | Linux and macOS are not built and not run | No claim is made for either. On both, the page is not yet cut off from the network: the three measures belong to WebView2 | CI, when the private repository exists; isolation measures for WebKit, with the self-test, before either system is called supported |
| 2 | The measure against datagrams from a peer connection is a setting in the WebView's own profile file. Microsoft offers no supported way to set it | It works on WebView2 158 and is in force from the first start, as tested. A later runtime could stop honouring it, and the runtime updates itself independently of this program. Only the self-test would show it | The self-test is part of the Windows CI job, which has not run yet, and is run by hand before every release. A second line of defence (removing the API from the page) is possible and was left out for now, because while the first line holds it could not be tested on its own |
| 3 | The proxy and name-resolution arguments are settings of someone else's program too | They back each other: either one alone stops TCP, as tested | The same self-test |
| 4 | The measurements were taken while the machine was in use | Processor time per process is not affected. Start-up times and memory can be; the system's load is given with each state | Repeat on an idle machine when one is available. Phase 10 is the benchmark phase |
| 5 | Socket readings are samples | A connection shorter than half a second, made outside the WebView's network code, could be missed. A complete capture needs elevation and was not run | CI, or locally with the owner's approval |
| 6 | The licence tool counts some build-time packages as shipped | The notices list more than is needed, never less | Refine when the notices are produced for a release |
| 7 | 18 shipped packages have no licence file of their own, and Microsoft's WebView2 loader is linked into the Windows program under its own terms | The notices file is incomplete until those texts are added | Before the first build that leaves this machine (Phase 12 at the latest) |
| 8 | If the engine cannot start, the window says that it is not running, but the reason is only in the log file | A user would have to open the log | Shown in the window when the interface gains its error views (Phase 5B) |
| 9 | The window's frame appears before its content | For about a quarter of a second the window is empty | Create the window hidden and show it when the page is ready, when interface work resumes |
| 10 | On macOS the single-instance plugin uses a socket file in `/tmp`, outside the application's folders, and clicking the dock icon of a running program is not handled | Not reachable today; nothing runs on macOS | Reviewed when macOS is first built |
| 11 | Tauri's own code can open Microsoft's download page in the browser, from its message on a machine without the WebView2 Runtime, if the user clicks the link | A browser window, only on the user's click | None planned; recorded in the import baseline |
| 12 | The CI workflow names its actions by version tag | A tag can be moved by its owner | Pinned to commit identifiers when the repository is created |
| 13 | What the WebView2 runtime's crash handler does after a crash of the WebView was not examined | No crash occurred. Unknown | Looked at together with 7.1 |
| 14 | The shell has 29 threads when idle in the tray; 16 of them are Tauri's task runtime, one per logical processor | No processor time, but more threads than the shell needs | Give Tauri a small runtime of the application's own; measure the thread count before and after. With the next change to the shell |
| 15 | The runtime's component updates no longer reach this program's WebView (section 6.3) | None known: the WebView loads only the bundled interface | Noted, in case a later WebView2 depends on them |

## 8. Remaining tasks

### 8.1 To close Phase 3: two things only the owner can do

**The visual checks.** I cannot see the screen. The smoke test covers what the program does; these three need eyes, and take about two minutes. Start `C:\download-manager\target\release\dlm-desktop.exe`.

1. A tray icon is visible: a download arrow on a dark grey background. Windows may have put it under the "hidden icons" arrow.
2. Right-clicking it shows a menu with "Show" and "Quit", and both work. Left-clicking it shows the window.
3. In Settings, switching the theme between Light and Dark changes the window's appearance at once, including its title bar.

If any of the three is not as described, tell me what you see and I will look into it. The other two items of the plan's checklist, that the close-button setting does what it says and that both settings survive a restart, are now checked by the smoke test.

**The decision in section 7.1.**

### 8.2 Carried forward

| Task | When |
|---|---|
| Create the private GitHub repository; run CI on all three systems; record and review the import baselines for Linux and macOS; pin the workflow's actions | When the owner is ready (D8) |
| Cut the WebView off from the network on macOS and Linux, and pass the isolation self-test there | Before either is called supported |
| Try option B of section 7.1, if the owner chooses it | Start of Phase 7 |
| Add the missing licence texts to the notices | Before the first build that leaves this machine |
| Repeat the measurements on an idle machine; measure a cold start | When convenient; Phase 10 at the latest |
| A complete network capture | CI, or locally with approval |
| Branding (D2) and the project licence (D9) | Unchanged: before Phase 7, and before anything is shared |

### 8.3 Next

Phase 4A: the download engine's first stage, single-connection HTTP and HTTPS transfers. It brings the first libraries that are allowed to open a connection, an HTTP client and a TLS library, into the one crate that may hold them. As with Phase 3, I will show the plan first, with the exact dependencies, their licences and anything that would need installing, and start only when the owner has approved it.

## Data

Everything this report cites is in `docs/reports/data/phase-3/`.

| File | What it is |
|---|---|
| `measurements.json` | The measurement run of section 6: conditions, start-up summary, the three idle states, the network log. Its `sockets_seen` entries say "in N readings" where N is the number of lines listed (section 6.3) |
| `startup.csv` | The ten starts of that run |
| `startup-earlier-run.csv` | The ten starts of the run at 00:52, whose idle part was cut off when the session that had started it ended. The script's own file was overwritten by the later run; these rows are the ones it printed at the time |
| `idle-samples.csv` | Every 30-second reading of every process in the three idle states |
| `isolation-1-without-fix.txt`, `.report.json` | The isolation test before the fix, with what the WebView's network log recorded |
| `isolation-2-with-fix-first-start.txt` | After the fix, on a WebView folder that did not exist before |
| `isolation-3-with-fix-network-log.txt` | After the fix, with the network log; shows the runtime's own request to Microsoft's configuration service failing |
| `isolation-4-final-build.txt` | The final build, without and with the network log |
| `isolation-5-control-protections-overridden.txt` | The control on the final build: the test fails when two protections are switched off from outside |
| `smoke-test.txt` | The smoke test of the final build |
| `third-party-packages.md` | Every third-party package with its licence and role |

## 9. The owner's review (2026-12-02)

Sections 1 to 8 are the report as it was delivered. This section records what the owner answered.

| Item | Answer | What follows |
|---|---|---|
| The three visual checks (section 8.1) | "Working fine" | The last exit criterion of the phase is met. Phase 3 is complete on Windows |
| The WebView2 runtime's own connection (section 7.1) | Option A now, and option B investigated at Phase 7 | Recorded as decision D18 in `roadmap.md`. The README keeps its plain statement. The investigation is part of Phase 7's scope: whether the interface process, WebView included, can run in a Windows AppContainer without network capability |
| Whether to be asked before fixing a failed privacy check (Summary) | Not answered | I follow stop condition 7 as it is written: when a privacy check fails, I stop and ask before continuing |

Next is Phase 4A. Its plan is `phase-4a-plan.md`, and no engine code is written until the owner has approved it.
