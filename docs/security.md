# Security Design

| | |
|---|---|
| Phase | 2 — Architecture (controls built with each feature; audit in Phase 11) |
| Status | Approved by the project owner on 2026-12-01. Section 12 carries the owner's privacy requirements. Amended on 2026-12-02 with decision D19 (section 3), after Phase 4A was built with how its controls are held in place (sections 3, 12 and 14), with decision D23 on the referrer (section 3), and with what decision D24 changed when it was built in Phase 4B: how the absence of an upload and of a certificate bypass is enforced (sections 3 and 12) |
| Brief sections | §8, §17 |

## 1. Scope and assumptions

Protected: the user's files, stored credentials, the integrity of the system, the user's browsing privacy, and availability of the machine's resources.

Assumed trustworthy: the operating system, the browser itself, and software already running as the same user. Malware running as the user can read the user's files and modify the app directly; defending against it is outside what a desktop application can do, and this document does not claim otherwise.

## 2. Trust boundaries

```text
 web pages --(untrusted)--> extension --(native messaging)--> bridge --(local IPC, role=browser)--> engine
 download servers --(untrusted: headers, names, redirects, bodies)----------------------------------> engine
 network --(untrusted: TLS required for confidentiality and integrity)-------------------------------> engine
 other local users --(blocked by OS access control)--------------------------------------------------> IPC endpoint, files
 media files and extractor output --(untrusted)--> yt-dlp / ffmpeg child processes --(validated)-----> engine
 WebView UI --(restricted commands only)--> shell --> engine
```

## 3. Threats and controls

| Threat | Control |
|---|---|
| Malicious or malformed URL | Scheme allow-list (`http`, `https`); strict parse; length limit; credentials in the URL are removed and stored encrypted. As built in Phase 4A they are taken out of the address and held in memory only. As built in Phase 4C (`roadmap.md`, D36): that phase does not store them either, and its tests look for them in the database, in its write-ahead log, in what the harness prints and in the log, and find none. The record of a download holds its address without them; a download continues with them while the program runs, and after it has ended a server that asks for them leaves the download waiting, with its partial file kept. They are stored, encrypted, from Phase 5A on (section 8) |
| Local file access through a crafted URL (`file:`, UNC paths, custom schemes) | Rejected by the scheme allow-list at every entry point and at every redirect hop |
| Server-side request forgery against local or private services | Address policy in section 4, applied to the address actually connected to |
| Redirect abuse | At most 10 hops; every hop re-validated; no `https` → `http` downgrade when credentials or cookies are attached; credentials and cookies dropped on cross-origin redirects |
| DNS rebinding | The address is checked on the resolution used for the connection, not on a separate lookup |
| Malicious file names | Sanitiser in section 5 |
| Path traversal, writing outside the chosen folder | The server never supplies directories; the final path must resolve inside the destination folder |
| Symlink and junction attacks | Exclusive create, no link following on the final path component, destination re-checked at rename time. As built in Phase 4C: a partial file that is taken up again is opened without following a link, and one that was changed after a clean stop is not continued. The test that plants a link under the partial name could not run on this machine, whose account may not make a link; it runs where one can be made |
| Overwriting existing files | Rename without replace unless the user chose overwrite |
| Tampered content in transit | TLS validation by rustls against the operating system's list of authorities together with a built-in copy of Mozilla's list (`roadmap.md`, D19); TLS 1.2 and 1.3 only; no bypass option. Nothing is contacted to check a certificate, so revoked certificates are not detected. Since Phase 4A the absence of a bypass is enforced and not only promised: the calls that would put another verifier in rustls' place are refused by lint in every crate, and `cargo xtask check-architecture` writes a deliberate violation of each and requires the refusal. Since Phase 4B those two calls are the only way there would be. The HTTP client that had switches of its own for accepting an invalid certificate or a wrong host name has left the engine, and Windows' own verifier, which that client linked into the program, has left with it |
| Telling a server which page a link was found on | The referrer is not sent unless a server refuses the first request without it. From that retry on it goes with every request of the same download (`roadmap.md`, D23). Its value is cut down as browsers cut it by default, for each destination anew: the whole address of the page for the same origin, the origin alone for another origin, nothing from an `https` page to an `http` download. It follows a redirect, as it would in a browser: another origin that the download is redirected to is told the origin of the page, and never its path or its query. Tested: a referrer nobody asked for is never sent; a server that asks gets it with every request; a third party gets the origin and nothing else of the download |
| Corrupt or substituted content | Integrity levels in `download-engine.md` §11. As built in step 9 of Phase 5A: a file is compared with one digest, and its record says whose it is. A digest the user gave, or one from a list the user got from the publisher, shows that the file is the one that was asked for as far as its algorithm reaches: SHA-256 and SHA-512 against somebody who means to deceive, SHA-1, MD5 and the CRCs against damage and no more. A digest the server stated came the way the file came: it shows that the file arrived and was stored as that server holds it, and nothing against a server, or somebody in its place, that sends another file and states the digest of that one. So the user's digest always decides, a server's is never taken where the user gave one, and a file that is `hash_verified` is to be shown with the origin of its digest (`api.md` §1.9). The digest of a completed file on request is read by the name on record only if a plain file of the recorded length is there, and never through a link, so that the request cannot be made to read another file |
| Endless or oversized responses | Free-space reserve, optional per-download size cap, bounded buffers |
| Executing downloads | Nothing is opened automatically. Opening is always a user action, with a warning for executable types. Files carry the OS origin mark |
| Unauthorised local IPC commands | Section 6 |
| Hostile web page driving the extension | Section 7 |
| Credential theft from disk | Section 8 |
| Malicious media files, hostile extractor output | Section 9 |
| Compromised dependency or tool download | Section 11 |
| Resource exhaustion | Ceilings on connections, tasks, buffers, batch sizes, message sizes and rates |
| Archive bombs | Archive inspection is not in v1. If added: listing only, with limits on entries, total uncompressed size, ratio and nesting |

