# Phase 5B Plan — The interface: the engine in the window

| | |
|---|---|
| Status | **Approved by the owner on 2026-12-11**, in full, all eleven steps, including the fourteen differences of section 2.7, with the answers recorded in section 14 (decisions D79 to D85 of `roadmap.md`). Step 1 was begun the same day |
| Revision | 2 (2026-12-11): the owner's answers recorded in section 14. Sections 1 to 13 are the plan as it was presented and approved, unchanged. Revision 1 (2026-12-11): the plan as presented |
| Builds on | `roadmap.md` §4 (row 5B), §2.1, D22, D33, D54, D74 and D78; `architecture.md` §3, §8, §13 and §18; `api.md` §1; `security.md` §3 and §10; `feature-spec.md` §4; `performance.md` §1 and §4; `reports/phase-5a.md` |

## 1. Scope, conditions and order

### 1.1 What Phase 5B builds

Since Phase 5A the desktop program holds the download engine, and its window can neither add nor show a download. After this phase the window is how the engine is used: everything the sixteen methods of `api.md` §1.9 can do is done from it.

- **The list.** The downloads on record as a table that is windowed twice: the engine hands out the rows of the part that is looked at, and the page holds rows in the document for what is on screen and no more. Groups of states with their counts at the side, a search, five sort keys, columns that can be chosen, ordered and sized.
- **Adding.** One address, with what its server says about the file before anything is fetched (`downloads.probe`), and the options a download takes: name, folder, digest or the text of a checksum file, connections, priority, a user and a password, what to do when the file exists, paused or not. Many addresses, each shown with whether it would be taken before anything is added (`check_only`). Addresses that are pasted into the window or dropped on it open the same dialogs; nothing is added without the user saying so.
- **Commands.** Start, pause, resume, stop and remove for one download or many; removing a record and deleting its file are two choices, the second asked for separately; "delete completed"; copy the address; open the file; open its folder.
- **Details of one download:** what is on record of it, which parts of the file are on the disk, its history, how its integrity was checked and whose the digest was, and what the engine noted about it.
- **A download that waits for the user** is answered in the window, each of the nine kinds of wait with the answers it takes; an address that has expired is replaced without losing what was fetched.
- **The tray:** show, pause all, resume all, the mode, quit, and a summary of what is at work.
- **Closing and quitting with downloads at work,** as the user's "close button" setting has it; a minimised or closed window asks the engine for nothing.
- **Settings that have an effect:** the window's two, and those of the engine that step 8 of Phase 5A built.
- **The words the interface needs** and the protocol does not have (section 4.9).
- **End-to-end tests on the built program,** and the measurements S9, S11 and the interface's side of S12.

### 1.2 What it does not build

| Not in 5B | Where |
|---|---|
| Queues with names, schedules, speed limits, categories, file-name templates; their dialogs and settings pages; rows dragged to reorder a queue | 6 |
| The engine as a process of its own; "quit and keep downloading"; browser integration and its settings page | 7 |
| Media views and their settings page | 8, 9 |
| The resource monitor (`stats.get`, `engine.stats`), and resource indicators in the status bar | 10 |
| The list of trusted certificate authorities kept for ten minutes (D78) | 10, as I read the owner's "log it for Phase 10". If it is to come sooner it is a first step of this phase, about 6 GiB of disk writes more, and nothing else in this plan changes |
| Notifications of the system (Decision D) | 12, with the installer |
| "Open at login" (section 2.7, item 8) | 12, with the installer |
| A way to put a snapshot of the database back; a digest for every completed file as a setting; fetching a checksum file from a server (section 2.7, item 12) | 11; not built; 6 |
| Opening a file or its folder on Linux and on macOS; the page cut off from the network on those systems | When each system is brought up |
| A second language; files dragged out of the window; lists imported and exported | Not in v1 (`feature-spec.md` §2) |

### 1.3 Conditions and order

- The owner's standing conditions hold as in every phase: nothing is installed, nothing needs elevation, no system setting is changed; privacy is kept by construction and shown by tests that run; only what was run is reported.
- Windows is where this phase is built and verified. Linux and macOS count as built and tested for it when their jobs have passed with it; neither is supported, and what this phase asks of Linux is Decision A.
- The engine is changed only where this plan names it: the words of section 4.9, in the first step. Everything after that is the interface and the shell.
- I ask the owner to close a running `dlm-desktop` before a step that builds or starts the program, and never end one myself. From step 2 on the scripts start the program on folders of their own (section 4.10), and no test touches the folders of the owner's own program any more.
- The disk writes of every run are counted from the first run on, by the rule of Decision E.
- No polish before function: a control is built when what it does works, and is reported as done when a test has used it.

## 2. Decisions for the owner

### 2.1 Decision A — how the end-to-end tests are driven, and what is asked of Linux

The roadmap's row asks that adding, pausing, resuming, a reload of the page and a close of the window in the middle of a download pass end to end "on Windows and Linux". `architecture.md` §13 names two tools for it: Playwright against the interface with a mocked engine, and WebDriver through `tauri-driver` for the built program. Neither is installed. Since Phase 3 the built program is tested from outside through UI Automation, the interface of Windows that a screen reader uses (`scripts\smoke-test.ps1`, 34 checks), with nothing installed.

