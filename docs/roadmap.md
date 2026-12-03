# Roadmap and Implementation Plan

| | |
|---|---|
| Status | Phases 1 and 2 approved on 2026-12-01. Phase 3 closed on 2026-12-02, verified on Windows only (`reports/phase-3.md`). Phase 4A closed on 2026-12-02, verified on Windows only (`reports/phase-4a.md`). Phase 4B was approved on 2026-12-02 (`phase-4b-plan.md`, decisions D24 to D29), delivered on 2026-12-03 and closed the same day, verified on Windows only (`reports/phase-4b.md`): the owner said to go ahead with the next phase, and the buffer a connection is read into stays at the 64 KiB of D30. The plan of Phase 4C was approved on 2026-12-03 (`phase-4c-plan.md`, decisions D31 to D36), and the phase was delivered the same day, verified on Windows only (`reports/phase-4c.md`), with four decisions the owner took on the way (D37 to D40). The plan of Phase 4D, proxies, was approved on 2026-12-03 (`phase-4d-plan.md`, decisions D41 to D46); the phase has not begun. Since 2026-12-03 the repository has a remote on GitHub, which the owner added (D8, section 2.1) |
| Revision | 15 (2026-12-03); history in section 9 |

## 1. Repository and environment inspection

Checked on the development machine on 2026-12-01. Rows marked "now" were updated the same day, after Steps A and B.

| Item | Finding |
|---|---|
| Project folder | `C:\download-manager`: outside OneDrive, on NTFS. Now a git repository on `main`. Since 2026-12-03 it has a remote, `origin`, on GitHub, added by the owner |
| Earlier drafts | Still in the old OneDrive folder; superseded by the copies here |
| Existing code, framework, dependencies | None. Greenfield |
| OS | Windows 11 Pro Insider Preview, build 26340, 64-bit |
| Hardware | Intel Core i5-12500H (12 cores, 16 threads), 31.7 GB RAM; C: has about 172 GB free |
| git | 2.56.1; identity configured; Git Credential Manager configured; SSH keys present |
| Node.js, npm, pnpm | 22.14.0, 11.4.2, 12.15.0 |
| Rust | Was not installed. Now: rustup 1.29.3 and Rust 1.100.1 with `rustfmt` and `clippy`, per user, as approved (`phase-3-plan.md` §11.1) |
| MSVC | Build Tools 2019 (16.11.44) with the x64 compiler, linker and C runtime libraries (toolset 14.29) |
| Build Tools state | Was recorded as incomplete by Visual Studio's own tooling: the C++ workload had been selected on 2025-03-09, but the Windows 10 SDK package was skipped and several other selected components were never installed. Now complete: the owner finished the workload on 2026-12-01 (Step A, route 2) |
| Windows SDK | Was missing. Now: Windows 10 SDK 10.0.19041.0, with headers, import libraries and the resource compiler |
| WebView2 runtime | 158.0.4370.45 |
| CMake, NASM | Not installed (needed only for a TLS provider option that is not planned) |
| Browsers | Chrome 139, Edge 159, Brave 158. Firefox not found (deferred to Phase 7) |
| Internet Download Manager | Not installed (deferred to the comparison benchmark) |
| Docker | 29.1.3 installed, not running. No general-purpose WSL distribution |
| GitHub CLI | Not installed |
| FFmpeg, FFprobe | On PATH; a GPL build. Fine for local development, not a build to ship |
| yt-dlp, Deno | On PATH |

## 2. Decision record

Decisions made by the project owner on 2026-12-01, in two reviews.