## 4. Network address policy

Private, loopback and link-local destinations are legitimate for a download manager (a NAS on the home network), so they are not blocked outright. The policy depends on who asked:

| Request origin | Loopback, private (RFC 1918, ULA), CGNAT | Link-local and cloud metadata (169.254.0.0/16, fe80::/10) |
|---|---|---|
| Typed or pasted by the user | Allowed, labelled "local network" | Blocked unless enabled in Advanced settings |
| Captured from a public web page | `needs_attention`: user confirms the local target | Blocked |
| Redirect from a public host | Blocked; the user may override for that download | Blocked |

- Literal IP addresses in URLs are checked when the URL is parsed and at each redirect; host names are checked in the resolver used for the connection.
- With a proxy in force, the name of a source is looked up by the proxy, and the rules for names cannot be applied here. As built in Phase 4D (`roadmap.md`, D46): the engine does not look such a name up itself, since a lookup of its own would tell the local network which hosts are downloaded from. A source that is given as a literal address is still judged when it is parsed, whichever way the request goes. The report of a download names every destination whose name was left to a proxy. The proxy's own address, which the user or the system named, is not judged by the rules for a source. A source that only the proxy can place counts as a public host where a redirect is judged, the stricter of the two rules: its redirect to a literal local address is refused as a public host's is. What this leaves open: a name that leads into the proxy's own network is reached if the proxy lets it. Shown by test: the resolver of the tests writes down every name it is asked for, and for a download through a proxy it is asked for none; the same is required of every test of the engine when the tests are run through a proxy (`architecture.md`, section 18.3).

## 5. File names and paths

A name from the server or from extractor metadata is transformed in this order:

1. Take the last path component only; discard any directory parts and drive prefixes.
2. Remove control characters and Unicode bidirectional override and isolate characters (used to disguise extensions).
3. Normalise to NFC.
4. Replace characters invalid on any supported platform (`< > : " / \ | ? *`).
5. Strip trailing dots and spaces; rename Windows reserved device names (`CON`, `NUL`, `COM1`, …).
6. Limit the name to 255 bytes, preserving the extension.
7. If nothing remains, use `download` plus an extension inferred from the content type.