- **Option 1 (recommended): UI Automation on Windows, and nothing installed.** A script, `scripts\desktop-e2e.ps1`, drives the release program as the smoke test does, against the test server of the engine's scripts and on folders of its own: it adds a download in the dialog, pauses and resumes it, has the page loaded again in the middle, closes the window in the middle and opens it again, quits and starts again, adds a batch, answers a download that waits, and removes one with its file and one without. The server's own count of bytes says that the download went on while there was no window. The interface is met as a screen reader meets it, so a control without a name or a role fails a test, which holds the interface to `architecture.md` §8.4. The layer with a mocked engine stays what it is today: Vitest, with a fake engine that is held to the generated types. **Linux:** the workflow builds the program and runs the interface's tests and all Rust tests there, as today, and the built program is not started on Linux in this phase. The roadmap's criterion becomes "pass on Windows", and the end-to-end tests on Linux move to the work that brings Linux to "supported", where its page isolation is built and the program is started there for the first time (`roadmap.md` §2.1). The reasons: I cannot run a Linux build (D57), so a suite for Linux would be written blind and corrected through runs whose logs the owner copies out by hand; and the program it would test is one whose page is not cut off from the network.
- **Option 2: WebDriver through `tauri-driver`, on Windows and on Linux,** as the approved document has it. On the development machine it needs three installations: `tauri-driver` 2.2.0 (by `cargo install`; Apache-2.0 OR MIT); Microsoft's Edge WebDriver in the version of the installed WebView2 Runtime, 158.0.4370.61 today, which has to be fetched again whenever the runtime updates itself, since a driver of another version cannot connect to it; and a WebDriver client for the tests (`webdriverio` 10.2.0, MIT, a development package). On the Linux runner: `webkit2gtk-driver` and a display server. Not known before a trial: whether the driver can attach to this program's WebView, which is started with a proxy that leads nowhere and with no name resolution; and it attaches through a debugging port that the WebView opens on the loopback interface, which a release program would have to permit in a test run.
- **Option 3: option 1, and Playwright beside it** for the interface with a mocked engine in a real browser (`@playwright/test` 1.66.0, Apache-2.0, a development package, driving the installed Edge so that no browser is downloaded). It shows layout, scrolling and focus in a real engine without the program. The end-to-end tests of option 1 show the same in the program itself, on a list of 100,000 downloads that is made as Phase 5A made its own.

### 2.2 Decision B — choosing a folder: the system's own dialog, and one crate for it

A download needs a folder, and the engine guesses none (`api.md` §1.9). Tauri has no file dialog of its own since version 2; its plugin has.

- **Option 1 (recommended): `tauri-plugin-dialog` 2.9.0** (Apache-2.0 OR MIT), which brings `rfd` (MIT) and what that depends on. It is called by a command of the shell, `shell_pick_folder`, and the page is granted none of the plugin's own commands: the capability file goes on listing commands of the shell and nothing of Tauri's. The command answers with the folder the user chose, which the engine then checks as it checks every folder. The import list of the desktop program grows by the functions of the system's file dialog, reviewed entry by entry when the crate is added; `dlm-engine` is not touched. The licence check lists what the crate brings before anything is built on it, and I stop if it brings a licence outside the policy or a library the audit refuses.
- **Option 2: no dialog.** The folder is typed or pasted as text, and the engine says whether it will do. No crate.

### 2.3 Decision C — opening a file and its folder: a tenth call to Windows

- **Option 1 (recommended): `ShellExecuteW`,** as the tenth call in the one file that may hold `unsafe` code (`crates/platform-services/src/windows.rs`; D26, D41, D50), behind a safe function of `platform-services`. The desktop program imports that function already, for Tauri's message about a missing WebView2 Runtime, so its import list gains no entry, and the entry's reason is rewritten. It is used by one command of the shell, which takes the number of a download and one of two words, `file` or `folder`, and never a path (`security.md` §10). The shell reads the record from the engine and opens only this: the file of a completed download, if a plain file of the recorded length is at the recorded place and is no link, which are the checks `downloads.compute_digest` makes; or the folder on record, in the system's file manager, with the file selected where the same call can ask for that. A file of a kind that runs when it is opened is opened only after the user was asked (`security.md` §3): the engine holds the list of those endings since Phase 4A, and the detail of a download says it from this phase on (section 4.9). On Linux and on macOS the command answers "not built for this system yet", and the interface shows the two actions as unavailable with that reason.
- **Option 2: `tauri-plugin-opener` 2.7.3** (Apache-2.0 OR MIT). It opens files and folders on all three systems. One more plugin with commands of its own, none of them granted to the page, and more crates in the desktop program.

### 2.4 Decision D — notifications of the system: with the installer

`feature-spec.md` §4.9 and the roadmap's row place them in this phase.

- **Recommended: not in this phase.** Windows shows a notification under the identity of an installed program. Tauri's plugin sets the program's identity only when the program does not run from a build folder, and a notification from `target\release` appears under the name and the icon of PowerShell; its documentation says that notifications on Windows work for installed programs only (looked up on 2026-12-11). This program has no installer before Phase 12 and no name before Phase 7 (D2). Until then a download that completes, fails or waits shows in the list, in the counts at the side and in the tray's summary. The event `notify` of `api.md` §1.7 waits with it.
- **Option 2: built now,** with `tauri-plugin-notification` 2.8.1 (Apache-2.0 OR MIT; functions of the Windows Runtime in the import list). Notifications appear under PowerShell's name until there is an installer.

### 2.5 Decision E — disk writes: how much, and how they are counted

- **Counted as in Phase 5A, in a list of this phase's own** (`docs/reports/data/phase-5b/written.csv`): every run through the script that puts it into a job of Windows, with what its programs wrote and, beside it, what the volume took from every program in that time. The line is held against the first. **New:** before every closing run the volume is read for thirty seconds with nothing of mine running, as a row of the list, so that a burst of the machine's own can be told from what a run adds (`reports/phase-5a.md` §6.11).
- **About 40 GiB are expected, and at 55 GiB I stop and ask.** By what the runs of Phase 5A wrote: a build of the desktop program 0.1 to 0.2 GiB; the host's test program 0.1 GiB in the middle and up to 0.7; every Rust test of the workspace 0.8 to 2.4 GiB; a mistake made on purpose 0.15 GiB.

