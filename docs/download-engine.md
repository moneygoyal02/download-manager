# Download Engine Design

| | |
|---|---|
| Phase | 2 — Architecture (built in Phases 4–6, tuned in Phase 10) |
| Status | Approved by the project owner on 2026-12-01, on condition that the partial-file strategy is tested across filesystems and keeps a reliable fallback (sections 8.3 and 8.5). Amended on 2026-12-02 with the decisions taken for Phase 4A (`roadmap.md`, D19 and D21): sections 4.1, 12, 15 and 18. Amended again the same day with what building Phase 4A settled: sections 4.1, 6.1, 7, 8.1, 10, 12, 15 and 16, each marked "as built in Phase 4A", and with the owner's decisions D22 and D23 on closing that phase: sections 4.4, 8.1, 15 and 19. The single-connection part exists and was measured on Windows (`reports/phase-4a.md`). Amended on 2026-12-02 with the owner's decisions on the plan of Phase 4B (`roadmap.md`, D24, D25 and D29): sections 2, 8.1, 12 and 16. All of that is built since Phase 4B and marked "as built in Phase 4B" where it stands. Amended on 2026-12-03 with the owner's decisions on the plan of Phase 4C (`roadmap.md`, D31 to D36): sections 8.2, 9, 10, 15 and 18. All of that is built since Phase 4C and measured on Windows (`reports/phase-4c.md`), and marked "as built in Phase 4C" where it stands, together with the owner's two decisions on closing that phase (D37 and D40): section 9 |
| Crates | `download-engine`, `network-manager`, `segment-manager`, `resource-manager` |
| Brief sections | §5, §6, §13, §21 |

> Every number in this document is an **initial default chosen by reasoning, not a measurement**.
> Phase 10 replaces them with values tuned against benchmarks.

## 1. Principles

1. **Correct bytes first.** A download is complete only when every byte range was written exactly once, the size matches, and the strongest available integrity check passed.
2. **Trust responses, not promises.** `Accept-Ranges`, `Content-Length` and HEAD results are hints. Only a `206` with a valid `Content-Range` proves range support.
3. **Add work only when it pays.** A connection is added after a measured throughput gain. Spare CPU, memory or disk capacity can veto growth and never causes it.
4. **Everything is bounded.** Memory, tasks, threads, connections, retries and timers have ceilings that do not depend on file size or list length.
5. **Idle means idle.** With no active download the engine holds no periodic timer.
6. **No UI knowledge.** The engine accepts commands and emits events. It links no UI or windowing code.

## 2. Components

```text
                    commands / events (types from ipc-protocol)
                                    |
                       +------------v-------------+
                       |      Engine service      |  admission, lifecycle, recovery
                       +---+---------+---------+--+
                           |         |         |
          +----------------+   +-----v------+  +------------------+
          |                    | Download   |                     |
  +-------v--------+           | coordinator|  x N       +--------v---------+
  | Queue manager  |           | (state     |            | Resource         |
  | + scheduler    |           |  machine)  |            | controller       |
  +----------------+           +--+------+--+            | modes, budgets,  |
                                  |      |               | adaptive conns   |
                        +---------v-+  +-v-------------+ +--------+---------+
                        | Segment   |  | Segment       |          |
                        | map       |  | workers       |<---------+ caps / vetoes
                        | (ranges)  |  | (1 per conn)  |
                        +-----+-----+  +--+---------+--+
                              |           |         |
                        +-----v-----+ +---v----+ +--v-------------+
                        | Check-    | | Rate   | | Connection     |
                        | pointer   | | limiter| | manager        |
                        +-----+-----+ +--------+ +--+-------------+
                              |                     |
                        +-----v---------+     +-----v----------+
                        | Writer pool   |<----| HTTP client    |
                        | positional I/O| blk | hyper + rustls |
                        +---------------+     +----------------+
```

| Component | Crate | Responsibility |
|---|---|---|
| Engine service | `service-host` (`src/downloads`), since step 5 of Phase 5A | Command handling, admission of downloads, start-up recovery, event fan-out. It is the one place that knows both the engine and the database (`architecture.md` §4, rule 4), and is described below |
| Download coordinator | `download-engine` | One task per active download: state machine, segment workers, finalisation |
| Segment map, writer pool, checkpointer | `segment-manager` | Range bookkeeping, buffer pool, positional writes, durability ordering. No network code |
| HTTP client, URL policy, connection manager, limiter, retry classifier | `network-manager` | Requests, redirects, TLS, per-host state, token buckets, header parsing |
| Resource controller | `resource-manager` | Modes and budgets, system sampling, the adaptive concurrency state machine |

**The engine service, as built in step 5 of Phase 5A** (`phase-5a-plan.md` §4.1 and §4.2; what each method does is in `api.md` §1.9). It is one task of the host, beside the task that owns the sessions, so that everything that happens to a download happens in one order and no lock is needed.

- **It puts a download on record itself and has the engine run it by taking it up.** The engine checks what was asked, as a download checks it before its first request (`Engine::check`), and the service writes the record, with the priority and the state that are not the engine's to know. A record that holds nothing is a download that has not begun: `Engine::resume` starts it. What is no part of a record, a user and a password, the service hands to the engine (`Engine::keep_credentials`), which asks the server with them for as long as it runs. Since step 7 of Phase 5A the service also has them stored beside the record, sealed, where a key is kept for that, and gives the engine at its start what is stored, before any download is taken up; the engine lets go of its copy when the download is complete or removed (`security.md` §8, `api.md` §1.9). The engine itself stores nothing and knows no key.
- **It gives the places.** The engine holds nobody to the ceiling on active downloads: it runs what it is told to run. The service keeps the line of those who wait and starts the next when a place is free (section 16).
- **While a download is at work the engine writes its record, and nobody else writes its state.** The service tells a download at work to pause or to stop, and the engine writes what became of it. For a download that is not at work the service writes the state a command leads to.
- **What it tells its clients comes from what was written.** The database tells the service of every write to a record, in the order of the writes, and each becomes an event. A state is never told before it is on the disk, and the order of the events is the order of the record.
- **One follower for each download at work** holds the engine's handle of it, passes on what it is told, and reports its end. A download whose task ends without having put its end on record, which a fault inside the engine can cause, is put on record as failed (`internal`) by the service: its record would say for ever that it is at work.
- **The numbers** are read from the engine at the rate of the mode, and only while a session asks for them (section 17).
- **After a start** the records of the run before are sorted as section 9 has it, and everything that is to run asks for a place: first the downloads whose file was being finished, then by priority, and among downloads of one priority those that were at work before those that only waited.
- **At the end** the engine ends every download in order (`Engine::end_in_order`), the service tells what that wrote, and the database is closed by the service, which is the last to hold it.

## 3. Download state machine

```text
queued --admit--> connecting --valid first response--> downloading --all ranges durable--> verifying --ok--> completed
                      |                                    |                                   |
                      +-- transient error --> waiting_retry (timer) --> connecting             +-- media only --> processing --> completed
                      +-- needs a decision -> needs_attention (user answer) --> queued         +-- mismatch --> failed
                      +-- permanent error --> failed

any non-terminal state --pause--> paused      (resumed by Resume, Resume all, or its queue starting)
any non-terminal state --stop---> stopped     (started again only by an explicit Start)
```

| State | Meaning |
|---|---|
| `queued` | Waiting for a download slot |
| `connecting` | First request sent, no valid response yet |
| `downloading` | Bytes are arriving |
| `waiting_retry` | Transient failure; an automatic retry is scheduled |
| `needs_attention` | Blocked on a user decision (expired URL, credentials, file conflict, disk full, changed source, private-network target) |
| `paused` / `stopped` | Halted by the user; partial data kept. `stopped` is excluded from automatic starts |
| `verifying` | Final integrity check |
| `processing` | Media merge or user-requested conversion |
| `completed` / `failed` | Terminal until the user acts |

Every transition is one SQLite transaction (status change plus an `events` row) followed by one event to subscribers.

As built in step 5 of Phase 5A: `queued` is the state of a download that waits for a place, and of one that is to run after the next start. A download that is paused, stopped or failed goes back to `queued` when it is resumed or started, and to `connecting` when its turn comes; one that waits for the user goes back when it is answered. What each command does in each state is the table of `api.md` §1.9. The engine writes the states of a download at work; the service writes the state of one that is not, and no command leads into a state that only the engine writes.

As built in step 6 of Phase 5A (`roadmap.md`, D56): a digest that does not match no longer leads from `verifying` to `failed`, as the drawing has it. It leads to `needs_attention`, under `digest_mismatch`, with the whole file kept as a partial file (section 11). A download waits for the user under nine kinds: the six of the table, `proxy_setting` since Phase 4D, and `cannot_continue` and `digest_mismatch` since this step. An answer leads to `queued`, and from there as every download goes; the answer "skip" to a file of the same name leads to `stopped` (`api.md` §1.9).

## 4. Learning what the server can do

### 4.1 The first request is the probe

The first request of a download is a real data request:

```http
GET /file HTTP/1.1
Range: bytes=0-<span-1>
Accept-Encoding: identity
```

No separate round trip is spent on discovery, which also protects single-use links. The response decides the transfer mode:

| Response | Conclusion | Action |
|---|---|---|
| `206`, `Content-Range: bytes 0-e/T`, consistent length | Range-capable, total `T` | Body becomes the first bytes of segment 0. Segmented transfer allowed |
| `206` with total `*` | Range-capable, total unknown | One connection, consecutive ranged requests; resumable |
| `200` | Range ignored or unsupported | The same body is streamed as a sequential download. Marked not resumable |
| `206` with missing, malformed or mismatching `Content-Range` | Unreliable server | Abort the body without writing; retry once without `Range`; treat as not range-capable |
| `416` at offset 0 | Empty file, or broken range handling | `bytes */0` completes an empty file; otherwise retry once without `Range` |
| `Content-Encoding` other than identity | Byte offsets do not describe the stored file | No segmentation. Sequential, decoded as a browser would save it, not resumable. gzip and deflate are decoded; Brotli, zstd and anything unknown end in `encoding_unsupported` until a need for them is shown. One exception, which browsers make as well: a gzip file that a server also labels as gzip-encoded is saved as it arrives. As built in Phase 4A, the file is taken to be one when its content type is a gzip type (`application/gzip`, `application/x-gzip`, `application/x-gunzip`) or its name ends in `.gz` or `.tgz`. Without the second rule an archive served as `application/x-tar` with `Content-Encoding: x-gzip`, a common server default, would be unpacked and its published checksum would never match |
| `3xx` | Redirect | Followed under the redirect policy in `security.md` |
| `4xx` / `5xx` | Error | Section 15 |

`Accept-Ranges: bytes` alone never enables segmentation, and its absence never disables it.

### 4.2 Optional preflight for the Add dialog

When the user types or pastes a URL, the dialog shows name, size, type and resumability before confirmation. That preflight uses `HEAD`; if the server rejects it (405, 403, 501) or returns no size, it falls back to `GET` with `Range: bytes=0-0`. Preflight is advisory and is skipped for browser-captured links, because an extra request can consume a single-use token.

### 4.3 Metadata

- **File name**, in order: user input; `Content-Disposition` `filename*` (RFC 8187); `Content-Disposition` `filename` (RFC 6266, with tolerant handling of common malformed forms); last path segment of the final URL; `download` plus an extension inferred from `Content-Type`. The result always passes through the sanitiser in `security.md`.
- **Validators**: `ETag` (strong or weak, recorded as such), `Last-Modified`, total size.
- **Identity strength**: `strong` (strong ETag), `weak` (weak ETag or Last-Modified only), `none` (size only or nothing). Shown in the UI and used by the resume logic.
- **URLs**: the original URL is kept as the resume origin; the final URL after redirects is recorded separately because signed redirect targets expire.

