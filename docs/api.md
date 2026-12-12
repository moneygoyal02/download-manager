# Engine API and IPC Protocol

| | |
|---|---|
| Phase | 2 — Architecture (types in Phase 3, in-process use from Phase 4, IPC transport in Phase 7) |
| Status | Approved by the project owner on 2026-12-01 |
| Crates | `ipc-protocol` (types), `service-host` (router, server, and since step 12 of Phase 5A the protocol over lines), `browser-bridge` (native messaging) |

There are two protocols:

1. **Engine protocol** — between the engine and its clients (desktop shell, CLI, browser bridge).
2. **Native-messaging protocol** — between the browser extension and the bridge executable.

The engine exposes no TCP or HTTP listener of any kind. Both protocols connect processes on the same machine; neither carries anything to a remote service.

## 1. Engine protocol

### 1.1 One message format, two transports

| Stage | Transport | Used by |
|---|---|---|
| A (Phases 3–6) | In-memory channel inside the shell process | Desktop UI, through one Tauri command and one Tauri channel |
| B (Phase 7 on) | Windows named pipe / Unix domain socket | Desktop shell, CLI, browser bridge |

Both carry the same envelopes, defined once as Rust types in `ipc-protocol`. TypeScript types for the UI and the extension are generated from those Rust types, and CI fails if the generated files are stale.

Since step 12 of Phase 5A the envelopes have a third carrier, which belongs to neither stage: two streams of lines, the standard input and output of `dlm-engine serve` (section 1.10). It is for the program that starts the engine, a test or a script, and for nobody else: it has no endpoint, and nothing can connect to it.

Stage A as built. The window may call six commands of the shell, and none of Tauri's own: the five of Phase 3 and, since step 2 of Phase 5B, one that loads its page again. The capability file grants exactly these, and `cargo xtask check-architecture` compares it with the list in the shell's build script; a test of the shell holds the commands that are handed to Tauri to the same list.

| Command | Purpose |
|---|---|
| `engine_request` | Carries one request envelope to the engine and returns the response envelope, unchanged in both directions |
| `engine_subscribe` | Opens the channel on which the engine's event envelopes for this window arrive |
| `shell_frontend_ready` | The interface reports that it shows its first real state; used for the start-up timings |
| `shell_diagnostics` | Says whether this run is an isolation self-test, and on which loopback port. In an ordinary run: no |
| `shell_report_isolation` | Hands over the results of the isolation self-test. Refused in an ordinary run |
| `shell_reload` | Has the shell load the page of this window again. It takes no argument. The engine is not told, and what it is doing goes on |

Each window has its own session with the engine. The session ends when the page reloads or the window closes, so a reloaded page starts from a clean handshake: it shakes hands, subscribes and reads everything anew, and holds no subscription the page before it made. A page that kept the session would be refused its handshake, since a session shakes hands once; the end-to-end script loads the page again in the built program and holds both (`scripts\desktop-e2e.ps1`).

### 1.2 Framing (Stage B)

- A frame is a 4-byte little-endian length followed by that many bytes of UTF-8 JSON.
- Maximum frame size: 4 MiB. A larger length closes the connection.
- JSON is chosen for debuggability and schema evolution. Message rates are low by design (section 1.7), so encoding cost is not a concern; this is re-checked in Phase 10.

### 1.3 Envelopes

```json
{ "v": 1, "id": 42, "method": "downloads.add", "params": { "url": "https://example.org/file.iso" } }
```

```json
{ "v": 1, "id": 42, "ok": true, "result": { "id": 17 } }
```

```json
{ "v": 1, "id": 42, "ok": false,
  "error": { "code": "url_invalid", "message": "Only http and https URLs are accepted", "retryable": false } }
```

```json
{ "v": 1, "event": "download.updated", "data": { "id": 17, "status": "downloading" } }
```

- `id` is chosen by the client and echoed in the response. Events have no `id`.
- Unknown fields in requests are rejected. Unknown fields in responses and events are ignored by clients, so the engine can add fields without a version bump.
- The order of keys inside a JSON object carries no meaning. Neither side may depend on it.
- Integers (ids, sizes, offsets, timestamps) are always below $2^{53}$, so they are exact as JavaScript numbers. The engine refuses a file size at or above that bound.

### 1.4 Handshake and versioning

The first request on a connection must be `engine.hello`:

```json
{ "v": 1, "id": 1, "method": "engine.hello",
  "params": { "protocols": [1], "client": { "role": "ui", "name": "dlm-desktop", "version": "0.1.0" } } }
```

```json
{ "v": 1, "id": 1, "ok": true,
  "result": { "protocol": 1, "engine_version": "0.1.0", "role": "ui",
              "capabilities": ["segmented", "queues", "scheduler", "media"] } }
```

- The engine picks the highest protocol version both sides support, or refuses with `protocol_unsupported`.
- Any other request that arrives before the handshake is refused with `handshake_required`.
- `capabilities` lists what this engine build actually implements on this platform. The UI disables anything missing and says why; it never simulates a missing feature.
- A breaking change increments the protocol number. The shell replaces an engine it cannot talk to (see `architecture.md` §3.5).

### 1.5 Roles

| Role | Granted to | Allowed methods |
|---|---|---|
| `ui` | Desktop shell | All |
| `cli` | Command-line tool | All |
| `browser` | Bridge executable | `engine.hello`, `bridge.capture`, `bridge.add_urls`, `bridge.status` |

A client can only request a role; the engine enforces the method list for it. The bridge always requests `browser` and builds its own requests from validated fields, so extension input is never forwarded verbatim. Operating-system access control on the endpoint is the primary boundary (see `security.md` §6).

A way to the engine that says who is at its other end gives one role and no other (built in step 12 of Phase 5A; docs/roadmap.md, D75). The session of such a way asks for that role in its `engine.hello`, as every client says which role it takes itself for, and one that asks for another is refused with `bad_request`; it has no role then and may ask again. The lines of `dlm-engine serve` are such a way: whoever speaks there is the program that started the engine, and has the role `cli` (section 1.10). The channel inside the desktop program is not: its sessions have the role they ask for, as before. The endpoint of Phase 7 will say which role each of its clients has by the same means.

### 1.6 Methods

| Method | Purpose | Phase |
|---|---|---|
| `engine.hello` | Handshake | 3 |
| `engine.info` | Version, mode, capabilities, paths | 3 |
| `engine.set_mode` | Economy, Balanced, Performance | 4 |
| `engine.shutdown` | Checkpoint and exit; `mode`: `pause_all` or `when_idle` | 5 |
| `settings.get`, `settings.set` | Typed, validated settings | 3; those of the engine, 5 |
| `downloads.probe` | Preflight for the Add dialog (advisory) | 4 |
| `downloads.add`, `downloads.add_batch` | Create downloads; options: file name, folder, category, queue, connections, limit, digest, start paused | 4 |
| `downloads.list` | Window of rows by filter, sort and search | 5 |
| `downloads.counts` | How many downloads are on record in each state, and in all (added with Phase 5B; section 1.11) | 5 |
| `downloads.get` | One download with segments, integrity and recent events | 4 |
| `downloads.start`, `.pause`, `.resume`, `.stop` | Lifecycle, for one or many ids | 4 |
| `downloads.remove` | Remove records; `delete_file` must be explicit | 5 |
| `downloads.update` | Change options, category, queue | 5 |
| `downloads.resolve` | Answer a `needs_attention` prompt | 5 |
| `downloads.refresh_url` | Supply a new address for an existing partial download | 5 |
| `downloads.compute_digest` | On-demand hash of a completed file | 5 |
| `queues.list`, `.create`, `.update`, `.delete`, `.reorder`, `.start`, `.stop` | Queue management | 6 |
| `schedules.list`, `.create`, `.update`, `.delete` | Scheduler | 6 |
| `categories.list`, `.create`, `.update`, `.delete` | Categories | 6 |
| `limits.set` | Global, queue and download speed limits | 6 |
| `stats.get` | One sample of the resource monitor | 10 |
| `events.subscribe`, `events.unsubscribe` | Topics: `downloads`, `progress`, `queues`, `stats`, `media` | 4 |
| `media.probe`, `media.playlist` | Metadata and available formats from a media source | 8 |
| `media.enqueue` | Queue selected formats or playlist items | 8 |
| `media.convert`, `media.jobs.list`, `media.jobs.cancel` | User-requested processing | 9 |
| `tools.status`, `tools.install`, `tools.update` | External tools (yt-dlp, FFmpeg, JS runtime) | 8 |
| `bridge.capture`, `bridge.add_urls`, `bridge.status` | Browser hand-off | 7 |

Parameters and results are specified as Rust types when each method is implemented; this table fixes the surface and its order of delivery. Phase numbers follow `roadmap.md` §4; a bare 4 or 5 means the first part of that phase in which the method is needed.

Decided on 2026-12-03 (`roadmap.md`, D31): the methods marked 4 above, `engine.set_mode`, `downloads.probe`, `downloads.add` and `.add_batch`, `downloads.get`, `downloads.start`, `.pause`, `.resume` and `.stop`, and the events that go with them, arrive in 5A, when the engine moves into `service-host`. Until then the harness `dlm-engine` calls the engine directly; from Phase 4C on with stored records.

Decided on 2026-12-04 with the plan of Phase 5A (`phase-5a-plan.md`; `roadmap.md`, D50 to D56), and built as types in step 4 of that phase (section 1.9); the service that answers them is step 5: Phase 5A builds every method marked 4 or 5 above but `downloads.open`, which arrives in 5B with the list that has something to open, as does the event `notify`. `downloads.add_batch` can check a batch without adding it. A download can wait under two more kinds, `cannot_continue` (what is on the disk cannot be continued; the answer is to start over) and `digest_mismatch` (download again, or keep anyway). The envelopes get a third carrier beside the two of section 1.1: `dlm-engine serve` reads requests from its standard input and writes answers and events to its standard output, one envelope a line, for the program that started it and for nobody else (D52). The `dlm` command-line client is built in Phase 7, with the endpoint it needs.