Additional rules:

- An executable or script hidden behind a second extension (`report.pdf.exe`) is flagged in the UI.
- The final path is built from the validated destination folder and the sanitised name, then checked to resolve inside that folder.
- Filename templates are rendered first and sanitised afterwards.
- The same sanitiser is applied on all platforms, so a name accepted on Linux is also valid on Windows.

## 6. Local IPC (engine endpoint)

| Aspect | Windows | macOS and Linux |
|---|---|---|
| Endpoint | Named pipe whose name includes the user's SID | Unix domain socket in a directory only the user can enter (Linux: under `$XDG_RUNTIME_DIR`) |
| Access control | Explicit security descriptor granting the current user only. The default descriptor is not used because it grants read access more widely. Remote clients rejected | Directory mode 0700, socket mode 0600 |
| Peer check | Client process owner compared with the engine's user | Peer credentials compared with the engine's user id |
| Squatting | First-instance flag on creation; the client verifies the server's owner and connects with identification-level impersonation only | Stale sockets removed only if owned by the user; ownership checked before connecting |

Further rules: frames are size-limited, `engine.hello` is required first, methods are filtered by role, requests are rate-limited per connection, and there is no network listener.

**Before the endpoint exists: `dlm-engine serve`** (built in step 12 of Phase 5A; `api.md` §1.10). The harness can run the service of the desktop program on a data folder and speak the protocol on its standard input and output. That is no endpoint, and none of the table above applies to it: there is nothing to connect to. Whoever can speak to it is whoever started it and holds its two streams, which is a program of the same user; the same user can read the data folder as well, so the streams open nothing that the folder does not (section 1). What holds for it of the rules above:

- `engine.hello` is required first, and the role is `cli`, given by the way in and not chosen by the client: asking for another is refused (`roadmap.md`, D75).
- A line is size-limited as a frame is, at 4 MiB, and of a longer one nothing is kept. At most 64 requests wait for their answers at once, and lines that wait to be written are few: a client that sends without reading, or reads nothing, costs the engine no memory beyond that.
- It listens on nothing and opens connections for the downloads it is given and for nothing else: `scripts\engine-network.ps1` asks Windows for its sockets before it has a download, while four are fetched and after they are there.
- What it stores of a user and a password it stores as the desktop program does (section 8), with the key in its data folder; no line it writes holds either, which a test of the lines searches for (`crates/service-host/tests/lines.rs`).
- One engine has a data folder at a time: a second `serve` on the folder, and a run of the harness's other commands, end at once and touch nothing.

## 7. Browser extension and bridge