| What | GiB |
|---|---:|
| Step 1, the words of the protocol and the sixth migration: four crates built and tested while it is written; its closing run with every Rust test, the engine's tests without records and through one kind of proxy | 8 |
| Steps 2 and 8, the shell's part: the tests and builds of the desktop program; their closing runs | 5 |
| The six steps of the interface (3 to 7, and 9): builds of the program for the end-to-end script, and what its downloads write (files of 8 to 32 MiB) | 8 |
| Measurements: S9 in three rounds at a held rate (3.3), the list of 100,000 (0.5), a thousand small files with the window open (1.2), the real download (0.1) | 5 |
| Mistakes made on purpose | 2 |
| The closing run of the phase, as that of Phase 5A (7.6 GiB) with the end-to-end script | 8 |
| Room for a second closing run or a measurement that has to be made again | 4 |
| **Together** | **40** |

- **What keeps it there.** A step of the interface closes with the interface's checks, a build of the program, the smoke test and the end-to-end script, and with no Rust test it did not touch. The engine's two test programs through each kind of proxy and the kill loop run once, in the closing run of the phase: no step of this plan changes the engine's transfer code. I count again after every step and say where the phase is heading, as in Phase 5A. That phase was planned at 50 GiB and wrote 153; the closing runs of its steps 5 to 13 alone were 47 GiB, each with every Rust test of the workspace, which this plan does not repeat for a step that changes no Rust.

### 2.6 Decision F — one check against a real site, through the window

As D20, D28, D35 and D55: one download from `https://cdimage.ubuntu.com/ubuntu-mini-iso/releases/noble/release/ubuntu-mini-iso-24.04.5-mini-iso-amd64.iso`, after the tests pass, this time through the window of the built program: added in the dialog with its published SHA-256, paused from the toolbar at about a third, the window closed to the tray and opened again, resumed, completed, and shown in its folder. Driven by the end-to-end script's own means, so that what was pressed and what the window said is kept. It is the only connection to a public address in this phase besides cargo fetching the crate of Decision B.

### 2.7 Where this plan differs from the approved documents, or settles what they left open

Approving the plan approves these. Items 4 and 5 add words to the protocol and a migration to the database, as steps of Phase 5A did.

| # | Subject | The documents say | This plan |
|---|---|---|---|
| 1 | Libraries of the list | TanStack Table and TanStack Virtual; Radix UI for menus and tabs (`architecture.md` §8.1) | None of them, and no new package for the interface at all. Rows have one height, so the part of the list that is on screen is arithmetic; sorting and filtering are the engine's. A menu is a list of buttons with the keyboard handling of its role, written here and tested through UI Automation. If a step shows that this costs more than it saves, I name the package first |
| 2 | Opening a file | `downloads.open`, a method of the engine (`api.md` §1.6) | A command of the shell that takes the number of a download (Decision C). The engine's programs keep importing nothing that starts a program, and what opens a file is the program the user is looking at |
| 3 | The event `notify` | `api.md` §1.7 | Not built in this phase (Decision D). The shell follows the downloads as a client of the engine, like the page, and knows from their rows what a notification would say |
| 4 | Words the interface needs | Each "is a word of the protocol and waits for the owner" (`roadmap.md` §2.1: the row of the lost events and the row of what the engine notes) | Section 4.9, six additions: the counts of the downloads by state; a word that tells a client it has lost events; what the engine noted about a download, as entries of its history; what the engine's list of endings says about the name of a file; the folder the system names for downloads, as a proposal; the interface's own settings |
| 5 | **A sixth migration** | `database.md` §3.4: the kinds of an entry of the history are a list in the table's own check | The table `events` is rebuilt once: its kinds become a table of words, as the kinds of wait did in migration 4, and one kind is added, `noted`, with a word for what was noted. The next kind is then a row and not a rebuild |
| 6 | "Pause all", "resume all", and a command for everything that matches | A tray action (`architecture.md` §8.5); no method for it | No word is added: the shell and the page list what matches and command it in portions of a thousand, as clients. "Resume all" resumes what is paused and leaves what was stopped (`api.md` §1.9) |
| 7 | The tray's summary | "A summary updated at most once per second while transfers are active" | Counts: how many are at work and how many wait. No speed: for a speed the shell would have to follow the progress while there is no window, and the engine would make progress messages for nobody to read |
| 8 | "Open at login" | A setting of the General page (`feature-spec.md` §4.10); a per-user start-up entry (`architecture.md` §3.4) | Phase 12, with the installer: what would be registered today is a build folder and a placeholder name (D2) |
| 9 | A window that is kept loaded when it is closed | "A setting keeps the window loaded for instant reopening instead" (`architecture.md` §3.3) | Not built. A closed window is destroyed and its WebView ends, as since Phase 3. A start of the program had its interface ready after half a second in Phase 5A (`reports/phase-5a.md` §6.7); what opening the window again from the tray takes, with the list in it, is measured in this phase |
| 10 | Settings pages | Twelve (`feature-spec.md` §4.10) | Six, each with settings that have an effect today: General, Downloads, Connections, Resources, Storage, Advanced. The others arrive with the phases that give them something to set (`ipc-protocol`: "a setting is added only when it has an effect") |
| 11 | Tests of the interface in a browser | Playwright with a mocked engine (`architecture.md` §13) | By Decision A |
| 12 | Three things Phase 5A left for this phase, or for the owner to place | A way to put a snapshot back; a digest for every completed file; fetching a checksum file from a server (`roadmap.md` §2.1; `phase-5a-plan.md` §1.2) | None of the three in this phase. Putting a snapshot back belongs with the tests of reliability (Phase 11), where the damage it answers is produced. A digest for every file reads every file a second time for a value that verifies nothing by itself (D70), and is not built unless the owner asks. A checksum file is pasted as text, as today; fetching one waits for Phase 6, with the other options of the Add dialog |
| 13 | Where the interface keeps what it remembers | Not said | In the engine's settings, as typed values (section 4.9), and never in the WebView's own storage: the WebView's folder is a cache that may be emptied, and a privacy check of this phase holds it to that (section 8) |
| 14 | Test runs and the user's folders | The smoke test changes two settings in the user's own data folder and puts them back (`scripts\smoke-test.ps1`) | A diagnostic argument gives a run of the program folders of its own (section 4.10), honoured only with the diagnostics switch, like the three that exist. Every script uses it from step 2 on |