### 4.4 Everything a download sends

Requests are GET or HEAD, never with a body. These are all the headers. A test compares the names the test server receives with this table, and the table of `phase-4a-plan.md` §4.2 records it as it was first approved.

| Header | When |
|---|---|
| `Host`, `Accept: */*`, `Accept-Encoding: identity` | Always |
| `User-Agent: dlm/<version>` | Always. A placeholder until branding is confirmed; it names no machine and no user |
| `Range` | The first request and every span |
| `If-Range` | Follow-up requests, only when the server gave a strong ETag |
| `Authorization: Basic` | Only when the user put credentials in the URL, and only to that origin |
| `Referer` | Not at all, unless a referrer was supplied and a server refused the first request without it (`403`). From that retry on, with every request of the same download: the spans that follow, a new walk from the original address when the address expired, and the first request after a fresh start (`roadmap.md`, D23) |

The value of `Referer` is cut down the way browsers cut it by default, for each destination anew: the whole address of the page for a destination of the same origin, the origin of the page alone for another origin, and nothing from an `https` page to an `http` destination. It follows a redirect, also to another origin, which is then told the origin of the page and never its path or its query.

No cookie is stored or sent, and nothing in a request names the machine, the user, the destination folder or the name chosen for the file. Cookies and headers a user adds arrive with the browser hand-off of Phase 7 and will extend this table.

## 5. Segment map

For a known total $T$ the download owns an ordered list of segments $s_k = [a_k, e_k]$, each with a write cursor $c_k$ where $a_k \le c_k \le e_k + 1$.

Invariants, asserted on every mutation in debug builds and covered by property tests:

1. **Exact cover**: $a_0 = 0$, $e_{last} = T - 1$ and $a_{k+1} = e_k + 1$. No gaps, no overlaps.
2. **Single owner**: at most one worker owns a segment, and only the owner advances its cursor.
3. **Monotonic**: a cursor never moves backwards within a generation.
4. **Fencing**: every write carries the download's generation number. A restart from zero increments it, and the writer discards writes from older generations.

Operations are `split(k, m)`, `coalesce()` and `reset()`. Completed neighbours are merged at checkpoints, so the persisted table holds at most about twice as many rows as there are connections.

As built in Phase 4B (`segment-manager`, `map.rs`):

- A segment also records how far its owner has **asked** a server, $r_k$ with $c_k \le r_k \le e_k + 1$. Only the bytes beyond $r_k$ can change hands, and a split is refused anywhere else. This is a fifth invariant, checked with the other four: nothing that is on its way is cut.
- A segment has a name that the map never uses twice. A worker addresses its segment by name, so a split or a merge elsewhere does not disturb it, and a worker of an earlier generation finds nothing it can change: that is the fencing of the map. The fencing of the file is the writer's, as in Phase 4A.
- A segment that becomes complete loses its owner at that moment. The worker is then free to ask for work (section 6.2).
- Besides `reset()` there is `collapse()`, for the fallback of section 8.5: it keeps what has arrived without a gap from the start of the file and gives up the rest. Because bytes that were received are given up, it begins a new generation too.
- A call that breaks a rule is refused and leaves the map as it was; the download then ends with an internal error instead of writing a byte to the wrong place. In a debug build every change is followed by a check of all five invariants, so every test of the engine runs with them asserted.
- The property test runs random sequences of all operations, including calls that must be refused, against an account of how often each byte arrived. Twelve deliberate mistakes in the map, among them a split inside a request, a merge of an unfinished segment and a cursor moved by a stranger, were each caught by it.

## 6. Request strategy

### 6.1 Bounded request spans

A worker never asks for its whole segment at once. Each request covers a span sized from that connection's own measurements:

$$\text{span} = \operatorname{clamp}\bigl(r \cdot \max(10\,\text{s},\ 50 \cdot \text{TTFB}),\ 1\,\text{MiB},\ 256\,\text{MiB}\bigr)$$

where $r$ is the connection's smoothed rate and TTFB its smoothed time to first byte. The span never extends past the segment end, and a media source may impose a lower cap.

Reasons:

- The response is always read to its end, so the keep-alive connection is reused for the next request with no new TCP or TLS handshake.
- Work beyond the current span has not been requested yet, so it can be handed to another connection without aborting anything.
- Each request returns its own status, giving a clean signal for throttling (`429`, `503`) and for changed sources.
- Request overhead stays near 2 % of transfer time even when the server is slow to respond.

As built in Phase 4A: while no rate has been measured, a span is the shortest one, 1 MiB. The first reading of the rate exists after 250 ms, so a fast transfer begins with a run of 1 MiB requests. Measured on the loopback interface at about 400 MiB/s: 105 to 126 requests for a 2 GiB file, where about ten would do at the longest span. From a public site at 7 MiB/s: 4 requests for 98 MiB. On a real connection the run is a handful of requests; it is a candidate for tuning in Phase 10.

### 6.2 Dynamic segmentation by work stealing

A download begins as one segment $[0, T-1]$ on one connection. Whenever a connection needs work (it is new, or it finished its segment):