- **Permissions requested at install**: `downloads`, `contextMenus`, `nativeMessaging`, `storage`, `activeTab`, `scripting`. No host permissions.
- **Optional, requested only when the user turns the feature on**: `cookies` plus host access (for downloads that need the browser's login session), and media detection in the active tab.
- **No content scripts by default**, no blocking request interception, no debugger API, no remote code.
- **Data handling**: the extension sends only what a hand-off needs (URL, referrer, name, type, size; cookies only if enabled). It keeps no browsing history and sends nothing anywhere except the local bridge.
- **Fail open**: if the bridge or app does not accept a download, the browser keeps it. The browser's download is cancelled only after the app has accepted.
- **Bridge**: validates every field, enforces the limits in `api.md` §2.3, checks the calling extension id, and can only issue the `browser` role's methods.
- **Private windows**: captures from private windows are off by default.

## 8. Credentials and secrets

- Secrets are: passwords for HTTP and proxy authentication, cookies and authorisation headers captured for a download, and credentials found in a URL.
- As built in Phase 4D, until the credential store of Phase 5A exists: the user and the password of a proxy are given to the engine with its setting and held in memory, in a value that does not print them. They go to the proxy and nowhere else: in `Proxy-Authorization` on a request for a tunnel and on a request an HTTP proxy fetches, or in the sign-in of SOCKS5; never in a request that travels inside a tunnel or behind a SOCKS5 proxy, where the source would read them. They are in no record, no report and no log, and the record of a download does not name its proxy. Over an HTTP proxy and over SOCKS5 they cross the network to the proxy unencrypted, as those protocols have it; the harness says so when it is given a password for one. Only an HTTPS proxy receives them under TLS. Shown by test, and by mistakes made on purpose (`reports/phase-4d.md`). Since step 8 of Phase 5A they are given through the settings and are also stored for the next run, sealed, where a key is kept (below); where they go, and where they never go, is as it was.
- A random 256-bit key is stored in the OS credential store (Windows Credential Manager, macOS Keychain, Linux Secret Service). Secrets are encrypted with an authenticated cipher under that key and stored in `download_secrets`. The indirection exists because some credential stores limit entry size to a few kilobytes.
- Decided on 2026-12-04 with the plan of Phase 5A (`phase-5a-plan.md`; `roadmap.md`, D50 to D56), built in step 7 of that phase (below), and changing the item above in one point (D50): **on Windows the key is not an entry of the Credential Manager. It is sealed by Windows' data protection for the user and kept as a file in the application's data folder.** It is the same protection the Credential Manager is built on: programs that run as this user on this machine can open the key, and a copy of the folder on another machine, or in another user's hands, cannot. The reason for the file: nothing with the product's name, which is still a placeholder, is written outside the application's own folder. The cipher is AES-256-GCM as `ring` provides it, with a fresh random nonce for every sealing and with the table and the row a secret belongs to as part of what is authenticated. Secrets in Phase 5A are a user and a password that were written into an address or given for a server, and the proxy's, which gets a table of its own beside `download_secrets`. On macOS and on Linux the key has no place yet: there the rule of the next item applies, secrets are held in memory only, and `engine.info` says that credentials are not kept on this system. What this boundary does not hold off is a program that runs as the same user (section 1).
- **As built in step 7 of Phase 5A (2026-12-07).**
  - *The key on Windows* is kept as D50 has it. It is sealed by the system's data protection for the user who runs the program (`CryptProtectData`, with no description, no further secret, and no window of the system's: the call fails where it would have to show one), and what Windows hands back is the file `secrets.key` in the application's data folder, beside the database and never inside it. The file is written when the first secret is stored, whole or not at all, and nothing is written outside the application's folders. What Windows hands out is read in one place: copied into memory that is wiped when it is let go of, wiped where the system had put it, and given back (`architecture.md` §4, rule 10; `roadmap.md`, D65). A host that is told nothing else has the system keep the key in this way.
  - *On macOS and on Linux* no key is kept in this phase: the rule of the next item applies, nothing is stored, and `engine.info` says `credentials_kept: false`.
  - *What is stored:* the user and the password of a download, however they were given: with the request, written into the address, as the answer to a server that asked, or written into a new address. They are sealed in `storage` and are a row of `download_secrets`; the form of a row, and when it is written and when it goes, is in `database.md` §3.4. What the proxy is told is stored since step 8, with the setting that names the proxy (the next item).
  - *The key* is made when the first secret is to be stored, from the system's generator, and is handed to its keeper before anything is sealed under it. A key that could not be kept seals nothing: the user and the password are then held in memory for that run, and `engine.info` says from then on that none is kept. The engine asks its keeper for the key once, when it starts (`crates/service-host/src/keeping.rs`).
  - *A key that is gone, or that is kept and cannot be opened here, counts as no key.* The engine then removes every sealed row at its start, because nobody can read one; the downloads stay, and each asks for a user and a password when its server does. The next secret is sealed under a new key, which takes the place of what was kept. A row that does not open under the key that is kept, because it was sealed under another one, moved from another row or changed, is removed in the same way, and the others open.
  - *What a client is told:* that a user and a password are stored for a download (`credentials_stored` in `downloads.get`), and whether this engine keeps them at all (`credentials_kept` in `engine.info`). No answer, no event and no line of the log holds a user, a password or the key; the log names the downloads whose secrets were removed, by their numbers.
  - *A secret goes only where it belongs,* as before: to the server of the address it was given for. A download that is given an address at another party loses what was stored for it with the same write, and the engine lets go of its copy; the other party is sent nothing, in this run or the next.
  - *In memory.* The key as bytes, and what `storage` holds of a user and a password while it seals and opens, are in values that do not print and are wiped when they are let go of. Not wiped: the key as the cipher has prepared it for use, which is a value of `ring`; what the engine holds of the credentials of its downloads for as long as it runs, which it needs for every request; and the copies in which a request arrived.
  - *Shown by test* (`crates/storage/src/secret_tests.rs`, `crates/service-host/tests/downloads.rs`): a download that is interrupted goes on after a restart with what was stored and is never turned away; the three ways in which a key can be of no use; a system without a store and a store that fails; an answer and each kind of new address; completion and removal. After each, the database, its write-ahead log, everything else in the application's folders, the log of the program at every level, every answer and every event are searched for the user, the password, the two as a server is sent them, and the key as bytes and in four written forms. Most of these tests run with a keeper of their own, which holds the key in memory as a store holds it for its user, so that they are the same on every system. One runs a host as the product starts it, through three restarts: on Windows the key file appears with the first secret and holds no key that can be read, the next run goes on without asking, a file that was damaged in between makes the download ask and is replaced by a new key with the answer, and the key itself, which the test has Windows open, is in no file; on a system without a store no file is made and the download asks. What Windows seals is tried by itself as well (`crates/platform-services/src/windows.rs`, `keys.rs`): a seal opens for this user, does not open with one bit changed or cut short, and does not open when it was made with a further secret, which stands for a key that was sealed for somebody else: a test cannot make a second user of the machine. Fourteen mistakes were made on purpose and each was found: the row left out of what is authenticated, a secret stored as it was given, one nonce for every sealing, a secret kept after its download is complete, the key written to the log, a password in an event, a password in a record, a stored sign-in that follows its download to another party, a key that could not be kept and seals all the same, rows that no key opens left in the database, the key kept in its file as it is, a file that does not open taken for a key, the key kept outside the data folder, and three breaches of the form of the one file with `unsafe`, in that file itself.