| ID | Subject | Outcome | Conditions and notes |
|---|---|---|---|
| D1 | Repository location | **Approved**: `C:\download-manager` | Source kept in git. GitHub remote added when the repository is ready. A private repository is acceptable. Nothing is published without the owner's approval |
| D2 | Product name, application identifier, publisher, extension ids | **Open** | Temporary internal placeholders only (section 2.2). The owner confirms branding before anything is locked in |
| D3 | Engine lifecycle | **Approved** | In the Tauri Rust process for Phases 3–6, a separate background process from Phase 7, same versioned message interface throughout. Downloads continue when the UI is minimised, reloaded or closed, according to the background settings |
| D4 | Download engine and file handling | **Approved, with a condition** | One connection first; more only for measured gain; dynamic segmentation; one partial file written at final offsets; bounded memory; progress recorded only after sync; source validated before resume. Condition: test the partial-file strategy on different filesystems and keep a reliable fallback where positional or sparse writes are unsuitable (`download-engine.md` §8.3, §8.5) |
| D5 | Media tools | **Approved** | yt-dlp and FFmpeg/FFprobe as separate external tools, installed only when needed or supplied by the user. Licence compliance maintained; no incompatible build bundled; no DRM bypass |
| D6 | Browser integration | **Approved** | Minimal permissions for Chrome, Edge and Firefox. Capture only according to user settings and explicit actions. If the desktop app cannot accept a download, the browser continues it normally |
| D7 | First-release scope | **Approved** | A stable, reliable engine comes before secondary features |
| D8 | CI and cross-platform testing | **Approved; the repository exists since 2026-12-03** | GitHub Actions on Windows, macOS and Linux. Windows is the primary development environment. macOS and Linux are not marked complete until builds and tests have passed on those platforms (section 5). Work was local until 2026-12-03. On that day the owner put the repository on GitHub and pushed `main` as it stood with the Phase 4B report (`82ebcdb`). The workflow file starts on every push; what its first run showed has not been read yet. What I push, and how the workflow is brought to a first pass on Linux and macOS, is with the owner (section 2.1; `phase-4c-plan.md` §2.3). Until the owner says otherwise I push nothing |
| D9 | Project licence | **Open** | Not decided until the owner confirms proprietary or open source. Dependency licences are still checked and notices generated |
| D10 | Phase 3 scope | **Approved** | A thin foundation: protocol, platform services, SQLite set-up with the settings table, service host and a minimal Tauri shell. The interface is limited to the basic layout, the theme setting, close-button behaviour and diagnostics. No download list, Add URL dialogs or advanced settings yet. The engine is the priority after Phase 3 |
| D11 | Installations and system changes | **Rule, with two approvals** | Nothing is installed, no administrator-level change is made and no system setting is modified without the owner's explicit confirmation of an exact list. Step A (Windows 10 SDK): the owner runs the Visual Studio Installer personally; if it shows unexpected components, a repair or resume option, or substantially different requirements, work stops until the owner decides; the standalone SDK is not used without separate approval. Step B (rustup 1.29.3 and Rust 1.100.1, listed components, per-user folders): approved; the system PATH is not changed and no further tool is installed without asking. Firefox and IDM wait for their testing phases |
| D12 | Privacy and resource requirements | **Mandatory; strengthened** | Recorded in `architecture.md` §18. SQLite holds only metadata, settings, queue information, download state and recovery information. File contents go directly from the source to the user's local disk and are never stored in SQLite or uploaded. Telemetry, analytics, crash uploads and unnecessary outbound connections stay disabled. Enforcement rests on architectural restrictions and runtime network tests, not on dependency bans alone (`architecture.md` §18.3) |
| D13 | Implementation order | **Set by the owner** | Section 3 |
| D14 | Old drafts | **Keep** | The nine superseded files in the OneDrive folder are left untouched until the owner confirms the new repository holds every required document |
| D15 | Reporting | **Rule** | Actual test results and measurements only. No claim of platform support or performance that has not been tested. The eight-point report follows every phase |
| D16 | Third-party licences that are not permissive | **Decided 2026-12-01** | MPL-2.0 is accepted for third-party packages that are used unmodified, and the notices file names the source of each. CC-BY-4.0 is accepted for data packages used only by development tools. No third-party file is changed or copied into the repository without a new decision; the licence check refuses any package that is not the registry's own copy. Everything else outside the list still comes to the owner. Background in `phase-3-plan.md` §11.4 |
| D17 | Library for interface component tests | **Decided 2026-12-01** | jsdom 29.1.1, the newest release that runs on the installed Node.js 22.14.0. Test-only. To be revisited when Node.js is next updated |
| D18 | The system WebView's own connection on Windows | **Decided 2026-12-02** | Measured in Phase 3: while the window is open, Microsoft's WebView2 runtime holds a connection to a Microsoft server, made outside the WebView's network code; nothing tried stops it (`reports/phase-3.md` §5.3, §7.1). Decision: accept it and state it plainly (the README does), and at Phase 7 investigate running the interface process, WebView included, in a Windows AppContainer without network capability. The result of that investigation is reported before anything depends on it |
| D19 | Which certificate authorities the engine trusts | **Decided 2026-12-02** | The system's list of authorities together with Mozilla's list compiled into the program (option 2 of `phase-4a-plan.md` §2.1). rustls checks certificates itself, so nothing but the download's source is contacted. Known costs, accepted with it: no revocation check; the built-in list is as old as the release; an authority removed from the system's list stays trusted if it is on the built-in one; a server that sends an incomplete certificate chain fails. The licence of the built-in list, CDLA-Permissive-2.0, is accepted for the package `webpki-roots` used unmodified and is added to the policy (section 2.3) |
| D20 | One check against a real site | **Approved 2026-12-02** | One download by hand with the harness, after the engine's tests pass, from the address the owner named: `https://cdimage.ubuntu.com/ubuntu-mini-iso/releases/noble/release/ubuntu-mini-iso-24.04.5-mini-iso-amd64.iso`. It is the only connection to a public address in Phase 4A besides cargo fetching crates. The outcome and the connection log are reported |
| D21 | Phase 4A plan | **Approved 2026-12-02** | `phase-4a-plan.md`, with the twelve differences from the approved design listed in its §2.3. The documents they touch were brought into line the same day |
| D22 | The target "memory independent of file size" | **Decided 2026-12-02** | Measured in Phase 4A: the peak private memory of the harness was 7.2 MiB for a 256 MiB transfer and 20.2 MiB for an 8 GiB one, 13.1 MiB apart, where the target said less than 8. The file size was not the cause: the buffers of the 16 MiB pool are allocated when first needed, and the short transfer ended before it needed more than five of sixteen. Decision (option A of `reports/phase-4a.md` §7.1): the engine stays as built, and the target is reworded as what it guarantees: the peak memory of one transfer never exceeds the buffer pool of its mode by more than 8 MiB, whatever the file size, and two transfers that both fill the pool differ by less than 8 MiB (`performance.md` §1). One more measurement compared the two sizes like with like, with the disk held back so that both fill the pool: 20.30 and 20.23 MiB, 0.07 MiB apart. Not chosen: allocating the whole pool at the start of every download, and a smaller pool |
| D23 | The referrer: on the later requests of a download, and along a redirect to another origin | **Decided 2026-12-02** | Both yes. (a) The referrer is still not sent unless a server refuses the first request without it; from that retry on it goes with every request of the same download, so a server that demands it each time delivers the whole file. (b) It follows a redirect, also to another origin, cut down as a browser cuts it: that origin is told the origin of the page the link was found on, never its path or query. Built and tested on the same day; the full rule and the table of everything a download sends are in `download-engine.md` §4.4 |
| D24 | How the engine holds a connection | **Decided 2026-12-02** | hyper is used directly in place of reqwest, so that a connection is a thing a worker owns and a permit lives exactly as long as its connection (option 2 of `phase-4b-plan.md` §2.1). This revises decision AD-05 of `architecture.md`. No crate is new to the lockfile; twelve leave the engine's graph. Every test of Phase 4A must pass unchanged in what it asserts |
| D25 | When proxies are built | **Decided 2026-12-02** | In a phase of their own, 4D, after 4C. Until then every connection is direct, and proxy settings and proxy environment variables are ignored |
| D26 | The first `unsafe` code | **Approved 2026-12-02** | Five calls of `windows-sys`, and only these: `GetVolumeInformationByHandleW`, `DeviceIoControl` with `FSCTL_SET_SPARSE`, `GetDiskFreeSpaceExW`, `GetProcessTimes` and `GlobalMemoryStatusEx`. Only in `crates/platform-services/src/windows.rs`, each behind a function that is safe to call. `unsafe` stays forbidden in every other crate and file, and `cargo xtask check-architecture` enforces "exactly this file". A sixth call, or a second file, needs a new decision |
| D27 | Filesystems tested on this machine | **Approved 2026-12-02** | The tests may create and remove one scratch folder, `D:\dlm-test-scratch`, holding at most 1 GiB at a time, for the cases with a second volume. No USB stick has been offered, so exFAT and FAT32 are covered by injected faults only and are reported as untested on real volumes, like every filesystem that needs CI |
| D28 | One segmented download from a real site | **Approved 2026-12-02** | One run by hand of the address of D20, with the Balanced defaults but at most four connections to that host, after the tests pass. The outcome and the connections are reported |
| D29 | Phase 4B plan | **Approved 2026-12-02** | `phase-4b-plan.md`, with the seven differences from the approved design listed in its §2.6: among them, one buffer pool for the whole engine instead of one per download, and no pool of idle connections |
| D30 | The buffer a connection is read into | **Decided 2026-12-02; kept on 2026-12-03** | Measured in Phase 4B: the HTTP library keeps a buffer for each connection, outside the buffer pool, and lets it grow to 504 KiB and more. With eight connections and the pool in full use a download was 6.7 to 8.1 MiB over its pool, where the target allows 8, and 9.6 MiB on four threads. The owner's decision: "cap the buffer at 64 KiB and measure the cost with three runs each before keeping it." Built as the library's *exact* size, because its *largest* size turned out to be no limit: set to 64 KiB it leaves a buffer of 120 KiB. Measured with 64 KiB: 3.2 MiB over the pool with eight connections; no cost with TLS or with eight connections; one plain connection above 1 GiB/s with nothing written is about 14 % slower and takes 11 to 16 % more processor time for each GiB. A size of 128 KiB showed no such cost and takes 0.5 MiB more with eight connections. The head of an answer has to fit into the same buffer: 64 KiB now, 408 KiB before. All of it is in `reports/data/phase-4b/read-buffer/summary.txt`. The report put the choice between 64 and 128 KiB to the owner (`reports/phase-4b.md` §7.1). On 2026-12-03 the owner said to go ahead with the next phase and named no other size, so the buffer stays at 64 KiB, as decided; Phase 10 looks at the number again with the others, and the owner can name 128 KiB at any time |
| D31 | How far Phase 4C reaches towards the interface | **Decided 2026-12-03** | The engine may not use the database directly: no crate that handles the content of files can reach `storage`. It writes its records through an interface of its own, and in Phase 4C the harness `dlm-engine` is the one program that joins that interface to SQLite (option 1 of `phase-4c-plan.md` §2.1). The `downloads.*` methods of the protocol, the download events and the engine inside `service-host` are built in 5A, where the piece that joins engine and database moves into `service-host`. The desktop program is not touched in 4C and contains no networking code until 5A. This changes what the plan of Phase 4A (§1.2) placed in 4C |
| D32 | Digests a server states for a file | **Decided 2026-12-03** | `Repr-Digest` and `Digest`, `Content-MD5`, the checksum headers of storage providers, and checksum files are built in 5A, not in 4C: a digest that does not match needs the user's answer, which arrives there, and the code for MD5, CRC-32C and SHA-1 is three crates that the plan of 5A names with their licences before any is added. Phase 4C stores the SHA-256 the user gave with the record of a download |
| D33 | The repository on GitHub | **Decided 2026-12-03** | The owner put the repository on GitHub on 2026-12-03 (D8). I push `main` when a phase is delivered and its checks pass, and otherwise only when the owner asks; never a forced push, never a change to the repository's settings, and no branch other than `main` unless the work on the workflow needs one. What the three jobs of the workflow show, the owner tells me; I say what it means and propose the repairs with their size, as work of its own. Until the jobs have passed on them, Linux and macOS stay "not run" |
| D34 | The second volume in Phase 4C | **Approved 2026-12-03** | As D27 for Phase 4B: the tests may create and remove `D:\dlm-test-scratch`, holding at most 1 GiB at a time, for a download on a second volume that is ended by force and taken up again, and for a finished file that is moved from one volume to another while the program is ended in the middle of the move. No stick has been offered: exFAT and FAT32 stay untested on a real volume |
| D35 | One download from a real site that is paused, and ended by force | **Approved 2026-12-03** | One run by hand of the address of D20, with the Balanced defaults and at most four connections, after the tests pass: paused at about a third and resumed, ended by force at about two thirds and taken up by a new run. The outcome, the SHA-256 and the bytes asked for a second time are reported. A restart of Windows in the middle of a download is the owner's to make, with two commands I hand over |
| D36 | Phase 4C plan | **Approved 2026-12-03** | `phase-4c-plan.md`, with the sixteen differences from the approved documents listed in its §2.6: among them, what a checkpoint stores (the parts of the file the writer says are on the disk), three more columns in `downloads`, the length a partial file must have after an unclean stop, the move across volumes through a file of its own, an expired address that answers with a web page, and the crash test as a command of the development tool with a model of a power cut beside it |
| D37 | What a forced end may cost | **Decided 2026-12-03** | The exit criterion of the plan said that no forced end may cost more than one checkpoint interval of data. It cannot hold as written: a checkpoint is on record only after its sync and its write, and what is in memory and on the wire at that moment is lost with the program. In the owner's words: "no kill cost more than one checkpoint interval of data plus what was in memory and on the wire." The engine does not flush on every tick. Measured in the kill loop: no forced end cost more than that |
| D38 | The disk writes of the measurements of Phase 4C | **Decided 2026-12-03** | The full set of the plan runs, to about 117 GiB of writes for the phase in all, and I stop and ask if a large run has to be repeated near the line of 120 GiB |
| D39 | The workflow on GitHub | **Known since 2026-12-03; repaired in rounds on the branch `ci/repair-workflow`; no job has passed yet** | The owner read the first run, of the commit `82ebcdb`: it ended as cancelled after a minute and a half, and all three jobs failed before anything was compiled. On Windows and on Linux `corepack enable` fetched pnpm 12.15.0 and then could not find the file it had fetched (`pnpm.cjs`, `MODULE_NOT_FOUND`); on macOS the job was refused when it was set up, because the kind of runner it names is not offered to this repository. There were two warnings: rustup will stop installing a toolchain by itself, and the two actions the workflow uses are built for a Node.js that GitHub is retiring. The owner: the measurements, the closing runs and the report of Phase 4C come first, and `ci.yml` is reviewed and repaired on a branch of its own afterwards. Until the jobs have passed, Linux and macOS stay "not run". The repair, on a branch of its own as the owner asked: pnpm is installed with npm, in the version `package.json` names, as on the development machine, because the Corepack that comes with Node 22.14 looks for a file pnpm 12 no longer ships; the macOS jobs run on the image of macOS 15, the one of macOS 14 having been retired on 2026-11-02; the two actions are the versions built for Node.js 24; the toolchain is installed by name. One fault was found on the way that had not shown yet: in the steps for PowerShell only the last program's exit code failed a step, so a check that failed in the middle of one would have passed unnoticed. Each such step now ends at the first program that fails; both behaviours were tried on this machine. What the runs of the branch found after that, each repaired there. Second run (`f1e458c`): the tools were set up on Windows and on Linux. On Linux the tests of one module did not compile, because names that only its tests for Windows use were declared for every system; on Windows the project's own tool read the colours the workflow asks cargo for as a part of a feature's name, and two rules failed. Third run (`382e6ec`): the rules passed on Windows and Linux compiled everything. On Windows the script that tries the built harness told a download to pause, and the download went on to its end: Windows PowerShell, on a console whose code page is UTF-8, sends a byte-order mark to the standard input of a program it starts, before anything a script writes, and the harness did not know its first word. The failure is the same on this machine after `chcp 65001`, to the byte counts. The scripts now give the console the same encoding without the mark, the harness and the test server skip one, the script waits for what the server has sent instead of for seconds, and it prints the console's code page, so that a log shows where it ran. On Linux a test of the engine expected the system to say how much room a volume has, which only Windows is asked so far (Phase 4B plan, section 2): the test now says what the volume says, on every system, and a further one asks the volume of the tests where the system answers. The owner merged the branch as it stood at `382e6ec` into `main` (pull request 1); what came after is on the branch |
| D40 | What a checkpoint may cost | **Decided 2026-12-03** | The plan set a rule before it measured: the writer may stand still for its checkpoints for 5 % of a run at most, at the product's interval. Measured, that held where the network was the slow side (1.42 %) and not where the disk was (19 % of a run of 8 GiB, on a drive that wrote 114 to 189 MiB a second that day and stood still for fifteen seconds at a time with and without records). The owner: the engine and the interval of 10 seconds stay as built; the rule binds where the network is the slow side; and what a slow disk does to a checkpoint is reported as it was seen and looked at again in Phase 10 |
| D41 | How the system's proxy setting is read on Windows | **Decided 2026-12-03** | With one more call to Windows, `RegGetValueW`, in the one file that may hold `unsafe` code (D26): six calls there, by name, and no seventh. No crate for the registry. The setting is read and never written |
| D42 | A system that is set to a proxy script or to automatic detection | **Decided 2026-12-03** | The engine cannot run a proxy script and does not guess. When it follows the system and the system says "use this script" or "detect automatically", a download waits (`needs_attention`) and says why and what can be done. It never falls back to a direct connection |
| D43 | The kinds of proxy | **Decided 2026-12-03** | HTTP, SOCKS5 and HTTPS (TLS to the proxy), as `download-engine.md` §12 names them; the HTTPS proxy is the last step |
| D44 | The disk writes of Phase 4D | **Decided 2026-12-03** | About 30 GiB are expected. At 45 GiB I stop and ask |
| D45 | A check against a real proxy | **Decided 2026-12-03** | None: there is no real proxy to supply. Proxies are tested against local ones only, and the report says so |
| D46 | Phase 4D plan | **Approved 2026-12-03** | `phase-4d-plan.md`, with the seven differences from the approved documents listed in its §2.6: the system's setting is followed on Windows and Linux and not yet on macOS; a proxy's credentials are held in memory until 5A; proxy scripts are not run; a source that is reached through a proxy is never resolved on this machine; the proxy's own address may be a private one; a failure of the proxy is told apart from a failure of the source; the proxy variables of the environment are read on Linux only |