1. Find the segment with the largest **unrequested tail** $U$ (bytes beyond the owner's current span).
2. If $U \ge 2 S_{min}$ (default $S_{min}$ = 2 MiB), split that tail at its midpoint. The asking connection takes the upper half as a new segment.
3. Otherwise the connection retires. Near the end of a file the connection count falls naturally; no range is ever fetched twice.

Splitting the largest tail first produces balanced parts without a fixed up-front split, and nothing in flight is cancelled.

As built in Phase 4B (`download-engine`, `ranged.rs`):

- Every connection of a ranged transfer is a worker with a task of its own, so that several connections can be decrypted on several threads. The connection the download began with goes on with the answer to its first request; every further one has a line of its own (section 12). A file whose size no answer has stated is fetched by one worker from a cursor, as in Phase 4A, and never has a second.
- A worker that needs work first takes a segment that nobody is fetching: the one with the most left. Only when there is none is a tail split.
- **A connection that waits owns nothing.** A worker whose request failed gives its segment up before it waits (section 15). Whoever needs work next continues it from its cursor, the same worker when it comes back or another one that finished its own in the meantime. A connection that keeps failing therefore never stands in the way of the file.
- **A worker is never cut off.** What concerns the whole download, a changed source, a full disk, the user's stop, is told to every worker, and each hands the bytes it holds to the writer before it ends. A segment's cursor moves only after the writer has taken the block.
- A file that was fetched in parts is called complete only after two checks: the map has become one complete segment from the first byte to the last, and the writer, which keeps the ranges it wrote and refuses a byte offered twice, holds exactly one range of the file's length (section 18).
- Shown by test with a fixed two, four and eight connections: every byte of the file was asked of the server once and none twice; a fast connection that finishes takes over until the slow one, held to 100 KiB/s, has delivered less than a quarter of a file that began half and half, without an answer being cancelled; a file with one byte less than two smallest segments beyond its first span stays on one connection.

As built in step 6 of Phase 5A (`roadmap.md`, D39): **the answer to the first request is spoken for before the download looks for more work.** The connection a download began with holds the answer to its first request, which carries the first span of the file. Until this step that span was entered in the map by the task of that connection, when it first ran, and a download that was to have several connections from its start looked for work for the second right after it had started the first. Where the task of the first had not run by then, the download found a file of which nothing was asked for, and cut it in two at its middle, and not what lay beyond the first span. A file a little larger than the smallest segment then went over two connections, against step 2 above; and where the first answer reached beyond the middle of the file, the two would have met at a byte the writer refuses to take twice, and the download would have ended as `internal` with nothing written twice. It took a machine whose threads were all busy at that moment: the test for the small file failed in two runs on the Linux runner, and never on the development machine. A download begins with several connections only where it is given a fixed number of them, which the tests and the harness do and the service does not; with the controller it begins on one, and the map is asked for more work an epoch later at the earliest. The span is now entered before the task is started. Shown by a test that holds the first answer back for 300 ms after the download has it: one connection and one request in that time, where the order of before gives two and three.

### 6.3 Sequential mode

Used when ranges are unsupported, the total is unknown, content encoding is applied, or the destination filesystem cannot take out-of-order writes efficiently (section 8.3). One connection, in-order writes. The UI states why.

## 7. Response validation

Applied to every range response before a single byte is written:

| Check | On failure |
|---|---|
| Status is `206` | `200`: abort without reading the body, then run the changed-source logic in section 10. Others: section 15 |
| `Content-Range` parses, and its first byte equals the requested first byte | `range_invalid`; nothing written |
| Returned last byte is not beyond the requested one | Read only up to the requested end |
| Returned range is shorter than requested | Accepted (RFC 9110 allows it); the next request continues from the new cursor |
| Total in `Content-Range` equals the recorded total | `source_changed` |
| `ETag` / `Last-Modified` equal the recorded values | `source_changed`, with the exception below |
| `Content-Length` equals the range length | `range_invalid` |
| Body length equals the declared length | Short: retry from the cursor. Long: stop at the expected length and close the connection |

Resume and follow-up requests carry `If-Range` when a strong validator exists, so a changed file produces an immediate `200` instead of mismatched bytes. Weak validators cannot be used in `If-Range`; they are compared on every response instead.

**Mirror exception.** Some load-balanced hosts return a different ETag from each backend for identical content. If connections disagree on ETag while size and `Last-Modified` agree, the ETag is ignored for that download, identity drops to `weak`, and the event is logged.

**Across several connections** (as built in Phase 4B). What is known of the file, its validators, its size, the address it comes from, is one record for all connections of a download:

- The mirror exception is applied once, for all. A connection whose request still carried the tag that was set aside, and that is answered with the whole file for it, asks again without the tag.
- A connection that has delivered parts of the file and then meets other validators or another size has met a changed file: every connection ends, and the file starts over as one new generation.
- A connection that has delivered nothing yet and meets another file, or the whole file, or another range than it asked for, may only have reached a machine that cannot be trusted with ranges. With other connections at work, its answers count as failed checks of that connection: it asks twice more, is then given up, and the download goes on with the connections that work and adds no further one. The host is remembered as unreliable with ranges for as long as the engine runs, and a later download from it stays on one connection. If the file did change, the connections that have delivered parts of it find out at their next request. Shown by test for each of the three wrong answers: nothing of them is written. A connection that has shown that it works does not end for want of work while another has shown nothing yet: what that one was given comes back if it is given up, and the one that works takes it. Until Phase 4D it ended as soon as its own part was fetched and nothing was left to divide. If the others were slow to answer, as they are over a long way or through a proxy, the last of them was then judged as the only connection of a download is, and the download waited for the user with a part of the file, or began the file anew, although one connection had worked all along. Shown by test, with further connections that answer late.

**What follows a response that fails these checks** (as built in Phase 4A). Nothing of it is written, and the body of a response that is not used is not read. The same span is asked for again, at most twice, with the waits of section 15. If the server still sends nothing usable, what happens depends on what has been kept:

- Nothing of the file is on disk yet: the download goes on as one sequential stream (section 6.3).
- Part of the file is on disk: the download stops in `needs_attention` with `range_invalid`, and the user decides. Partial data is not discarded to try another way without asking (section 10).

A `416` to a follow-up request is read by the length it reports:

| The server reports | While | Conclusion |
|---|---|---|
| A length equal to what has arrived | The total was unknown | The file is complete, `size_verified` |
| No length | The total was unknown | The file ends here, `unverified` |
| A length below what has arrived, or different from the recorded total | Either | `source_changed` |
| Anything else | The request was inside the file | A range the server refused: handled as a failed check, above |

## 8. Write path

```text
network chunk -> limiter -> pooled block -> bounded write queue -> writer thread (positional write) -> block returns to pool
```

### 8.1 Buffers and backpressure

- Blocks come from a fixed pool: block count × block size equals the mode's buffer budget (section 16).
- The pool is the engine's, shared by its downloads (decided with the plan of Phase 4B, `roadmap.md` D29; built in that phase). Every active download is guaranteed two blocks; the rest go to whichever download needs them. Phase 4A built one pool per download, which was the same thing while there was one download. With one pool each, five downloads in Performance mode could hold 240 MiB of blocks, and the engine's memory target would mean nothing.
- As built in Phase 4B: a download registers with the pool when it starts and takes its blocks through its share. Below two blocks it takes whatever is free. Beyond two it takes a block only if the blocks kept for the other downloads stay free, so a download that arrives while another holds the whole pool gets the next blocks that come back, ahead of the one that holds them. Those who wait are served in the order in which they came. If more downloads are registered than the pool has pairs of blocks for, each is kept $\min(2, \lfloor \text{blocks} / \text{downloads} \rfloor)$. A wait that is given up loses nothing. The time a download's connections wait for a block is counted, as the controller's sign that the disk is the slow side (section 13).
- A worker that cannot obtain a block waits. While it waits it does not read its socket, so TCP flow control slows the sender. This single mechanism bounds memory regardless of file size, connection count or disk speed.
- There is one user-space copy per byte (network chunk into block). TLS decryption is expected to dominate CPU cost, so removing this copy is not planned unless profiling shows it matters.
- Outside the pool, each connection has one buffer: the one the HTTP library reads its socket into. Since Phase 4B it has an exact size of 64 KiB (`roadmap.md`, D30), which is also the most a body hands over in one piece and the most the head of an answer may have (section 15). Left to itself the library lets that buffer grow with the speed of the connection, to 504 KiB and more for each connection of a download, and eight connections took a download to the edge of its memory target and beyond. The library's own *largest size* is no limit: set to 64 KiB, it leaves a buffer of 120 KiB, which a test found. Measured on Windows with the pool in full use: 2.3 MiB over the pool with one connection and 3.2 MiB with eight, where it had been 3.5 to 3.8 and 6.7 to 8.1 (`reports/data/phase-4b/read-buffer/summary.txt`). What the size costs, and what other sizes would, is in the same file; whether it stays at 64 KiB is open (`roadmap.md` §2.1).
- A partly filled block is flushed when its request ends, at a checkpoint, on pause, or after 1 s without data.
- As built in Phase 4A, a block is allocated when it is first needed and then kept until the download ends. Since Phase 4B the pool outlives a download: a block is kept while any download is registered, and the memory is given back when the last one leaves, so an engine without downloads holds no buffers. A download whose disk keeps up never holds the whole budget. Measured on Windows: peak private memory of the harness is about 4 MiB plus 1 MiB for each block in use, and 20.4 MiB at most with all 16 blocks in use, for 2 GiB and for 8 GiB alike (`reports/phase-4a.md` §6). The owner decided on 2026-12-02 to keep it so (`roadmap.md`, D22): a download that does not need its pool does not take it.

### 8.2 Writers

Positional writes (`pwrite`, or `WriteFile` with an offset) run on a small blocking pool. Each download has its own short write queue, so a slow destination does not stall other downloads. Ordinary buffered I/O is used; durability comes from checkpoints, not from unbuffered writes.

Each segment tracks three cursors: `received` (taken from the network), `written` (handed to the OS) and `durable` (covered by the last successful sync and recorded in SQLite).

As built in Phase 4B, a segment has one cursor: what has been handed to the writer. What the writer has handed to the operating system it keeps itself, as ranges of the file, joined where they touch; a block that would cover a byte a second time is refused and the download ends with an internal error. The `durable` cursor arrives with checkpoints in Phase 4C. Decided with the plan of that phase (`roadmap.md`, D36), not yet built: it is no third cursor. What is on the disk for sure is what the writer says at a checkpoint: it puts the file on the disk and returns the parts of the file it has written (section 9).

### 8.3 One partial file, no merge step

All segments write into a single partial file at their final offsets. Completion is a rename, so there is no rebuild pass, total disk writes equal the file size, and peak disk use equals the file size. The cost is that the filesystem must accept writes at high offsets cheaply, which is detected per volume rather than assumed:

| Volume capability | Strategy |
|---|---|
| Windows volume reporting sparse-file support (NTFS and others) | Set the length and mark the file sparse. Without the sparse flag NTFS zero-fills everything between the valid data length and a high-offset write, which would stall segmented writes |
| Linux filesystem supporting `fallocate` | `fallocate` (extents reserved, nothing written). If unsupported, `ftruncate` to a sparse file. An emulation that writes zeros is never used |
| macOS APFS / HFS+ | `F_PREALLOCATE` (contiguous, then non-contiguous), then `ftruncate` |
| No sparse support (FAT32, exFAT, some network shares), or a volume that fails the checks in section 8.5 | **Sequential mode**: one connection, in-order writes, no preallocation. It works on every filesystem. Per-segment part files with a final join is a Phase 10 option if benchmarks justify the extra disk writes |

A file larger than the filesystem's limit (FAT32: 4 GiB − 1) fails before any transfer with `fs_too_large`. Free space is checked before allocation against the total size plus a reserve (default 200 MiB).

### 8.4 Partial file placement

- Default: `<destination>/<filename>.<id>.dlmpart`, created with exclusive-create and without following links.
- If the destination is inside a cloud-synchronised folder (OneDrive, Dropbox, iCloud Drive and similar), the partial file lives in the app's partials directory on the same volume instead. Otherwise the sync client would keep uploading a file that changes continuously. The finished file is moved into place by rename.

As built in Phase 4B (`platform-services`, `cloud.rs`). Each client is recognised by what its maker documents; nothing is asked of the client and no program is started. The lookup reads a few environment variables, looks whether a handful of folders exist, and reads one small file of Dropbox's.

| Client | Recognised by | Tried against the real client |
|---|---|---|
| OneDrive | The environment variables it publishes on Windows | In part: the installed client sets the variable on the development machine and the lookup finds its folder. No download was made into that folder |
| Dropbox | The folders named in its `info.json`: `%APPDATA%\Dropbox` or `%LOCALAPPDATA%\Dropbox` on Windows, `~/.dropbox` on macOS and Linux | No: with the file planted in a scratch folder |
| iCloud Drive | `iCloudDrive` or `iCloud Drive` in the user's folder on Windows; `~/Library/Mobile Documents` on macOS | No: with the folders planted |
| Google Drive on macOS, and every client there that uses the system's file provider | `~/Library/CloudStorage`, and the older `/Volumes/GoogleDrive` | No: with the folders planted |
| Google Drive on Windows | `My Drive` and `Shared drives` at the root of a drive: the two folders of the drive the client adds, by the names of its English interface, whatever the drive's letter | No: the rule reads the path alone |

Not recognised, because the clients document nothing to recognise it by: a folder the user moved iCloud Drive to; a folder that Google Drive mirrors, whose place the user chooses; and Google Drive's drive on Windows under the translated folder names it has in other languages. A partial file in such a folder sits next to its destination, as in any other folder. A folder of the user's own called `My Drive` at the root of a drive is taken for Google's; all that follows is that its partial files are kept in the application's folder until they are complete.

### 8.5 Fallback and filesystem tests

Positional writing into a sparse or preallocated file is used only where it is known to be cheap. Everywhere else the engine uses sequential mode, which asks nothing of a filesystem beyond writing a file in order.

The choice is made per volume, in this order:

1. **Declared capability.** Windows: the volume's sparse-file flag. Linux and macOS: the result of the preallocation call and the filesystem type.
2. **Observed behaviour.** Before a second connection is added, the first write beyond the current end of data is timed. If it takes far longer than a write of that size should, which is the signature of zero-filling, the download drops to sequential mode and the volume is treated as unsuitable for the rest of the session.
3. **Errors.** Any failure of preallocation, of marking the file sparse, or of a positional write, other than a full disk or a permission problem, switches the download to sequential mode.

Dropping to sequential mode keeps the contiguous data already written from the start of the file, collapses the segment map to one segment that continues from there, and discards the small amount written elsewhere. Sequential mode keeps every other guarantee of the engine: bounded memory, checkpoints, validation, integrity checks, and resume where the server supports ranges. What it gives up is multi-connection speed on that volume, and the interface says so.

If a volume reports that it cannot sync file data, the download continues, is marked "durability not guaranteed on this volume", and every resume performs the overlap check in section 10 before continuing.

As built in Phase 4B, on Windows. A download on one connection is written in order and its partial file grows as it arrives, exactly as in Phase 4A; nothing below happens until a second connection is to be added.

1. When the first answer states a size, the volume is asked for the largest file it holds. A file beyond that fails there with `fs_too_large`, before any of it is fetched, on one connection as on several.
2. Before the second connection is given work: the free space of the volume is compared with what is still to be written plus the reserve of 200 MiB, and a volume that is too full stops the download with `disk_full`, waiting for the user; the volume's flag for sparse files is read, and without it the download stays on one connection; the partial file is marked sparse and given its full length. A full disk, a file too large and a refusal are failures here as they would be for a file written in order; any other refusal leaves the download on one connection.
3. From then on the writer times every write that lies beyond the end of the data. One that takes longer than a second is the mark of a volume that fills what lies between with zeros. Every connection is then told to end; what has arrived without a gap from the start of the file is kept, the file is cut back to that, and the download goes on over one connection, in order. This is not a fresh start: the download's generation stays, and only the writer's own fence moves on, so that blocks of the connections that ended cannot land in the file that is now written in order.
4. The folder is remembered for as long as the engine runs, and later files in it or under it are written in order from the start. The design says "the volume"; the folder is what the engine can name without a further call to the system.

Whatever decided, the download says so in a note and in its report. Shown by test with volumes that are played by the test sink: one without sparse files, one whose writes beyond the end take 300 ms, one that holds no file beyond 400,000 bytes, and a reserve no volume has; and on NTFS for real, where the partial file has its full length while four connections write at four places.

Each cell of this matrix is tested for the strategy chosen, for correct segmented output or a correct fallback, and for a correct file after a kill and resume.

| Platform | Filesystems | Where the test runs |
|---|---|---|
| Windows | NTFS | The development machine and CI |
| Windows | ReFS, exFAT, FAT32, an SMB share | CI runner, using virtual disks and a loopback share |
| Linux | ext4, XFS, Btrfs, tmpfs, exFAT, FAT32 | CI runner, using loop-mounted images |
| macOS | APFS (case-insensitive and case-sensitive), HFS+, exFAT, FAT32 | CI runner, using disk images |
| Any | NFS and other network filesystems | Not planned for automation; reported as untested until it has been run |

A row that cannot be run on the available runners is reported as untested, never assumed.

### 8.6 Where file bytes are allowed to go

File content has exactly one path: from the network, through the buffer pool, into the destination file or its partial file on the user's disk. It is never written to SQLite, to logs, to events or to any other store, and no component is able to send it anywhere. The only things derived from content are digests, which are computed locally.

Tests from Phase 4A hold this in place. The test server fails the suite if it receives anything other than a GET or a HEAD without a body. Every connection the engine makes is logged and must go to the test server. Byte sequences sampled from each downloaded file are searched for in the database and its journal and must not be found. During a large download the application's own data folder may grow only within the database and log bounds.

## 9. Checkpoints and crash consistency

Progress is recorded only after the data it describes is durable. Per download, every checkpoint interval, and always on pause, stop, completion and graceful shutdown:

1. Snapshot the `written` cursor of every segment.
2. `fdatasync` / `FlushFileBuffers` the partial file on the blocking pool.
3. In one SQLite transaction store the snapshot as `completed_bytes`, merge completed neighbours, and update `downloads.downloaded_size`. All active downloads share one transaction per interval.

Consequences:

- The recorded cursor never exceeds durable data. After a crash or power loss the engine resumes from the recorded cursors; at most one interval of data per connection is fetched again.
- A lost SQLite commit is harmless: the older record is still a valid, more conservative description of the file.
- Segment splits are persisted only inside checkpoints. A crash in between falls back to the previous map, which still covers the file exactly.
- Cost: one sync per active download and one small transaction per interval. Individual progress updates are never written to the database.

As built in Phase 4C (`phase-4c-plan.md` §4.1 to §4.3; `roadmap.md`, D36):

- **One rule, for every write.** The record never says more than the disk holds. What makes the record say more is written to the file first; what makes it say less is written to the record first, with full durability, before the file is touched. So bytes that arrived are synced and then recorded; and the path of a partial file that is about to be created, a fresh start, and the fallback to one connection are recorded and then carried out. A stop between the two leaves a file that is ahead of its record, or a record of a file that does not exist yet and of which nothing is claimed, and never a record that is ahead of its file.
- **What a checkpoint stores.** The writer is asked: it finishes what is queued, puts the file on the disk, and returns the parts it has written. Each part is stored with the gap behind it as one row of `segments`. A boundary between two parts of which the upper holds nothing yet is not stored, and the next run cuts the file anew as it needs. Step 1 above, "snapshot the `written` cursor of every segment", is replaced by this: since Phase 4B the writer is what knows which bytes are in the file.
- **One tick for the engine,** while at least one download is active. A download that received nothing since its last checkpoint is not synced and not written. A download that arrives as one stream, from a server without ranges, cannot be continued; it is not checkpointed, and its record claims nothing until the file is complete.
- **The interval** is 10 seconds in the Balanced and the Performance mode and 30 in Economy. A tick that comes late is not made up for: the next one is a whole interval away. A checkpoint is the sync of the file, on the writer's own thread, and then one transaction for every download that was synced.
- **What a forced end costs** (`roadmap.md`, D37): no more than the data of one checkpoint interval, plus what was in memory and on the wire. What is in memory is at most the buffer pool. Measured by ending the program by force 240 times (`reports/phase-4c.md`, section 5.2): every file was completed correctly afterwards, and no end cost more than that.
- **What a checkpoint costs** (`roadmap.md`, D40). The writer stands still while its file is put on the disk. Where the network is the slow side, which is every download from the internet on a disk that keeps up, that is 5 % of a run at most: measured at 32 MiB a second, three checkpoints took 147 to 161 ms each, 1.42 % of the run, and the download was as fast with records as without. Where the disk is the slow side the wait is the disk's, and it is reported and not limited: the bytes have to reach the disk either way, and a download without records waits for the same disk in writes that do not return. Measured on a drive that wrote 114 to 189 MiB a second that day: 19 % of a run of 8 GiB. Such a drive can also hold a checkpoint up: one that was due at 10 seconds was on record at 33. The record is then older than one interval, and what it lacks is still what one interval brought, because the writer takes nothing more while it waits. Phase 10 looks at this again on a drive whose speed holds still.

## 10. Resume and source revalidation

1. **Local check.** The partial file must exist, be a regular file, and have the expected length. After a clean stop its recorded length and modification time must still match. Missing file: `part_missing`.
2. **Revalidate with the first resumed request**, using `If-Range` when a strong validator exists, and comparing validators and total size on the response in all cases.
3. **Weak or absent validators.** Before continuing, the last 64 KiB before one or two cursors are fetched again and compared with the bytes on disk. A mismatch is treated as a changed source or a damaged partial file.
4. **Outcomes.**
   - Match: continue the incomplete ranges only.
   - Changed source: the generation is incremented and the download restarts from zero into a fresh partial file. This is automatic by default and logged; a setting switches it to ask first (`changed_source`, built in step 8 of Phase 5A: "Asking first", below). As built in Phase 4A, a download starts over by itself at most three times; a file that has changed again after that waits for the user (`needs_attention`, `source_changed`).
   - Server no longer honours ranges: retry a limited number of times, then ask before discarding partial data.

Data is never appended to a file whose source may have changed.

As built in Phase 4C (`phase-4c-plan.md` §4.5; `roadmap.md`, D36):

- **The length a partial file must have.** After a clean stop: the recorded length and modification time, exactly. After an unclean one: at least the end of the last part on record, and the full length if the parts lie apart. A longer file is no fault: it holds bytes that arrived after the last checkpoint, and they are fetched again. A file that is gone while its record claims bytes is `part_missing`; one that is shorter than its record, or that was changed after a clean stop, is `part_corrupt`. The file is opened without following a link.
- **The first request of a resumed download** starts at the original address, so the redirects are walked anew, and asks for bytes that are missing; with a strong entity tag it carries `If-Range`.
- **The overlap of step 3** is taken at the end of the lowest and of the highest part that hold data, up to 64 KiB each, and also with a strong tag on a volume that could not sync (section 8.5). It is compared in memory; nothing of the file is sent anywhere.
- **A changed source** starts over in the same partial file, emptied, as Phase 4A built it, and not in a fresh one: the record of the new generation is written before the file is emptied.
- **A resumed download begins on one connection,** like every download, and the controller decides again. What a host has shown is kept in memory only (section 12).
- **Credentials that were written into the address** are not stored by the engine (`security.md` §3), and are no part of a record. A download continues with them while the engine runs; after it has ended, a server that asks for them leaves the download waiting, with its partial file kept. Since step 7 of Phase 5A the download service stores them sealed where a key is kept for that, and hands them back to the next engine, which then takes the download up without asking; where no key is kept, the download waits as before (`security.md` §8).
- **What it takes, measured** (`reports/phase-4c.md`, section 6). A pause closes every connection within 6 ms of the request; the record says `paused` when the file is on the disk, 0.13 to 0.35 s later for 256 MiB that had arrived at 256 MiB a second, and in one run of twelve 0.85 s. The next run of the program has its first new byte in the file 75 to 160 ms after it was started with a strong entity tag, after one request, and 95 to 205 ms with the overlap, after two or three; the overlap is 64 KiB for each of the one or two parts that are compared.

As built in step 6 of Phase 5A (`phase-5a-plan.md` §4.5; `api.md` §1.9):

- **What a download is taken up with.** Whoever takes a download up says how: that what was fetched is to be given up, that the file is to be kept although its digest is not the one it should have (section 11), or that the download is to ask before it gives up what it holds. Each is the user's answer, or follows from one. A download that is taken up without any of them does what this section says above.
- **Told to start over,** a download gives up what it holds before it asks anything: the generation is counted up, the partial file is emptied, and the history says that the file was begun again, without a failure. Where the partial file is gone, the record names none from then on, and the download makes its file as a new one does. It says `connecting` from its first state on, and never that it is finishing a file it is about to give up.
- **What cannot be gone on from waits under `cannot_continue`:** a partial file that is gone (`part_missing`), and answers that cannot be taken while part of the file is on the disk (`range_invalid`, section 7). Until this step both waited under `source_changed`, for want of a kind of their own. `source_changed` is left for what its name says: a file that has changed again after three fresh starts, and a download that is to ask first.
- **Asking first.** A download that is to ask first waits under `source_changed` where another would start over because its server has another file, if it holds anything. It keeps what it holds, in the generation it is in, and the user says whether to start over. One that holds nothing has nothing to ask about, and begins. The service asks for this once for each new address: the first time a download asks an address it was given with `downloads.refresh_url`, where nothing has shown yet that the file there is the one the download holds part of. The setting that makes every download ask first, which the outcomes above name, is built since step 8: `changed_source` (`api.md` §1.9), `start_over` unless the user says `ask`. With `ask`, every download that is given a place from then on asks before it gives up what it holds. One that is answered with "start over" begins again, and asks again if the file changes once more while it holds part of it. A download that already waits is not answered by a change of the setting, and a partial file that is not what its record says of it is begun again without a question under either: that is no changed source, and there is nothing whole to keep.
- **Every moment of a record is in milliseconds since 1970.** When a download was completed and when its next attempt is due were whole seconds until this step (`roadmap.md`, D62).
- **What the history is told** (`database.md` §3.4): that a download was taken up with what it held, and how much that was, written with ordinary durability, since a note that a power cut takes back is missed by nobody; that its file was begun again, with the failure that led to it or without one, in the write that gives up what was fetched; and what the check of the whole file came to (section 11).

## 11. Integrity levels

Every completed download reports the level it actually reached:

| Level | Meaning |
|---|---|
| `hash_verified` | The whole-file digest equals a reference digest |
| `size_verified` | Every range was written exactly once and the byte count equals the server-declared length |
| `unverified` | The server never declared a length, so only a clean end of stream was observed |
| `mismatch` | A check failed. The file stays a partial file and is never moved into place automatically |

Reference digests come from the user (Add dialog), from a checksum file the user points to, or from response headers when present: `Repr-Digest` / `Digest` (RFC 9530), `Content-MD5`, and provider checksum headers such as `x-goog-hash` or `x-amz-checksum-*`.

Hashing runs after the transfer on a blocking thread with a bounded buffer. It is never done inside the network path. Without a reference digest the engine does not read the file again by default; "Compute SHA-256" is available on demand and as an opt-in setting.

A computed hash with nothing to compare against is shown as a computed value, not as verification.

Decided on 2026-12-04 with the plan of Phase 5A (`phase-5a-plan.md`; `roadmap.md`, D50 to D56), and built in step 9 of that phase (D53; "As built in step 9", below): the digests a server states are read in Phase 5A. SHA-256 and SHA-512 from `Repr-Digest`, `Digest` and `x-amz-checksum-sha256`; MD5 from `Content-MD5`, `Digest`, `x-goog-hash` and `x-ms-blob-content-md5`; SHA-1 from `x-amz-checksum-sha1` and `Digest`; CRC-32C and CRC-32 from `x-goog-hash` and `x-amz-checksum-crc32c` and `-crc32`. A download has one reference digest: the user's if there is one, otherwise the strongest a server stated, and the record says where it came from. A digest a server stated shows that the file arrived and was stored as that server holds it, and not that the server is honest. `Content-MD5` is taken from an answer that carries the whole file and never from one that carries a range, and a provider's checksum that is marked as made of parts is not used. A checksum file is text the user supplies, at most 64 KiB; the engine finds the line for the file and fetches no such file itself. A digest that does not match no longer ends the download as failed: it waits for the user (`digest_mismatch`), who may download again or keep the file anyway, and a file that is kept is on record as kept against a mismatch.

As built in step 6 of Phase 5A (`roadmap.md`, D56; the digests a server states are step 9, below):

- **A digest that does not match waits for the user.** The file is whole, and stays a partial file. Its record says `mismatch` and holds the digest the file has beside the one it was to have; the download is `needs_attention` under `digest_mismatch`, with the failure `hash_mismatch`. Until this step it ended as `failed`.
- **Download again:** the download is taken up to start over (section 10), and its file is checked when it is whole again.
- **Keep anyway:** the download is taken up to keep the file. The file is not read again; it is given its name, and the download is complete at the level `mismatch`, on record for good with both digests.
- **What the answer to keep counts for.** For a file that was checked and found not to match, and for no other: a download that has no such check behind it, one that was paused half way, goes on as any download does, and its file is checked when it is whole. And it counts while the digest the file is to have is another than the one it has. If the digest on record was corrected since, and the two are equal, there is nothing to keep the file against: it is read again, and is `hash_verified`. No record says of two equal digests that they differ.
- **Taken up without the answer,** as it is where the engine ended between the answer and the download's turn, the file is read again and the download waits again: nothing is kept that the user has not said to keep.
- **What a check came to is in the history** as `verified`, with the level. For a file without a reference digest it is written with the record that says the whole file is on the disk, where the size is all there is to check. For one with a reference digest it is written when the file has been read, whichever way the comparison went. A file that is kept is not checked again: its history holds the check that failed and the answer, and no further check.
- The harness still ends with exit code 4 for a digest that does not match, which now reaches it as a download that waits.

As built in step 9 of Phase 5A (`roadmap.md`, D53, D63 and D70; what a client sees of it is in `api.md` §1.9, "Digests, as built in step 9"):

- **One reference, and where it came from.** A download is given, or takes, at most one digest its file must have: an algorithm, its bytes, and one of three origins, the user, the text of a checksum file, or the server. The record holds it from the moment it is known, and the digest that was computed of the file beside it. The algorithms are SHA-512, SHA-256, SHA-1, MD5, CRC-32C and CRC-32, in that order of strength; `ipc-protocol` defines them once, with the one way a digest is written, for the reader of the headers, the hasher and the records alike.
- **The user's decides.** A download that has a digest of the user's, or one from a list the user supplied, is compared with it, and nothing its server states is looked at or noted. Every other download takes the strongest digest that the first answer of its file states.
- **Reading what a server states** is `network-manager`'s, with every other header (`headers/digests.rs`): `Repr-Digest`, `Digest`, `x-goog-hash` and `x-ms-blob-content-md5` from an answer that carries the file or a part of it; `Content-MD5` and the checksums of S3 only from one that carries the whole file. Base64 is read strictly. Left out, each with a note that repeats no value: what cannot be read, an algorithm the engine does not compute, a value of another length than its algorithm has, two values of one algorithm that differ, a checksum of S3 that is made of the parts of an upload, and a hash of Google's storage for an object that is kept in another coding than the answer is sent in. An answer that carries no file states nothing. Since step 1 of Phase 5B the history of the download says why as well, in one of four words (section 21).
- **Only of a file that is stored as it was sent.** A digest a server states is of the bytes of its answer. Where the engine decodes the body before it stores it (section 4.1), those are not the bytes of the file: nothing is taken, and a note says so. A gzip file that its server labels as gzip-encoded on top is stored as sent, and is compared.
- **It is on record with the first answer,** in the write that says what the server showed of the file, before a byte of the file is written. A download that is taken up with part of its file is compared with what is on record when the file is whole, whatever its server states by then: no later answer of the same file changes it.
- **It goes with the file it was stated of.** When what was fetched is given up (section 10), because the file changed at its source or the user said to download again, a digest of the server's is off the record in the same write; the first answer of the next generation says what that file is compared with, which may be nothing. A file that arrived as one stream and is taken up again begins with its first byte in the generation it was in, and is compared with what that first answer states. A digest of the user's stays through all of it.
- **One reading.** The file is read once, with the algorithm of its reference and no other, through one buffer of 1 MiB, on a thread that may block, after the last byte is on the disk and before the file gets its name. `segment-manager` computes any of the six, and several in one pass for a caller that wants them (`digests_of_file`); the CRCs are computed from tables, without code of the processor's own (D53). A download that has nothing to be compared with is not read a second time.
- **What a mismatch says.** "the MD5 of the file is …, not …", and behind it "as its server states" where the digest was the server's: the file did not arrive as the server holds it, or the server states what is not so. Either way the download waits under `digest_mismatch` as since step 6, with both digests on record.
- **A digest that is given afterwards.** The engine takes up a download that waited for a mismatch as any other whose file is whole: the file is read again and compared with what the record holds by then. The service makes that the answer when the user gives such a download a digest (D63).
- **The digest of a completed file, on request** (`digest_of_completed_file`): read only if what is under the name is a plain file of the length the download left, and never through a link, as a file is removed only then (`remove_completed_file`).
- **The harness** prints the digest a file was compared with, as `MD5 …` in its text and as `digest` in its JSON, written with the name of its algorithm. `sha256` stays what it was since Phase 4A and holds the digits where the digest is a SHA-256. `--sha256` gives the user's digest, as before; a mismatch with what a server stated ends with the same exit code, 4.
- **Not built:** the engine asks no server for a digest (`Want-Repr-Digest`), reads none from a redirect or a metalink, and has no setting that computes a digest for every file.

## 12. Connection manager

- **Permits**: a global connection semaphore, a per-host cap (scheme + host + port) and a per-download cap. A worker holds one permit of each kind for as long as it owns a connection. As built in Phase 4B, the three are one permit that counts against all three ceilings at once. It is taken before a socket is opened, it is a part of the connection, and it is given back when the socket is closed and not before, at whatever stage the connection fails: a test lets one fail at each stage with a single permit for the whole engine, and the server never sees two connections. Waiting for a permit is waiting for other downloads, so it is not counted against the time a server has to answer.
- **Fair share**: with several active downloads the global budget is divided by priority weight, $cap_d = \max\bigl(1, \lfloor C_{global} \cdot w_d / \sum w \rfloor\bigr)$. A download above its share shrinks at request boundaries; nothing is aborted. As built, a host's ceiling is divided in the same way between the downloads that have a connection to that host or are waiting for one, so that a download which arrives at a host another one has filled is not left outside. A download is never forced: it is told that it holds too many, and gives a connection up when that connection has finished its span. A preflight takes a permit like a download.
- **No further connection waits for its permit.** As built in Phase 4B: the first connection of a download waits for its turn, as a download must. A connection beside others never waits. The coordinator takes its permit before it starts the worker, without waiting, and only once there is work for it; a worker whose connection is gone, after a failure or because the server closed it, takes a new permit without waiting, once it has a span to ask for, or ends and leaves the span to the others. The reason is what a waiting worker would hold: a span it has asked for, which nobody else may fetch. When a download has more connections than it may have, a permit that no connection has used yet is given back first, and only then is a connection that works closed at the end of its span; of several that ask at the same moment, only as many go as are too many. This rule replaced an earlier one in the same phase. Repeating the tests under load had shown a download in which a connection was started just as its host's ceiling became known: it waited for a permit with a span in hand, and a connection that was working was closed to make room for it. Nothing was above a ceiling and the file was whole, but one connection was opened that need not have been (`reports/data/phase-4b/replaced-connection-trace.txt`).
- **Per-host memory** (in memory, expiring): a connection ceiling learned from `429`/`503` or refused connections, recent TTFB, and whether the host handled ranges correctly. It lives as long as the engine process and is never stored; a learned ceiling expires after the controller's cool-down. As built: when a host turns a connection away, the ceiling is the number of connections to it that still stand, and never less than one; a refusal while a ceiling is in force does not raise it; and whoever waits for that host looks again by itself when the ceiling expires. At most 256 hosts without a connection are remembered.
- **Reuse**: a worker keeps its connection for one request span after another (section 6.1) and closes it when it retires. There is no pool of idle connections (decided with the plan of Phase 4B, D29): nothing stays open that nobody uses. Keeping a connection for the next download from the same host can be added when measurements show a gain. As approved on 2026-12-01 this item read "keep-alive pooling; idle connections are closed after 30 s, and the pool is emptied when the last download for a host ends".
- **Timeouts**: connect 15 s; no overall timeout; a read stall of 30 s without bytes replaces the connection; an optional low-speed threshold does the same. As built in Phase 4A, the stall timeout also bounds the wait for the headers of a response; the low-speed threshold is not built yet. Until Phase 4D the silence was counted inside the call that waits for the next piece of a body, and so it began anew with every call. The engine gives such a call up and makes a new one each time the timer comes round at which a block that is not full is written (section 8.1): once a second with the settings of a product build. A stall timeout that is longer than that interval never ran out, and a connection that fell silent in the middle of a file was waited on for as long as its server kept it open. The two tests of a stall had set the timeout below the interval, the one order in which it worked. As built in Phase 4D, the silence belongs to the body: it is counted from the first call that finds nothing to the piece that ends it, however many calls lie between, and what arrived while nobody asked is handed over before the time is looked at. Shown by test in both orders of the two settings.
- **Counting connections exactly.** Phase 4A found that the HTTP client it was built on kept a pool of its own and decided by itself whether a request travelled on a connection that had just become free or on a new one; a second connection beside the first could be made unlikely and not ruled out. The owner decided on 2026-12-02 (D24) to use the HTTP library one level lower, and Phase 4B built it: the engine opens every connection itself and a connection is a value its user owns. It carries one request at a time, it is closed the moment the value is dropped, and nothing runs in the background for it: the library's half of a connection is polled by whoever uses the connection. A session keeps at most one connection that is not in use, the one its last answer arrived on, and closes it before it opens one to another origin. A request that fails after it left is never sent again by the network layer; that is the engine's decision (section 15). Shown by test: 2,000 requests in a row on four threads travel on one connection, and the server never sees two open.
- **An answer that is let go unread** closes its connection, since there is no other way to leave the rest of an HTTP/1.1 answer unread. One exception is kept from the old client: if all that is left of the body has already arrived and is at most 64 KiB, as the few lines under an error status are, it is thrown away and the connection stays.
- **HTTP version**: Phase 4A speaks HTTP/1.1 only. Segmented transfers use HTTP/1.1, one TCP connection per segment. HTTP/2 streams share a single TCP connection, and with it one congestion window and any per-connection rate limit, so segmenting over them gains little. HTTP/2 is a fallback for servers that refuse HTTP/1.1. HTTP/3 is not in v1.
- **TLS**: rustls checks certificates itself, against the operating system's list of authorities together with Mozilla's list compiled into the program (`roadmap.md`, D19). No other host is contacted while a certificate is checked: there is no revocation lookup and no fetching of missing certificates, so a server that sends an incomplete chain fails. TLS 1.2 and 1.3 only. Certificate errors are never bypassed. As built, the list is set up when a download begins, for that download: the authorities compiled into the program and those of the system's store, which is read each time, so that a change of the store holds for the next download that begins. Measured in step 13 of Phase 5A: 3.15 ms of processor time each time, 3.04 of it the reading of the system's store (`reports/data/phase-5a/trust-set-up.txt`). Whether it is set up once for an engine, or once and kept for a while, is put to the owner (`roadmap.md`, section 2.1; `reports/phase-5a.md` §7.1).
- **Proxies** (built in Phase 4D: `phase-4d-plan.md`; `roadmap.md`, D41 to D48; `reports/phase-4d.md`). One setting for the engine, not for a download (since step 8 of Phase 5A one of the settings the user changes with `settings.set`, kept for the next start, and put in force by `Engine::set_proxy` for every download that starts or is taken up from then on): follow the system, use no proxy, or use a named one (`http://`, `https://` or `socks5://` with host and port, and a user and a password if the proxy wants them), with a list of hosts that are reached directly. A download that is taken up again goes the way the setting says at that moment, and its record names no proxy. **With a proxy in force** every connection of a download goes to the proxy and nowhere else, and the name of a source is looked up by the proxy and never here; the report of a download names the destinations whose names were left to a proxy. An HTTP proxy is asked for a tunnel to an `https` source (`CONNECT`), and TLS to the source runs inside it, checked exactly as without a proxy. It fetches an `http` source itself: only those requests name the full address and carry the proxy's sign-in. A SOCKS5 proxy is given the name of the host (RFC 1928, with user and password by RFC 1929). An HTTPS proxy is the HTTP one behind TLS: it proves who it is first, against the same authorities as a source, and TLS to an `https` source runs inside that. A connection through a proxy is one connection with one permit, counted against the source's host as any other. What a host has shown is remembered for the host; what a proxy has shown (it refused a connection, or answered a request for a tunnel with `429` or `503`) is remembered for the proxy and holds for every download that goes through it, for sixteen proxies at the most. Every hop of a redirect is decided anew. A source that is reached by name through a proxy counts as a public host for the rule about redirects into the local network (`security.md`, section 4): the engine does not know where it is. A proxy's user and password go to the proxy only, with Basic and no other scheme, are held in memory, since step 8 of Phase 5A also stored for the next start where a key is kept, sealed (`security.md` §8), and are in no record, report or log. **The system's setting** is read when a download starts and when it is taken up, and is not watched. On Windows it is the user's setting: one proxy for all sources or one for each kind, the list of exceptions with its word for local names, and the hosts of this machine itself, which Windows reaches without a proxy unless the list says `<-loopback>`. On Linux it is the proxy variables of the environment, upper case before lower case, with `NO_PROXY` read as that convention reads it: a name covers the names below it. On macOS it is not read yet, and the default there is no proxy. A system that names a proxy script makes a download wait (`needs_attention`, `proxy_setting`) and say why: the engine runs no script and never connects directly in a script's place (D42). A system that is only set to detect a proxy automatically, as Windows is when it is installed, is followed without a proxy, and the report of the download says that the engine did not look for one (D47). An address of a proxy that is not understood, a `socks=` entry of Windows, which means SOCKS4, and a setting that cannot be read make the download wait as well. An entry of the list of exceptions that is not understood is left out, so that its host goes through the proxy, and the report says which. The default is to follow the system on Windows and Linux. As approved on 2026-12-01 this item read "system proxy by default; manual HTTP(S) or SOCKS5 with credentials held in the OS keychain": the keychain comes with Phase 5A, and proxy scripts are not in v1 (section 19).

## 13. Adaptive concurrency

A pure state machine in `resource-manager` with an injected clock, so it is tested without a network.

Inputs per download each epoch: aggregate smoothed rate $R$, active connections, per-connection rates, share of time spent waiting for the limiter and for the disk, errors in the epoch, TTFB, remaining bytes, and global vetoes (process CPU above the mode's ceiling, buffer pool starvation or low system memory).

```text
every epoch, per active download:

  if errors this epoch (429/503, or >= 2 connect/reset failures):
      target       = max(1, floor(active / 2))
      host_ceiling = max(1, active - 1)            # expires after the cool-down
      cool_down    = min(cool_down * 2, 10 min)    # starts at 30 s
      return

  if limiter_wait_ratio > 0.20:                    # the speed limit is the bottleneck
      target = max(1, active - 1); return

  if disk_wait_ratio > 0.50 for 2 epochs:          # the disk is the bottleneck
      target = max(1, active - 1); return

  if probing:                                      # an earlier increase is being judged
      gain = ((R_now - R_base) / R_base) / ((n_probe - n_base) / n_base)
      if gain >= g_min:  keep the increase
      else:              target = n_base; hold_down = min(hold_down * 2, 5 min)   # starts at 30 s
      probing = false; return

  may_grow = no cool_down and no hold_down
             and no cpu_veto and no memory_veto and disk_wait_ratio <= 0.20
             and remaining_time > 15 s
             and unrequested_bytes >= 2 * S_min
             and active < min(per_download_cap, per_host_cap, host_ceiling, fair_share)
  if may_grow:
      n_base = active; R_base = R_now
      target = min(cap, active * 2 if active < 4 else active + 2)
      probing = true
```

Properties this is designed to have, each with a scenario test:

| Scenario | Expected behaviour |
|---|---|
| Server limits speed per connection | Ramps 1 → 2 → 4 → 8 within a few epochs, up to the cap |
| The user's link is the bottleneck | Stays at 1 or 2; the failed probe is reverted and retried rarely |
| Server caps connection count (`429`/`503`) | Settles below the learned ceiling and does not hammer the host |
| A speed limit is active | Sheds connections until the limiter is no longer the bottleneck |
| Noisy throughput | At most one change per hold-down window; rate changes within ±10 % are ignored |
| Small or nearly finished file | Never grows (remaining time under 15 s) |

Hysteresis comes from four mechanisms: decisions only at epoch boundaries, exponential smoothing of rates, a dead band, and doubling hold-down and cool-down timers. Reductions for errors are immediate; increases always wait.

The gain threshold $g_{min}$ is the efficiency dial: Economy requires an added connection to deliver most of its proportional share, Performance accepts small gains.

As built in Phase 4B (`resource-manager`, `controller.rs`). The state machine is the pseudo-code above, rule for rule and in its order. It is asked once an epoch with what the download did, the time included, and answers with a target and the reason for it. What the pseudo-code leaves open is settled as follows:

- **The ramp.** An addition is tried in one epoch and judged in the next, so each step takes two epochs: 1, 2, 4, 6, 8. Balanced reaches eight connections after seven epochs, 21 s; Performance reaches sixteen after fifteen, 45 s. The table's "1 → 2 → 4 → 8" is this sequence.
- **Which connections count.** `active` is what a download has or is trying to have. A connection that was turned away still counts in the epoch in which that happened, so that "one fewer than the download had" is what the server accepted.
- **An addition that never happened**, because no permit was to be had or nothing was left to split, is not judged. The target returns to what the download has, without a hold-down: every connection that is added is added under judgement.
- **A rule that takes a connection away while an addition is being judged** ends the judgement. For the limiter and the disk it counts as an addition that failed, with its hold-down; without that a download under a speed limit would add a connection and shed it again without end.
- **The dead band** is applied to the comparison of the two rates: a change of less than a tenth is no change, and its gain is zero.
- **Without a rate nothing is added.** A download that delivered nothing in an epoch has nothing to compare an addition with.
- **A ceiling that falls** below the target, because another download has started or a host has pushed back, lowers the target at the next decision.
- **The host's ceiling** after errors is part of the controller's answer and is kept by the connection manager (section 12), which holds every download to it. The controller keeps no copy: for exactly as long as that ceiling lasts, its own cool-down forbids every addition.
- **Cool-downs and hold-downs** only grow within one download. The design names no way back, and none was built.
- **The two vetoes without a number.** The design names a processor ceiling "of the mode" and "low system memory" and gives neither a value. Initial values, chosen in Phase 4B: the process may use 0.25, 0.50 and 1.00 of one logical processor in Economy, Balanced and Performance before nothing more is added, set against the cost measured in Phase 4A of about 1 s of processor time for a gibibyte and 1.5 s over TLS; and less than one twentieth of the system's memory available counts as low. Phase 10 tunes them with the rest.

**Connected to a download** (`download-engine`, `coordinator.rs`). The coordinator of a ranged transfer asks the controller once an epoch, and only for a file that could have a second connection at all: one with a known size, on a volume and from a host that allow it. What it tells it:

- *The rate* is what arrived in the epoch over the length of the epoch, for the whole download. An average over three seconds is its own smoothing, and it is not dragged along by the epochs before it, which a running average would be at the moment an addition is judged.
- *Active* is the connections that have not ended, and those that were turned away in this epoch and ended for it.
- *Errors* are counted by the connections themselves: every one that a server turned away, and every one that broke, could not be opened or stopped answering.
- *Waiting for the disk* is the time the connections waited for a buffer of the pool or for the writer to take a block, over the length of the epoch times the connections. A wait counts while it lasts, and not when it ends. A disk that stands still is one wait that spans many epochs, and counted at its end it would read as no waiting at all in every epoch but the last: found in the measurements of Phase 4B, where a drive stood still for half a minute and the download tried a second connection for it, which brought nothing and was taken back. A test now holds a disk still for six epochs.
- *What is left* is the bytes still to fetch and the largest part nobody has asked for.
- *The ceiling* is what the connection manager would let the download have at that moment (section 12): its own ceiling, the host's, what the host has taught, and its share of the engine's.
- *The vetoes* are read from the system at that moment and at no other (`platform-services`, the two calls of D26).

The answer sets how many connections the download aims at. More are added as soon as there is work for them; fewer come about as connections finish their spans, and nothing is cut off. The cool-down the controller would begin next is how long a host that turns a connection away is held to what it accepted. Every change of the target is an event of the download, with its reason. A number of connections that is fixed for a test or a measurement switches the controller off.

Shown against the fault server, with epochs of 400 ms: a server that limits each connection takes a download from one to the eight of Balanced and to the two of Economy; one that limits all connections together gets a second connection only to try, twice as rarely each time; a disk that is the slow side keeps a fast server on one connection; a server that turns a fourth connection away has the target halved at once and is not asked again until the cool-down is over; a download that is given three connections has three.

**What a download says about its connections.** Its numbers, published with its progress, include the connections it has at that moment: the permits it holds, which is the count the ceilings are held against (section 12). Its report at the end has the most it had at once, how many it opened in all, and, where something decided that it must stay on one, the reason in words. The harness prints all three, and the mode and the ceiling it was asked for (`dlm-engine download --mode <mode> --max-connections <n>`).

Shown with the built program, in real time (`scripts\engine-harness-test.ps1`, `scripts\engine-network.ps1`): against a server that gives each connection one mebibyte per second, a download of a 20 MiB file adds its second connection after the first epoch of three seconds and ends in about 13.5 s, where the same download held to one connection needs 20 s. The last few mebibytes of a file come over fewer connections than the rest, because a part smaller than twice the smallest segment is not divided.

Tested without a network: the six scenarios above, each asserting the targets and the times at which they change; each rule by itself; and a property test over random epochs in which the test reckons for itself what the controller must have decided. Nineteen deliberate mistakes in the state machine were each caught by the property test and by at least one other test (`reports/data/phase-4b/controller-proof.txt`).

## 14. Bandwidth limiter

Three levels of token bucket: global, queue and download. A worker reserves from all applicable buckets before accepting bytes and sleeps for the longest delay returned.

Each bucket uses virtual scheduling instead of a refill timer. With rate $r$ and burst $b$, taking $n$ bytes at time $t$ updates the bucket's theoretical arrival time as $tat \leftarrow \max(tat,\ t - b/r) + n/r$ and the caller sleeps until $tat$ if that is in the future.

- No background task and no timer exist while limits are off; an atomic flag bypasses the limiter entirely.
- Because all connections of a download share its bucket and all downloads share the global bucket, the total stays at the limit whatever the connection count.
- With a limit active, bytes are taken in pieces no larger than 100 ms of the rate, so low limits stay smooth.
- Limit changes, including those made by the scheduler, apply to the next reservation.
- Media downloads delegated to an external tool receive their share as a start-up argument; see `architecture.md` §10 for that limitation.

## 15. Errors and retries

| Condition | Code | Automatic behaviour | Offered to the user |
|---|---|---|---|
| Connection lost, reset, body ended early | `net_reset` | Retry from the durable cursor with backoff; other segments continue | Retry now, pause |
| Every host failing at once | `net_offline` | One engine-wide backoff probe; everything resumes on the first success | Retry now |
| DNS failure | `net_dns` | Backoff retry | Retry now, edit URL |
| Connect or read timeout | `net_timeout` | Backoff retry; the stalled connection is replaced | Retry now |
| TLS failure | `tls_error` | No retry, no bypass | Details, edit URL |
| `401` / `407` | `auth_required`, `proxy_auth_required` | `needs_attention` | Enter credentials |
| The system's proxy setting cannot be followed (a proxy script, or a form the engine does not read) | `proxy_setting` | `needs_attention`; nothing is connected to | Name a proxy, or connect directly |
| `403` at start | `http_403` | One retry with the captured referrer, which then stays with the download (section 4.4); if that is refused too, fail | Retry through the browser, edit headers |
| `403`/`410` after data arrived, or a signed URL past its expiry | `url_expired` | Re-walk redirects from the original URL once, then `needs_attention` | Refresh address, keeping partial data |
| `404` / `410` at start | `http_404` | Fail, no retry | Refresh address, remove |
| `416` | `range_invalid` or `source_changed` | Compare the reported length with the record | Restart |
| `429`, `503` | `http_429`, `http_503` | Honour `Retry-After` (capped at 1 h), halve connections, remember a host ceiling | Retry now |
| `500`, `502`, `504` | `http_5xx` | Backoff retry | Retry now |
| `200` to a range request, bad `Content-Range`, wrong length | `range_invalid` | Abort without writing; retry twice; then sequential mode if nothing has been kept, otherwise `needs_attention` (section 7) | Restart from zero |
| Validators or size changed | `source_changed` | Restart in a new generation, or ask (setting) | Restart, keep old partial |
| Disk full | `disk_full` | Pause every download on that volume; no retry loop | Free space and resume, change folder |
| Permission denied, read-only | `fs_permission` | Fail | Choose another folder |
| Destination exists | `fs_exists` | Conflict policy; default ask | Rename, overwrite, skip |
| Exceeds filesystem file-size limit | `fs_too_large` | Fail before transfer | Choose another folder |
| Partial file missing | `part_missing` | `needs_attention` | Restart |
| Partial file inconsistent with its record | `part_corrupt` | Restart the download | Restart |
| Digest differs from the reference | `hash_mismatch` | Kept as a partial file | Download again, keep anyway |

Backoff is $\min(60\,\text{s},\ 1\,\text{s} \cdot 2^k)$ with ±20 % jitter. Eight consecutive failures without progress on a segment move the download to `waiting_retry` with a longer delay (up to 10 min); any progress resets the counters. A configurable attempt limit ends in `failed` with the last error preserved.

As built in Phase 4A, the attempt limit counts failures in a row without progress, 30 by default, and not failures in total: a long download over a poor connection is not ended while it still advances. Progress means bytes that will not have to be fetched again. A stream that cannot be continued starts from zero after every failure, so it never has progress and every one of its failures counts.

As built in Phase 4B, with several connections:

- **Failures are counted for each connection**, with its own backoff, and a connection's own progress resets its count. The other connections go on meanwhile, and what the failed one was fetching is free for them (section 6.2).
- **The download waits only when all of its connections wait.** It is `downloading` while an answer arrives on any connection, `connecting` while at least one is asking, and `waiting_retry` when every one waits. With one connection this is the sequence of Phase 4A.
- **A connection that reaches the attempt limit is given up**, and the download aims at one connection fewer. The download fails, with that connection's last error, when it was the last one.
- **A connection that is turned away**, by `429`, `503` or a refusal to connect, is closed if the download has others, and the host is then held to the connections that still stand, for as long as the controller's cool-down lasts (section 12). If the download already has as many connections as the host accepts, the one that was turned away simply ends: that is no failure of the download and costs no retry. If it is the only connection, it waits and asks again as in Phase 4A. Shown by test: against a server that accepts three, a download that was given six ends on three, turns away at most three and asks for none of them again.
- **An address that expires** is renewed by one connection for all: the first one that finds it refused walks the redirects again from the original address, with its own range; the others that find the old address refused ask again at the new one. The rule of one walk without progress counts bytes that arrived from the renewed address.

As built in Phase 4D, with a proxy between:

- **A failure of the proxy is told apart from a failure of the source** by its words: the detail begins with "the proxy" and its address, without its user and password. The codes are the ones of the table: a proxy that cannot be reached or closes is `net_reset` or `net_timeout` and is tried again as a connection is; a proxy whose certificate does not check is `tls_error` and ends the download after one attempt, before the proxy is told anything; a proxy that wants a sign-in, or does not accept the one it was given, is `proxy_auth_required`, asked once and not again.
- **A request for a tunnel that is refused**: `408`, `425`, `429`, `500`, `502`, `503` and `504` are tried again, and `429` and `503` hold the proxy to the connections it has accepted; any other status ends the download in the proxy's words, as does an answer that is not one of an HTTP proxy. A SOCKS5 proxy's "connection refused" is the source's refusal and holds the source to what it accepted; its other refusals are tried again or end the download, as their meaning is.
- **What cannot be told apart**: an HTTP proxy that fetches an `http` source answers in the source's place. A status it makes up, such as `502` for a source it cannot reach, arrives as the source's status and is handled as one (`http_5xx`).
- **A time that runs out while a connection is made** says whether it was the proxy or the source that did not come.

Cases the table does not name, settled for Phase 4A:

| Condition | Code | Automatic behaviour |
|---|---|---|
| More than 10 redirects, or a loop | `redirect_limit` | Fail |
| A redirect without a usable target | `redirect_invalid` | Fail |
| A redirect to an address or scheme the policy refuses, or one that would carry credentials from `https` to `http` | `url_blocked` | Fail, naming the hop |
| Brotli, zstd or an unknown content encoding | `encoding_unsupported` | Fail before anything is written |
| Any other status | `http_error`, with the number | `408` and `425` are retried like a timeout. Other `5xx` are retried like `500`, except `501` and `505`. Everything else fails |
| More bytes than an optional size cap allows; or, since step 5 of Phase 5A, a file of $2^{53}$ bytes or more, stated by a server or reached without one stating it: every whole number of the protocol is exact as a JavaScript number, and the size of a file is one of them (`api.md` §1.3; `LARGEST_FILE`). The preflight refuses such a file in the same code | `size_limit` | Stop; the partial file is kept |
| A refused connection | `net_reset` | Backoff retry |

Settled while building Phase 4A:

| Condition | Code | Automatic behaviour |
|---|---|---|
| An address that delivered data and now answers with a redirect | `url_expired` | Treated like `403` or `410` after data: the redirects are walked again from the original address, once |
| `404` after data arrived | `http_404` | Fail; the partial file is kept |
| A file that changes again after three automatic restarts | `source_changed` | `needs_attention` |
| A response that keeps failing the checks of section 7 while part of the file is on disk | `range_invalid` | `needs_attention`; it is reported as the kind `source_changed`, because the vocabulary has no kind of its own for it |

Decided on 2026-12-04 with the plan of Phase 5A (`phase-5a-plan.md`; `roadmap.md`, D50 to D56), not yet built (D56): that kind is `cannot_continue`. A download waits under it when its partial file is gone (`part_missing`) or the server's answers cannot be taken while part of the file is on the disk (`range_invalid`), and the answer is to start over. Until Phase 5A is built both wait under `source_changed`. What each kind of wait can be answered with is in `phase-5a-plan.md`, section 4.5. The vocabulary has the kind, and `digest_mismatch`, since step 4 of that phase, with the answers each takes (`api.md` §1.9); the engine waits under them from step 6, and until then no download does. As built in step 6: it does. `part_missing`, and `range_invalid` with part of the file on the disk, wait under `cannot_continue` (section 10), and `hash_mismatch` waits under `digest_mismatch` and no longer ends the download (section 11). What the service does with each answer is in `api.md` §1.9.

Settled while building Phase 4B:

| Condition | Code | Automatic behaviour |
|---|---|---|
| An answer whose head has more than 64 KiB, or more than a hundred header lines | `http_error`, saying so | Fail. The head has to fit into the buffer its connection is read into (section 8.1), and a hundred lines is what the HTTP library takes. Until the buffer was given its size the limit was the library's 408 KiB, and such an answer was tried again like a lost connection |

The referrer is not sent until a server refuses the first request without it. From the retry on it stays with the download: with every span, with a new walk from the original address when the address has expired, and with the first request after a fresh start (`roadmap.md`, D23, decided 2026-12-02). Its value is cut down the way browsers cut it by default, and it follows a redirect to another origin in that cut-down form. Section 4.4 has the rule in full.

Until Phase 4C an expired address that answered `200` with a web page instead of a refusal looked like a changed file: the download started over and saved the page. As built in Phase 4C (`roadmap.md`, D36): a `200` whose media type is a web page, for a file that was none, is an expired address and not a changed file. The redirects are walked again once, then the download waits for the user (`url_expired`), and the partial file is kept. After a restart an expired address is the common case, and the gap would have thrown a partial file away to save a page.

Decided with the same plan: a partial file that is gone (`part_missing`) waits for the user under the kind `source_changed`, as `range_invalid` does since Phase 4A, because both ask whether to start over; a kind of its own comes with the vocabulary of 5A. It has come: both wait under `cannot_continue` since step 6 of that phase.

## 16. Resource modes

| Parameter | Economy | Balanced (default) | Performance |
|---|---|---|---|
| Active downloads | 1 | 3 | 5 |
| Connections per download (ceiling) | 2 | 8 | 16 |
| Connections per host (ceiling) | 2 | 8 | 16 |
| Global connections (ceiling) | 4 | 16 | 32 |
| Starting connections | 1 | 1 | 1 |
| Required marginal gain $g_{min}$ | 0.60 | 0.35 | 0.15 |
| Controller epoch | 5 s | 3 s | 3 s |
| Buffer pool (hard cap) | 4 MiB | 16 MiB | 48 MiB |
| Write block | 256 KiB | 1 MiB | 1 MiB |
| Checkpoint interval | 30 s | 10 s | 10 s |
| Progress events | 2 per second | 4 per second | 4 per second |
| Engine process priority | Below normal | Normal | Normal |
| Processor share above which no connection is added (added in Phase 4B, section 13) | 0.25 | 0.50 | 1.00 |
| Media jobs / threads per job | 1 / 1 | 1 / half the cores | 2 / cores − 1 |

- Users may lower any ceiling in any mode and raise them in Performance up to 32 per download and 64 global.
- As built in step 8 of Phase 5A (`phase-5a-plan.md` §4.8; `api.md` §1.9): the mode is a setting, stored, and the engine starts in it. The user can lower two ceilings, on the downloads at work (1 to 5) and on the connections of one download (1 to 16). Each holds where it is lower than the mode's, under every mode, and raises none. Lowering the other ceilings, and raising any in Performance, is not built.
- What Phase 4B enforces of this table (decided with its plan, D29): the three connection ceilings, the starting connections, the required gain, the epoch, the buffer pool as the engine's, the write block and the rate of progress events. The ceiling on active downloads is admission and arrives with the queues of Phase 6. Decided on 2026-12-04 with the plan of Phase 5A (`phase-5a-plan.md`; `roadmap.md`, D50 to D56), and built in step 5 of that phase (D51): the ceiling on active downloads is enforced by the download service, by priority and then in the order of asking; a download that waits for its next attempt keeps its place, and one that is paused, stopped, waiting for the user, failed or complete has none. The queues of Phase 6 take the rule over. The engine's process priority arrives in Phase 7, when the engine is a process of its own. Checkpoints are Phase 4C and media jobs Phase 9.
- Thread counts are fixed and small: async workers = min(4, logical cores), parked when idle; blocking pool of at most 8 threads with a 10 s keep-alive. Modes change permits, not threads, so switching mode needs no restart. As built in Phase 4A, the harness runs one download on one asynchronous thread; it had 7 threads at most in every measured run. The reason it had then is gone: the old HTTP client's pool could only be kept in step on one thread, and since Phase 4B the engine owns its connections (section 12). Measured in Phase 4B, as its plan asked (D29), with 2 GiB over TLS on eight connections: four asynchronous threads delivered 57 % more than one, 553 against 352 MiB/s, for 26 % more processor time for the same bytes and 6 MiB more memory. One thread decrypted nearly 3 Gbit/s where the system ran it, so the harness keeps one. The count for an engine that is a process of its own is decided with Phase 7 (`reports/phase-4b.md` §6.5).
- When the window is hidden or minimised the UI unsubscribes: progress events, statistics sampling and thumbnail work stop. Transfers are unaffected.
- **A change of mode while downloads are at work**, as built in step 5 of Phase 5A (`phase-5a-plan.md` §2.7, item 10; `Engine::set_mode`). The numbers of the new mode hold from that moment for everything that is given from then on: the three ceilings on connections, the controller's numbers and its epoch, the rate of progress, the interval of the checkpoints, and the places for downloads. Nothing is taken from a download that is at work:
  - **Connections.** A download that has more connections than the new mode allows gives them up one by one, each when it has finished the span it is fetching. None is closed in the middle of an answer.
  - **The user's own ceiling on the connections of one download** (step 8; `Engine::limit_connections_per_download`) stands beside the numbers of the mode and is left as it is by a change of mode. What holds for one download is the lower of the two (`EngineConfig::ceilings_in_force`), and a number of its own that a download was given holds below that. Putting the ceiling in force, changing it and taking it away work as a change of mode does: connections beyond it are given up one by one, and where it rises the download takes what it may have again.
  - **Buffers.** The pool is bounded in bytes, and blocks of two sizes can be out at the same time: a download keeps the size of block it began with, and a download that starts from then on has the new size. Blocks that are out beyond a bound that has fallen stay with their download until they come back, and nobody is given another until enough have. Each download is still kept two blocks of its own size, as far as the bound holds that many.
  - **Places.** A mode with fewer places takes none away: the downloads at work stay at work, and no further one starts until fewer are at work than the mode allows. Sending a download back to the line would cost a download whose server sends no ranges everything it has fetched. A mode with more places gives them at once.
  - **The timers** of the controller and of the checkpoints are set anew from where each last fired: the next is due one interval of the new mode after that, or at once if that moment has passed.

## 17. Timers and wake-ups

| Timer | Period | Exists only while |
|---|---|---|
| Rate sampler | 1 s | at least one download is active |
| Controller epoch | 3–5 s | at least one download is active |
| Checkpoint | 10–30 s | at least one download is active |
| Progress coalescer | 250–500 ms | a download is active and a visible UI is subscribed. As built in step 5 of Phase 5A: the download service reads the numbers on this timer while a session is subscribed to `progress` and a download is at work, and the timer is not polled otherwise |
| Retry deadline | one-shot | a download is in `waiting_retry` |
| Scheduler | one-shot, in slices of at most 60 s | at least one schedule is enabled |
| Limiter | none | — |
| Idle engine | **none** | — |

The scheduler sleeps in slices because monotonic clocks may not advance during system sleep; after each slice it compares against wall-clock time.

## 18. Finalisation

1. Final checkpoint (sync).
2. Verify size, then the digest if a reference exists. As built in Phase 4B, the size check has a second half: the ranges the writer wrote must be one range from the first byte to the last, with nothing twice and nothing missing, whether the file came over one connection or several.
3. Record the intended final path in SQLite while the download is still `verifying`.
4. Rename the partial file to the final name without replacing an existing file unless the conflict policy says overwrite.
5. Tag the file with its origin. On Windows the engine writes the Mark of the Web itself: the file's `Zone.Identifier` stream with `ZoneId=3` and nothing else, so the source address is not recorded in the file. The call to the Attachment Execution Services, which also asks the registered scanner and records the source address, is decided in Phase 11. The quarantine attribute on macOS and origin extended attributes on Linux are built when CI can compile and test them; until then those systems report the mark as not applied.
6. Mark `completed`, emit the event, and delete stored secrets for the download.

On start-up, a download found in `verifying` is reconciled by checking which of the two files exists: a final file of the right size with no partial file means the rename happened, and the download is marked `completed`.

As built in Phase 4C (`phase-4c-plan.md` §4.7; `roadmap.md`, D36):

- **The final name never holds half a file.** Where the partial file lives on another volume, the content is copied into a file of its own beside the destination, put on the disk, and given the final name only then. As built in Phase 4A the final name was claimed first and the content copied into it, which a stop in the middle of the copy would leave as half a file under the final name.
- **A download found in `verifying`** is sorted by what is on the disk. The partial file alone: the checks are run again and the file is moved. A file of the right size under the final name and no partial file: the mark of origin is applied again and the record says `completed`. Both, with the same content: the file had both names when the run stopped; the partial name is removed. Both, with different content: the name was taken by something else, and the conflict policy decides as at any move. The comparison reads both files once, with a bounded buffer, and only in this case.
- **One limit stays.** On a filesystem without hard links the final name is claimed with an empty file a moment before the partial file is renamed onto it. A stop in that moment leaves the empty file, and the download then finds the name taken and treats it by the conflict policy.
- **What building it settled.** A file that holds every byte is on record as `verifying` from the moment its work begins, so a stop anywhere in finishing is found by the next start. The results of the checks are on record before the file is moved, and a file that is found complete under its final name is not hashed a second time. The record names a final path anew only when another name is tried. A digest that does not match is on record as `mismatch`. A download that starts fresh is on record as `connecting`. Every step of finishing has a test with a stop after it, and the kill loop ends the program in the middle of the copy across volumes (`reports/phase-4c.md`, section 5.2).

Downloaded files are never opened or executed automatically.

## 19. Known limits

- Resume is impossible when a server does not support ranges. The UI says so before the user pauses.
- More connections do not always mean more speed. The engine will often stay at one or two, by design.
- HTTP/3, FTP, and NTLM/Kerberos authentication are not in v1.
- Servers that only offer TLS 1.0/1.1 cannot be reached.
- Close-delimited HTTP bodies without a length cannot be distinguished from truncated ones; such files are reported as `unverified`.
- Single-use URLs can be consumed by the browser's own first request before hand-off. The fallback is to let the browser finish that download.
- On filesystems without sparse-file support, transfers are sequential in v1.
- A referrer is used only when a server refuses the first request without it. A server that lets the first request pass and demands the referrer later is taken for one whose address has expired: the download asks again at the original address, once, and then waits for the user with the partial file kept.
- Proxies, as built in Phase 4D: proxy scripts (PAC) and automatic detection (WPAD) are not run and not probed; SOCKS4 is not spoken; a proxy is signed in to with a user and a password (Basic, or the sign-in of SOCKS5) and by no other scheme; and the system's setting is not read on macOS. Until step 8 of Phase 5A the proxy's user and password were held in memory only, and were asked for again after a start; since then they are stored, sealed, where a key is kept, which in this phase is on Windows (`security.md` §8).
- Through a proxy the rules about addresses hold only as far as the engine can see (`security.md`, section 4): a source that is given by name is placed by the proxy, and the engine is not told where it is.
- Through an HTTP proxy that fetches an `http` source, how many connections the source sees is the proxy's doing: the engine's ceilings hold for the connections to the proxy. A proxy may open a second connection to a source for one of the engine's; the proxy of the tests does not.

## 20. Test hooks

- `Clock`, `FileSink`, `Resolver` and `UrlPolicy` are injected, allowing paused time, write faults (disk full, permission denied after N bytes) and loopback targets in tests.
- A fault-injection HTTP server generates file content from the byte offset, so files of any size are verified by hash without being stored.
- See `architecture.md` §13 for the full test plan.

## 21. What the engine notes for the history of a download

Built in step 1 of Phase 5B (`phase-5b-plan.md` §4.9; `roadmap.md`, D85). Since Phase 4A the engine says some things about a download in English sentences: on the board of the download, which the harness prints and the report of the download holds, and in its log. No client of the protocol could read them. Since this step seven of them are words of the protocol as well (`ipc_protocol::NoteKind`), and go into the history of the download as entries of the kind `noted` (`api.md` §1.11; `database.md` §3.5). The sentences are said as before.

| Word | What was noted | Found out |
|---|---|---|
| `server_digest_invalid` | The server stated a digest that is none the file can be compared with: a value that cannot be read, one of another length than a digest of its algorithm has, or two digests of one algorithm that differ | With the first answer that carries the file or a part of it (section 11) |
| `server_digest_algorithm` | The server stated a digest of an algorithm the engine does not compute | The same |
| `server_digest_of_a_part` | The server stated a digest with a part of the file, in a header of which it is not known whether it covers the part or the file: `Content-MD5`, and the checksums of S3 | The same |
| `server_digest_of_other_bytes` | The server stated a digest of other bytes than the file holds: of a body the engine decodes before it stores it (section 4.1), of an object that is kept in another coding than it is sent in, or of the parts of an upload | The same |
| `not_marked_as_downloaded` | The finished file could not be given the mark of its origin (section 18, step 5). It is complete all the same | When the file is finished |
| `volume_cannot_sync` | The volume cannot put a file on the disk on request: what is on record of the download may not be there after a power cut (section 8.5) | When the volume first refuses |
| `proxy_search_not_followed` | The system is set to detect a proxy by itself. The engine does not search (section 19; `roadmap.md`, D47): it went the way the rest of the system's setting says | When the way of the requests is chosen, by the run that begins a download |

- **A note changes nothing.** The state of the download, what it does next and what its report says are as they were before this step. Nothing waits for a note, and none is a failure.
- **Once in a run.** A run of a download says each word once, however often it comes across what the word says: a download that begins three times because its server breaks off sees the same header three times, and notes it once. A run is what lies between the moment a download is given a place and the moment it comes to rest, so a download that is paused and resumed notes again what its next run finds again.
- **The way of the requests, once for a download** (`roadmap.md`, D86; the owner's decision of 2026-12-11). The proxy's word is the same for every run of a download, on every system that is set to search, which is how Windows is set when it is installed. So it is said by the run that begins a download, and by no run that takes it up again, whether the engine was started in between or not. As step 1 first built it, every run said it. A run begins its download when nothing says that the download was at work before: its record holds nothing that only a run puts there (something of the file, what a server showed of it, a failure that was counted, a file begun again, a run that did not end in order), and what is kept of its history holds no state that only a run enters. The record is asked first: a history is cut after a while (`database.md` §8), and a download that holds part of its file is known by that part. What remains: a download that was paused before its first answer, and whose history has since been cut to nothing, says the word once more. A download that began while the system was set otherwise says nothing later. The report of a run says in a sentence that the engine did not search, for every run, as before.
- **No write of its own.** A note waits in memory until the download writes to its record for another reason, and goes into the history with that write, in its transaction, in front of what the write says of the state. A download writes as often with a note as without one. What a server states of its digests is on record with the write that says what the first answer showed of the file, before a byte of the file is written; a file that could not be marked, with the write that says the download is complete; the proxy's word, with the first write the download ever makes, the one that says it is at work. Every run ends with a write, so a download that ends in order leaves no note behind. A run that is ended by force between a note and its next write loses that note and nothing else, and the next run finds what it found.
- **Nothing of what the user decided.** A download that was given a digest by its user, or found one in a list, looks at nothing its server states, and notes nothing of it (section 11).
- **The mark, where there is one.** On a system for which marking is not built, which is macOS and Linux until step 5 of section 18 is built for them, no file is marked, and that says nothing about one file: nothing is noted there, and the report of the download says why the mark is missing, as before. On Windows the note says that this file could not be marked: its volume has no place for the mark, or refused it.
- **What stays in the log.** What the engine narrates is no note: what its controller decided about the number of connections, which entry of the system's list of exceptions it passed over, when it tries again. The history holds what a user may want to know about a file, and the log how the engine went about it.
- **An engine without records** has no history: it says the sentences on the board, as the harness without a data folder always did, and nothing else.
- **Shown by test** (`crates/download-engine/tests/resumption/notes.rs`, `crates/network-manager/src/headers/digests.rs`, `crates/service-host/tests/downloads.rs`): each of the four reasons by the headers that lead to it, and two reasons in one answer; a digest that is taken and a server that states none, with no note; a body that is stored decoded; a download with a digest of the user's; once in a run, for a download that begins three times; the proxy's word in the run that begins a download, in no write of its own, and in no run that takes the download up, by the same engine or by the next, also where the download runs from a record its host put there and its first run ended before a server answered, and where the history holds nothing and the record shows a run; none once the search is switched off, or for an engine that is told its way; a volume that cannot sync; a file that could not be marked, where files are marked and where they are not; and through the service, the notes of a download in its history after the engine was started again.