- **As built in step 8 of Phase 5A (2026-12-07): the sign-in of the proxy.**
  - *How it is given.* With the proxy, through `settings.set`: as the `credentials` of the proxy that is named, or written into its address as into the address of a download. It is taken out of the address before anything is stored, and the setting holds the proxy by its kind, its host and its port alone. It is no setting and is never read back: `settings.get`, the answer of `settings.set` and the event `settings.changed` say that it is stored (`credentials_stored`), and have no field for what it is (`api.md` §1.9).
  - *Where it is stored.* As the row `proxy` of `engine_secrets`, sealed under the same key and by the same cipher as the secret of a download, bound to its table and its row, in the transaction that writes the settings (`database.md` §3.4). The row of `settings` that names the proxy is written from a type that has no field for a user or a password. Where no key is kept nothing is stored: the engine has the sign-in until it ends, the settings say `credentials_stored: false`, and the next engine asks the proxy without, so that a download through it waits under `credentials` and the user is asked.
  - *When it goes:* when a proxy at another address is named, when the engine is told to follow the system or to use no proxy, and when the request takes it away by name. It is removed in the transaction that writes the change, and the engine lets go of its copy with the same request. Naming the first proxy again does not bring it back. A request that names the same proxy and says nothing of a sign-in leaves it.
  - *Where it is sent:* to the proxy it was given for, as Phase 4D built it, and to nobody else. A proxy at another address is offered nothing of it, and neither is a source.
  - *At a start* the engine opens what is stored before it takes up any download, and is made with the proxy and its sign-in. A row that does not open under the key that is kept is removed, and where no key is kept every sealed row is, before the settings are read: they never say that something is stored which nobody can open.
  - *What is said of it elsewhere.* A request that is refused repeats nothing of it: what the engine says of an address or a list it does not read names the kind of the mistake. A decoded request prints neither the sign-in nor the address of the proxy, which may hold one. The log names the proxy by its kind, host and port, and says that it has a user and a password, never what they are.
  - *Shown by test* (`crates/storage/src/settings_tests.rs`, `crates/service-host/tests/downloads.rs`): a sign-in that is given while two downloads wait for it, which both go on, while a download that waits for its server is left alone; the next run, which signs in from its first request without a word; each way in which the sign-in goes, and that a second proxy is offered nothing; a system without a store and a store that fails. After each, the database, its write-ahead log, everything else in the application's folders, the log of the program at every level, every answer and every event are searched for the user, the password, the two as a proxy is sent them, and the key. Nine mistakes were made on purpose and each was found: the proxy stored as the request names it, sign-in and all; a sign-in that is kept for the next proxy; a stored sign-in that the next engine is not given; every download that waits under `credentials` put back in the line, whoever it waits for; a ceiling of the settings that is not looked at; a history that is cut as before there was a setting; a mode that is put in force and not written; a file that has changed begun again although the settings say to ask; and the settings of the window written before those of the engine in the same request were read.