## 3. Installations, downloads and what is written

- **Nothing is installed,** with the recommended options. No tool, no system component, no change of a system setting, no elevation. Option 2 of Decision A is the one that installs, and names what.
- **Fetched by cargo, if Decision B is approved:** `tauri-plugin-dialog` 2.9.0 with what it depends on, which the licence check lists before anything is built on it.
- **One more feature of `windows-sys`,** by Decision C: `Win32_UI_Shell`, for the tenth call.
- **No package for the interface.** `package.json` and the lock file change only if section 2.7, item 1, turns out wrong, and then I ask first.
- **Written by the work on this phase:** only below `target`. From step 2 on a test run of the desktop program has its data, its log and its WebView's files there too (section 4.10). The one real download of Decision F goes there.
- **Written into the user's own data folder by a build of this phase,** when the owner runs it: the database as before, with one more setting in it, what the interface remembers (section 4.9); and the sixth migration, which a database of Phase 5A takes at its first start. A database that was migrated is not opened by an older build: that is the rule since Phase 3, and a snapshot of the day is beside it.
- **Disk writes:** by Decision E.

## 4. Design

### 4.1 Where things live

| What | Where |
|---|---|
| The words of the protocol, generated for the interface | `crates/ipc-protocol`, `packages/protocol` |
| What the service does for the new words; the sixth migration; notes as words | `crates/service-host`, `crates/storage`, `crates/download-engine` |
| The page's data: the list, the counts, the numbers at work, the selection, each without a component | `apps/desktop/src/state/` |
| The table, the dialogs, the details, the settings pages; every text in one file, as since Phase 3 | `apps/desktop/src/list/`, `dialogs/`, `details/`, `settings/`, `strings.ts` |
| The shell: its commands, the tray, closing and quitting, opening by number | `apps/desktop/src-tauri/src/` |
| Opening with the system's program; the folder the system names for downloads | `crates/platform-services` |
| The end-to-end script and its helpers | `scripts/desktop-e2e.ps1`, `scripts/common.ps1` |

The page reaches the engine through the one command and the one channel it has (`bridge/engine.ts`), and the shell through commands the capability file names. Nothing else is added to what the page may call.

```text
+----------------------------------------------------------------------------------------+
| Add  Add many | Start  Pause  Resume  Stop  Remove | search ...        Mode v  Settings |
+--------------+-------------------------------------------------------------------------+
| All      124 | Name             Size      Progress      Speed       Left    State      |
| At work    3 | ubuntu-mini.iso  98 MiB   #####.  62 %   4.1 MiB/s   0:09    Fetching   |
| Waiting   12 | ...                                                                     |
| Paused     2 |                                                                         |
| Waits for    |                                                                         |
|   you      1 +-------------------------------------------------------------------------+
| Failed     0 | The selected download: record, parts on the disk, history, what it      |
| Completed 106|   waits for and the answers it takes                                    |
| Diagnostics  |                                                                         |
+--------------+-------------------------------------------------------------------------+
| 3 at work, 12 waiting · 11.8 MiB/s · Balanced · engine connected                        |
+----------------------------------------------------------------------------------------+
```

### 4.2 The list

- **Rows are held by number.** The store keeps the rows of one window of the list, the count of all that match, and the order of the window as numbers. A row on screen reads its own row and nothing else, so one changed download paints one row (`architecture.md` §8.3, rules 1 and 2).
- **A window around what is looked at.** The table says which rows are on screen; the store asks the engine for a window of up to 500 around them (`downloads.list`), and again when the rows on screen come near its edge. Rows have one height, so which rows are on screen is arithmetic on the scroll position, and the document holds the rows on screen and a few beside them, whatever the list holds. Phase 5A measured a window at 1.6 to 13.6 ms with 100,000 downloads on record.
- **What an event does.** `download.updated` for a row of the window changes that row at once. An event that can change which downloads match or where they stand, an added or removed download or a row whose state changed, marks the window and the counts as stale. What is stale is read again at most twice a second, and only while the window is visible. Nothing runs when nothing arrived: there is no timer in a page that shows a list at rest.
- **A burst.** A thousand small downloads send about a thousand events a second (Phase 5A, S5). The store takes each in constant time and asks the engine a bounded number of times a second, however many arrive. If the page falls behind all the same, the engine tells it what it lost (section 4.9), and everything on screen is read again.
- **The groups at the side** are sets of states: all; at work (`connecting`, `downloading`, `waiting_retry`, `verifying`, and `processing` once a phase enters it); waiting (`queued`); paused (`paused`, `stopped`); waits for you (`needs_attention`); failed; completed. Their counts come from one request, `downloads.counts`.
- **The search** asks when the typing has paused for a third of a second, since a text is looked for in every download (37 to 90 ms with 100,000 on record). The five sort keys are the engine's, each in both directions.
- **Columns:** name, size, progress, speed, time left, state, added, completed, connections, address. Which are shown, their order and their widths are the user's, and are kept (section 4.9). Time left is what is missing divided by the engine's own rate, and is not shown without a size or without a rate.

### 4.3 The numbers of a download at work

- The page follows `download.progress` only while it is visible. When the window is minimised or hidden, it tells the engine so (`events.unsubscribe`), and the engine then makes no progress message for it (`api.md` §1.7); a closed window has no page, and its session ended with it. The end-to-end measurement counts the messages the window was handed in each state.
- A message changes three numbers of each row it names. The engine sends at most four a second, two in the Economy mode, and at most five downloads are at work, so at most five rows are painted four times a second. Nothing is interpolated between two messages, and a bar changes its width without a transition (`styles.css` forbids every animation since Phase 3).
- The status bar adds up the rates of the rows the last message named.

### 4.4 Commands and the selection

