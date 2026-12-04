# Engine API and IPC Protocol

| | |
|---|---|
| Phase | 2 — Architecture (types in Phase 3, in-process use from Phase 4, IPC transport in Phase 7) |
| Status | Approved by the project owner on 2026-12-01 |
| Crates | `ipc-protocol` (types), `service-host` (router, server), `browser-bridge` (native messaging) |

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

Stage A as built in Phase 3. The window may call five commands of the shell, and none of Tauri's own. The capability file grants exactly these, and `cargo xtask check-architecture` compares it with the list in the shell's build script.

| Command | Purpose |
|---|---|
| `engine_request` | Carries one request envelope to the engine and returns the response envelope, unchanged in both directions |
| `engine_subscribe` | Opens the channel on which the engine's event envelopes for this window arrive |
| `shell_frontend_ready` | The interface reports that it shows its first real state; used for the start-up timings |
| `shell_diagnostics` | Says whether this run is an isolation self-test, and on which loopback port. In an ordinary run: no |
| `shell_report_isolation` | Hands over the results of the isolation self-test. Refused in an ordinary run |

Each window has its own session with the engine. The session ends when the page reloads or the window closes, so a reloaded page starts from a clean handshake.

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

### 1.6 Methods

| Method | Purpose | Phase |
|---|---|---|
| `engine.hello` | Handshake | 3 |
| `engine.info` | Version, mode, capabilities, paths | 3 |
| `engine.set_mode` | Economy, Balanced, Performance | 4 |
| `engine.shutdown` | Checkpoint and exit; `mode`: `pause_all` or `when_idle` | 5 |
| `settings.get`, `settings.set` | Typed, validated settings | 3 |
| `downloads.probe` | Preflight for the Add dialog (advisory) | 4 |
| `downloads.add`, `downloads.add_batch` | Create downloads; options: file name, folder, category, queue, connections, limit, digest, start paused | 4 |
| `downloads.list` | Window of rows by filter, sort and search | 5 |
| `downloads.get` | One download with segments, integrity and recent events | 4 |
| `downloads.start`, `.pause`, `.resume`, `.stop` | Lifecycle, for one or many ids | 4 |
| `downloads.remove` | Remove records; `delete_file` must be explicit | 5 |
| `downloads.update` | Change options, category, queue | 5 |
| `downloads.resolve` | Answer a `needs_attention` prompt | 5 |
| `downloads.refresh_url` | Supply a new address for an existing partial download | 5 |
| `downloads.open` | Open the file or its folder by download id (never by path) | 5 |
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

Decided on 2026-12-04 with the plan of Phase 5A (`phase-5a-plan.md`; `roadmap.md`, D50 to D56), not yet built: Phase 5A builds every method marked 4 or 5 above but `downloads.open`, which arrives in 5B with the list that has something to open, as does the event `notify`. `downloads.add_batch` can check a batch without adding it. A download can wait under two more kinds, `cannot_continue` (what is on the disk cannot be continued; the answer is to start over) and `digest_mismatch` (download again, or keep anyway). The envelopes get a third carrier beside the two of section 1.1: `dlm-engine serve` reads requests from its standard input and writes answers and events to its standard output, one envelope a line, for the program that started it and for nobody else (D52). The `dlm` command-line client is built in Phase 7, with the endpoint it needs.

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
| `notify` | Something worth an OS notification | Per occurrence |

Progress is sent as compact rows of `[id, bytes_done, bytes_per_second, connections]`, only for downloads that changed:

```json
{ "v": 1, "event": "download.progress",
  "data": { "t": 1796124537000, "rows": [[17, 104857600, 5242880, 4], [18, 2097152, 0, 1]] } }
```

- The values are the engine's own counters. The UI displays them as received and does not interpolate.
- With no `progress` subscriber the engine does no progress serialisation at all. The UI unsubscribes when its window is hidden or minimised.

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