Decided on 2026-12-11 with the plan of Phase 5B (`phase-5b-plan.md`; `roadmap.md`, D79 to D85), which changes the paragraph above in two points. **`downloads.open` is no method of the engine** (D81). Opening a file or its folder is a command of the desktop shell, which takes the number of a download and never a path, reads the record from the engine, and asks before it opens a file that runs (`security.md` §10). It is built in step 8 of that phase, and its row is gone from the table above: the engine's programs go on importing nothing that starts a program. **The event `notify` waits for Phase 12** (D82), with the notifications of the system and the installer they need. One method joins the table, `downloads.counts`, and with it come an event, a kind of entry of the history, two fields of the detail of a download, one of `engine.info` and a part of the settings. Step 1 of the phase built them: section 1.11.

### 1.7 Events

| Event | Sent when | Rate |
|---|---|---|
| `download.added`, `download.updated`, `download.removed` | State or metadata changes | Per change |
| `download.progress` | Bytes arrived on subscribed, active downloads | At most 4 per second (2 in Economy), all downloads in one message |
| `attention.required` | A download needs a decision | Per occurrence |
| `queue.updated`, `schedule.fired` | Queue or scheduler changes | Per change |
| `media.job.updated` | Media job stage or progress | At most 2 per second |
| `engine.stats` | Resource monitor is open | 1 per second |
| `engine.mode_changed` | Mode switched | Per change |
| `engine.database_moved_aside` | A session begins to follow `downloads`, in a run of the engine whose start moved its database aside (step 10 of Phase 5A; section 1.9) | Once for each time it begins |
| `events.lost` | A session did not read as fast as its events came, and the engine dropped some of them: sent to that session, under no topic, when its queue has room again (step 1 of Phase 5B; section 1.11) | Once for each time it fell behind |
| `notify` | Something worth an OS notification. Not built: it waits for Phase 12, with the notifications of the system (`roadmap.md`, D82) | Per occurrence |

Progress is sent as compact rows of `[id, bytes_done, bytes_per_second, connections]`, only for downloads that changed:

```json
{ "v": 1, "event": "download.progress",
  "data": { "t": 1796124537000, "rows": [[17, 104857600, 5242880, 4], [18, 2097152, 0, 1]] } }
```

- The values are the engine's own counters. The UI displays them as received and does not interpolate.
- With no `progress` subscriber the engine does no progress serialisation at all. The UI unsubscribes when its window is hidden or minimised.

As built in step 4 of Phase 5A, the topics are three: `settings` (since Phase 3), `downloads` and `progress`. `download.added`, `.updated` and `.removed` and `attention.required` are sent under `downloads`, `download.progress` under `progress`, and `engine.mode_changed` under `settings`, beside `settings.changed`: the mode is a setting of the engine. Since step 10 there is a sixth event of the engine with downloads, `engine.database_moved_aside`, under `downloads`: what went with a database that was moved aside is the list of the downloads. What each event carries is in section 1.9.

Since step 1 of Phase 5B one event is sent under no topic at all: `events.lost`. A session whose queue was full is told how many events were dropped for it, in the place in the order where they would have stood, whatever it follows; what it shows may be out of date from there on, so it reads again. What it carries and how its place is kept is in section 1.11.

### 1.8 Errors

`error.code` is a stable string; `message` is English text for logs, and the UI maps codes to its own wording.

| Group | Codes |
|---|---|
| Protocol | `protocol_unsupported`, `handshake_required`, `bad_request`, `unknown_method`, `forbidden_for_role`, `rate_limited`, `too_large` |
| Engine state | `engine_unavailable`: the engine is not running or is shutting down. Marked retryable |
| Input | `url_invalid`, `url_blocked`, `path_invalid`, `not_found`, `conflict` |
| Capability | `unsupported`, `unsupported_on_platform`, `tool_missing` |
| Transfer | The codes in `download-engine.md` §15, including the ones added there for Phase 4A: `redirect_limit`, `redirect_invalid`, `encoding_unsupported`, `http_error`, `size_limit`; and the one added for Phase 4D: `proxy_setting` |
| Internal | `internal` (with a correlation id that appears in the log) |

Phase 3 implements `protocol_unsupported`, `handshake_required`, `bad_request`, `unknown_method`, `forbidden_for_role`, `engine_unavailable` and `internal`. The others arrive with the features that need them. Phase 4A adds the transfer codes and `url_invalid`, `url_blocked` and `path_invalid` as types; no method uses them on the wire before Phase 5A (this read "Phase 4C" until decision D31 of 2026-12-03). As built, Phase 4A also defines the vocabulary those methods will carry, in `crates/ipc-protocol/src/downloads.rs` and generated into `packages/protocol`: the download states of `download-engine.md` §3, what a download in `needs_attention` is waiting for (`url_expired`, `credentials`, `file_exists`, `disk_full`, `source_changed`, `private_target`), range support, identity strength, the conflict policies and the integrity levels. The harness prints these same names. Phase 4D adds a seventh thing a download can wait for, `proxy_setting`: the engine follows the system's proxy setting, and that setting cannot be followed (`roadmap.md`, D42, D47 and D48). It adds a transfer code of the same name, which the owner confirmed with the report of the phase.

Step 4 of Phase 5A adds three codes of the table above, with the methods that need them: `not_found` (no download of that number is on record), `conflict` (what was asked for does not go with what is on record: the address is one a download already has, or the download is not in a state in which that can be done to it) and `unsupported` (the method is one of the protocol, and this engine build does not serve it). An error body can now point to a download, in a field `download` that is left out everywhere else: an address that is on record already is refused as a `conflict` that names the download which has it. `rate_limited`, `too_large`, `unsupported_on_platform` and `tool_missing` still wait for what needs them.

### 1.9 The messages of Phase 5A, as built

Built in step 4 of Phase 5A as types of `crates/ipc-protocol` (`downloads.rs`, `records.rs`, `adding.rs`, `commands.rs`, `events.rs`, `limits.rs`), with their TypeScript generated into `packages/protocol`. What each message is on the wire is pinned to the character by the tests of that crate (`tests/download_messages.rs`, `tests/wire_format.rs`), and `packages/protocol/src/wire-samples.ts` holds the same messages against the generated types, so that the type checker fails if the two disagree.

**Words first, service second.** Step 4 defined what is said; the service that does it is step 5 (`crates/service-host/src/downloads`), and what it does with each message is at the end of this section ("The service, as built in step 5"). It is part of every host since step 11, when the desktop program got the download engine. Until then a host could be built without it, as the desktop program was: such a host answered each of the sixteen methods of this section with `unsupported`, after it had judged the handshake, the parameters and the role as for every method; it refused a subscription to `downloads` and to `progress` in the same word; and it listed none of this among its capabilities. That build is gone, and no engine built from this repository answers in that way any more. The protocol keeps what made it possible: the capability list, by which a client learns what an engine serves, the code `unsupported`, and the fields that an engine which runs no downloads leaves out (`mode` and `credentials_kept` in `engine.info`, `engine` in the settings), so a client has to take an engine that says less than this one. What every method is held to before the service is asked is tested for all sixteen: refused before the handshake, refused to a role that may not call it, and its parameters judged before anything is done. Every method of this section is served: `downloads.resolve` and `downloads.refresh_url` since step 6 ("Answers and new addresses, as built in step 6"), and `downloads.compute_digest` since step 9 ("Digests, as built in step 9"), both at the end of this section. Until step 9 that last one was refused as `unsupported`.

**What holds for every message**

- Unknown fields in a request are rejected, at every depth: in the options of a download, in credentials, in an answer, in a change to the settings and in the proxy it names.
- What may be absent is left out. Neither side sends `null`, and to the engine a field of a request that is `null` says what a field that is left out says: nothing. What a request takes away from a download it names (`clear`, below).
- Every whole number is at most $2^{53}-1$, and a request with a larger one is refused. The generated declarations say `number` throughout; generating them fails if one would say `bigint`, or would declare a field as `null`.
- A request is held to the limits of the table below before anything is done with it. One beyond a limit is a `bad_request` whose text names the field and the limit.
- **A refusal repeats nothing of the request it refuses.** A request can be wrong by having a secret in the wrong place, and a refusal goes back to a client that may write it to a log. Of what the decoder says about parameters it does not take, the kind of the mistake and what was expected are passed on, which are names of the protocol; the value, the word or the field that was sent is not. This holds for the methods of Phase 3 too, from this step on.
- A decoded request does not print what it carries of addresses and secrets: its debug form shows no address, no referrer, no text of a checksum file, no user and no password. An address can hold a user, a password and the secret of a signed link.

| Limit | Value |
|---|---|
| Rows in one window of a list | 500 |
| Text a list is searched for | 1 KiB |
| Downloads named by one request; addresses in one batch | 1,000 |
| Entries of its history a download is asked for | 200; 20 where the request does not say |
| Text of a checksum file | 64 KiB |
| File name; folder; referrer; digest as written | 255 bytes; 32 KiB; 16 KiB; 1 KiB: what the record of a download takes (`database.md` §3.1) |
| User name; password | 4 KiB each |
| Settings: downloads at work at once; connections of one download | 1 to 5; 1 to 16: what the mode that allows the most allows |
| Settings: address of a proxy; its list of exceptions | 2,048 bytes; 16 KiB: what the engine reads of each |
| Settings: history kept | 1 to 3,650 days; at most 1,000,000 entries |
| Address | Not held to a length here: the engine reads it by its own rules and refuses it as `url_invalid`, one address at a time, so that one bad address does not refuse the batch it came in |