### 2.1 Still open

| Item | Must be settled by | Reason |
|---|---|---|
| The size of the buffer a connection is read into (D30): 64 KiB as decided, or 128 KiB | Phase 10, with the other numbers. It stays at 64 KiB until then, unless the owner names 128 KiB | 64 KiB keeps the least memory and costs about a seventh of the throughput of one plain connection above 1 GiB/s; 128 KiB showed no cost there and takes 0.5 MiB more with eight connections. Nothing else was found to differ. It is one number in `crates/network-manager/src/wire.rs` |
| A USB stick formatted as exFAT, and later as FAT32 (D27) | Optional; whenever one is at hand. The kill loop of Phase 4C ran without one (`reports/phase-4c.md`) | These are the two filesystems on which the fallback to one connection must take over, and on which kill and resume would run with a file that is written in order. Without a stick they stay untested on real volumes |
| Page isolation on macOS and Linux | Before either system is called supported | The measures that cut the WebView off from the network exist for WebView2 only. WebKit needs its own, and the isolation self-test must pass on each system |
| Branding (D2) | Before Phase 7 starts, and before any build leaves this machine | Phase 7 is the first time identifiers are registered outside the app's own folders: native-messaging host names and extension ids |
| Project licence (D9) | Before the repository or any build is shared with anyone else | The licence file, the dependency policy and tool distribution depend on it |
| What the repaired workflow shows (D39) | When the owner has read a run of the branch `ci/repair-workflow` | The repair is on that branch and cannot be tried from this machine. Three steps of the Windows job have not run on a runner yet, because the one before them failed: the sockets of the running harness, the smoke test and the page isolation self-test. The last two open the window of the program. The owner tells me what the jobs show, as before (D33); the macOS job runs on `main` and when the workflow is started by hand. What the jobs find once they get as far as building is not known: on Linux and macOS the audits of the built programs fail by design until a baseline has been recorded there and reviewed. Whether the repository is private or public is the owner's setting and is not known here; a public one shows the source without a licence (D9) |
| Update checks on or off by default | Phase 12 | A privacy default. Until decided, the app makes no update requests |
| Signing certificates | Phase 12 | Signed installers need the owner's certificates |

