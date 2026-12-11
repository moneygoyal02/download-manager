# Phase 5A Plan — Local persistence, and the engine behind the protocol

| | |
|---|---|
| Status | **Approved by the owner on 2026-12-04**, in full, all thirteen steps together, including the thirteen differences of section 2.7, with the answers recorded in section 14 (decisions D50 to D56 of `roadmap.md`). **Delivered on 2026-12-11** (`reports/phase-5a.md`), verified on Windows only; what was decided on the way and what did not go as the plan says is in section 15 |
| Revision | 3 (2026-12-11): the phase delivered; what was decided while it was built and what did not go as the plan says (section 15). Sections 1 to 13 are the plan as it was presented and approved, unchanged but for one pronoun in section 12. Revision 2 (2026-12-04): the owner's answers recorded in section 14. Revision 1 (2026-12-04): the plan as presented |
| Builds on | `roadmap.md` §4 (row 5A), D31, D32 and D49; `api.md` §1; `database.md`; `security.md` §8; `download-engine.md` §2, §3, §11, §15 and §16; `architecture.md` §3, §4, §13 and §18; `reports/phase-4c.md`; `reports/phase-4d.md` |

## 1. Scope, conditions and order

### 1.1 What Phase 5A builds

Until now the engine is reached by one program, the harness, which calls it directly. After this phase it is reached through the protocol, inside `service-host`, and everything about a download that should outlive the program does.

- **The engine behind the protocol.** `service-host` holds the engine and the database together (D31). The methods `downloads.probe`, `.add`, `.add_batch`, `.list`, `.get`, `.start`, `.pause`, `.resume`, `.stop`, `.remove`, `.update`, `.resolve`, `.refresh_url` and `.compute_digest`, `engine.set_mode` and `engine.shutdown`, and the events `download.added`, `.updated`, `.removed`, `.progress`, `attention.required` and `engine.mode_changed` (`api.md` §1.6 and §1.7).
- **A download that waits for the user can be answered** (`downloads.resolve`), each kind of wait in its own ways, and an address that has expired can be replaced without losing what was fetched (`downloads.refresh_url`).
- **The rest of the record:** the history of each download (`events`), with its retention; lists by filter, sort and search, answered from indexes; a daily snapshot of the database; start-up after an unclean end, as a service.
- **Credentials that outlive the program:** a user and a password written into an address or given for a server, and the proxy's, stored encrypted, with the key kept by the operating system for the user (`security.md` §8).
- **Digests a server states for a file** (D32): `Repr-Digest`, `Digest`, `Content-MD5` and the checksum headers of storage providers, and the text of a checksum file the user supplies.
- **The engine inside the desktop program.** From this phase on `dlm-desktop` contains the engine and its networking code. Its dependency lists and its import baseline are reviewed anew. The interface does not use the engine yet: that is 5B.

### 1.2 What it does not build

| Not in 5A | Where |
|---|---|
| The download list, the Add dialogs, prompts and notifications in the interface; `downloads.open`; the event `notify` | 5B |
| Queues with names, their limits and order, schedules, categories, speed limits, file-name templates | 6 |
| The engine as a process of its own, the endpoint other programs connect to, the `dlm` command-line client (Decision C) | 7 |
| Cookies and authorisation headers captured in a browser | 7 |
| The credential store on macOS and on Linux (Decision A) | When each system is brought up; until then secrets are kept in memory there, as `security.md` §8 allows |
| Fetching a checksum file from a server: the engine reads the text the user supplies and asks no server for one | 5B, as an action of the Add dialog |
| Moving a partial download to another folder | 6, with categories and their folders |
| The tables of later phases: `categories`, `queues`, `queue_items`, `schedules`, `schedule_queues`, `media_metadata`, `playlists`, `playlist_items`, `media_jobs` | The phases that write them (section 2.7, item 1) |

### 1.3 Conditions and order

- The owner's standing conditions hold as in every phase: nothing is installed, nothing needs elevation, no system setting is changed; privacy is kept by construction and shown by tests that run; only what was run is reported.
- Windows is where this phase is built and verified. The Windows job of the workflow passes since the run of `b429d2e`; Linux and macOS count as verified for this phase only when their jobs have passed with it.
- The desktop program is not touched before step 11. I ask the owner to close a running `dlm-desktop` when that step begins, and never end one myself.
- The disk writes of every run are counted from the first run on, by the rule of Decision E.
- The engine comes first: no interface work, and nothing of 5B, before this phase is delivered.

## 2. Decisions for the owner

### 2.1 Decision A — where the key of the stored credentials is kept

Stored credentials are encrypted in the database under one random key of 256 bits (`security.md` §8). The question is where that key is kept so that only this user of this machine can use it. The approved document names "the OS credential store (Windows Credential Manager, macOS Keychain, Linux Secret Service)".

- **Option 1 (recommended): on Windows, the key is sealed by Windows for this user and kept as a file in the data folder.** Windows' data protection (`CryptProtectData`, `CryptUnprotectData`) is what its Credential Manager itself is built on: the sealed key can be opened by programs that run as this user on this machine, and is useless in a copy of the folder on another machine or to another user. It needs three calls in the one file that may hold `unsafe` code (with `LocalFree`, which returns what the two hand out), which makes nine there. Nothing is written outside the application's own folder, where the name of the product is still a placeholder (D2): an entry in the Credential Manager would carry that placeholder into the user's own list of credentials. macOS and Linux keep secrets in memory in this phase and say so; their stores come when each system is brought up.
- **Option 2: the Credential Manager, as the approved text has it.** Four calls (`CredWriteW`, `CredReadW`, `CredDeleteW`, `CredFree`), ten in the file. The user sees an entry with the placeholder name in "Windows Credentials" and can remove it there; it has to be renamed when the product is named. The protection is the same.
- **Option 3: the crate `keyring` 4.2.0** (MIT OR Apache-2.0) on all three systems. No call of our own; one more crate with its own `unsafe` code to review, and on Linux a D-Bus client in the engine's list of dependencies, which the engine has kept free of such libraries.