The limits are constants of `ipc_protocol::limits`, and the generated `LIMITS` of `packages/protocol` for the interface.

**Methods**

| Method | Parameters | Result |
|---|---|---|
| `downloads.probe` | `url` | `file_name`, `hides_an_executable`, `total_size`, `content_type`, `claims_ranges`, `range_support`, `final_url` (without its query), `redirects` |
| `downloads.add` | `url`, `options` | The row of the download |
| `downloads.add_batch` | `urls`, `options`, `check_only` | `items`, one for each address in the order given: `{ "outcome": "added", "download": row }`, `{ "outcome": "accepted" }` for a batch that was only checked, or `{ "outcome": "refused", "error": … }` |
| `downloads.list` | `states`, `text`, `sort` (`added`, `name`, `size`, `state`, `completed`), `order` (`ascending`, `descending`), `offset`, `length` | `rows`, and `matching`: how many match in all |
| `downloads.get` | `id`, `history` | The detail of the download |
| `downloads.start`, `.pause`, `.resume`, `.stop` | `ids` | `accepted`: the downloads the command was taken for; `refused`: the others, each as `{ "id", "error" }` |
| `downloads.remove` | `ids`, `delete_file` | As above |
| `downloads.update` | `id`, `priority`, `max_connections`, `conflict_policy`, `digest`, `file_name`, `folder`, `clear` | The row |
| `downloads.resolve` | `id`, `answer` | The row |
| `downloads.refresh_url` | `id`, `url` | The row |
| `downloads.compute_digest` | `id` | `id`, `digest` |
| `engine.set_mode` | `mode` (`economy`, `balanced`, `performance`) | `mode` |
| `settings.get` | None | The settings: `general`, and `engine` from an engine that runs downloads (step 8, at the end of this section). Since Phase 5B also `interface`, once the interface has something remembered (section 1.11) |
| `settings.set` | `general`, `engine`, and since Phase 5B `interface`: what is to change of each | The settings as they are afterwards |
| `engine.shutdown` | `mode` (`pause_all`, `when_idle`) | `mode`: the engine has taken the request and ends as it says |