- The toolbar and the menu of a row offer what the state of the selection allows, by the table of `api.md` §1.9, and say why where something is not offered. A command for many is sent as one request of at most a thousand numbers; what the engine refused of it is shown with its reasons.
- **Everything that matches** can be selected as such, without its rows being loaded: a command then walks the list in portions, and says first how many downloads it is for.
- **Remove** asks one question with two separate answers: whether the records go, and whether the files of completed downloads are deleted with them. The second is never set beforehand and never remembered. "Delete completed" removes records and keeps every file.
- **Copy address** writes the address of the selection to the clipboard, on that command and on no other occasion. The page reads the clipboard only in a paste the user makes.

### 4.5 Adding

- **One address.** When an address was pasted or its field is left, the dialog asks the engine what the server says (`downloads.probe`): the name, the size, the type, whether the server takes ranges, where the redirects ended, and whether the name hides an executable. What is not known is shown as not known. The address is not asked about while it is being typed. The options are those of `api.md` §1.9; a user and a password are typed into fields the WebView is told not to remember, go to the engine in the one request, and are not kept in the page after the dialog is closed.
- **The folder** is the one the settings name. Where they name none, the dialog proposes the folder the system names for the user's downloads, says that it is a proposal, and offers to make it the setting; nothing is fetched into a folder the user has not seen (Decision B for choosing another).
- **An address that is on record already** is refused by the engine with the number of the download that has it; the dialog offers to show that download, to add the address again, or to leave it.
- **Many addresses.** The text of a paste, or of a text file the user picks in the WebView's own file chooser, which hands the page the content of that one file and no path, is read for `http` and `https` addresses. The batch is first only checked (`check_only`), and every address is listed with whether it would be taken and, if not, why; then what the user left ticked is added, a thousand in a request.
- **A paste into the window or a drop on it** opens the one dialog or the other with what it held. Nothing is added by a paste or a drop itself, and the clipboard is not watched.

### 4.6 Details, and a download that waits

- **The details** of the selected download are one request (`downloads.get`), read again when an event names the download, and for a download at work when a progress message arrives ten seconds or more after the last reading, which is the engine's interval of checkpoints. The parts of the file that are on the disk are drawn as a bar of segments. A file that is `hash_verified` is shown with whose digest it was compared with: the user's, a checksum file's, or the server's own (`security.md` §3). What can be changed of a download is changed here (`downloads.update`): its priority and its connections at any time; its name, its folder, its digest and what it does when the file exists for as long as the engine takes them. The digest of a completed file is computed when the user asks for it (`downloads.compute_digest`).
- **A download that waits** shows what it waits for and the answers it takes, as the event says them, in the details and as the first action of its row:

| It waits under | The window offers |
|---|---|
| `file_exists` | Rename, overwrite, skip |
| `credentials` | A user and a password |
| `url_expired` | A new address, which keeps what was fetched (`downloads.refresh_url`); or to try again |
| `source_changed`, `cannot_continue` | Start over, with what is lost by it said first |
| `private_target` | Allow it for this download |
| `disk_full`, `proxy_setting` | Try again, and the way to the settings that matter |
| `digest_mismatch` | Download again, keep anyway, or give another digest |

- **A failure** shows the engine's code in the interface's own words, what the engine did by itself, and what can be done (`feature-spec.md` §4.4). The engine's text for logs is shown below it, as text.

### 4.7 The shell

- **Five commands are added** to the five the window has: `shell_pick_folder` (Decision B), `shell_open` (Decision C), `shell_subscribe` (what the shell has to tell the page: that a close or a quit waits for an answer), `shell_quit` (the answer), and `shell_reload` (section 4.10). The capability file and the rule that compares it with the list (`cargo xtask check-architecture`) get the five names; the window is still granted nothing of Tauri's own.
- **The tray:** show; pause all; resume all; the mode, as three choices; quit. Its tooltip says how many downloads are at work and how many wait, and is written again at most once a second while that changes. The shell learns it as a client: it follows the downloads and asks for the counts.
- **Closing the window** with the setting "tray" ends the window and its WebView, and the engine goes on, as since Phase 3. With the setting "quit", and for "quit" in the tray's menu, the shell asks first if downloads are at work: the page says how many, and offers to quit and take them up at the next start, to stay in the tray, or to go back. With nothing at work it quits without a question. A quit ends the engine in order: what was at work is on record as waiting, and the next start takes it up (`api.md` §1.9).
- **Drops.** The window lets its page see what is dropped on it, which on Windows means that Tauri's own handling of dropped files is switched off for this window. A dropped file is not opened and not navigated to: the refusal of every navigation away from the interface stands.

### 4.8 Settings

Six pages, each of settings that exist: **General** (theme; what the close button does). **Downloads** (the folder; what a changed source does). **Connections** (downloads at work at once; connections of one download; the proxy, its exceptions and its sign-in, which is stored sealed and never shown again). **Resources** (the mode, with what each mode allows). **Storage** (how much history is kept; snapshots). **Advanced** (the diagnostics view of Phase 3, whether credentials are kept on this system, the folders of the program, "load the interface again"). A change is shown when the engine has confirmed it, as since Phase 3, and a refusal is shown with its reason.

### 4.9 Words added to the protocol

| Word | What it says | Why |
|---|---|---|
| `downloads.counts` (method) | How many downloads are in each state, and in all | The groups at the side and the tray's summary, in one read of the index of the states |
| `events.lost` (event, under no topic) | How many events the engine dropped for this session, in the place in the order where they would have stood | `roadmap.md` §2.1: a client that fell behind showed an old list and was not told |
| `noted` (a kind of entry of the history), with a word for what was noted | That a digest the server stated was not used, and which of the four reasons; that the file could not be marked as downloaded; that the volume cannot sync; that the system's search for a proxy was not followed | `roadmap.md` §2.1: the engine notes these as English text for its log, and no client can read them. Narration, such as what the controller decided, stays in the log |
| `runs_when_opened`, `hides_an_executable` (fields of the detail) | What the engine's list of endings says about the name of the file | Decision C: the question before a program is opened is the engine's knowledge, not the page's |
| `downloads_dir` (a field of the paths in `engine.info`) | The folder the system names for the user's downloads, where it names one | Section 4.5: a proposal the user sees, never a folder a download goes to by itself |
| `interface` (a part of the settings) | Which columns are shown, their order and widths, the sort and its direction | Section 2.7, item 13. Typed and bounded like every setting: at most 16 columns, widths between 40 and 2,000 |