What every option shares: with no usable store, secrets are held in memory only, nothing is written in plain text, and after a restart a download that needs them waits and asks (`credentials`), as today.

### 2.2 Decision B — how many downloads run at once

The mode table gives a ceiling on active downloads: 1, 3 and 5 (`download-engine.md` §16). With the plan of Phase 4B it was placed in Phase 6, with the queues (D29). A service needs the rule earlier.

- **Option 1 (recommended): the ceiling is enforced in this phase, by plain order.** A download that is added or started is `queued` until a place is free; places are given by priority and then in the order of asking. `paused`, `stopped` and waiting downloads hold no place. Queues with names, their own limits and their order stay in Phase 6 and take this rule over. The reasons: without a ceiling, forty downloads that are added start forty at once, and the forty that were at work when the program ended start at once again after the next start; the buffer pool of the Balanced mode, sixteen blocks, keeps two for each download at work only up to eight downloads, and none for any beyond sixteen; and the measurement of this phase, a thousand small files (S5), means nothing without it.
- **Option 2: as decided, in Phase 6.** In 5A every download that is added starts at once and waits for its first connection.

### 2.3 Decision C — the protocol outside the desktop program, before Phase 7

The `dlm` command-line client was placed in 5A (`feature-spec.md` §2). A client needs a way to reach a running engine, and that way, the endpoint of Stage B, is Phase 7's. The tests of this phase need something else: the service as a program that can be ended by force.

- **Option 1 (recommended): `dlm-engine serve`, and the `dlm` client in Phase 7.** The harness gets one more command. It starts the service on a data folder and speaks the protocol on its standard input and output, one envelope a line; only the program that started it can talk to it, and it listens on nothing. The kill loop, the scripts and the measurements drive the service through it, so that what is tested is what the desktop program contains. It is the beginning of the engine process of Phase 7, which adds the endpoint. The harness keeps its commands of today, which call the engine directly: the measurements of Phases 4A to 4D depend on them.
- **Option 2: a first `dlm` client now,** which starts a service of its own for each command. It could not be used while the desktop program runs, since one data folder has one engine, and would be rebuilt in Phase 7.

### 2.4 Decision D — the digests a server states: which, and with which crates

D32 placed them here and asked this plan to name the crates. SHA-256 and SHA-512 are computed by `sha2`, which the engine uses already.

| What a server states | Algorithm | Crate |
|---|---|---|
| `Repr-Digest`, `Digest` (RFC 9530); `x-amz-checksum-sha256` | SHA-256, SHA-512 | `sha2` 0.11.3, in use |
| `Content-MD5`; `Digest: md5`; `x-goog-hash: md5`; `x-ms-blob-content-md5` | MD5 | `md-5` 0.11.0, MIT OR Apache-2.0 |
| `x-amz-checksum-sha1`; `Digest: sha` | SHA-1 | `sha1` 0.11.0, MIT OR Apache-2.0 |
| `x-goog-hash: crc32c`; `x-amz-checksum-crc32c`, `-crc32` | CRC-32C, CRC-32 | `crc` 3.4.0, MIT OR Apache-2.0 |

- **Recommended: these three crates,** all of them without `unsafe` code of ours and without a C library. `md-5` and `sha1` come from the project that makes `sha2`. For the two CRCs I propose `crc`, which computes from tables in safe Rust, and not `crc32c` 0.6.9, which is faster with the processor's own instructions and brings `unsafe` code for them: a digest is computed after the transfer, beside SHA-256, and is not what limits it. The versions and licences are what crates.io states today; the licence check of the project confirms them when they are added.
- What a digest of this kind is worth is said where it is shown: it comes from the same server as the file, so it shows that the file arrived and was stored as the server holds it, and not that the server is honest. A digest the user gave always decides. MD5, SHA-1 and the CRCs are accepted for that purpose and for no other.
- **Alternative:** SHA-256 and SHA-512 only, with no new crate. Most servers that state a digest state MD5 or a CRC, so little would be gained.

### 2.5 Decision E — disk writes: how much, and how they are counted

Phase 4D passed its line because the count was not kept while the work went on (D44, D49). This is the proposal the report promised.

- **Every run is counted when it is made.** Each run of tests, scripts, loops and measurements is started through a small script that puts it into a job of Windows and reads, when it ends, what all its programs wrote, and beside it what the volume took from every program in that time. Both numbers go into a list that is committed with the report (`docs/reports/data/phase-5a/written.csv`). The closing run of Phase 4D was counted this way.
- **The line is looked at before a run, not after a day.** Before any run that is expected to write more than 1 GiB I add its estimate to the count, and stop and ask if the sum passes the line.
- **About 50 GiB are expected, and at 65 GiB I stop and ask.** By what the programs write: the checks of thirteen steps about 18; the engine's own two test programs where a step touches the engine about 5; the measurements about 10, most of it the thousand files of S5; the kill loop of the service about 3; mistakes made on purpose and repeated runs about 5; one closing run about 6, and room for a second. What reaches the drive is more than that: in the closing run of Phase 4D the volume took 12 GiB while its programs wrote 5.2, from every program on the machine together. Both are reported; the line is held against the first, as in Phases 4C and 4D.