### 2.2 Placeholders in use until branding is confirmed

| Thing | Placeholder |
|---|---|
| Display name | `Download Manager (dev)` |
| Application identifier | `dev.dlm.placeholder` |
| Binary names | `dlm-desktop`; `dlm-engine` (since Phase 4A, as the engine's command-line harness); later `dlm-bridge`, `dlm` |
| Repository name | `download-manager` |

- Each placeholder is defined in one place, and a CI check lists every occurrence, so a rename is one contained change.
- Until branding is confirmed nothing is registered outside the app's own data folder: no native-messaging hosts, no extension ids, no file associations, no start-up entries.
- Data created by development builds under the placeholder identifier is disposable.

### 2.3 Licence handling while D9 is open

- No licence file is added and no licence is declared in package metadata. Packages are marked private and unpublishable.
- The dependency allow-list contains only licences that suit both a proprietary and an open-source outcome. Anything else fails CI and is brought to the owner as an explicit decision.
- The list is `xtask/baselines/licences.txt`. `cargo xtask licenses` reads every package from the resolved graphs of both ecosystems and judges it by the strongest role it plays: shipped, build-time or development. Licences waiting for the owner are listed there under their own heading and fail the check until answered. D16 settled the first such case, and D19 the second: CDLA-Permissive-2.0, for the built-in list of certificate authorities.
- Third-party notices are generated from the real dependency graph from Phase 3 on.

## 3. Implementation order

The owner's priority order, mapped to phases. The phase numbers of the original brief are kept; Phases 4 and 5 are split so that each priority has its own gate.

| Owner priority | Work | Phase |
|---|---|---|
| — | Foundation: repository, toolchain, CI, protocol types, storage skeleton, minimal shell | 3 |
| 1, 2 | Rust download engine; reliable HTTP/HTTPS downloads | 4A |
| 3 | Adaptive segmented downloading | 4B |
| 4 | Pause, resume and crash recovery | 4C |
| — | Proxies (decision D25) | 4D |
| 5 | Local SQLite persistence; the engine behind the protocol, inside `service-host` (D31) | 5A |
| 6 | Engine integrated with the Tauri interface | 5B |
| 7 | Queues, scheduling and bandwidth controls | 6 |
| 8 | Browser extensions | 7 |
| 9 | Media management and FFmpeg integration | 8, 9 |
| 10 | Resource optimisation and benchmarks | 10 |
| 11 | Security testing and cross-platform packaging | 11, 12 |

Rules that follow from this order:

- Interface work before Phase 5B is limited to the shell skeleton in Phase 3. No polish before the engine works.
- Crash recovery (priority 4) needs durable state, so Phase 4C adds the `downloads` and `segments` tables on top of the Phase 3 storage skeleton. Phase 5A completes the rest of the schema.
- The engine reaches the desktop program in two steps (D31): in 5A it moves into `service-host`, behind the methods of the protocol, and from then on the desktop program contains its networking code; in 5B the interface uses it. In 4C only the harness holds the engine and the database together.

## 4. Phases

Each phase ends with the report in section 6 and does not start until the previous one meets its exit criteria.

| Phase | Scope | Exit criteria |
|---|---|---|
| 1 Research | Feature inventory, expected behaviour, challenges, platform differences | Done: `feature-spec.md` approved |
| 2 Architecture | System, engine, IPC, database, security, platform abstractions | Done: documents approved with the conditions in section 2 |
| 3 Foundation and shell skeleton | See `phase-3-plan.md` | See `phase-3-plan.md` §6 |
| 4A Reliable HTTP/HTTPS | See `phase-4a-plan.md`. Single-connection transfers: probe, metadata, redirects, URL policy, response validation, bounded write path, consecutive request spans on one connection, sequential mode, retries and the error table, CLI harness, fault-injection server | Every non-segmented case in `architecture.md` §13 "Engine integration" passes; memory-flatness test passes; hashes match in every test; baseline for S2 (one connection) and S6 recorded. **Closed on 2026-12-02**, verified on Windows only (`reports/phase-4a.md`). All of this holds, the memory target in the wording of decision D22 |
| 4B Adaptive segmentation | See `phase-4b-plan.md`, approved on 2026-12-02 (D24 to D29). Connections the engine owns (hyper in place of reqwest), segment map, work stealing over the request spans built in 4A, connection manager, adaptive controller, resource modes, allocation strategies and the sequential fallback | Segmented tests and controller scenarios pass; the filesystem matrix in `download-engine.md` §8.5 has run, and every filesystem either passes segmented mode or demonstrably falls back with a correct file; untested rows are listed as untested; S2 (eight connections), S3 and S4 recorded. **Delivered on 2026-12-03**, verified on Windows only (`reports/phase-4b.md`): all of this holds, with NTFS on two drives as the filesystems that ran and the fallback shown by injected faults. **Closed on 2026-12-03** |
| 4C Pause, resume, crash recovery | Delivered on 2026-12-03 (`reports/phase-4c.md`). See `phase-4c-plan.md`, approved on 2026-12-03 (D31 to D36), and D37 to D40. Checkpoint ordering, `downloads` and `segments` persistence, resume revalidation, start-up recovery | Kill-and-restart loop of at least 200 random kill points produces correct files; changed-source and pause/resume tests pass |
| 4D Proxies | See `phase-4d-plan.md`, approved on 2026-12-03 (D41 to D46). Decision D25. A proxy the user names (HTTP, and SOCKS5) and the system's proxy; the address rules, the record of connections and the connection ceilings in the form they take when a proxy stands between; a proxy's credentials. Its plan names any crate it needs before one is added | With a proxy configured, every connection of a download goes to the proxy and nowhere else, and the tests show it; without one, nothing changes; the answer `407` is reported as `proxy_auth_required`; the address rules hold as far as they can be enforced locally, and what cannot be enforced is stated |
| 5A Local persistence | Full schema, list queries, event history, retention, backups, attention flows, migrations. Since D31 and D32 also: the `downloads.*` methods and download events on the protocol; the engine inside `service-host`, and with it inside the desktop program, whose dependency lists and import baseline are reviewed anew; credentials that outlive the program (`download_secrets`); a new address for a partial download; digests a server states for a file, with the crates they need named in the plan | Every state survives restart; migration tests pass; S5 and the engine side of S12 recorded; the methods pass their tests through the in-process client; the desktop program's audit passes against a baseline reviewed with the engine in it |
| 5B Desktop integration | Download list, Add URL and batch dialogs, toolbar actions, details, attention prompts, tray actions, background settings, notifications; browser-driven and WebDriver tests | End-to-end add, pause, resume, reload mid-download and close-window mid-download pass on Windows and Linux; S9, S11 and the interface side of S12 recorded |
| 6 Download management | Queues, priorities, scheduler, limiter, categories, filename templates, conflict policies | Schedule tests including daylight-saving cases; measured rate within ±5 % of the limit over 30 s; queues recover after restart |
| 7 Browser integration | IPC transport and `dlm-engine` process; bridge; three extension packages; per-user registration. **Branding must be confirmed first**. Also the investigation of decision D18: the interface process without network access | Capture, fail-open and limit tests pass in Chrome and Edge, and in Firefox once installed; IPC security tests pass; the engine keeps downloading with the shell closed |
| 8 Media management | Tool installation and detection; probe, formats, playlists, mixes; native and delegated transfers; media library views | Tests against recorded extractor output; live checks with openly licensed test media; an interrupted playlist continues correctly |
| 9 FFmpeg integration | Worker with limits, progress, cancellation and cleanup; merge, remux, convert, thumbnails | Each offered conversion works with a real FFmpeg; cancel leaves no temporary files; S10 measured |
| 10 Resource optimisation | Profiling of CPU, memory and disk; tuning of every default in `download-engine.md`; Economy and background behaviour | Benchmark report for all scenarios; each target met or its miss explained |
| 11 Security and reliability | Tests in `security.md` §14; dependency audit; soak and recovery tests | Reliability report; no open high-severity finding |
| 12 Packaging | Installers and packages for three OSes; update signing; registration at install; `installation.md` | Installers produced by CI and installed on each OS; signing where certificates exist |

## 5. Platform verification

A platform counts as verified for a phase only when that phase's builds and tests have actually passed on that platform. Results on one operating system are never used as evidence for another.

| Platform | Verified by | State |
|---|---|---|
| Windows | The development machine and the Windows CI job | Phase 3 complete: all checks, the smoke test, the page isolation self-test and the measurements have run on the development machine, and the owner confirmed the visual checklist (`reports/phase-3.md`). Phase 4A complete: all checks, 573 Rust tests, the audit of `dlm-engine`, the harness and socket scripts, the measurements and one verified download from a public site have run on the development machine (`reports/phase-4a.md`). Phase 4B delivered: all checks, 797 Rust tests, the audits of `dlm-engine` and of the desktop program, the harness and socket scripts, the measurements and one verified segmented download from a public site have run on the development machine (`reports/phase-4b.md`). Phase 4C delivered: all checks, 1,025 Rust tests, 240 forced ends in the kill loop, 2,006 power cuts in the model, the audits of `dlm-engine` and of the desktop program, the harness and socket scripts, the measurements and one download from a public site that was paused, ended by force and completed have run on the development machine (`reports/phase-4c.md`). The Windows job of the workflow has not passed: it failed while its tools were set up (D39) |
| Linux | The Linux CI job | Not built and not run on any machine I have seen. The job of the workflow failed while its tools were set up, before anything was compiled (D39). The page is not yet cut off from the network on this system, and the import baselines for it have not been recorded. The engine's tests in a network namespace without a route to the outside, and the kill loop as a job that is started by hand, are written into the workflow and have not run |
| macOS | The macOS CI job; manual checks need a Mac | Not built and not run on any machine I have seen. The job of the workflow was refused when it was set up (D39). Otherwise as for Linux, with the system's sandbox in place of the namespace. The origin mark of a finished file exists on Windows only |

Every phase report states, per platform: built, tests passed, or not run. Until the workflow has passed on them and its result has been read, macOS and Linux are reported as not run.

## 6. Report after every phase

1. What was implemented.
2. Files created.
3. Files modified.
4. Tests executed.
5. Test results.
6. Actual performance measurements.
7. Known issues.
8. Remaining tasks.

A feature is reported as complete only when its engine behaviour exists and is tested. A user-interface control alone never counts.

## 7. Definition of Done tracker

| Criterion (brief §25) | Phase | Evidence required | State |
|---|---|---|---|
| Desktop app works on all targeted platforms | 3–12 | CI green on three OSes; manual checklist per OS | The shell of Phase 3 works on Windows. Nothing built or run on macOS or Linux |
| Native engine downloads actual files | 4A | Integration tests with hash checks | Holds on Windows for the harness `dlm-engine`: 137 tests run the engine against a fault-injection server, with a hash check wherever a file is completed, and one download from a public site was verified against its published SHA-256 (`reports/phase-4a.md`). The desktop program cannot download yet (5B). Linux and macOS not run |
| Multi-segment downloading works where supported | 4B | Segmented tests; S3; filesystem matrix | Holds on Windows for the harness: 43 tests run segmented and adaptive downloads against the fault server, with a hash check wherever a file is completed; S3 reached sixteen connections and sixteen times the speed of one; NTFS ran on two drives, and the fallback to one connection is shown by injected faults (`reports/phase-4b.md`). exFAT and FAT32 not tried on a real volume. Linux and macOS not run |
| Pause and resume work | 4C | Pause, resume and revalidation tests | Holds on Windows for the harness `dlm-engine`: 77 tests pause, stop, take up and revalidate downloads against the fault server, with a hash check wherever a file is completed, and one download from a public site was paused and taken up (`reports/phase-4c.md`). Not yet in the desktop program (5A, 5B) |
| Downloads survive frontend closure | 5B, 7 | End-to-end tests | Not started |
| State recovers after restart | 4C, 5A | Kill-and-restart loop | Holds on Windows for the harness: the program was ended by force 240 times at random moments and every file was completed correctly by the runs after it; a model of a power cut made 2,006 cuts with the same result. A restart of Windows itself is a test the owner can make with two commands (`scripts\engine-restart-test.ps1`); it has not been made. Queues and the rest of the state follow in 5A |
| Browser extensions communicate correctly | 7 | Capture tests per browser | Not started |
| Queues and scheduling work | 6 | Queue and schedule tests | Not started |
| Resource consumption is benchmarked | 3–10 | Measurements in every phase report; Phase 10 benchmark report | Recorded on Windows: the Phase 3 baseline of the empty shell, and the Phase 4A baseline of one connection (S2 with one connection, the same over TLS, S6); and in Phase 4B S2 with eight connections, S3, S4, S6 and the memory target with eight connections. Numbers of different days cannot be compared on this machine without running the earlier program again (`reports/phase-4b.md` §6.6) |
| Media management works for authorised sources | 8 | Media tests | Not started |
| FFmpeg operates independently | 9 | Worker tests; S10 | Not started |
| Files pass integrity checks | 4A–4C | Hash equality across all transfer tests | 4A: holds in every transfer test and in all 18 measured runs, on Windows. 4B: holds in every transfer test and in all 46 measured runs, on Windows. 4C not started |
| Security tests pass | 11 | `security.md` §14 | Not started |
| Installers are generated | 12 | CI artefacts | Not started |
| Documentation is complete | 12 | All documents current, plus `installation.md` | Phases 1–2 approved; the reports of Phases 3, 4A and 4B written; the plan of Phase 4C approved |

## 8. Coverage of the brief

| Brief section | Document |
|---|---|
| §1 Vision, §2 Requirements | `architecture.md` §1, §15 |
| §3 Technology stack | `architecture.md` §8.1, §14, §16 |
| §4 Architecture and engine lifecycle | `architecture.md` §2–§4 |
| §5 Download engine | `download-engine.md` |
| §6 Low resource consumption | `download-engine.md` §8, §13, §16, §17; `performance.md` |
| §7 Download management interface, §18 UI | `architecture.md` §8; `feature-spec.md` §4 |
| §8 Browser integration | `architecture.md` §9; `api.md` §2; `security.md` §7 |
| §9 Video, §10 Music and playlists, §11 FFmpeg | `architecture.md` §10 |
| §12 Queue and scheduler, §13 Bandwidth | `architecture.md` §6; `download-engine.md` §14 |
| §14 Database | `database.md` |
| §15 Cross-platform | `architecture.md` §3.4, §11, §14 |
| §16 File management | `feature-spec.md` §4.6; `security.md` §5 |
| §17 Security | `security.md` |
| §19 Resource monitoring | `architecture.md` §12 |
| §20 Testing, §21 Acceptance criteria | `architecture.md` §13; `performance.md` |
| §22 Repository structure | `architecture.md` §4 |
| §23 Phases, §24 Workflow, §25 Definition of Done | This document; `phase-3-plan.md`; `phase-4a-plan.md`; `phase-4b-plan.md`; `phase-4c-plan.md` |
| Owner's privacy and resource requirements (2026-12-01) | `architecture.md` §18; `security.md` §12 |

## 9. Revision history

| Revision | Date | Change |
|---|---|---|
| 1 | 2026-12-01 | First draft, with Phases 1 and 2 |
| 2 | 2026-12-01 | Owner's decisions on the design; implementation order; platform verification rule |
| 3 | 2026-12-01 | Owner's conditions on the Phase 3 plan: scope approved, Step A performed by the owner, Step B approved, local-only repository, old drafts kept, privacy enforcement strengthened, reporting rule |
| 4 | 2026-12-01 | Environment table updated after Steps A and B; open decisions D16 (licences) and D17 (component-test library); where the licence policy lives |
| 5 | 2026-12-02 | Phase 3 built and tested on Windows; D16 and D17 recorded as decided; two open items added: the system WebView's own connection on Windows, and page isolation on macOS and Linux |
| 6 | 2026-12-02 | Phase 3 closed: the owner confirmed the visual checklist and decided D18 (accept the system WebView's own connection and disclose it; investigate operating-system isolation at Phase 7). Phase 4A plan written; its open decision on certificate authorities added to section 2.1 |
| 7 | 2026-12-02 | Phase 4A plan approved. D19 (trusted certificate authorities: the system's list plus a built-in one; CDLA-Permissive-2.0 accepted for it), D20 (one check against a real site) and D21 (the plan and its differences from the design) recorded. Request spans moved from 4B to 4A, proxies placed in 4B |
| 8 | 2026-12-02 | Phase 4A built, tested and measured on Windows and delivered with its report. Two open decisions recorded: D22, the memory target, which was not met as it is written, and D23, where the referrer may travel. `dlm-engine` exists as the engine's harness. Platform table and Definition of Done tracker brought up to date |
| 9 | 2026-12-02 | Phase 4A closed. D22 decided: the engine stays as built and the memory target is reworded as a ceiling that does not depend on file size; one more measurement, like with like, confirms it. D23 decided: the referrer stays for the later requests of a download whose server demanded it, and follows a redirect in its cut-down form; built and tested. The plan of Phase 4B written, with five decisions for the owner |
| 10 | 2026-12-02 | Phase 4B plan approved, with the owner's decisions D24 to D29: hyper directly in place of reqwest (revises AD-05), proxies moved to a new Phase 4D after 4C, the first `unsafe` code confined to five calls in one file, a scratch folder on the second volume for the filesystem tests, one segmented download from a real site, and the plan with the differences of its §2.6. The pending tests of the desktop program were repeated on the rebuilt program |
| 11 | 2026-12-03 | Phase 4B built, tested and measured on Windows and delivered with its report. D30 recorded: the buffer a connection is read into, decided when eight connections came to the edge of the memory target; built with an exact size of 64 KiB and measured, with one open choice about its size (section 2.1). Platform table and Definition of Done tracker brought up to date |
| 12 | 2026-12-03 | Phase 4B closed: the owner said to go ahead with the next phase. The owner named no other size for the buffer a connection is read into, so it stays at 64 KiB (D30), and the open item of section 2.1 is moved to Phase 10. The plan of Phase 4C written, with five decisions for the owner (section 2.1). The repository has a remote on GitHub since this day, added by the owner, with `main` pushed as it stood with the Phase 4B report: D8, the environment table, the platform table and the open items say so, and say what is not known: what the workflow's first run showed, and whether the repository is private. The revision number in the head of this document, which had stayed at 10, is corrected |
| 13 | 2026-12-03 | Phase 4C plan approved: the owner said to go ahead with the recommendations. D31 to D36 recorded: the engine is joined to the database in the harness, and the protocol methods and the engine inside `service-host` move to 5A; digests a server states move to 5A; I push `main` when a phase is delivered and otherwise when asked, and the owner tells me what the workflow shows; the scratch folder on the second volume; one download from a real site that is paused and ended by force; and the plan with the differences of its §2.6. The rows of 4C and 5A, the implementation order, the open items and the tracker brought into line |
| 14 | 2026-12-03 | Phase 4C built, tested and measured on Windows and delivered with its report. D37 to D40 recorded: what a forced end may cost, reworded by the owner; the full set of measurements; what the first run of the workflow on GitHub showed, and that it is repaired after the phase; and what a checkpoint may cost, which binds where the network is the slow side. The row of 4C, the platform table, the open items and the tracker brought up to date |
| 15 | 2026-12-03 | Phase 4D plan approved, with the owner's decisions D41 to D46: the system's proxy setting on Windows is read with a sixth call to Windows in the one file for them; a system set to a proxy script makes a download wait, and never connect directly; HTTP, SOCKS5 and HTTPS proxies; about 30 GiB of disk writes with a stop at 45; no check against a real proxy; and the plan with the differences of its §2.6. The owner has put off the restart of Windows in the middle of a download |