Each is defined as a type of `ipc-protocol`, held to the character by a wire test, and generated into `packages/protocol`. All of them are additions, so the protocol stays at version 1 (`api.md` §3, rule 1): nothing a client sends or reads today changes its meaning, and a client that does not know an event or a field leaves it unread.

### 4.10 Test runs on folders of their own

Two diagnostic arguments join the three of Phase 3, honoured only when the environment sets the diagnostics switch: `--folders <root>`, which puts the data, the log and the WebView's files of that run below `<root>`; and `--delivery-report <file>`, to which the shell writes at its end how many events of each name it handed to the window. `shell_reload` loads the page again, which ends its session with the engine and begins a new one, as a reload always did; it is a button of the Advanced page, since a page that shows something stale should have a way out that is not a restart. The smoke test, the isolation self-test and the measuring script move onto `--folders`, and stop changing settings in the user's own folder.

### 4.11 Keyboard, screen readers and appearance

As `architecture.md` §8.4 has it. The table is a grid with the count of all rows and the index of each, so that a screen reader says "row 4,312 of 100,000" for a row that was just loaded; arrows, page keys, Home and End move through it, Space selects, Enter opens the details, Delete asks to remove. Dialogs are the browser's own `<dialog>`, which keeps the focus inside. A change of a download's state is announced; its numbers are not. Light and dark follow the system unless the user chose. The end-to-end script meets the interface through the same interface of the system, so these are held by tests and not by review alone.

## 5. Work breakdown

Eleven steps. Each ends with the checks of what it touched and a commit; every run is counted (Decision E). Step 1 is the only one that changes the engine, the service or the database; step 8 adds one function to `platform-services`.

| Step | What | Shown by |
|---|---|---|
| 1 | The words of section 4.9, in `ipc-protocol`, the service and the storage; the sixth migration; the engine's notes as words; the generated TypeScript | The wire tests; a database of every earlier version, filled in every column, migrated and compared row by row; the counts against a plain count, with 100,000 downloads on record; a client that is held back is told what it lost, in its place in the order; the notes of a download in its history after a restart; every Rust test once |
| 2 | Test runs on folders of their own (section 4.10): the two diagnostic arguments; the smoke test, the isolation self-test and the measuring script moved onto them; the frame of the end-to-end script, which starts the test server and the program and reads the window | The smoke test and the isolation self-test pass as before, on folders below `target`; a test of the shell holds that a run with the argument asks the system for none of the user's folders |
| 3 | The page's data: the store of the list, the counts, the numbers at work and what makes them stale; the fake engine learns the downloads and is held to the generated types | Vitest, without a document: a thousand events in a second cost a bounded number of requests; a hidden page asks for nothing and follows no progress; a word that events were lost reads everything again; an answer that arrives late for a list that was left is dropped |
| 4 | The list: the table, its columns, the groups with their counts, the search, the sort, the status bar; the keyboard and the roles | Component tests; end to end: a list that was put on record beforehand is shown, scrolled, sorted and searched, with a hundred downloads and with 100,000 |
| 5 | Commands and the selection: the toolbar, the menu of a row, everything that matches; remove and delete; copy the address | End to end: start, pause, resume, stop; remove with the file and without; the server's count says that a paused download asks for nothing |
| 6 | Adding: the dialog for one address with what the server says first; the dialog for many, checked before anything is added; a paste and a drop; the folder, and choosing one (Decision B) | End to end: add, with the file compared with the server's digest; an address that is on record; a batch with addresses that are refused; a folder that is chosen. The licence check and the import list of the desktop program, reviewed with what the crate brings |
| 7 | The details of a download, and every kind of wait with its answers; a new address; a digest given later | Component tests for the nine kinds; end to end: a file that exists, a server that wants a user and a password, an address that expired and is replaced with what was fetched kept |
| 8 | The shell's part: opening by number (Decision C); the tray's actions and summary; closing and quitting with downloads at work; a minimised window. The capability file and the import list reviewed | The tests of the shell; the audit of the desktop program against its reviewed list; end to end: **the page is loaded again in the middle of a download, the window is closed in the middle and opened again, the program quits and starts again,** and each time the server's count and the file say that nothing was lost and nothing fetched twice |
| 9 | The six pages of settings; what the interface remembers | End to end: each setting has its effect and holds after a restart; the proxy's sign-in is nowhere in the page afterwards |
| 10 | Measurements (section 9); the real download (Decision F) | Section 9 |
| 11 | Documents; the closing run; the report | Section 10 |

The Windows job of the workflow gets a step for the end-to-end script, after the smoke test and with the same patience. What it shows on the runner is the owner's to read (D33).

## 6. Dependencies and licences

| Crate | Version | Licence | Used by | For |
|---|---|---|---|---|
| `tauri-plugin-dialog` | 2.9.0 | Apache-2.0 OR MIT | `dlm-desktop` | The system's dialog for choosing a folder (Decision B) |
| `rfd`, and what the plugin brings beside it | As the plugin asks | MIT for `rfd`; the others as the licence check finds them | `dlm-desktop`, through the plugin | The same |
| `windows-sys` | 0.101.0, in use | As accepted | `platform-services` | One more feature, `Win32_UI_Shell` (Decision C) |
| `directories` | 6.0.0, in use | As accepted | `platform-services` | The folder the system names for downloads, newly |

No package of the interface is added, and no other crate. The versions and licences are what crates.io states today; the licence check of the project confirms them when the crate is added. If a step turns out to need anything else, I stop and name it first.

## 7. Tests