- Of the parameters only these have to be given: `url`, `urls`, `ids`, `id`, `answer`, the `mode` of the two engine methods, the `length` of a list, and `delete_file`. A list that is asked for without `sort` is sorted by when the downloads were added, and without `order` ascending.
- **`delete_file` has to be said either way.** No file a download completed is deleted because a field was left out, and nothing stands in for the word: a request without it is refused.
- **A command for many** does what it can: a download that is not on record, or not in a state for the command, is in `refused` with its reason, and the others are in `accepted`. What becomes of each accepted download follows as an event.
- **`clear`** names what a download is to have none of its own of any more: `max_connections` (as many as the mode allows), `digest`, `file_name` (the server's proposal, or the address, decides). A request that gives one of them a value and clears it is refused.
- **`check_only`** asks no server anything: a batch is checked against the rules for addresses and against what is on record.

**The options of a download** (`options` of `downloads.add` and `.add_batch`; every one may be left out)

| Option | Meaning |
|---|---|
| `folder` | Where the file goes, as an absolute path. Left out: the folder the settings name (`engine.download_folder`, since step 8). Where neither names one the request is refused as `path_invalid`: nothing is guessed, and no folder of the system is taken for the user's choice |
| `file_name` | The name the file is to have. For one file: refused for a batch of several addresses |
| `digest` | The digest the finished file must have: the name of its algorithm, a colon and the digest in hexadecimal, as `sha-256:` and 64 digits are. The algorithms are `sha-512`, `sha-256`, `sha-1`, `md5`, `crc32c` and `crc32` (since step 9; SHA-256 alone before). For one file, like the name |
| `checksum_text` | The text of a checksum file, in which the engine finds the line for the file. In place of a digest, never beside one; for a batch as for one address, where each address finds its own line. Read since step 9 ("Digests, as built in step 9", at the end of this section); until then a request with it was refused as `unsupported` |
| `conflict_policy` | `ask`, `rename`, `overwrite`, `skip`. Left out: `ask` |
| `referrer` | The page the address was found on (`download-engine.md` §4.4) |
| `size_cap` | The download stops when it grows beyond this many bytes |
| `max_connections` | At least 1. It lowers what the mode allows and never raises it |
| `priority` | `low`, `normal`, `high`. Left out: `normal`. Places are given by priority, then in the order of asking (D51) |
| `credentials` | `user` and `password` for the server. One of the two may be empty |
| `start_paused` | The download is put on record as paused and waits to be resumed |
| `again` | The address is added although a download on record already has it. Without it such an address is refused as a `conflict` that names that download |

**The row** is what `downloads.list` gives for each download, what four methods answer with, and what `download.added`, `.updated` and `.removed` carry: `id`, `url` (as given, without a user and a password), `file_name` (left out until it is known), `folder`, `state`, `total_size`, `downloaded_size` (what is on the disk for sure), `content_type`, `priority`, `error`, `attention`, `range_support`, `integrity`, `added_at`, `completed_at`, `next_retry_at`. Times are milliseconds since 1970. The example of section 1.3 is older than the types: the field is `state`, as the vocabulary calls it, and not `status`.

**The detail** (`downloads.get`) is the row as `download`, and with it: `parts` (what of the file is on the disk for sure, each as `start` and `length`), `history` (the newest entries, the oldest of them first: `at`, `kind`, and what the kind has to say, in the table below), `error_detail`, `final_url`, `referrer`, `partial_path`, `identity`, `generation`, `retry_count`, `max_connections`, `conflict_policy`, `size_cap`, `reference_digest` (`digest` and `origin`: `user`, `server` or `checksum_text`), `computed_digest`, `private_allowed`, `credentials_stored`. It has no field for a credential: `credentials_stored` says that a user and a password are stored for the download, sealed (below), and nothing says what they are. Since step 1 of Phase 5B the detail also says `runs_when_opened` and `hides_an_executable`, what the name of the file says about opening it (section 1.11).

**An entry of the history** says when (`at`) and what kind, and beside that what its kind has to say. A field a kind has nothing to say for is left out. The history holds words of the vocabulary and numbers: no address, no text of a failure, no user and no password (`database.md` §3.4).

| `kind` | Says | Since |
|---|---|---|
| `added` | Nothing more | Step 5 |
| `state` | `state`: the state the download entered; `error` and `attention` where the same write named a reason and a decision that is waited for | Step 5 |
| `taken_up` | `bytes`: how much of its file the download held when it was taken up again | Step 6 |
| `started_over` | `error`: the failure that led to it. Left out where the file was begun again because the user said so | Step 6 |
| `answered` | `attention`: what the download waited under; `answer`: the kind of the answer, and nothing of what an answer carried | Step 6 |
| `new_address` | Nothing more: the address is in the row | Step 6 |
| `verified` | `integrity`: what the check of the whole file came to | Step 6 |
| `noted` | `note`: what the engine noted about the download, one of seven words (section 1.11) | Phase 5B, step 1 |

What is written in one transaction has one moment. Of such entries the one that says what happened stands before the change of state it led to: `answered` before `queued`, `started_over` before `connecting`. A file without a reference digest is `verified` as `size_verified` or `unverified` in the write that enters `verifying`, where the size is all there is to check; one with a reference digest is `verified` after it was read, between `verifying` and `completed`, or between `verifying` and `needs_attention` where the digest is not the one it was to have.

**Answers** (`answer` of `downloads.resolve`; `phase-5a-plan.md` §4.5)

| The download waits under | It can be answered with |
|---|---|
| `url_expired`, `disk_full`, `proxy_setting` | `{ "kind": "try_again" }` |
| `credentials` | `{ "kind": "credentials", "user": …, "password": … }` |
| `file_exists` | `{ "kind": "rename" }`, `{ "kind": "overwrite" }`, `{ "kind": "skip" }` |
| `source_changed`, `cannot_continue` | `{ "kind": "start_over" }` |
| `private_target` | `{ "kind": "allow_private" }` |
| `digest_mismatch` | `{ "kind": "start_over" }` (download again), `{ "kind": "keep_anyway" }` |

The table is a function of the vocabulary (`AttentionKind::answers`), which the service checks an answer against (since step 6) and which fills the event. An answer says its kind and nothing beside it; only `credentials` carries more. A new address is not an answer: it is given with `downloads.refresh_url`, to a download that waits under `url_expired` as to any other that is not complete.

**Events**

| Event | Topic | Carries |
|---|---|---|
| `download.added`, `download.updated`, `download.removed` | `downloads` | The row; of a removed download, the row as it was |
| `download.progress` | `progress` | `t`, and `rows` of `[id, bytes_done, bytes_per_second, connections]`, as in section 1.7. `bytes_done` is what has arrived and been handed to the writer, which is ahead of the `downloaded_size` of the row |
| `attention.required` | `downloads` | `id`, `kind`, and `answers`: the kinds of answer the download takes |
| `engine.mode_changed` | `settings` | `mode` |
| `engine.database_moved_aside` | `downloads` | `path`: where the database of the run before is now (since step 10; "Snapshots and a damaged database, as built in step 10", at the end of this section) |
| `settings.changed` | `settings` | The settings as `settings.get` answers them, after every request that changed one (since Phase 3; with the settings of the engine since step 8) |

**What step 4 leaves to the steps that make it true.** A field is added when the engine has something to put in it. Since step 5 `engine.info` says the mode, in a field `mode` that an engine which runs no downloads leaves out, and the capability `downloads` is listed by an engine that serves them. Since step 7 `engine.info` says whether the user and the password of a download are kept for the engine's next run, in a field `credentials_kept` that an engine which runs no downloads leaves out as well. Since step 10 it says where a database that failed its check was moved to, in a field `database_moved_aside` that an engine whose database was in order leaves out ("Snapshots and a damaged database, as built in step 10", at the end of this section). The settings of the engine are there since step 8 (`phase-5a-plan.md` §4.8; "The settings of the engine, as built in step 8", at the end of this section). `downloads.open` and the event `notify` were to be Phase 5B; the plan of that phase decided otherwise for both (section 1.6).

**The service, as built in step 5**

One task of the host owns the downloads that are at work, gives the places, takes the commands and says what happened (`phase-5a-plan.md` §4.1). Everything that happens to a download happens in the order in which that task comes to it. What waits for something else is answered beside it: `downloads.probe`, which waits for a server, and `downloads.list` and `downloads.get`, which read from the connection of the database that cannot write. Their answers carry the number of their request, and can arrive after the answer to a request that was sent later.

- **Places** (D51). As many downloads are at work as the mode allows: one, three or five; or fewer, where the settings say so (`engine.max_active_downloads`, since step 8). The others are `queued` and wait in a line, by priority and then in the order of asking. A download that waits for its next attempt keeps its place; one that is paused, stopped, failed, complete or waiting for the user has none. A priority that is changed while a download waits moves it among those of its new priority to where its asking puts it. After a start, a download whose file was only being finished goes first; then by priority, and among downloads of one priority those that were at work when the run before ended go before those that only waited.
- **A change of mode** (`phase-5a-plan.md` §2.7, item 10) holds at once for everything that is given from then on: a mode with more places gives them at once. **A mode with fewer places takes none away:** the downloads at work stay at work, and no further one starts until fewer are at work than the mode allows. A download that were sent back to the line could lose what it has fetched, where its server sends no ranges.
- **What the four commands do.** A command is taken for a download that is where the command leads already, and nothing is done to it. Every other case of the table is refused as a `conflict` whose text says where the download is ("download 7 is complete"); a number that is not on record as `not_found`.

| The download | `start` | `resume` | `pause` | `stop` |
|---|---|---|---|---|
| is at work (`connecting`, `downloading`, `waiting_retry`, `verifying`) | nothing | nothing | told to pause: `paused` when it has come to rest | told to stop: `stopped` when it has come to rest |
| waits for a place (`queued`) | nothing; when its turn comes it asks at once | the same | `paused` | `stopped` |
| is `paused` | `queued` | `queued` | nothing | `stopped` |
| is `stopped` | `queued` | refused | refused | nothing |
| has `failed` | `queued` | refused | refused | refused |
| waits for the user (`needs_attention`) | `queued`, where "try again" is an answer to what it waits for (`url_expired`, `disk_full`, `proxy_setting`); otherwise refused | refused | refused | refused |
| is `completed` | refused | refused | refused | refused |

- **A command that follows the end of a download at once** finds it ended. A download is on record as paused, stopped, failed, complete or waiting a moment before its place is free: its task writes the state, closes its file and lets go of its connections, and reports then. A client that hears of the state can ask for the next thing in that moment. What it asks waits for the report, five seconds at the most, so that a download that was just paused is resumed and not taken for one at work, to which the command would do nothing.
- **Resuming is for what was paused, starting for everything that can run again.** A download that was stopped, or has failed, is started by name; "resume all" leaves it alone. A download that waits under a kind which "try again" does not answer is answered with `downloads.resolve` (below), or removed.
- **`downloads.add`** checks what was asked as a download checks it before its first request, and asks no server anything: the address is one the engine takes, the folder is absolute and there, and a name that was given names a file. The role decides what the address is taken for: what the desktop shell or the command line hands over is an address the user typed, what the browser bridge hands over was found on a page. An address is on record as the engine reads it, without the user and the password that were written into it, and is compared in that form: an address that a download on record has is refused as a `conflict` that names the oldest such download, unless the request says `again`. An address that is in one request twice is refused the second time, whatever the request says. A referrer that is no `http` or `https` address is left out: it is not put on record and is sent to nobody.
- **A user and a password**, given with the request or written into the address, go to the engine, which sends them to the server, and nowhere else: no record, no event, no answer and no log holds them. What the request gives goes before what the address says. The engine holds them in memory for as long as it runs. **Since step 7 they are also stored for its next run, where a key is kept for that:** sealed, in a table of their own beside the record, by the write that puts the download on record (`database.md` §3.4, `security.md` §8). The detail of the download then says `credentials_stored`, and the next engine takes the download up with them, without asking. What is stored goes with its download: in the write that says it is complete, and when it is removed. **Where no key is kept, nothing is stored,** and `engine.info` says `credentials_kept: false`: after a restart a download whose server asks for a user and a password waits under `credentials`. Who keeps the key is named by whoever hosts the engine, and a host that names nobody has the system keep it: on Windows the key is sealed by the system for the user and kept as a file in the application's data folder (`roadmap.md`, D50; `security.md` §8), so an engine there says `credentials_kept: true`; macOS and Linux have no store in this phase, and an engine there says `false`. A key that is kept and cannot be opened, or that is gone, counts as none: what was stored under it is removed at the start of the engine, the downloads stay, and the next user and password are sealed under a new key. The same holds for a user and a password that are given as an answer, or written into a new address (below). Given by themselves, each is at most 4,096 bytes long; written into an address, they are as long as an address can be, and are stored all the same.
- **`downloads.remove`** takes the record away, and with it the partial file of a download that is not complete, by the path on record, if that path is absolute and has the ending the engine gives its partial files. The file a download completed is deleted only where `delete_file` says so, by the folder and the name on record and no other, never through a link, and only if what has that name is a file of the length the download completed with: a file of another length is somebody else's by now. Then the download is refused as a `conflict`, and stays on record. A file the system does not let go of is `fs_permission`. A download at work is stopped first, and removed when it has come to rest: the request is answered at once, and `download.removed` follows. If its files cannot be removed then, it stays on record as `stopped`, and the log says why. The number of a download that was removed is never given to another one, in this run of the engine or in a later one (since step 6; `database.md` §3.4).
- **`downloads.update`.** The priority and the number of connections change at any time, and hold at once: for a download that waits, its place in the line; for one at work, the connections it has too many of are given up one by one, each when it has finished what it is doing. The conflict policy, the digest, the name and the folder are refused as a `conflict` for a download that is at work, which has read them, and for one that is complete. The name and the folder change only while nothing of the file is on the disk. A request that changes nothing is answered with the row, and nobody is told. Since step 9 a digest that is given to a download which waits under `digest_mismatch` is the answer to that wait (`roadmap.md`, D63; "Digests, as built in step 9", below).
- **`engine.shutdown`** is answered first, and then done. `pause_all`: every download at work hands its bytes to the disk, takes a last checkpoint and is `queued` again, which is told; then the database is closed. `when_idle`: the same, once nothing is at work and nothing waits for a place; until then the engine goes on as before. A download that is paused, stopped or waiting for the user does not hold it up. From the moment the engine has ended, every request is answered with `engine_unavailable`, the handshake of a new client too; whoever hosts the engine is told that it has ended (`ServiceHost::ended`), and ends with it.
- **Events** come from what was written, in the order in which it was written: the database tells the service of every write to a record, and a state is never told before it is on the disk. `download.added` is the row as it was put on record; `download.updated` follows each change of the row. Of a download at work only what changes its row is told: its checkpoints are not. `attention.required` follows the `download.updated` that says the download waits. An answer and the events of the same request travel separately: `download.added` may arrive before or after the answer to `downloads.add`.
- **Numbers.** `download.progress` is read from the engine four times a second, twice in Economy, and holds the downloads whose numbers changed. The first message comes one such interval after the numbers begin to be wanted. While no session is subscribed to `progress`, nothing is read and nothing is made. When the first session subscribes, the next message holds every download at work; a session that joins later is told of each download when its numbers next change, and has what is on the disk from the rows. The last numbers of a download follow its end: its count, no speed and no connection.
- **A client that does not read its events loses events, and nothing else.** The engine keeps 4,096 events for a client that is behind, the oldest first, and drops what arrives beyond that. One request can cause a thousand events, so a client that reads loses none to a burst. Until Phase 5B a client that had lost events was not told so. Since step 1 of that phase it is, with `events.lost`, in the place where the events would have stood (section 1.11). Its requests are answered as ever, and it is told what happens from then on.
- **What the rows say that the types do not.** `final_url` is the address without its query, and where it had one, `?…` stands in its place. Since step 6 `completed_at` and `next_retry_at` are noted in milliseconds, like every other moment of a row (D62); in step 5 they were whole seconds written as milliseconds, and a download that completed within the second in which it was added could say a `completed_at` that was up to 999 ms before its `added_at`. The history held the entries `added` and `state` in step 5, and holds every kind of the vocabulary since step 6 (the table of entries, above).

**Answers and new addresses, as built in step 6**

`downloads.resolve` and `downloads.refresh_url` are taken by the task that owns the downloads, like the four commands, and each is one transaction: what it changes of the record and the entry of the history that says it happened are written together, or neither is.

- **Who can be answered.** A download that is `needs_attention`, with an answer its kind of wait takes (the table of answers, above). Everything else is refused and changes nothing: a number that is not on record as `not_found`; a download that waits for nothing as a `conflict` ("download 7 waits for no answer"); an answer that does not belong as a `conflict` that names both ("download 7 waits under `file_exists`, which does not take the answer `try_again`"); and an answer the protocol does not know, or one that says more than its kind takes, as a `bad_request`, before anybody looks at the download. No refusal repeats a user or a password. Shown by test for every answer against every kind of wait: sixty of the seventy-two are refused, and twelve belong.
- **What an answer does.** Seven of the eight put the download back in the line as `queued`, with its `error` and `attention` gone. There it waits for a place like any other, and when its turn comes it asks at once, whatever wait before its next attempt was on record.

| Answer | What it does beside that |
|---|---|
| `try_again` | Nothing: the download goes on from what it holds |
| `credentials` | The user and the password go to the engine, which keeps them for this download and sends them to the server of its address, as it does with those of `downloads.add`. They take the place of what was kept for the download before, in memory and in what is stored, in the write that records the answer. If the server turns them away, the download waits under `credentials` again, and is asked again |
| `rename`, `overwrite` | The policy is on record for the download from here on (`conflict_policy`) |
| `skip` | The policy `skip` is on record, and the download is `stopped` at once: it gets no place and asks nothing, and the file that is there is left as it is. That is where a download ends that meets such a file under the policy `skip` |
| `start_over` | What was fetched is given up when the download's turn comes: the file begins again from its first byte, in a new generation, and the history says `started_over` without a failure. Under `digest_mismatch` this is "download again" |
| `allow_private` | The download may reach the local network although its address was found on a page: `private_allowed` is on record, for this download and for no other (`security.md` §3) |
| `keep_anyway` | The file is kept as it is. It needs no connection, so the download goes before those that wait for one; it is finished without being read again, and is `completed` with the integrity `mismatch`. The row and the detail say so for good, with the digest the file has (`computed_digest`) beside the one it was to have (`reference_digest`). A digest that is given with `downloads.update` while the download waits is an answer of its own since step 9: the file is read again and compared with that one, and nothing is left to keep the file against ("Digests, as built in step 9", below) |

- **A proxy that asks for a sign-in** (`proxy_auth_required`) leaves a download waiting under `credentials` as well, for another party. What a proxy is told holds for every download that goes through it, so it is no answer to one download: `credentials` for such a download is refused as a `conflict` that says so. Since step 8 the sign-in is given with the proxy, through `settings.set`, and every download that waits for it goes back in the line ("The settings of the engine", below).
- **`downloads.refresh_url`** gives a download a new address. It is for a download that is not complete and not at work: one at work is refused as a `conflict`, and is paused or stopped first. The address is read as `downloads.add` reads one, and a refusal repeats nothing of it. The row has the new address from then on, without a user and a password that were written into it; `final_url` is left out until the download has asked again; and the history says `new_address`, without the address. Whether another download has the same address is not looked at: the download keeps its number, its file and its history, and is found by the address it has now.
- **Where a download goes with its new address.** One that waits because its address expired (`url_expired`), and one that has failed, go back in the line as `queued`: the address was what stopped them, or may have been. Every other download stays where the user or the engine put it, paused, stopped, in the line, or waiting for another answer, and asks the new address when it next runs.
- **What the download holds is kept.** The first time it asks its new address it finds out, as every download does that is taken up again (`download-engine.md` §10), whether the file there is the one it holds part of. If it is, the download goes on with what is missing. If that is not shown, it does not begin again by itself, as a download does whose file changed under the address it had: it waits under `source_changed` with what it holds, and the user says whether to start over.
- **A sign-in and a new address.** A user and a password that are written into the new address are kept for the download, as those of `downloads.add` are, and take the place of what was stored for it. If the new address leads to another party (another scheme, host or port) and names none, what was kept for the download is let go of, and what was stored for it is removed by the write that records the address: it was given for the other party, and is sent to nobody else. An address at the same party that names none leaves both as they are.
- **What is not on record.** A user and a password are no part of a record: they are stored beside it, sealed, where a key is kept for that, and are in memory only where none is (above). Two things are kept in memory and nowhere else: that the file is to start over, or to be kept as it is, until the download's turn comes; and that a download has an address it has not asked yet, until it asks. If the engine ends before the download has had its turn, or the download is paused or stopped while it waits in the line, nothing is lost but the answer: the download meets what it met before and asks again, or, where its file has changed on the server, begins again by itself as section 10 of `download-engine.md` has it. A policy for a file of the same name and the word for the local network are on record, and outlast the engine. Shown by test across a restart of the engine, for an answer the record holds and for one it does not.
- **Events.** The row follows each write as `download.updated`. `attention.required` is sent every time a download begins to wait, so a download that is answered and then waits again, for the same thing or another, is announced again.

**The settings of the engine, as built in step 8**

`settings.get` and `settings.set` are answered by the task that owns the downloads, like the commands: it knows which settings are in force, and a change is put in force in the order in which that task comes to it (`phase-5a-plan.md` §4.8). Until step 11 a host could be built without the engine, and answered them itself, as since Phase 3: its `settings.get` had no `engine` at all, and a `settings.set` that named one was refused as `unsupported`, as a whole.

- **What `settings.get` says.** `general`, the settings of the window (`theme`, `close_button`), and `engine`:

| Setting | Values | An engine that is told nothing | When a change holds |
|---|---|---|---|
| `mode` | `economy`, `balanced`, `performance` | `balanced` | At once, as with `engine.set_mode`, which sets the same setting |
| `download_folder` | The absolute path of a folder that is there. Left out where there is none | None | For every download that is added from then on without a folder of its own |
| `proxy` | `{ "kind": "system" }`, `{ "kind": "none" }`, or `{ "kind": "named", "address", "exceptions", "credentials_stored" }` | `system` where the engine reads the system's setting (Windows, Linux); `none` where it does not (macOS) | For every download that starts or is taken up from then on. One that is at work goes on the way it went |
| `changed_source` | `start_over`, `ask` | `start_over` | For every download that is given a place from then on |
| `max_active_downloads` | 1 to 5. Left out where the user has none | None | At once. It holds where it is lower than what the mode allows, and raises nothing. One that falls takes no place away; one that rises gives the free places at once |
| `max_connections_per_download` | 1 to 16. Left out likewise | None | At once, as with a mode: a download at work gives up the connections it has too many of, one by one. A number of its own that a download was given holds below it |
| `history` | `days`, 1 to 3,650, and `entries`, 0 to 1,000,000 | 30 days, 10,000 entries | At the next start of the engine, which cuts the history to it (`database.md` §8). Nothing is cut while the engine runs |
| `snapshots` (since step 10) | `true`, `false` | `true` | At the next start of the engine, which makes a snapshot of the database where one is due (`database.md` §8). Nothing is made and nothing is removed while the engine runs |

- **What `settings.set` takes.** `general` and `engine`, each with the fields that are to change; what is left out stays as it is. `engine.clear` names what the engine is to have none of any more: `download_folder`, `max_active_downloads`, `max_connections_per_download`, `proxy_credentials`. A request that gives one of them a value and clears it is refused. A request that names nothing changes nothing, and nobody is told.
- **A request is taken as a whole, or not at all.** Its limits are checked first (the table of limits, above). Then the engine reads what only it can judge: a folder has to be absolute and there (`path_invalid`); the address of a proxy is `http://`, `https://` or `socks5://`, a host and a port, and nothing behind them, and its list is one of hosts as the engine reads one (`download-engine.md` §12) (`bad_request`, in words that repeat nothing which could be part of a password); `system` is refused as `unsupported` by an engine on a system whose setting it does not read. Then all of it is written in one transaction, synced, and put in force. A request that is refused has changed nothing, of the engine or of the window.
- **The answer** is the settings as they are afterwards, in the form the engine reads them in: a folder as a record names it, a proxy as its kind, host and port, a list as the engine writes one.
- **`proxy` names the way as a whole**, and takes the place of the way that was in force. A proxy that is named says its `address`, and may say `exceptions` (left out: every host is reached through the proxy) and `credentials`. `system` and `none` take nothing beside their word.
- **The list of exceptions** is one text of entries, separated by commas, semicolons or spaces: a host (`intranet.example`), a domain with every host below it (`.example.com`), a pattern in which `*` stands for any run of characters (`*.example.com`, `192.168.*`), an address (`192.0.2.7`, `::1`), a range of addresses (`10.0.0.0/8`), `<local>` for every name without a dot, and `*` for every host. An entry that is none of these refuses the request, and the refusal names the entry and what is wrong with it. A host is compared as the download names it, and nothing is looked up to decide.
- **The user and the password of a proxy** come with it: as `credentials`, or written into its address as into the address of a download; what the request gives goes before what the address says. They are no setting, and are never read back. The engine asks the proxy with them, and they are stored for its next run where a key is kept for that: sealed, beside the settings and never in them, in the transaction that writes the settings (`database.md` §3.4, `security.md` §8). `settings.get` then says `credentials_stored: true` and nothing else of them. Where no key is kept it says `false`: the engine has them until it ends, as `engine.info` says with `credentials_kept`, and the next engine asks the proxy without.
- **They stay with their proxy, and go with it.** A request that names the proxy at the same address and says nothing of them leaves them, in what is stored and in what the engine asks with; so does a request that says nothing of the proxy. They go when a proxy at another address is named, when the way becomes `system` or `none`, and when `clear` names `proxy_credentials`, in which case the proxy stays the way. Naming the first proxy again does not bring them back.
- **A download that waits for the sign-in of a proxy** (`credentials`, with the error `proxy_auth_required`) is answered here and by nothing else. When a sign-in is given, or another way is taken, every such download goes back in the line as `queued`, its history says `answered`, and it asks again when its turn comes. A download that waits for the sign-in of its server is not touched.
- **A download that waits because its way could not be gone** (`proxy_setting`) goes back in the line when a request names another way, since step 9 (`roadmap.md`, D69): no proxy where there was one, the system's setting in place of a proxy, a proxy at another address or of another kind, or other hosts that are reached without it. Its history says `answered`, with `try_again`, and it asks again when its turn comes; if the way still cannot be gone, it waits again. A request that names the way that is in force already answers nobody, and neither does the same proxy with another sign-in: who signs in is no part of where the connections go. "Try again" answers such a download as before, one by one.
- **`changed_source`.** A download that holds part of a file and finds another one at its source begins again by itself, three times at the most (`download-engine.md` §10); told to ask first, it waits under `source_changed` with what it holds until it is answered with `start_over`. A download that waits already is not answered by a change of the setting.
- **The mode is a setting.** `engine.set_mode` writes it as `settings.set` does, and the engine starts in it the next time. `engine.info` says the mode the engine is in from its first answer on: a client that asks in the moment of a start is answered when the engine has read its settings.
- **`snapshots`** was not among them in step 8: a setting is added when it has an effect, and this one has had one since step 10 built the snapshots ("Snapshots and a damaged database, as built in step 10", below). With it every setting the plan lists is there.
- **Events.** A request that changed something is followed by `settings.changed` with the settings as they are, once. Where the mode is another, `engine.mode_changed` goes before it. Neither carries anything of a sign-in.
- **Shown by test** (`crates/service-host/tests/downloads.rs`, `crates/storage/src/settings_tests.rs`, `crates/ipc-protocol/tests/settings_messages.rs`): each setting by its effect, in the run it is set in and in the run after it, and by its refusal; and that no setting, no answer, no event, no line of the log and no file of the application holds the user or the password of a proxy, while the proxy is given them with every request it lets through.

**Digests, as built in step 9**

A download has at most one digest its file must have, its *reference digest*, and the record says where it came from (`reference_digest`: `digest` and `origin`). When the file is whole it is read once more, on a thread that may block, and the digest of that algorithm is computed (`computed_digest`). Equal, the download is complete as `hash_verified`. Not equal, it waits under `digest_mismatch` with every byte of its file, as a partial file, and its `error_detail` names both digests (`download-engine.md` §11). A download without a reference digest is not read a second time.

- **How a digest is written,** in a request, on record and in an answer: the name of its algorithm, a colon, and its bytes in hexadecimal. The digits are taken in either letter case and answered in small letters; the name is written one way. Anything else is a `bad_request` that names the field and lists the algorithms, and repeats nothing of what was sent. `DigestAlgorithm` of the generated types lists the names, the strongest first:

| Algorithm | Name | Digits | What a file that agrees with it is shown to be |
|---|---|---|---|
| SHA-512 | `sha-512` | 128 | The file the digest was made of |
| SHA-256 | `sha-256` | 64 | The same |
| SHA-1 | `sha-1` | 40 | Unharmed. Two files with one digest can be made on purpose |
| MD5 | `md5` | 32 | Unharmed. Two such files can be made cheaply |
| CRC-32C | `crc32c` | 8 | Unharmed by accident, and nothing against somebody who means to deceive |
| CRC-32 | `crc32` | 8 | The same |

- **Where a reference digest comes from.** What a digest is worth depends on who stated it as much as on its algorithm, so the detail says both, and so should whatever shows it to the user.

| `origin` | From | What it shows when the file agrees |
|---|---|---|
| `user` | `options.digest` of `downloads.add`, or `digest` of `downloads.update` | The file is the one the user asked for, as far as the algorithm reaches |
| `checksum_text` | The line for the file in `options.checksum_text` | The same, for a list the user got from the publisher |
| `server` | A header of the answer the file arrived with | The file arrived and was stored as that server holds it. It does not show that the server is honest, or that the file is the one its publisher made |

- **The user's digest decides.** A download that was given a digest, or found one in a list, is compared with that one, and what its server states is not looked at. Every other download takes the strongest digest the first answer of its file states. A digest that is given later with `downloads.update` is the user's from then on, whatever the download had before; one that is taken away with `clear` leaves the download with none.
- **What a server states** is read from these headers, by `network-manager`, with the first answer that carries the file or a part of it:

| Header | Algorithms | Read from an answer that carries |
|---|---|---|
| `Repr-Digest` (RFC 9530) | SHA-512, SHA-256, SHA-1 (`sha`), MD5 | The whole file (200, 203) or a part of it (206) |
| `Digest` (RFC 3230) | The same four | The whole file or a part |
| `x-goog-hash` | CRC-32C, MD5 | The whole file or a part |
| `x-ms-blob-content-md5` | MD5 | The whole file or a part |
| `Content-MD5` | MD5 | The whole file only: with a part, servers disagree on whether it covers the part or the file |
| `x-amz-checksum-sha256`, `-sha1`, `-crc32c`, `-crc32` | Each its own | The whole file only |

- **What is stated badly is left out,** and the download is as it would be without it: a value that is not base64, read strictly, or not of the length of its algorithm; an algorithm the engine does not compute; two values of one algorithm that differ, of which neither is believed; a checksum of S3 that is made of the parts of an upload (a value that ends in a hyphen and a number, or `x-amz-checksum-type: COMPOSITE`); and a hash of Google's storage for an object that is kept in another coding than the answer is sent in (`x-goog-stored-content-encoding`). Nothing is taken either from an answer whose body the engine decodes before it stores it: such a digest is of the bytes that were sent, which are not the bytes of the file. The engine says each of these in a note of the download, without repeating a value. The harness prints the notes; the protocol has no word for them yet.
- **It belongs to the file it was stated of.** A digest of the server's is on record from the first answer on, and a download that is taken up with part of its file is compared with it when the file is whole, whatever the server states by then. When the file is given up, because it changed at its source or the user said to download again, what was stated of it is given up with it, and the first answer of the new file says what that one is compared with. A digest of the user's stays through all of it.
- **The text of a checksum file** (`options.checksum_text`, at most 64 KiB) is read when the download is added, and what its line states goes on record at once as the reference digest, with the origin `checksum_text`. **The text itself is kept nowhere:** not on record, not in the log, and no answer or event repeats it. Read are the lists the usual tools write:
  - `<digest>  <name>` and `<digest> *<name>`, as `sha256sum`, `sha512sum`, `sha1sum` and `md5sum` write them. The algorithm is the one whose digests have that many digits: 128, 64, 40 or 32;
  - `SHA256 (<name>) = <digest>`, as the tools of the BSDs and `shasum --tag` write, and `SHA2-256(<name>)= <digest>`, as `openssl dgst` does; likewise for SHA-512, SHA-1 and MD5;
  - a digest by itself: its digits alone, or written as the protocol writes one.

  Every other line is passed over: headings, comments, a signature. A list of another kind, of CRCs with the name first or of sizes, is not read.
- **Which line is the file's.** The one that names the file as its address ends, with what is escaped in the address written out; failing that, the one that names it as the request does (`options.file_name`). A name in a list counts without the folders in front of it, letter for letter. A text that states digests without any name, or one digest and no more, is for the one file of its request whatever the name beside it; in a request for several addresses each address needs a line of its own. Of several digests for the file the strongest is taken. Two that differ, of the algorithm that would decide, refuse the address (`bad_request`): which of them the file is to have is not guessed.
- **A download that was to be compared is not quietly taken without.** A text in which no digest can be read refuses the request (`bad_request`). A text that holds no line for the file refuses that address (`bad_request`), by itself in a batch, and nothing of it is put on record. A refusal repeats neither a name nor a digest.
- **`downloads.compute_digest`** reads the file a download completed and answers its SHA-256 (`id`, `digest`). It reads a whole file, so it is answered beside the task that owns the downloads, and other requests are answered meanwhile.
  - Only for a download that is `completed`: any other is a `conflict` that says where the download is, and a number that is not on record is `not_found`.
  - The file is the one the record names, this name in this folder. It is read only if what has that name is a file of its own, of the length the download left, and never through a link. Anything else is a `conflict` that says what is the matter (nothing is there, a folder, a link, a file of another length) and names no path. A file the system does not let be read is `fs_permission`.
  - The size is all that is compared. A file that was changed since and has kept its length is read as it is, and what is answered is the digest it has now.
  - **It is a computed value, and verifies nothing:** the integrity on record stays what the download reached. For a download that was compared with no digest the value is kept as its `computed_digest`; a download that was compared with one keeps the digest it was compared with, and the SHA-256 is answered and not stored.
- **A digest that is given to a download that waits** (`roadmap.md`, D63). `downloads.update` with a `digest`, for a download that waits under `digest_mismatch`, is the answer to that wait: the download is `queued` with its error and its question gone, goes before those that need a connection, and its file is read again and compared with the digest it has now, in that digest's algorithm. No server is asked anything. A file that agrees is complete as `hash_verified`; one that does not waits again, is announced again, and says what it has beside what it was to have. Taking the digest away (`clear`) answers nothing: the download goes on waiting for `start_over` or `keep_anyway` (D66). The history holds each check as `verified`; a digest that is given is no answer of the vocabulary, and the history holds no `answered` for it.
- **Events.** Nothing new is sent. A row says nothing of a digest, so a write that changes only a digest is followed by a `download.updated` whose row is the one before: `downloads.compute_digest` for a download without a reference digest, and `downloads.update` that gives or clears one.
- **Not built,** and each a possible addition: asking a server for a digest (`Want-Repr-Digest`); digests that a redirect states of its target (RFC 6249) or that a metalink lists; `Content-Digest`, which is of the bytes of one answer and not of the file; lists in the forms of SFV and `cksum`; and a digest on request in another algorithm than SHA-256.
- **Shown by test** (`crates/ipc-protocol/src/digest.rs`, `crates/network-manager/src/headers/digests.rs`, `crates/segment-manager/src/hash.rs`, `crates/download-engine/tests/engine/digests.rs` and `tests/resumption/digests.rs`, `crates/service-host/src/downloads/checksums.rs`, `crates/service-host/tests/downloads.rs`): every algorithm against the answers its standard gives; each header, well and badly formed, with the whole file and with a part; the user's digest against the server's, both ways round; a file that agrees and one that does not, through the service, with the answers `start_over` and `keep_anyway` and with a digest given afterwards; every form of a list; a batch in which one address has no line; that a word which only the text of a list holds is in no file of the application, in no line of the log and in nothing a session was answered or told; and the digest on request, for a file that is the download's and for what is under its name when it is not.

**Snapshots and a damaged database, as built in step 10**

Two things a start of the engine does with its database, and how a client hears of them (`phase-5a-plan.md` §4.2, §4.3 and §4.8; `database.md` §8). Neither adds a method.

- **The setting.** `engine.snapshots` says whether a start of the engine makes a snapshot of its database: `true` or `false`, and no other word (`bad_request`). An engine that is told nothing makes them. The setting is read by a start: a change is written and said at once, by `settings.get`, the answer of `settings.set` and `settings.changed`, and holds from the next start on. Told to make none, the engine makes none and leaves those that are there where they are; told to make them again, it makes the next one at its next start. No method makes a snapshot, lists them, or puts one back.
- **What a snapshot is** is in `database.md` §8: a copy of the whole database, made by SQLite itself, in the folder `snapshots` beside the database; at most one a day, the three newest kept. It is made beside the task that owns the downloads, a moment after the start, and a client does not wait for it: what is to be written meanwhile is written when it is made, and lists are read all the while. Nothing is sent when one is made; the log says so.
- **`engine.info` says a database that was moved aside.** An engine that finds at its start that its database was not closed by the run before checks it before it uses it, and one that fails the check is moved aside under a name with the time, with its snapshots; the engine then runs on a new, empty database (`database.md` §8). The same is done with a file that is no database at all, whether a run left a log beside it or not (since 2026-12-08; `roadmap.md`, D72): until then such a file without a log kept the engine from starting. It says so in `database_moved_aside`: the path of the file as it is now, in the data folder. The field is there for as long as that engine runs and is left out by the next one, and by every engine whose database was in order. Since step 11 the desktop program shows it in its diagnostics view, with a sentence that says what it means; the window does not follow the downloads yet, so the event below does not reach it.
- **`engine.database_moved_aside`** carries the same `path`, under the topic `downloads`. At the start itself nobody is connected, so the event is not sent then: it is sent to a session when it begins to follow `downloads`, in a run that began that way, and to that session alone. A session that asks for the topic again while it follows it is not told again; one that leaves the topic and comes back is. The answer to `events.subscribe` and the event travel separately, and either may arrive first.
- **What a client finds then.** No download is on record, numbers begin at 1 again, and the settings are those of an engine that was told nothing, of the window too: they were in the database. Nothing of the files was touched: what the downloads had completed is where it was, and so are their partial files, which no record names any more. Users and passwords that were stored stay sealed in the file that was moved aside. The snapshots that went with it are databases of the application as they were at their moments; nothing in this phase reads one back (below).
- **Not built,** and each a possible addition: putting a snapshot in the place of a damaged database, by itself or on request, which is a decision of the user's and has no words in the protocol yet; a list of the snapshots; a snapshot on request; and looking for damage in a database that was closed in order, which is not checked at a start beyond whether its file is a database at all. Such a database is met where it is read: an engine that cannot open it does not start (shown by test), and one that cannot sort its records at a start starts nothing and answers every request about downloads with `internal` (tried by no test). Both are Phase 11's (`roadmap.md` §2.1).
- **Shown by test** (`crates/storage/src/snapshot_tests.rs`, `crates/service-host/src/router.rs`, `crates/service-host/tests/downloads.rs` and `tests/host.rs`, `crates/ipc-protocol/tests`): a snapshot that a start made, opened as a database and compared with the database that start found; none on a second start of the same day, one a day later, and three kept; the setting in the run it is set in and in the run after it; a database with a damaged file through the service, with `engine.info`, the event for each of two clients, an empty list, the files where they were, the snapshots beside the file that was moved, and a start after it that says nothing; a listing of everything a run of the service created; and that a snapshot holds a stored user and password as the database holds them, sealed.

### 1.10 The protocol over lines: `dlm-engine serve`, as built

Built in step 12 of Phase 5A (`crates/service-host/src/lines.rs`, `apps/engine/src/serve.rs`; docs/phase-5a-plan.md, section 4.10; docs/roadmap.md, D52 and D75). `dlm-engine serve --data-dir <folder>` starts what the desktop program starts, the service host with its router, its download service, its database and its log, on a data folder of its own, and carries the envelopes of this document over its standard input and output. The kill loop, the scripts and the measurements drive the service through it, so that what they try is what the desktop program contains. It is the beginning of the engine process of Phase 7, which adds the endpoint.

| | |
|---|---|
| In | One request envelope a line, as UTF-8, on standard input. A line ends with a line feed; a carriage return in front of it is white space. A byte-order mark in front of the first line is passed over: Windows PowerShell sends one to a program it starts |
| Out | Answers and events, one envelope a line, on standard output. An envelope is written without a line feed inside it, whatever it holds |
| Who | The program that started it, and nobody else: it has no endpoint and listens on nothing. The two streams are one session, with the role `cli` (section 1.5). It shakes hands as every client does |
| Order | Requests are taken in the order of their lines: each is handed to the engine before the next line is read. Answers are written as they come, so that one that takes long holds up no other; a client tells them apart by `id`. Nothing is promised about the order of an answer and an event |
| The longest line | 4 MiB without its end, as much as a frame of Stage B holds (section 1.2). Of a longer line nothing is kept; it is answered and the next line is read |
| At once | At most 64 requests wait for their answers. Until one of them is answered, no further line is read |

**A line that is no request is answered, and the next one is read.** Bytes that are not UTF-8, text that is not JSON and a line that is too long are answered with `bad_request` and the `id` 0, since none can be read. JSON that is not a request envelope is answered with `bad_request` and the `id` it carries, as the desktop program answers it. A line that holds nothing is passed over. What the engine refuses, a method it does not have, a version it does not speak, a request before the handshake, it refuses in the words of section 1.8, as on every way to it.

**A client that does not read is not read from.** Lines that wait to be written are few. When the reader of the output takes nothing, the engine goes on with its downloads, no further request is read, and the events of the session are dropped beyond the 4,096 the engine keeps for a client that is behind, as for every client that does not read its events (section 1.9). When it reads again it is told how many were dropped, like every client (`events.lost`, section 1.11).

**How it ends.** The end of its input is `engine.shutdown` with `pause_all`: every download at work is ended in order and queued again, what that does to them is said in events to a client that follows them, the database is closed, and the program ends with exit code 0. A client that sends `engine.shutdown` itself ends it in the same way with its input still open; a request that is read after the engine has ended is answered with `engine_unavailable`, and one that is not read by then is not answered. If what it writes cannot be delivered any more, the engine is ended in order as well, and the exit code is 1. So is it when the program cannot start: another engine holds the data folder (one engine has a folder at a time), the folder is inside one that a cloud client synchronises, or the folder or its database cannot be used. Ended by force, it leaves what an engine leaves that is ended by force: the next start sorts the records and takes up what was at work (docs/download-engine.md, section 9).

**Its settings are those on record in the folder,** read at its start and changed with `settings.set`. It has no option for them, and none of the options of the harness's other commands: what a service is to do it is told in the protocol. Its log is `logs/dlm.log` in the data folder, written as the desktop program writes its own; the snapshots of its database are in `snapshots` there. Where the system keeps a key for the user, the user and the password of a download are stored sealed as in the desktop program, with the key in the data folder (section 1.9, "A user and a password").

**What was tried.** The tests of `service-host` speak to a real engine over two streams of their own (`tests/lines.rs`): the role, lines that are no requests, 384 requests in one write that must be taken in their order, events, the two ways it ends, a download that is queued again when the input ends and taken up by the next engine, a user and a password that are in no line, and an output that nobody reads. The harness's tests run `serve` on a folder (`apps/engine/src/serve.rs`), `scripts\engine-harness-test.ps1` and `scripts\engine-network.ps1` run the built program, and round H of the kill loop ends it by force forty times with four downloads on record (`cargo xtask kill-loop --rounds H`).

### 1.11 The words of Phase 5B, as built

Built in step 1 of Phase 5B (`phase-5b-plan.md` §4.9; `roadmap.md`, D85) as types of `crates/ipc-protocol`, with their TypeScript generated into `packages/protocol`. Like the messages of section 1.9 they are pinned to the character by the tests of that crate, and `packages/protocol/src/wire-samples.ts` holds the same messages against the generated types. They are what the interface of that phase needs and the protocol did not have. **All of them are additions,** so the protocol stays at version 1 (section 3, rule 1): nothing a client sends or reads changes its meaning, and a client that does not know a method, an event or a field leaves it alone.

| Word | What it is |
|---|---|
| `downloads.counts` | A method: how many downloads are on record in each state, and in all |
| `events.lost` | An event, under no topic: the engine dropped events that were meant for this session |
| `noted` | A kind of entry of the history, with a field `note`: what the engine noted about the download |
| `runs_when_opened`, `hides_an_executable` | Two fields of the detail of a download: what the name of the file says about opening it |
| `downloads_dir` | A field of the paths in `engine.info`: the folder the system names for the user's downloads |
| `interface` | A part of the settings: what the interface remembers of its list |

| Limit | Value |
|---|---|
| Settings: columns of the list that are remembered; the width of one | 16; 40 to 2,000 |

**`downloads.counts`**

- It takes no parameters, and whoever may ask for a list may ask for it: the roles `ui` and `cli`. The answer names `all` and every state of the vocabulary, each with a number, as `{ "all": 100000, "queued": 508, "connecting": 54, …, "completed": 95018, "failed": 2474 }`. A state no download is in says 0, and is not left out.
- **One moment of the record:** the numbers of the states add up to `all`. They are read beside the task that owns the downloads, like a list (section 1.9), on the connection of the database that cannot write, and no record is read for them (`database.md` §6.5).
- It is for the groups beside a list and for the summary of the tray. What a list answers as `matching` is the count of one group; this is all of them in one request. With 100,000 downloads on record, of which 95,018 are complete, the database counts them in 0.3 ms (the middle one of 41 readings; `database.md` §6.5).
- No event carries counts. They change with the downloads, and a client that follows `downloads` hears of every download that is added, removed or enters another state.

**`events.lost`**

- **What it is for.** The engine keeps 4,096 events for a session that is behind, and drops what arrives beyond that (section 1.9). Until this step such a session was not told, and showed what it had as if nothing were missing.
- **What is sent:** `{ "v": 1, "event": "events.lost", "data": { "count": 904 } }`, where `count` is how many events were dropped, of whatever topic. It goes to the session that lost them and to no other, **under no topic**: there is nothing to subscribe to, and a session is told whatever it follows. The generated `EVENT_TOPICS` says `null` for it.
- **It stands where the dropped events would have stood.** Every event before it was delivered; `count` events after those were not; and what follows it happened later. To keep that order, everything that is meant for the session is counted and dropped from the first event that found no room, also when a place has become free in between: an event that slipped into such a place would arrive in front of the word about the events before it. When the queue has room again the word goes into that room, and the session is sent what follows as before. A session that falls behind again is told again.
- **What a client does with it.** What it shows of the downloads, of the settings or of the numbers may be out of date from that place on, so it reads again what it shows. The event does not say which events were dropped, or of which downloads. The desktop shell, which follows the settings for what its close button does, reads the settings again when it hears it. The page of the desktop program forgets the numbers it holds and reads its window of the list, the counts and the settings again, the list and the counts no more than twice a second however often the word comes, and not while nobody can see the page (`architecture.md` §8.3, as built in step 3 of the phase).
- **Requests are not touched.** Every request of the session is answered as ever, and no answer is ever dropped.

**Notes in the history**

- An entry of the kind `noted` says `at`, `kind` and `note`, which is one of seven words. When the engine notes each of them, and with which write it goes on record, is in `download-engine.md` §21.

| `note` | The engine noted that |
|---|---|
| `server_digest_invalid` | the server stated a digest that is none the file can be compared with: a value that cannot be read, one of another length than its algorithm has, or two of one algorithm that differ. It was not used |
| `server_digest_algorithm` | the server stated a digest of an algorithm the engine does not compute. It was not used |
| `server_digest_of_a_part` | the server stated a digest with a part of the file, in a header of which it is not known whether it covers the part or the file. It was not used |
| `server_digest_of_other_bytes` | the server stated a digest of other bytes than the file holds: of the file in another coding than it is stored in, or of the parts of an upload. It was not used |
| `not_marked_as_downloaded` | the finished file could not be marked as one that was downloaded. It is complete all the same |
| `volume_cannot_sync` | the volume cannot put a file on the disk on request: what is on record of the download may not be there after a power cut |
| `proxy_search_not_followed` | the system is set to search for a proxy by itself, which the engine does not do: it went the way the rest of the system's setting says. Said when the download first starts |

- **A note changes nothing of the download** and asks nothing of the user: no state, no error and no question goes with it, and no event of its own. It is read with the history, through `downloads.get`.
- **Once in a run of the download,** and in the write the download makes next for another reason: the notes of a first answer stand in front of the state `downloading`, and a file that could not be marked in front of `completed`. One word is said **once for a download:** `proxy_search_not_followed`, by the run that begins it, in front of its first `connecting`, and by no run that takes the download up again (`roadmap.md`, D86).
- **A word, like everything in the history:** no header, no value and no address is in it. An interface says it in its own words.
- An entry whose note is a word this build does not know, as a later build may have written one, says its kind and no `note`.

**Two fields of the detail**

- `runs_when_opened`: opening the file runs it, or runs what it holds, as with a program, a script, an installer or a shortcut. `hides_an_executable`: the name shows another kind of file than it is, one that runs behind an ending that looks like a document's, as in `invoice.pdf.exe`. `downloads.probe` has said the second of a name since step 4 of Phase 5A.
- The engine says both from the name on record, by the one list of endings it keeps (`download_engine::naming`), so that whoever opens files for the user has one place to ask and keeps no list of its own (D81; `security.md` §10). Both are always written, and are `false` while the file has no name.
- They say what the name says, and nothing about what the file holds.

**`downloads_dir`**

- `engine.info` says in `paths.downloads_dir` the folder the system names for what its user downloads, where whoever hosts the engine has asked the system for it. The field is left out where the system names none, or was not asked.
- **It is a proposal for an interface to show, and nothing else.** No download goes there because of it: a download goes to the folder its request names, or to the one the settings name (`engine.download_folder`), and where neither names one the request is refused as `path_invalid`, as before (section 1.9).
- The desktop program asks the system (`platform_services::user_downloads_dir`). `dlm-engine serve` does not, and leaves the field out: it serves no interface, and asks the system for nothing of the user's.

**`interface` in the settings**

- `settings.get` says `interface` once something is remembered, and leaves it out until then. Its parts are `columns`, `sort` (what a list is sorted by: `added`, `name`, `size`, `state`, `completed`) and `order` (`ascending`, `descending`), each left out until it was set. There is no default: an interface that is told nothing shows its own.
- `columns` is the columns of the list in their order, each as `{ "id", "width", "shown" }`. A column is one of `name`, `size`, `progress`, `speed`, `time_left`, `state`, `added`, `completed`, `connections` and `address`. A column that is hidden keeps its place and its width, and one that is not named is placed by the interface.
- `settings.set` takes `interface` beside `general` and `engine`, with the parts that are to change. `columns` is given as a whole and takes the place of what was remembered; **a list of no columns remembers none any more.** A request that names more than 16 columns, one of them twice, a width outside 40 to 2,000 or a column that is none of the ten is refused as `bad_request` and changes nothing, like every request for the settings (section 1.9).
- **The engine keeps them and does nothing with them.** They are settings, and not something the interface keeps for itself, because the page has no place of its own that lasts: the files of its WebView are a cache (`phase-5b-plan.md` §2.7, item 13). They are stored as every setting is (`database.md` §3.5), told to whoever follows `settings` with `settings.changed`, and there after a restart.
- Every such request is one synced transaction (`database.md` §5), so an interface writes a width when a drag has ended, and not with every pixel of it.

**Shown by test** (`crates/ipc-protocol/tests`, `crates/storage/src`, `crates/service-host/src/router.rs` and `src/downloads/rows.rs`, `crates/service-host/tests/downloads.rs` and `tests/host.rs`, `crates/download-engine/tests/resumption/notes.rs`, `apps/desktop/src/bridge/engine.test.ts`): each word in its good and its refused forms; the counts through the service against the lists, state by state, and in the database against a count that reads every record; a session that is held back while 5,000 events are made for it, which reads 4,096 of them, then the word that 904 were lost, then what happened afterwards, and whose requests are answered throughout; in the router, that nothing overtakes that word, that the count is the one of the moment it is sent, and that a session which has gone is told nothing; the notes of a download in its history, also after the engine was started again; the two fields of the detail by the engine's own list; a host that was told the folder says it and puts nothing there, and one that was not says nothing; what the interface remembers through a restart, with each refusal; and in the interface, that `events.lost` is listened for without a subscription.

## 2. Native-messaging protocol

### 2.1 Transport

Defined by the browsers: the extension calls the native-messaging API; the browser starts the bridge executable and exchanges messages over standard input and output. Each message is a 32-bit length in native byte order followed by UTF-8 JSON.

Browser limits at the time of writing: 1 MB per message from host to browser; 64 MiB (Chrome, Edge) or 4 GB (Firefox) from browser to host. The bridge applies its own, much lower limits.

The extension uses one-shot messages. No bridge process stays running between captures.

### 2.2 Messages

Every message has `v`, `id` and `type`. Unknown types and unknown fields are rejected.

| Type | Direction | Purpose |
|---|---|---|
| `ping` | extension → bridge | Connection status for the popup |
| `capture` | extension → bridge | Hand over one browser download |
| `add_urls` | extension → bridge | Submit selected or collected links for the batch dialog |
| `status` | extension → bridge | Whether capture is enabled in the app, and the rules the extension should apply |

```json
{ "v": 1, "id": "b0f1c2", "type": "capture",
  "item": { "url": "https://example.org/file.zip", "final_url": "https://cdn.example.org/f/abc",
            "referrer": "https://example.org/downloads", "filename": "file.zip",
            "mime": "application/zip", "size": 73400320, "incognito": false } }
```

```json
{ "v": 1, "id": "b0f1c2", "ok": true, "accepted": true, "download_id": 17 }
```

```json
{ "v": 1, "id": "b0f1c2", "ok": true, "accepted": false, "reason": "app_not_running" }
```

`accepted: false` and every error mean the same thing to the extension: leave the download with the browser.

Optional fields `cookies` and `user_agent` are sent only when the user has granted the optional permissions described in `architecture.md` §9.

### 2.3 Limits enforced by the bridge

| Limit | Value |
|---|---|
| Message size | 1 MiB |
| URL length | 16 KiB |
| Cookie header length | 16 KiB |
| URLs per `add_urls` | 1,000 |
| Rate | 20 messages per second burst, 300 per minute sustained |
| Schemes | `http`, `https` |

### 2.4 Caller checks

- The host manifest restricts callers: `allowed_origins` for Chrome and Edge, `allowed_extensions` for Firefox.
- The bridge also checks the caller identity the browser passes on its command line (the extension origin for Chromium browsers, the add-on id for Firefox) against the ids compiled into it.
- The bridge connects to the engine with the `browser` role only.

## 3. Compatibility rules

1. Adding optional request fields, response fields, events or methods does not change the protocol version.
2. Removing or changing the meaning of anything does.
3. The extension and the bridge negotiate with `v`; a bridge that receives a higher `v` answers `protocol_unsupported`, and the extension leaves downloads to the browser and shows that the desktop app needs an update.
