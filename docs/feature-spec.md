# Feature Specification

| | |
|---|---|
| Phase | 1 — Research and discovery |
| Status | Approved by the project owner on 2026-12-01 |
| Date | 2026-12-01 |
| Working title | `dlm` (placeholder until the owner confirms branding; see `roadmap.md` §2.2) |

## 1. Method

This specification is built from public information only: the vendor's published feature overview and help articles for Internet Download Manager (IDM), and behaviour any user can see in the normal interface. No IDM binary is decompiled, disassembled, patched or instrumented, and no IDM code, artwork, wording or branding is reused. "IDM-like" here means a similar functional organisation (toolbar, categories, queues, scheduler, browser hand-off), implemented independently.

Priorities:

- **P0** — required by the brief's Definition of Done.
- **P1** — not named there but needed for a credible first release.
- **P2** — planned after the first release.
- **Out** — not planned; the reason is given.

## 2. IDM feature inventory and our position

| IDM feature (as publicly described) | What it does | Plan | Priority | Phase |
|---|---|---|---|---|
| Dynamic file segmentation with connection reuse | Splits a file into parts during the transfer and reuses open connections | Dynamic splitting by work stealing, keep-alive reuse, connection count driven by measured gain | P0 | 4 |
| Resume and error recovery | Continues after network loss, shutdown or power failure | Checkpointed partial file plus source revalidation | P0 | 4C, 5A |
| One-click browser hand-off | Takes over downloads started in the browser | Extension, native messaging, bridge; the browser keeps the download if hand-off fails | P0 | 7 |
| Video grabber with an in-page button | Offers media playing in a page for download | Media module driven by pasted or sent URLs. In-page media detection is opt-in and comes later | P0 module, P2 in-page | 8 |
| Scheduler | Starts and stops at set times; can shut down when finished | Persistent schedules with start, stop, recurrence, limits, and opt-in quit, sleep or shutdown | P0 | 6 |
| Multiple queues | Named queues with their own settings | Queues with priority, concurrency and speed limit | P0 | 6 |
| Categories | Sorts downloads into folders by type | Built-in and custom categories by extension and content type | P0 | 6 |
| Speed limiter | Caps speed, optionally on a timetable | Global, queue and download limits; schedule-driven changes | P0 | 6 |
| "Download all" links on a page | Lists a page's links for batch download | Context-menu action feeding the batch dialog | P0 submit, P1 picker | 7 |
| Drag and drop | Drop links in, drag files out | Drop URLs or text in; drag rows to reorder a queue. Dragging files out later | P0 in, P2 out | 5B, 6 |
| Customisable columns | Choose and arrange list columns | Column chooser, order and width, persisted | P0 | 5B |
| Refresh download address | Replaces an expired link for an existing partial download | `needs_attention` state with a refresh flow that keeps partial data | P1 | 5B, 7 |
| Proxy support | HTTP, HTTPS, SOCKS proxies | System proxy by default; manual HTTP(S) and SOCKS5 | P1 | 4 |
| Site logins | Basic, NTLM, Negotiate, Kerberos | Basic, browser session cookies, custom headers. Digest later. NTLM, Negotiate and Kerberos not in v1 | P1 partly, Out partly | 4, 7 |
| Command-line parameters | Add and start downloads from scripts | `dlm` CLI over the engine protocol. Placed in Phase 7 on 2026-12-04, where the endpoint it connects to is built (`roadmap.md`, D52); until then the harness `dlm-engine` is the command line, and from Phase 5A it can serve the protocol on its standard input and output | P1 | 7 |
| Virus check on completion | Runs a scanner on finished files | Files are saved with the OS origin mark so the system's own protection applies (on Windows this also invokes the registered scanner). A custom scanner command later | P1 | 11 |
| Automatic updates | Checks for new versions | Signed updates. Update checks stay off until the owner decides the default | P1 | 12 |
| Synchronisation queue | Re-downloads files that changed on the server | Not in the brief | P2 | — |
| Download quotas | Caps volume per time window | Not in the brief | P2 | — |
| ZIP preview | Lists archive contents before downloading | Needs range reads and archive-bomb limits | P2 | — |
| Import and export of lists | Moves download lists between installations | Text and JSON | P2 | — |
| Multilingual interface | Many languages | Strings externalised from the start; English only in v1 | P2 | — |
| HTTP/2 and HTTP/3 (not in IDM's published list; included for completeness) | Newer HTTP versions | HTTP/2 as a fallback only; HTTP/3 later | P2 | — |
| FTP | FTP downloads | Not in the brief's engine scope | P2 | — |
| Site grabber | Crawls a site and downloads matching files | A separate product-sized feature | Out for v1 | — |
| MMS protocol, dial-up features | Legacy | Obsolete | Out | — |
| Sounds and completion dialogs | Audible and modal alerts | OS notifications instead | Out | — |

Phase numbers follow `roadmap.md` §4; a bare 4 or 5 means every part of that phase.

Details such as IDM's default connection count are read from its interface when the comparison benchmark is set up, not assumed here.

## 3. Capabilities beyond IDM, from the brief

- Windows, macOS and Linux from one code base.
- Three resource modes and a resource monitor.
- A media library: videos, music, playlists and long mixes, with conversion through FFmpeg.
- A statement, per download, of whether it can resume and how its integrity was checked.
- A user interface that shows only what the engine can actually do on the current system.
- No account, sign-in or registration, and no project server: the application works entirely on the user's machine.

## 4. Expected behaviour

### 4.1 Adding downloads

1. Entry points: Add URL, Add multiple URLs (pasted list or text file), drag and drop, browser hand-off, command line, media views.
2. Only `http` and `https` URLs are accepted. Anything else is rejected with a clear message.
3. For a typed or pasted URL the dialog shows name, size, type and whether resume is supported, as reported by the server. Unknown values are shown as unknown.
4. The dialog offers file name, destination, category, queue, connection limit, speed limit, an optional checksum, and Start now or Add paused.
5. Adding a URL that is already in the list offers: continue the existing download, download again as a new file, or cancel.
6. If the destination file exists, the conflict policy applies: ask (default), rename automatically, overwrite, or skip.
7. Batch add shows every parsed URL with its validity before anything starts.

### 4.2 Transfer

1. Every download starts on one connection. More are added only when a measurement shows a gain, up to the limits of the current mode.
2. A server counts as supporting ranges only after it has answered a range request correctly.
3. When ranges are not supported the download runs on one connection, is labelled "Resume not supported", and Pause warns that progress will be lost.
4. Progress, speed and remaining time come from the engine. With an unknown total there is no percentage and no remaining time.
5. A completed download states its integrity level: checksum verified, size verified, or not verifiable.

### 4.3 Start, Pause, Resume, Stop, Delete

| Action | Effect |
|---|---|
| Start | Begins or queues the selection now |
| Pause | Halts transfer and keeps partial data. Resumed by Resume, Resume all, or when its queue starts |
| Resume | Continues from the last checkpoint after checking that the source is unchanged |
| Stop | Halts transfer and keeps partial data. Excluded from automatic starts until the user presses Start |
| Delete | Removes the record. Deleting the file is a separate, confirmed choice. Partial data of an unfinished download is removed with it after confirmation |
| Delete completed | Removes records of completed downloads only; files are kept |

### 4.4 Failure and recovery

Each failure shows a specific message, what the app did automatically, and the available actions. The full table is in `download-engine.md` §15. Summary of behaviour:

- Temporary network problems are retried automatically with increasing delays.
- Server throttling is respected: the app waits as told and reduces connections.
- Certificate errors are never bypassed.
- Missing files, forbidden access and expired links are not retried blindly. Expired links offer Refresh address, which keeps the data already downloaded.
- A full disk pauses the affected downloads until the user acts.
- A changed source file restarts the download from zero instead of mixing old and new data.

### 4.5 Queues, scheduler and limits

1. Any number of named queues, each with priority, simultaneous-download limit, speed limit, and an enabled flag.
2. Queue order is changed by drag and drop or move commands.
3. Schedules start and stop queues at set times, once, daily or on chosen weekdays, and can apply a speed limit or resource mode for the period.
4. When a scheduled run finishes the app can do nothing, quit, put the computer to sleep, or shut it down. The last two are opt-in and show a cancellable countdown.
5. Limits exist globally, per queue and per download, and hold regardless of how many connections are open.
6. Queues and schedules survive restarts. Schedules fire only while the engine is running (see `architecture.md` §3.4).

### 4.6 Files

1. Categories: General, Documents, Archives, Programs, Videos, Music, plus custom ones. Each has extensions and an optional folder.
2. Filename templates with tokens for name, extension, host, date, category and, for media, title, creator, playlist and index.
3. History with search, sort and filter; open file; open containing folder; copy URL; remove record; delete file with confirmation.
4. Cleanup rules exist but are off by default. Nothing deletes a user's completed files unless they enabled a rule that says so.
5. Downloaded files are never opened or run automatically.

### 4.7 Browser integration

1. Separate extension packages for Chrome, Edge and Firefox.
2. Downloads the user starts in the browser are offered to the app according to rules: file types, minimum size, excluded sites.
3. Context-menu actions: download link, download selected links, download all links on the page.
4. The popup shows whether the app is reachable and has an on/off switch.
5. If the app does not take a download, the browser continues it. Nothing is lost.
6. The extension reads no page content unless the user invokes an action, and collects no browsing history.

### 4.8 Media

1. Pasting a media page URL shows title, creator, thumbnail, duration and the formats and resolutions that are actually available, with sizes where the source provides them.
2. Containers: MP4, WebM, MKV where available. Audio: MP3, M4A, WAV, FLAC, AAC, Opus where the installed FFmpeg supports the target.
3. Conversion happens only when the user asks. Where the source already matches the requested format, streams are copied without re-encoding.
4. Playlists: import metadata; show name, creator and item count; list tracks in original order; select, select all or exclude; queue the selection; track completed items; continue an interrupted playlist.
5. Long mixes: large-file handling, resume where the source supports it, metadata and optional artwork.
6. Media views depend on external tools. If they are not installed the views say so and offer installation.
7. Media features are for content the user is entitled to download. Protected (DRM) streams are not supported.

### 4.9 Background behaviour

1. Closing the window keeps downloads running with a tray icon (default) or quits, as the user prefers.
2. Minimising stops interface updates and nothing else.
3. Start at login and background operation are opt-in. "Open at login" is built with the installer, in Phase 12 (`roadmap.md`, D85).
4. Notifications for completion, failure and attention needed. They are built with the installer, in Phase 12: until the program is installed, Windows would show them under another program's name (`roadmap.md`, D82). Until then a download that completes, fails or waits shows in the list, in the counts at the side and in the tray's summary.

### 4.10 Settings pages

| Page | Contents |
|---|---|
| General | Language, theme, start at login, close-button behaviour, update checks |
| Downloads | Default folder, conflict policy, filename template, resume at start-up, changed-source policy |
| Connections | Ceilings per download, per host and overall; timeouts; retries; proxy |
| Browser Integration | Per-browser enable and status, capture rules, excluded sites, optional permissions |
| Media | Tools and their versions, default formats, conversion preferences, rights acknowledgement |
| Queues | Queue list and defaults |
| Scheduler | Schedules and completion actions |
| Resource Management | Mode, per-mode ceilings, resource monitor |
| Notifications | Which events notify |
| Storage | Categories, partial-file location, free-space reserve, cleanup rules, thumbnail cache |
| Security | Local-network policy, private-window capture, stored credentials |
| Advanced | Logs, database maintenance, diagnostics export |

Phase 5B builds the six pages whose settings have an effect by then: General, Downloads, Connections, Resource Management, Storage and Advanced (`roadmap.md`, D85). The others arrive with the phases that give them something to set.

### 4.11 Resource monitor

Optional panel with engine CPU and memory, disk and network throughput, active connections, workers and downloads. Sampled once per second while open, not at all while closed. GPU use is shown where the platform exposes it and marked unavailable elsewhere.

### 4.12 Privacy and local operation

1. The application needs no account, login or sign-up.
2. Every download goes directly from its source to this computer. Nothing is relayed through a project server, because there is none.
3. Downloaded files and partial files are never uploaded anywhere by the application.
4. Downloaded files and the local database are separate things. File contents are written directly to the folder the user chose, on the user's own disk. The database holds only metadata, settings, queue information, download state and recovery information; it never holds file contents and never leaves the machine.
5. URLs, file names, local paths, cookies, credentials and browsing history are never sent to any analytics or telemetry service. The application contains none.
6. Core download functions depend on no cloud service. With the network down the application still starts, shows its history and settings, and continues transfers when the network returns.
7. The complete list of connections the application can make is in `architecture.md` §18.2.

## 5. Technical challenges

| Challenge | Why it is hard | Where it is addressed |
|---|---|---|
| Servers that misreport range support | Wrong data would be written silently | `download-engine.md` §4, §7 |
| Resume without corrupting files | Sources change; crashes leave unsynced data | `download-engine.md` §9, §10 |
| Writes at high offsets | Some filesystems zero-fill or lack sparse files | `download-engine.md` §8.3 |
| Choosing a connection count | More connections can be slower, or get the client blocked | `download-engine.md` §13 |
| Low idle cost | Timers, polling and a live WebView all consume resources | `download-engine.md` §17, `architecture.md` §3.3, §8.3 |
| Browser hand-off within extension rules | No request interception; service workers are short-lived | `architecture.md` §9 |
| Media sources | Sites change constantly; licensing and store rules apply | `architecture.md` §10 |
| Three operating systems | Different file, IPC, tray, service and packaging models | `architecture.md` §11, §14 |
| Verifying performance claims honestly | Network variance; one development machine | `performance.md` |

## 6. Platform differences

| Area | Windows | macOS | Linux |
|---|---|---|---|
| WebView | WebView2 (Chromium) | WKWebView | WebKitGTK |
| Tray | Always available | Menu bar item | Depends on the desktop; some need an extension |
| Background engine | Per-user process at logon | LaunchAgent | systemd user unit or XDG autostart |
| Local IPC | Named pipe | Unix socket | Unix socket |
| Credentials | Credential Manager | Keychain | Secret Service where present |
| Preallocation | Sparse files | `F_PREALLOCATE` | `fallocate` |
| Origin marking | Mark of the Web | Quarantine attribute | Extended attributes |
| Hard CPU cap for media jobs | Yes | No | Where the session permits |
| Desktop end-to-end test driver | Yes | Not available | Yes |
| Packages | NSIS, MSI | DMG, signed and notarised | AppImage, DEB, RPM |
| Native messaging registration | Registry | Files | Files; restricted for Snap and Flatpak browsers |

## 7. Limits stated up front

1. Resume is impossible when a server does not support ranges.
2. Acceleration is not guaranteed. Where one connection already delivers the available speed, the app uses one.
3. Expired or single-use links need a refreshed address; some cannot be handed over from the browser at all.
4. Form-POST downloads and `blob:` or `data:` URLs stay in the browser.
5. DRM-protected media is not supported.
6. The Chrome Web Store build cannot offer a media action on YouTube pages.
7. HTTP/3, FTP, NTLM and Kerberos are not in the first release.
8. Schedules need a running engine.
9. GPU usage and hard CPU caps are not available on every platform.
10. macOS and Linux builds can be verified only on those systems, in CI or on hardware. Signing needs the owner's certificates.
11. No performance comparison with IDM exists yet. One will be made only by measurement, and requires IDM to be installed by the user.

## 8. Sources

- IDM feature overview and help articles: <https://www.internetdownloadmanager.com/>
- Tauri 2 prerequisites, system tray, WebDriver testing: <https://v2.tauri.app/start/prerequisites/>, <https://v2.tauri.app/learn/system-tray/>, <https://v2.tauri.app/develop/tests/webdriver/>
- Chrome native messaging and downloads API: <https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging>, <https://developer.chrome.com/docs/extensions/reference/api/downloads>
- Edge native messaging: <https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging>
- Firefox native messaging and Chrome incompatibilities: <https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_messaging>, <https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Chrome_incompatibilities>
- Chrome Web Store program policies: <https://developer.chrome.com/docs/webstore/program-policies>
- yt-dlp README and EJS wiki page: <https://github.com/yt-dlp/yt-dlp>
- FFmpeg legal page and LGPL builds: <https://ffmpeg.org/legal.html>, <https://github.com/BtbN/FFmpeg-Builds>
- YouTube Terms of Service: <https://www.youtube.com/t/terms>
- Windows valid data length and sparse files: <https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-setfilevaliddata>, <https://learn.microsoft.com/en-us/windows/win32/fileio/sparse-file-operations>
- HTTP: RFC 9110 (semantics, range requests), RFC 6266 and RFC 8187 (`Content-Disposition`), RFC 9530 (digest fields)