- **Everything that passes today still passes:** 1,613 Rust tests, 33 tests of the interface, the scripts, the audits. The engine's two test programs through each kind of proxy and the kill loop run in the closing run of the phase.
- **The words of step 1:** each in its good and its refused forms through the in-process client; the migration from every earlier version; the counts and the lists against a model.
- **The interface without a document** (Vitest, in Node): the stores, against the fake engine. The fake engine is the one place where the interface's tests say what an engine does, and the type checker holds it to the generated declarations, as it holds `wire-samples.ts`.
- **The interface in a simulated document** (Vitest, jsdom): every dialog, the table with a height it is given, each kind of wait, the settings pages. What jsdom cannot show, layout and scrolling, is tested on the built program.
- **End to end on the built program** (Decision A): the release program with the engine inside, on folders of its own, against the engine's test server on the loopback interface, which a user may name as a source (`security.md` §4). What the roadmap's row names, and with it a batch, the answers, removal, the settings. Every completed file is compared with the server's digest, and the server's own counts say what was asked of it.
- **The interface names no remote address, as before.** The rule of `cargo xtask check-architecture` stays as it is: the page recognises an address by reading it, and the tests make their addresses from parts, as the wire samples do.
- **Mistakes made on purpose,** each patched in, seen to fail a test, and taken out: section 8, check 9.
- **Not run by me:** Linux and macOS. They are the workflow's, and the report says what its runs showed.

## 8. Privacy checks

| # | What must hold | How it is shown |
|---|---|---|
| 1 | The page has no route to the network, with the whole interface in it | The isolation self-test with the WebView's network log, unchanged, on the program of this phase |
| 2 | The interface uses no network API and names no remote address | The rule of `cargo xtask check-architecture`, unchanged, over every new file |
| 3 | The WebView's own files hold nothing of the downloads | Marked addresses, file names, a user and a password are typed into every dialog in an end-to-end run; afterwards the WebView's folder is searched for all of them, and the data folder and the log for the user and the password. Fields are told not to be remembered; if the WebView remembers one all the same, that is a stop |
| 4 | A user and a password are in the page only while their dialog is open | A test reads the whole state of the page after each dialog that takes them. They go to the engine in one request and are in no log |
| 5 | A file is opened by the number of its download and never by a path | The command takes a number and a word. Tests of the shell: a number that is not on record, a download that is not complete, a file of another length, a link in its place |
| 6 | Nothing is deleted without the word for it | `delete_file` is never sent as true unless its own box was ticked in that dialog; a component test for every way to remove |
| 7 | Text from a server is text | A file name, a type and an error text that are written as markup are shown as their characters; no component sets markup, by a lint rule and by a test |
| 8 | A hidden window costs the engine nothing | With the window minimised and with it closed, the delivery report says that no progress message was handed over; that the engine makes none for a session which follows none is held by the service's own tests since Phase 5A |
| 9 | Mistakes on purpose are found | Progress followed while hidden; a password kept in the state; `delete_file` set beforehand; a file opened by a path; a row in the document for every record; markup set from a name; a network API in a component; a command of Tauri's own in the capability file |

## 9. Measurements

Conditions are recorded with every number, and whether the machine was in use. The program's own process, which holds the engine, and the processes of the WebView are measured and reported apart, as `performance.md` §1 has it.

| What | How |
|---|---|
| **S9: three downloads with the window open, minimised and closed** | Three files from the test server at a held rate, sixty seconds in each state, three rounds in turns: processor time of the program and of the WebView's processes; messages handed to the window a second; what Windows' counters say of the graphics processor for the WebView's processes, where they can be read without elevation; memory |
| **S11: start-up** | From the start of the program to the first rows on screen, with an empty list and with 100,000 downloads on record; beside the numbers of Phase 5A, taken again the same day |
| **S12, the interface's side: 100,000 downloads on record** | Paging through the list, each sort key, each group, a search: from the key to the rows on screen, by the page's own clock; the memory of the page's process and the number of rows in the document, at the start and after a thousand pages |
| **A thousand small files with the window open** | What the page costs while they pass, and whether it lost an event |
| **At rest with the list open** | Ten minutes in each window state, as in Phase 3 and in step 11 of Phase 5A: processor time, sockets |
| **The program's memory at rest and at its peak** | As the owner decided for D22: the private memory of the process that holds the engine, at rest and at the peak of S9, reported when the phase is closed |
| **Opening the window again** | From the click on the tray to the first rows, since section 2.7, item 9, rests on it |

Targets that bind: a window that is minimised or closed is sent no progress message and makes the engine produce none; a visible one is sent at most four a second; the rows in the document and the memory of the page do not grow with the number of downloads on record; a page at rest has no timer of its own; the process that holds the engine stays below 100 MB with three downloads in the Balanced mode. How long a page of the list takes to appear is measured and reported, against the 1.6 to 13.6 ms the engine needs for it. A target that is missed is reported with its cause and is not tuned away.

## 10. Exit criteria

1. The steps of section 5 are done and committed.
2. The format check, the lints, all Rust tests, the interface's checks, the architecture check and the licence check pass on Windows, on the final tree, in one closing run; the desktop program's audit passes against a list that was reviewed with what this phase adds; the smoke test and the isolation self-test pass on that program.
3. Every test of Phases 3 to 5A passes, unchanged in what it asserts; a test that had to change is listed with the reason.
4. Adding, pausing, resuming, a reload of the page in the middle of a download and a close of the window in the middle of a download pass end to end on the built program (the roadmap's criterion; on which systems is Decision A).
5. S9, S11 and the interface's side of S12 are recorded with their conditions (the roadmap's criterion), and the targets of section 9 hold or are reported as missed with their cause.
6. Every privacy check of section 8 passes, and each mistake of check 9 is found.
7. The disk writes are counted run by run, with both counts, and the report holds the list.
8. The phase report is delivered, in its eight points, with the memory of the process that holds the engine at rest and at its peak.

## 11. Risks and stop conditions