- **As built in step 10 of Phase 5A: snapshots.** A snapshot of the database (`database.md` §8.1) holds the rows of `download_secrets` and `engine_secrets` as the database holds them: a nonce and sealed bytes. The key is in no table and so in no snapshot; it stays where it is kept. A database that is made of a snapshot opens what is stored under the key it was sealed with and under no other. The search of step 7 covers the snapshots from this step on: it goes through every file of the application's folders, the folder of the snapshots among them, and before it searches it has a snapshot made of the database as the test left it, so that whatever is stored at that moment is in a file that is searched. *Shown by test:* a snapshot that a start of the service made after a user and a password were stored for a download and for a proxy, opened under the key (they are there, and open) and searched as bytes for both, for the two as a server is sent them, and for the key; and the same in `storage`, where the sealed bytes of a snapshot are compared with those of the database. One mistake was made on purpose for it and found there: a secret that is stored as it was given, behind what was sealed.
- **As built in step 11 of Phase 5A (2026-12-08): the desktop program keeps the key.** Until this step the desktop program held no download engine, and nothing in it could seal. It is a host that is told nothing else now: on Windows it has the system keep the key, as above, and its diagnostics view says so, with what `engine.info` says of it (`credentials_kept`). The two functions with which Windows seals and opens are in the list of what the built program imports, in a section of their own that the audit of built programs has for functions of this kind (`architecture.md` §18.3, layer 3): they are the whole section, and no function of the credential manager is imported. The features behind which the cipher and the keeping of the key stood while the desktop program was built without the engine are gone; a database that is given no key still seals nothing and says so. The window cannot add a download yet, so in the program as it is no secret is stored and no key is made: the first run of the smoke test and of the measurements left no `secrets.key` in the data folder.
- If no credential store is available (for example a Linux session without a Secret Service provider), secrets are held in memory only. After a restart the affected downloads ask for credentials again. Nothing is written in plaintext.
- Secrets for a download are deleted when it completes or is removed. Those of the proxy are deleted when the proxy is changed or removed (step 8 of Phase 5A, above).
- **Not solvable**: tokens embedded in a URL's query string are part of the address and are stored with it. They are kept out of logs and event details, and the database is readable only by the user.

## 9. Media tools (yt-dlp, FFmpeg, JavaScript runtime)

- Run as separate child processes with argument arrays, never through a shell. URLs are passed after an end-of-options marker.
- User configuration files and plugins of the tools are not loaded.
- Extractor output is parsed as untrusted JSON with size limits; names from it go through the sanitiser.
- FFmpeg receives only local files produced by the app. Network protocols are disabled for it, and playlist-style inputs that can reference other files are refused.
- Each job has a timeout for stalls, a memory and CPU limit where the platform supports one, and is terminated with its whole process tree on cancel or when the engine exits.
- The JavaScript runtime is run without file, network or environment permissions where the runtime supports that restriction.
- Sandboxing these tools more tightly (AppContainer, seccomp or Landlock, the macOS sandbox) is recorded as a Phase 11 hardening item, not promised for v1.
- DRM is not circumvented. Protected streams are reported as unsupported.