### 2.6 Decision F — one check against a real site, through the service

As D20, D28 and D35: one download from `https://cdimage.ubuntu.com/ubuntu-mini-iso/releases/noble/release/ubuntu-mini-iso-24.04.5-mini-iso-amd64.iso`, by hand, after the tests pass, this time through `dlm-engine serve`: added with its published SHA-256, paused through the protocol at about a third and resumed, the program ended by force at about two thirds, and the download completed by the next start without a word from me. It is the only connection to a public address in this phase besides cargo fetching the three crates of Decision D. The outcome and the connections are reported.

### 2.7 Where this plan differs from the approved documents, or settles what they left open

Approving the plan approves these. Items 3 and 4 add words to the protocol, as `proxy_setting` did.

| # | Subject | The documents say | This plan |
|---|---|---|---|
| 1 | Which tables this phase creates | `roadmap.md` §4: "Full schema". `database.md` §3.2, since Phase 4C: the tables "arrive with the phases that use them" | `events`, `download_secrets`, and the two small tables of items 2 and 5. A table that no code writes cannot be tested |
| 2 | Secrets that belong to no download | `download_secrets` has one row for each download | One more table, `engine_secrets`, of the same form, with a name in place of a download. Its first row is the proxy's user and password |
| 3 | A download that cannot go on with what it has | `download-engine.md` §15: it waits under the kind `source_changed`, "because the vocabulary has no kind of its own for it"; a kind of its own "comes with the vocabulary of 5A" | A kind `cannot_continue`: the partial file is gone, or the server's answers cannot be taken. The answer is to start over |
| 4 | A digest that does not match | §3 and §15: the download is `failed`, and the user is offered "download again, keep anyway" | It waits (`needs_attention`) under a kind `digest_mismatch`, with those two answers. The file stays a partial file until one is given; kept anyway, it is on record as kept against a mismatch |
| 5 | How a column lists the words it takes | `database.md` §3.3 and §7: a `CHECK` with the words; a new word rebuilds `downloads` and `segments` | Migration 4 rebuilds the two tables once more, for items 3 and 4, and puts the words of `attention_kind` into a table the column refers to. The database still cannot hold a word no build understands, and the next word is a row and not a rebuild |
| 6 | The ceiling on active downloads | Phase 6 (D29) | This phase, by Decision B |
| 7 | The `dlm` client | 5A (`feature-spec.md` §2; `phase-4a-plan.md`) | Phase 7, by Decision C; `dlm-engine serve` in this phase |
| 8 | The credential store | Windows Credential Manager, macOS Keychain, Linux Secret Service (`security.md` §8) | By Decision A: Windows in this phase; the other two keep secrets in memory until they are brought up |
| 9 | A permission for one download | `private_target`: a download that was captured from a page may not reach the local network, and waits | The answer "allow it for this download" is stored with the download, in a column of its own, so that it holds after a restart and for no other download |
| 10 | A change of mode while downloads are at work | "Modes change permits, not threads, so switching mode needs no restart" (§16) | The ceilings on connections and on active downloads, the controller's numbers, the rate of progress and the interval of checkpoints follow at once. A download keeps the block size it began with; the pool's cap in bytes follows as blocks come back |
| 11 | `Content-MD5` on a part of a file | Not said | Taken from an answer that carries the whole file, never from one that carries a range: servers disagree on what it covers there. A provider's checksum that is marked as made of parts is not used |
| 12 | Where a checksum file comes from | "a checksum file the user points to" (§11) | The user supplies its text, at most 64 KiB; the engine finds the line for the file. It fetches none in this phase |
| 13 | What the harness is | The one program that joins the engine to the database (`architecture.md` §4) | The join moves into `service-host`, as D31 says, and is public there; the harness uses it from there. Only `service-host` names both the engine and the database |

## 3. Installations, downloads and what is written

- **Nothing is installed.** No tool, no system component, no change of a system setting, no elevation.
- **Fetched by cargo, if Decision D is approved:** `md-5` 0.11.0, `sha1` 0.11.0 and `crc` 3.4.0, with what they depend on, which the licence check lists before anything is built on them. `ring` and `zeroize` are in the program already, for TLS; `storage` names them directly from this phase on, for the cipher of section 4.6.
- **One more feature of `windows-sys`,** by Decision A: `Win32_Security_Cryptography` for option 1, or `Win32_Security_Credentials` for option 2.
- **Written by the work on this phase:** only below `target`, where the tests and the scripts keep their files, as the project's rule has it. The one real download of Decision F goes there too. No folder on the second volume is needed in this phase.
- **Written into the user's own data folder by a build of this phase,** when it is run: the database as before, with it a folder of at most three snapshots, and, once a credential is stored, the sealed key (option 1) or an entry in the Credential Manager (option 2). The tests use data folders of their own and never the user's.
- **Disk writes:** by Decision E.

## 4. Design

### 4.1 Where things live