I stop and ask, and build nothing further on it, if:

- the page or its WebView is seen to open a connection, or the isolation self-test fails with the new interface;
- an address, a file name or a secret is found in the WebView's own files, or a secret anywhere in plain text;
- the page turns out to need one of Tauri's own commands, a network API or a worker;
- a hidden window still makes the engine produce progress messages, and the WebView gives the page no way to know that it is hidden;
- the list cannot be kept to a bounded number of rows in the document with 100,000 downloads on record;
- a step needs a crate, a package, a call to the system or a word of the protocol that this plan does not name;
- the crate of Decision B brings a licence outside the policy, or a library the audit refuses;
- the count of the disk writes, with the next run's estimate, passes 55 GiB;
- a change to a test of an earlier phase would make it assert less.

Risks that are known and carried:

- **What a WebView tells its page about being hidden.** The page relies on the visibility the WebView reports. Whether WebView2 reports a minimised window that way inside Tauri is not something I have measured; if it does not, the shell says it on the channel of section 4.7. Check 8 holds the result either way.
- **Drops, the clipboard and the file chooser inside this WebView.** Tauri's own handling of dropped files has to be switched off for the page to see a drop, and the window refuses every permission a page can ask for. A drop, a copy to the clipboard and the picking of a text file are each tried in step 6, before the dialogs are built on them; without them, a paste into the dialog's field remains.
- **A table whose rows come and go, read through UI Automation.** The smoke test reads a page of a dozen elements. Step 4 shows early whether a list of thousands is read as reliably.
- **The smoke test did not pass every time when Phase 5A was closed** (two runs of ten, each in how soon the window was gone; `roadmap.md` §2.1). Every closing run of this phase runs it ten times, and the end-to-end script closes the window many times more. If it shows again I say so, with what the run recorded.
- **The interface is the first client that can fall behind.** What it does under a thousand events a second is tested with the fake engine in step 3 and measured on the program in step 10.
- **Linux and macOS are built blind,** as before. What this phase adds for them is the interface, which is the same code, and two actions that answer "not built for this system yet".
- **The plan is long.** If the owner prefers a shorter phase: the notes of a download (the sixth migration) and the choice of columns can each move to Phase 6 without anything else in this plan depending on them.

## 12. Commitments

- Nothing is installed, nothing is elevated, no system setting is changed. No program is started that the project's own tool and scripts do not start.
- No connection to a public address but cargo fetching the crate of Decision B, and the one download of Decision F.
- The owner's `dlm-desktop` is never ended or started by me outside the scripts that test it, and not while the owner's own runs. From step 2 on no script reads or writes the owner's data folder.
- The nine old drafts stay untouched. Branding and the licence stay open (D2, D9): nothing of this phase is registered with the system under the placeholder name, which is why notifications and "open at login" wait.
- `main` is pushed when the phase is delivered and its checks pass, or when the owner asks (D33). Never a forced push.
- Every number in the report is one that was measured, with its conditions; what was not run is said.
- No step is begun before this plan is approved, and Phase 6 is not begun before its plan is.

## 13. Documents brought into line after approval

| Document | What |
|---|---|
| `roadmap.md` | The decisions of section 2 recorded with their numbers; the rows of 5B, 6, 11 and 12; section 2.1; a new revision |
| `architecture.md` | §3.3, §8 and §13 as decided: the libraries of the list, the tray, how the program is tested end to end |
| `api.md` | The words of section 4.9; `downloads.open` and `notify` as decided |
| `database.md` | The sixth migration; the kinds of an entry of the history as a table |
| `security.md` | §10: the ten commands the window is granted; opening by number, and the question before a program is opened |
| `performance.md` | Where S9, S11 and S12 were recorded |
| `feature-spec.md`, `README.md` | What moved to a later phase; what the window can do |

## 14. The owner's answers (2026-12-11)

The plan is approved in full: all eleven steps, and the fourteen differences of section 2.7.

| Decision | The owner's answer | Recorded as | What follows |
|---|---|---|---|
| A (section 2.1) | **Option 1:** UI Automation on Windows with nothing installed; the end-to-end tests on Linux wait until Linux gets its page isolation | D79 | `scripts\desktop-e2e.ps1`, begun in step 2. The roadmap's criterion for the phase reads "pass on Windows". `architecture.md` §13 says so |
| B (section 2.2) | **Approved:** `tauri-plugin-dialog` 2.9.0 behind a command of the shell, with none of the plugin's commands granted to the page | D80 | Added in step 6, where the licence check lists what it brings and the import list of the desktop program is reviewed |
| C (section 2.3) | **Approved:** `ShellExecuteW` as the tenth call in `windows.rs`, for a command that takes the number of a download and never a path, and asks before a program is opened | D81 | Built in step 8. `cargo xtask check-architecture` allows ten calls there, by name, from that step on. `downloads.open` is not a method of the engine |
| D (section 2.4) | **Approved:** notifications of the system wait for Phase 12, with the installer | D82 | The row of Phase 12; `feature-spec.md` §4.9. The event `notify` waits with them |
| E (section 2.5) | **Approved:** about 40 GiB expected, stop and ask at 55 GiB | D83 | Every run goes through the counting script; the list is `docs/reports/data/phase-5b/written.csv`, begun with the check of this plan |
| F (section 2.6) | **Approved:** the Ubuntu mini ISO through the window: added, paused, the window closed to the tray and opened again, resumed, completed | D84 | Made in step 10, after the tests pass |
| The plan, with section 2.7 | **Approved in full,** "including all fourteen differences" | D85 | The sixth migration and the six additions to the protocol are step 1. The documents of section 13 are brought into line with what was decided, each marked as decided and not yet built |
| When the list of trusted authorities is kept for ten minutes (section 1.2) | **Confirmed:** Phase 10 | D78 | Not a step of this phase |

Beside the decisions: the commit that holds this plan is not pushed by itself. It is pushed with step 1, so that the workflow does not run for documents alone (D33).