## 10. WebView hardening

- The window loads only bundled content. Strict Content-Security-Policy; no remote scripts, styles or frames. Navigation away from the bundled page, new windows, downloads by the WebView and device permissions are refused.
- The policy is not the last line. The WebView itself is started without a route to the network: a proxy address at which nothing can listen, no name resolution, and no direct UDP for peer connections (`architecture.md` §18.3, layer 1). This was added in Phase 3, after the isolation self-test showed that on WebView2 a refused navigation, a connection hint and a peer connection still reached the network. It exists on Windows only so far.
- The WebView is granted one engine command, one event channel, the folder picker and window controls. It has no general filesystem, shell or HTTP permission. As built the grant is narrower: six commands of the shell's own (request, subscribe, interface-ready, diagnostics, isolation report, and, since step 2 of Phase 5B, loading the page again) and none of Tauri's. `cargo xtask check-architecture` compares the capability file with that list, and a test of the shell holds the commands that are handed to Tauri to it. Loading the page again takes no argument and names no address: the page that is loaded is the bundled one, the refusal of every navigation away from it stands as for any other load, and the session of the page before it ends, so that nothing of it is inherited. Decided on 2026-12-11 for Phase 5B (`roadmap.md`, D80, D81 and D85), and not built yet: four more commands of the shell, for choosing a folder in the system's own dialog, for opening a file or its folder by the number of a download, for what the shell has to tell the page, and for the answer to a quit. Nothing of Tauri's own is granted with them, and the page is given none of the dialog plugin's commands.
- File operations take a download id, never a path from the UI. The engine resolves the path from its own records. Decided on 2026-12-11 (D81): opening is the shell's, by one call of `platform-services`, and no method of the engine. The shell reads the record from the engine and opens the file of a completed download only if a plain file of the recorded length is at the recorded place and is no link, or else the folder on record; a file of a kind that runs when it is opened is opened only after the user was asked.
- Thumbnails are served from the thumbnail cache directory only.
- Text from servers and extractors is rendered as text, never as HTML.

## 11. Supply chain and updates

- `Cargo.lock` and the JavaScript lockfile are committed. CI runs `cargo audit`, `cargo deny` (advisories, licences, sources) and the package manager's audit.
- External tools are downloaded only on the user's request, from their official release locations, and verified against published SHA-256 checksums before first use. They are stored in a user-only directory and never run from a download or temporary folder.
- Application updates are signed and verified before installation (Tauri updater). The signing key is held by the project owner, not in the repository.
- Installers are code-signed when certificates are available (Phase 12).

## 12. Privacy and logging

The project owner's privacy requirements are binding. They are listed with their mechanisms and tests in `architecture.md` §18; this section states what they mean for security. Enforcement does not rest on lists of banned packages. It rests on restrictions the compiler enforces, an audit of the built programs and runtime network tests (`architecture.md` §18.3).