- `service-host` depends on `download-engine` from this phase on, and is the only crate that knows both the engine and the database (`architecture.md` §4, rule 4). The piece that turns the engine's records into rows moves there from the harness, unchanged.
- A new part of `service-host`, the download service, is what `download-engine.md` §2 calls the engine service: it owns the downloads that are at work, decides which may start, takes the commands, and sends the events. It is one task, like the router beside it, so that everything that happens to a download happens in one order.
- A command that waits for a server, a preflight or a digest of a large file, does not hold that task up: it runs beside it and answers when it is done. Answers carry the number of their request, so their order does not matter.
- The service keeps the runtime it has had since Phase 3: its own, with at most four threads. The engine was measured on one thread in the harness; what four cost in memory is measured here (section 9), and the number is lowered if the ceiling does not hold.
- `storage` learns the rest of its tables and seals the secrets. It still takes typed values only, and still depends on no crate that handles the content of a file.
- `platform-services` learns to keep the key (Decision A), behind one interface that also has the form "there is no store here".
- `network-manager` reads the digests a server states, as it reads every other header. `segment-manager` computes them where it computes SHA-256 today: after the transfer, on a thread that may block, in one pass over the file for all of them.

### 4.2 A download behind the protocol

| Method | What it does in this phase |
|---|---|
| `downloads.probe` | The preflight of Phase 4A: name, size, type and whether ranges are offered, as the server states them. Advisory |
| `downloads.add`, `.add_batch` | Checks the address by the rules for the role that asks, puts the download on record, and starts or queues it; options: folder, file name, digest or the text of a checksum file, conflict policy, referrer, size cap, connections, priority, user and password for the server, start paused. An address that is on record already is refused with the number of that download unless the caller says "again". A batch can be checked without being added |
| `downloads.list` | A window of rows by state, text and sort key, and the count of all that match |
| `downloads.get` | One download: its record, the parts of its file that are on the disk, its integrity, and its last events |
| `downloads.start`, `.pause`, `.resume`, `.stop` | For one or many. Pause and stop are what the engine has had since Phase 4C; start and resume queue the download, and it goes on when a place is free |
| `downloads.remove` | Removes the record, and with it the partial file of a download that is not complete. The file of a completed download is deleted only when the caller says so in so many words, by the path on record and no other, and never through a link |
| `downloads.update` | Priority, connections, conflict policy, digest; name and folder while nothing of the file is on the disk |
| `downloads.resolve`, `.refresh_url` | Section 4.5 |
| `downloads.compute_digest` | The digest of a completed file, on request. It is shown as a computed value, not as a verification |
| `engine.set_mode` | Section 2.7, item 10 |
| `engine.shutdown` | `pause_all`: every download at work is ended in order and queued again, the records are brought up to date, the database is closed. `when_idle`: the same, once nothing is at work or queued |

- **States.** They are the ones of `download-engine.md` §3. `queued` means what it says there: waiting for a place (Decision B). A download that waits for its next attempt keeps its place; one that is paused, stopped, waiting for the user, failed or complete has none.
- **After a start.** Downloads that were at work when the program ended are `queued` again, marked as not stopped in order, as `storage` does it since Phase 4C; then places are given as always. A database that was not closed is checked before it is used; one that fails the check is moved aside, and `engine.info` and an event say so.
- **Events.** `download.added`, `.updated` and `.removed` carry the row as `downloads.list` gives it. `download.progress` carries the compact rows of `api.md` §1.7 for the downloads whose numbers changed, at most four times a second, two in Economy, and is not made at all while no session asks for it. `attention.required` names the download, the kind and what can be answered.

### 4.3 What is written, and when

- **A change of state is one transaction: the new state and a row of `events`** (`database.md` §5), written with full durability. Until now it wrote the state alone. Rows are also written when a download is added, taken up, started over, answered, given a new address, and verified.
- **A row of `events` holds no secret and no query string.** Its details are a small JSON value of typed fields, at most 16 KiB; addresses are stored without what follows the question mark.
- **Checkpoints stay what they are:** one transaction for all downloads at work, every ten seconds, thirty in Economy, after the files are on the disk.
- **Retention.** At a start, `events` is cut to an age and a count the settings give, thirty days and 10,000 rows unless changed. Records of downloads are removed by the user only.
- **Snapshots.** At a start, at most once a day, the database is copied with `VACUUM INTO` into a folder beside it, and the three newest copies are kept. A snapshot holds what the database holds: metadata, and secrets only in their sealed form. It leaves the data folder under no circumstances.
- **At the end,** the write-ahead log is taken in and cut, as since Phase 3.

### 4.4 Lists