- **No accounts.** The application has no sign-in, registration or licence check.
- **No project servers.** There is no backend. File contents, partial files, URLs, file names, local paths, cookies, credentials and history are never sent to the project or to any analytics, telemetry or crash-reporting service, because no such component exists and CI rejects dependencies that would add one.
- **A closed list of outbound connections.** The complete list is in `architecture.md` §18.2: the user's own downloads, a proxy the user configured, media sites the user submitted, tool installation the user asked for, and update checks only if enabled. Only one crate is able to open an outbound connection.
- **Transfers are downloads only.** The network layer can build GET and HEAD requests without a body and nothing else. Since Phase 4B the body of a request has a type that cannot hold a byte, fixed in the one function that hands a connection to the HTTP library, so a request with content does not compile; lints refuse every other method and every body type that could hold content, in every crate.
- **Connections are the engine's own.** Since Phase 4B the engine opens each connection itself, in one file, and a connection is closed the moment its user lets go of it. Nothing keeps connections open in the background, and the record of where a download reached out names a connection from the moment it exists.
- **What a download sends is a closed list.** Every header the engine can send is in the table of `download-engine.md` §4.4, and a test compares the names the test server receives with that table. A cookie that a server sets is neither stored nor returned. Nothing in a request names the machine, the user, the destination folder or the name the user chose for the file.
- **Local state only.** The database, logs, thumbnails and partial files stay on the user's machine. The application never copies or synchronises them anywhere.
- **A snapshot of the database stays in the data folder** (since step 10 of Phase 5A; `database.md` §8.1). It is a copy the engine makes at a start, at most one a day, into the folder `snapshots` beside the database, and it is written nowhere else: SQLite puts the copy straight into that folder and keeps what it has to hold meanwhile in memory. The same holds for a database that failed its check: it is renamed where it lies, with its snapshots, and nothing of it is moved out of the folder or deleted (`database.md` §8.2). A test lists everything a run of the service created, with a completed download, a paused one, stored credentials, changed settings and a snapshot: every file and folder is in the application's data, log or cache folder, or is a file where a download goes; nothing appears in the folder above the data folder or in the folder the program was started in (`phase-5a-plan.md` §8, check 7). What the test cannot list is the rest of the machine; that nothing is written there rests on the code naming no other folder, and on `temp_store`.
- **Logs** are local, size-capped and rotated. URLs are logged without query strings or credentials. A diagnostics export produces a local file the user may choose to share; nothing is sent automatically.
- **The text of a checksum file** that the user supplies with a download is read once, for the line of that file, and kept nowhere: it lists what else its publisher offers, and none of that is the application's to keep. The one digest that was found is on record. A test puts words into such a text that stand nowhere else, and finds them in no file of the application, in no line of the log and in nothing a client is answered or told (since step 9 of Phase 5A).
- **The extension** makes no network requests of its own and talks only to the local bridge. It does not observe browsing unless the user enables media detection, and then only for the active tab, in memory.
- **The page** inside the WebView cannot contact any remote address. On Windows this is proved in the real WebView by the isolation self-test: twenty kinds of attempt, nothing reaches the listeners, and the WebView's own network log shows no lookup, no connection attempt and nothing sent.
- **The system WebView runtime** is not the application's code, and not everything it does can be controlled. Measured in Phase 3 on Windows: Microsoft's WebView2 runtime keeps a connection of its own to a Microsoft server while the window is open. It ends when the window closes. The application's own process makes no connection. The measurements are in `reports/phase-3.md`; the owner's decision is D18 in `roadmap.md`: accepted and disclosed now, with operating-system isolation of the interface process to be investigated at Phase 7.

## 13. Out of scope

- Protection from other software running as the same user.
- Antivirus functionality. The app marks files with their origin so the operating system's own protections apply.
- Anonymity. Downloads are made from the user's own address unless they configure a proxy.

## 14. Security tests (Phase 11 exit criteria)

| Area | Tests |
|---|---|
| URL policy | Table tests for schemes, encodings, literal addresses, IPv6 forms, redirects to each blocked class |
| File names | Table tests plus fuzzing of the sanitiser and the `Content-Disposition` parser |
| Paths | Traversal attempts, links planted in the destination, reserved names, long paths, on each OS |
| IPC | Connection attempt as another user (where CI allows), oversized frames, methods outside the role, missing handshake, flooding |
| Bridge | Fuzzed frames, oversized messages, unknown extension id, rate limit |
| TLS | Self-signed, expired and wrong-host certificates against a local test server. In place since Phase 4A, with a certificate from an unknown authority as a fourth case, and a test that nothing is contacted while a certificate is checked |
| Secrets | Database inspected for plaintext after captured-cookie downloads |
| Tools | Option injection through URLs and names; refusal of playlist-style local inputs |
| Dependencies | Audit jobs green; licences within policy |
| Privacy | The four layers in `architecture.md` §18.3: compiler and lint restrictions; dependency-graph rules; audit of the networking functions each built program imports; runtime tests (method check at the test server, connection log, no-route and sandboxed runs, canary values, page isolation self-test, idle silence, database content scan, data-folder growth). Also: database and logs free of plaintext credentials and outside any synchronised folder |