- A window is asked for by offset and length, at most 500 rows, with a state or a group of states, a text that file name and address are searched for, and one of a few sort keys: added, name, size, state, completed.
- It is answered from the read-only connection, through an index for the sort key, so that the cost of a window does not grow with the history in front of it.
- The text search is a substring match without an index (`database.md` §6). Whether that holds at 100,000 records is measured in this phase (S12, the engine's side), and the numbers decide which indexes there are.

### 4.5 Waiting for the user

| Kind | What `downloads.resolve` can answer |
|---|---|
| `url_expired` | Try the address again; or a new address, with `downloads.refresh_url` |
| `credentials` | A user and a password for the server. For a proxy that wants a sign-in the answer is the engine's setting, and every download that waits for it is queued again |
| `file_exists` | Rename, overwrite, or skip |
| `disk_full` | Try again, when there is room |
| `source_changed` | Start over |
| `private_target` | Allow it for this download (section 2.7, item 9) |
| `proxy_setting` | Try again, after the setting has been changed |
| `cannot_continue` | Start over |
| `digest_mismatch` | Download again, or keep anyway |

- Every answer is checked against the kind the download waits under, and an answer that does not belong to it is refused. Removing the download is always possible.
- **A new address** has to pass the rules for an address the user typed. What was fetched is kept only if the file there is shown to be the same one: the same size, and either an equal strong validator or an equal overlap with what is on the disk, exactly as a download is taken up (`download-engine.md` §10). If that cannot be shown, the user is asked whether to start over from the new address.
- Whether a changed source starts over by itself or asks first becomes a setting, as §10 has it.

### 4.6 Secrets

- **What is a secret in this phase:** a user and a password that were written into an address or given for a server, and the proxy's. They are taken out of the address before it is put on record, as since Phase 4A.
- **The key** is 256 bits from the system's generator, made when the first secret is to be stored, kept by Decision A, and held in memory in a value that does not print and is wiped when it is let go.
- **The cipher** is AES-256-GCM as `ring` provides it, the library that already does the cryptography of TLS in this program. Every sealing has a fresh random nonce. The table and the row a secret belongs to are part of what is authenticated, so a sealed value that is moved to another row does not open.
- **Where.** A sealed secret is a row of `download_secrets` or `engine_secrets`: a nonce and at most 64 KiB of sealed bytes, the only binary columns of the database. Sealing and opening happen in `storage`, which is handed the key when the database is opened and typed fields when a secret is stored. No other table, no event, no log, no answer of the protocol and no setting holds a secret: `downloads.get` and `settings.get` say that one is stored, never what it is.
- **When it goes.** With the download, when it is completed or removed; the proxy's, when the proxy is changed or removed.
- **Without a key:** where there is no store, or the key cannot be opened any more, nothing is stored and nothing is written in plain text. Secrets live in memory for the run; sealed rows that cannot be opened are removed; the downloads they belonged to wait under `credentials`; and `engine.info` says that credentials are not kept on this system.

### 4.7 Digests a server states

- `network-manager` reads the headers of Decision D into typed values: an algorithm and its bytes. A value that is malformed, of an algorithm that is not on the list, or of the wrong length is left out and noted.
- A download has at most one reference digest. The user's wins; then the strongest a server stated. The record says which it was and where it came from (a column of three words beside `expected_digest`).
- The verifying pass computes what is needed in one reading of the file and compares. Equal: `hash_verified`. Not equal: section 2.7, item 4.
- Nothing changes for a download without a reference digest: it is `size_verified` or `unverified` as today, and its file is not read a second time.

### 4.8 Settings of the engine

`settings.get` and `settings.set` learn the settings this phase gives an effect, each typed and validated: the mode; the folder downloads go to; the way of the connections (follow the system, none, or a named proxy with its list of exceptions; the proxy's user and password are written through the same method and never read back); whether a changed source starts over or asks; a lower ceiling on active downloads and on the connections of a download; how long and how many events are kept; whether snapshots are made. A setting that has no effect yet is not added.

### 4.9 The engine inside the desktop program

- Nothing changes in the shell's own code but what `service-host` brings with it; the interface is as it was, except that its diagnostics panel reports an engine.
- The program now links the HTTP and TLS libraries. The list of network-capable libraries in the shell and the import baseline of `dlm-desktop.exe` change, and both are reviewed entry by entry before they are recorded, as the roadmap asks. The import audit gets a section for the functions of Decision A.
- What has to stay true is tested again on the built program: the page cannot reach the network (the isolation self-test, unchanged); the program's own process opens no socket and listens on nothing while no download runs (the idle measurement of Phase 3, repeated); and the WebView's own connection is what it was (D18).

### 4.10 `dlm-engine serve`

By Decision C. `dlm-engine serve --data-dir <folder>` starts the service on that folder and holds its lock; a second one on the same folder ends at once. It reads one request envelope a line from its standard input and writes answers and events, one a line, to its standard output. The end of its input is `engine.shutdown` with `pause_all`. It has the role `cli`, opens connections only for the downloads it is given, and listens on nothing.

## 5. Work breakdown

Thirteen steps. Each ends with the format check, the lints, the tests of what it touched and a commit; the whole workspace is tested where a step changes a crate that others build on. Every run is counted (Decision E).

| Step | What | Shown by |
|---|---|---|
| 1 | The join moves from the harness into `service-host`. Nothing behaves differently | Every test and script of the harness as it is; the architecture check, with the new rule of section 2.7, item 13 |
| 2 | Migration 4: `events`, `download_secrets`, `engine_secrets`, the table of words, the two new kinds, the columns of sections 2.7 (item 9) and 4.7. A state is written with its event. Retention | A database of each earlier version, filled in every column, migrated and compared row by row; the schema test of `database.md` §3.1; a state and its event are there together or not at all |
| 3 | Lists: the window query, its indexes, the read-only connection in use | Property tests against a plain sort and filter in memory; 100,000 generated records |
| 4 | The words of the protocol: parameters, results and events of this phase as types, and their TypeScript | The wire-format tests; the generated types are current |
| 5 | The download service: add, get, start, pause, resume, stop, remove, update; places (Decision B); events and progress; start-up; `engine.shutdown`; `engine.set_mode`; `downloads.probe` | Tests through the in-process client against the test server, with a hash check wherever a file is completed; the ceiling is never passed; nothing is serialised without a subscriber |
| 6 | Waiting for the user: `downloads.resolve` for every kind, `downloads.refresh_url`, the two new kinds in the engine | One test for each kind and each answer, and for each answer that does not belong |
| 7 | Secrets: the key and its keeping (Decision A), the cipher, the two tables, the credentials of a server and of the proxy across a restart, what goes when | Section 8, checks 2 to 4; a restart in the middle; a key that is gone |
| 8 | The settings of the engine | Each setting has its effect and its refusal; none holds a secret |
| 9 | Digests a server states: the headers, the text of a checksum file, the pass that computes them, `downloads.compute_digest`. The three crates are added here | Known answers for every algorithm; each header in its good and its malformed forms; a server whose digest is wrong |
| 10 | Snapshots; the check of a database that was not closed, as the service reports it; what is kept and what is cut | A snapshot opens and equals the database; three are kept; a damaged database is moved aside and said so |
| 11 | The engine inside the desktop program: its lists and its import baseline reviewed and recorded; the diagnostics panel | The smoke test and the isolation self-test on the rebuilt program; the idle measurement; the audit |
| 12 | `dlm-engine serve` (Decision C); the kill loop's round for the service; the harness script and the socket watch with their parts for it | Round H: the service is ended by force while several downloads run under the ceiling, and every state and every file is right after the next start |
| 13 | Measurements; the real download (Decision F); documents; the closing run; the report | Sections 9 and 10 |

The workflow gets a step for each new script, and round H joins the job that is started by hand. What they show on the runners is the owner's to read (D33).

## 6. Dependencies and licences

| Crate | Version | Licence | Used by | For |
|---|---|---|---|---|
| `md-5` | 0.11.0 | MIT OR Apache-2.0 | `segment-manager` | MD5 of a finished file, where a server stated one |
| `sha1` | 0.11.0 | MIT OR Apache-2.0 | `segment-manager` | SHA-1, the same |
| `crc` | 3.4.0 | MIT OR Apache-2.0 | `segment-manager` | CRC-32C and CRC-32, the same |
| `ring` | 0.17.14, in the program already | As accepted for TLS in Phase 4A | `storage`, newly by name | Sealing and opening secrets; the random key and nonces |
| `zeroize` | 1.9.2, in the program already | MIT OR Apache-2.0 | `storage`, `platform-services`, newly by name | Wiping the key in memory |
| `windows-sys` | 0.101.0, in use | As accepted | `platform-services` | One more feature, by Decision A |

No other crate is added. `download-engine` becomes a dependency of `service-host`, and through it of the desktop program. If a step turns out to need anything else, I stop and name it first.

## 7. Tests

- **Everything that passes today still passes:** 1,199 Rust tests, the engine's two programs through each kind of proxy, and the scripts. The kill loop of Phases 4C and 4D runs in a short form, five forced ends in each part, after the join has moved (step 1), and its round through a proxy in the closing run.
- **The service, through the in-process client:** every method of section 4.2 in its good and its refused forms; the roles; many downloads under the ceiling of each mode; a change of mode while downloads run; a restart at every state; events in the order of what happened, none lost for a client that keeps up, and a client that does not keep up loses events and nothing else.
- **Records:** migration from every earlier version; a state and its event in one transaction, shown by a writer that is cut between the two; retention; lists against a model; 100,000 records.
- **Answers:** section 4.5, kind by kind.
- **Secrets and digests:** sections 4.6 and 4.7, and section 8.
- **Round H of the kill loop:** forty forced ends of `dlm-engine serve` with four downloads on record and at most three at work. After each next start: every download is in a state it can be in, none is at work twice, no place is lost, every file that completes is the server's, and no forced end cost more than the engine promises (D37).
- **The power-cut model** of Phase 4C runs against the join in its new place.
- **Mistakes made on purpose,** each patched in, seen to fail a test, and taken out: section 8, check 9.
- **Not run by me:** Linux and macOS. They are the workflow's, and the report says what its runs showed.

## 8. Privacy checks

| # | What must hold | How it is shown |
|---|---|---|
| 1 | The desktop program with the engine inside connects to nothing by itself | Idle in each window state: no connection of its own process, no listening socket, as measured in Phase 3. The isolation self-test of the page, unchanged. The import baseline, reviewed |
| 2 | A secret is nowhere in plain text | Marked users and passwords are given in every way this phase accepts them; the database, its log, its snapshots, the program's log, every event and every answer of the protocol are searched for them after every test |
| 3 | A secret goes only where it belongs | The server's to its server and to no other host of a redirect; the proxy's to the proxy; the header table of `download-engine.md` §4.4 at every server of the tests |
| 4 | The key is nowhere but where Decision A puts it | Searched for in the same places as check 2. A sealed key that cannot be opened here counts as no key, and nothing is written in plain text then |
| 5 | The history holds no query string and no secret | Marked values in the query of an address and in a redirect are searched for in `events` |
| 6 | The database still cannot hold the content of a file | The schema test: the only binary columns are the two of the secrets, with their limits. The content scan after every test download. The growth of the database by a download, with its events, stays under a bound that step 2 measures and the tests then hold |
| 7 | A snapshot stays in the data folder | The only folder the service writes outside a download's destination is its own; a test lists what a run of the service created |
| 8 | `dlm-engine serve` speaks to its caller and to the sources of its downloads | Windows is asked for its sockets while it serves: no listening socket, no connection but those the engine records |
| 9 | Mistakes on purpose are found | A password written into an event; a secret stored in a setting; the key written to the log; a sealed value moved to another row; the ceiling on active downloads ignored; a state written without its event; a completed file deleted without the word for it |

**A limit, said in advance:** what Decision A protects against is another user, and a copy of the folder. A program that runs as this user can ask Windows to open the key, as it can read the credentials of any program of this user. `security.md` §1 names that boundary, and no option of Decision A moves it.

## 9. Measurements

Conditions are recorded with every number, and whether the machine was in use. Where it was, the report says what that does to the number.

| What | How |
|---|---|
| **S5: a thousand files of 1 MiB** through the service, in each mode | Time, processor time and peak memory of the service; what the database grows by for each download and what is written to it; that never more run at once than the ceiling |
| **S12, the engine's side: 100,000 records** | The time of a window at the start, in the middle and at the end, for each sort key, each state filter and a text search; the service's memory with that history; the size of the database; the time of a start, of the cut of old events, and of a snapshot |
| **What the service costs beside the engine** | The same download through the harness directly and through `serve`: processor time for each GiB, peak memory; with a subscriber to progress and without one |
| **The memory ceiling on the service's four threads** | 256 MiB over TLS on eight connections with the pool in full use, as in Phases 4B to 4D; and three such downloads at once |
| **The desktop program at rest, with the engine inside** | The idle measurement of Phase 3 again: memory, threads, wake-ups, sockets. Beside the numbers of Phase 3, with the caution of `reports/phase-4b.md` §6.6 about numbers of different days |
| **Digests** | MiB a second for each algorithm on this machine, alone and all at once |
| **A start after an unclean end** | From the start of the program to the first new byte of a download that was at work, with 4 and with 400 unfinished downloads on record |

Targets that bind: the ceiling on memory of D22 for the engine's part; no connection and no wake-up of the engine's own in an idle program; a window of a list within what an interface can show without a pause, which this phase measures and 5B is built on. A target that is missed is reported with its cause and is not tuned away.

## 10. Exit criteria

1. The steps of section 5 are done and committed.
2. The format check, the lints, all Rust tests, the interface checks, the architecture check and the licence check pass on Windows, on the final tree, in one closing run.
3. Every test of Phases 3 to 4D passes, unchanged in what it asserts; a test that had to change is listed with the reason.
4. Every method of section 4.2 passes its tests through the in-process client (the roadmap's criterion).
5. Every state survives a restart (the roadmap's criterion): round H of the kill loop passes, and the power-cut model against the join in its new place.
6. The migration tests pass from every earlier version.
7. S5 and the engine's side of S12 are recorded with their conditions (the roadmap's criterion), and the memory ceiling holds on the service's threads.
8. Every privacy check of section 8 passes, and each mistake of check 9 is found.
9. The desktop program's audit passes against a baseline that was reviewed with the engine in it (the roadmap's criterion); the smoke test and the isolation self-test pass on that program; `dlm-engine.exe` matches its baseline.
10. The disk writes are counted run by run, and the report holds the list.
11. The phase report is delivered, in its eight points.

## 11. Risks and stop conditions

I stop and ask, and build nothing further on it, if:

- an idle desktop program with the engine inside is seen to open a connection or to listen;
- a secret is found in plain text anywhere, by a test or otherwise, and the cause is not a mistake of a test;
- a state and its event cannot be kept in one transaction without the writer standing still for longer than a checkpoint does today;
- the memory ceiling does not hold on any number of threads the service can sensibly have;
- a list of 100,000 records cannot be answered from indexes within a time an interface can use;
- a step needs a crate, a call to the system, or a word of the protocol that this plan does not name;
- the count of the disk writes, with the next run's estimate, passes 65 GiB;
- a change to a test of an earlier phase would make it assert less.

Risks that are known and carried:

- **The engine's settings are fixed when an engine is made today.** A change of mode at work (section 2.7, item 10) means that ceilings and the pool's cap can move under running downloads. It is engine work inside step 5, with tests of its own, and the part of this phase most likely to be larger than it looks.
- **Windows' keeping of the key in tests.** The tests seal and open as the user who runs them, on this machine and on the Windows runner. A sealing that this user cannot open is produced for check 4 by one that was made with another secret, since a second user account is not something a test may create.
- **The desktop program grows.** Its size, its memory at rest and its start-up time change with the engine inside; they are measured, not predicted.
- **Linux and macOS are built blind,** as before. What this phase adds for them is small on purpose: the form "there is no store here".
- **The plan is long.** If the owner prefers, steps 9 and 10, the digests and the snapshots, can be a phase of their own after 5B; nothing else depends on them.

## 12. Commitments

- Nothing is installed, nothing is elevated, no system setting is changed. No program is started that the project's own tool does not start.
- No connection to a public address but cargo fetching the crates of section 6, and the one download of Decision F.
- The owner's `dlm-desktop` is never ended or started by me outside the two scripts that test it, and not while the owner's own runs.
- The nine old drafts stay untouched. Branding and the licence stay open (D2, D9): the key of Decision A, option 1, is why nothing with the placeholder name leaves the application's folder.
- `main` is pushed when the phase is delivered and its checks pass, or when the owner asks (D33). Never a forced push.
- Every number in the report is one that was measured, with its conditions; what was not run is said.
- Phase 5B is not begun before its plan is approved.

## 13. Documents brought into line after approval

| Document | What |
|---|---|
| `roadmap.md` | The decisions of section 2 recorded with their numbers; the rows of 5A, 6 and 7; a new revision |
| `api.md` | The methods and events of this phase as built; the new kinds; `serve` as a third way to carry the envelopes |
| `database.md` | Migration 4; the tables of words; `engine_secrets`; what a state writes; snapshots and retention as built |
| `security.md` | §8 as decided: where the key is, the cipher, what a secret is, the systems without a store |
| `download-engine.md` | §2, §3, §11, §15 and §16: the service, places, the two kinds, digests, a change of mode |
| `architecture.md` | §4: who may name the engine and the database; §18: the desktop program with the engine inside |
| `performance.md` | Where S5 and S12 were recorded |
| `feature-spec.md`, `README.md` | The `dlm` client in Phase 7; what the programs can do |

## 14. The owner's answers (2026-12-04)

The plan is approved in full: all thirteen steps together, and the thirteen differences of section 2.7.

| Decision | The owner's answer | Recorded as | What follows |
|---|---|---|---|
| A (section 2.1) | **Option 1:** the key is sealed with Windows' data protection, by `CryptProtectData`, `CryptUnprotectData` and `LocalFree` in `crates/platform-services/src/windows.rs`, nine calls there in all | D50 | `cargo xtask check-architecture` allows nine calls there, by name, and no tenth. No crate for it. macOS and Linux keep secrets in memory in this phase |
| B (section 2.2) | **Option 1:** the ceiling on active downloads is enforced in this phase, 1, 3 and 5 by mode, by priority and then in the order of asking | D51 | D29 is changed in that point. Step 5 builds it |
| C (section 2.3) | **Option 1:** `dlm-engine serve`, the protocol on standard input and output, in this phase; the `dlm` client in Phase 7 | D52 | Step 12 builds it. `feature-spec.md` and the row of Phase 7 say where the client is |
| D (section 2.4) | **Approved:** `md-5` 0.11.0, `sha1` 0.11.0 and `crc` 3.4.0 for the digests a server states | D53 | They are added in step 9, and the licence check confirms them there |
| E (section 2.5) | **Approved:** about 50 GiB expected, stop and ask at 65 GiB, counted run by run | D54 | Every run goes through the counting script from the first one on; the list is `docs/reports/data/phase-5a/written.csv` |
| F (section 2.6) | **Approved:** the Ubuntu mini ISO, paused, ended by force and completed, through `dlm-engine serve` | D55 | Made by hand in step 13, after the tests pass |
| The plan, with section 2.7 | **Approved in full** | D56 | The documents of section 13 are brought into line with what was decided, each marked as decided and not yet built |

## 15. As the phase went (2026-12-04 to 2026-12-11)

Sections 1 to 13 stand as they were approved. What follows is what the plan could not know; each point is on record in `roadmap.md` with its reasons, and the report of the phase (`reports/phase-5a.md`) has the results.

### 15.1 Decided while the phase was built

| Decision | What | Touches |
|---|---|---|
| D57 | No container for Linux tests on the development machine | Section 7 |
| D58 | WebKitGTK's HTTP library is allowed for the desktop program on Linux and for nothing else; Linux stays unsupported | Section 8, check 1 |
| D59 | What step 4 settled in the protocol: three priorities, a thousand downloads in a request, a file below $2^{53}$ bytes, `clear` | Section 4.2 |
| D60 | A mode with fewer places takes none from a download at work | Section 2.7, item 10: the plan said "at once" |
| D61, D62 | The number of a download is given once, by a fifth migration; moments are in milliseconds | Section 3: the plan named one migration |
| D63, D69 | A digest that is changed puts the question again; a download that waits for a way goes on when the settings name another | Sections 4.5 and 4.8 |
| D65, D66 | How what Windows hands out is read; what step 7 settled | Section 2.1 |
| D67 | The macOS job runs when the workflow is started by hand | Section 7 |
| D68, D70, D71, D73, D75 | What steps 8 to 12 settled on the way | Sections 4.7 to 4.10 |
| D72 | A file that is no database is moved aside also where no run left a log beside it | Section 4.3; a test of Phase 3 changed on the owner's word |
| D74 | No file names the account of the machine it was written on | Section 8 |
| D76 | The memory ceiling over TLS is measured with the harness on four threads; `serve` gets no option for a measurement | Section 9 |

### 15.2 What did not go as the plan says

- **The disk writes** (section 2.5, Decision E): about 50 GiB were expected, with a stop at 65. The phase wrote 153 GiB by the count the line is held against, that of the programs of the runs; beside it the volume took 268 GiB from every program on the machine (`reports/phase-5a.md`, section 6.11). The line was moved three times on the owner's word, to 125, 140 and 160 GiB, each time after the count and its reasons had been put to the owner (D54): a build of the host's tests writes several hundred MiB, a step was built and checked many times over, and the closing runs of thirteen steps are most of the sum.
- **The memory ceiling "on the service's four threads"** (section 9) was measured on four threads of the harness (D76), and the service's own part beside it over plain HTTP.
- **The history for S12** was generated at rest, and not downloaded: a hundred thousand downloads through the service would have written some 20 GiB to the log of the database.
- **Three tests of a host without the engine** went with that host in step 11 (D73), which the stop condition about a test that asserts less was read as not meant for.
- **The smoke test of the closing run** passed in eight of ten runs (`reports/phase-5a.md`, section 7.1).
- **Linux and macOS** were built blind, as the plan said: the workflow's jobs are what verified them, as far as steps 1 to 11 on Linux and 1 to 6 on macOS; what the run with step 12 showed had not reached me when the phase was closed.

### 15.3 Put to the owner with the report

Three things: when the list of trusted certificate authorities is set up, which every download does for itself today; how the memory ceiling is worded for the service, which has 9 to 11 MiB of its own beside the pool; and what step 13 built to measure with (`reports/phase-5a.md`, section 7.1).
