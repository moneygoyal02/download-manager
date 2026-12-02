# Phase 4A Plan — Reliable HTTP and HTTPS Downloads

| | |
|---|---|
| Status | **Closed on 2026-12-02.** Approved by the owner, carried out and reported on the same day (`reports/phase-4a.md`). Section 14 records the owner's answers to the plan, section 15 the outcome as it was delivered, and section 16 the owner's review that closed the phase. Sections 1 to 13 are the plan as it was approved |
| Revision | 4 (2026-12-02): the owner's review recorded in section 16. Revision 3 recorded the outcome in section 15, revision 2 the owner's answers in section 14; revision 1 was the plan as presented |
| Builds on | `roadmap.md` §4 (row 4A), `download-engine.md`, `security.md`, `architecture.md` §4, §13 and §18 |

## 1. Scope, conditions and order

### 1.1 What Phase 4A builds

The first part of the engine: one file, over one connection, fetched correctly and shown to be correct. It is driven from a command-line harness and from tests. At the end of the phase `dlm-engine download <url>` is a real downloader, without segmentation and without resume across restarts. The interface does not change.

| # | Part | Where | Contents |
|---|---|---|---|
| 1 | Network layer | `crates/network-manager` (new). The only crate that may open a connection | One HTTP client per download, on reqwest and rustls. The URL rules and the address policy of `security.md` §3 and §4, applied to the addresses actually connected to. Redirects followed by hand: at most 10, each target checked again. A request type that can express a GET or a HEAD without a body, and nothing else. Parsers for `Content-Range`, `Content-Disposition`, validators, `Retry-After` and `Content-Encoding`. The response checks of `download-engine.md` §7. Errors sorted into the codes of §15. gzip and deflate decoding for servers that apply them unasked. A log of every address connected to |
| 2 | Write path | `crates/segment-manager` (new). No network code | A fixed pool of buffers, a bounded write queue, a writer thread that writes at explicit offsets, backpressure from the disk to the socket, fencing of writes by generation, cursors, a file-sink interface that tests can make fail, SHA-256 of a finished file |
| 3 | Coordinator | `crates/download-engine` (new) | The state machine of one download (`download-engine.md` §3): the first request as the probe, the choice of transfer mode, consecutive request spans on one connection or one sequential stream, retries with backoff, restart when the source changed, one new walk of the redirects when an address expired, the integrity level, finalisation. File naming and the sanitiser of `security.md` §5. The advisory preflight of §4.2. Events, with progress coalesced |
| 4 | Platform services | `crates/platform-services` (additions) | A file written at offsets; exclusive creation; a move that never replaces; the origin mark on Windows; the folder for partial files. The cloud-folder rule exists since Phase 3 |
| 5 | Harness | `apps/engine` (new), program `dlm-engine` | `download` and `inspect` from the command line, events as text or JSON lines, one exit code per outcome |
| 6 | Test support | `tests/support` (additions) | A content generator that derives every byte from its offset; a fault-injection HTTP and HTTPS server; a listener that records anything that reaches it |
| 7 | Protocol vocabulary | `crates/ipc-protocol` (additions) | Types for the transfer and input error codes, the download states, the integrity levels and the identity strength. No method and no event is added |
| 8 | Checks | `xtask`, `scripts`, `.github/workflows/ci.yml` | The dependency and source rules extended to the new crates; an audit baseline for `dlm-engine`; the engine's runtime privacy tests; measurement scripts |

The transfer modes of this phase:

| First response | Mode |
|---|---|
| `206` with a total size | One connection. Consecutive ranged requests (the request spans of `download-engine.md` §6.1) until the file is complete |
| `206`, total unknown | The same, until the server reports the end |
| `200`, or a content encoding | One sequential stream on one connection. Marked "resume not supported" |
| Anything else | The error table of §15 |

### 1.2 Not built in Phase 4A

| Item | Where it goes |
|---|---|
| More than one connection per download, splitting, the adaptive controller, resource modes, connection permits and per-host memory | 4B |
| Preallocation, sparse files, checks of what a volume can do, the free-space check, refusing a file that is too large for the filesystem before the transfer, the filesystem matrix | 4B |
| Proxies, system or manual | 4B. In 4A every connection is direct |
| Pause and resume across restarts, checkpoints, stored state, recovery at start-up, the overlap check for weak validators, a graceful stop on Ctrl+C | 4C |
| The `downloads.*` methods and download events on the protocol; the engine inside `service-host` | 4C. The interface follows in 5B |
| Reference digests from response headers or checksum files | 4C. They need MD5 and CRC-32C code, which I will propose with its dependencies then |
| The `dlm` command-line client | 5A, as `feature-spec.md` says. The harness is a test tool, not that client |
| Queues, scheduler, speed limits | 6 |
| Cookies, custom request headers, browser hand-off | 7 |
| HTTP/2, HTTP/3, FTP | HTTP/2 as a fallback later; the others are not in the first release |
| Brotli and zstd decoding | When a need is shown. Reported as unsupported until then |
| The scanner call of Windows' Attachment Execution Services | Phase 11, where `feature-spec.md` places it |
| The origin mark on macOS and Linux, and anything else that only those systems need | When CI can compile and test it |
| Changes to the desktop program | None. It stays without networking code in 4A |

### 1.3 Conditions that continue to apply

The owner's conditions of 2026-12-01 hold unchanged: no installation, elevated command or system setting change without explicit approval; the repository stays local; the nine old drafts stay untouched; branding and the project licence stay open; no interface polish before the engine works; only actual results are reported; the eight-point report follows the phase.

One point from the Phase 3 review stays unanswered, so I apply the rule as it is written: when a privacy check fails I stop and ask before changing anything.

### 1.4 Order of work

1. The owner answers section 2.
2. I record the answers in `roadmap.md` and bring the other documents and lists into line (section 13).
3. Steps 1 to 12 of section 5, each ending in a commit.
4. If a stop condition of section 11 occurs, I stop and ask.

## 2. What I need from the owner

Three things: Decision A, Decision B, and approval of the plan with the differences in 2.3.

### 2.1 Decision A — which certificate authorities the engine trusts

An HTTPS download is safe only if the server's certificate leads to an authority the engine trusts. The approved design says "the operating system's trust store" and leaves open how. There are three ways, and they differ in exactly the matter this project is strictest about: connections nobody asked for.

| | Option 1: the system's list only | Option 2: the system's list plus a built-in list | Option 3: the operating system verifies |
|---|---|---|---|
| How | rustls checks the certificate itself. The trusted authorities are read from the system's store | The same, and Mozilla's list of authorities is compiled into the program as well | rustls hands the certificate to the operating system to judge. This is reqwest's default |
| Connections besides the download | None | None | **Yes, on Windows.** The verifier asks Windows to check whether the server's certificate was revoked (read in its source: `CertGetCertificateChain` with `CERT_CHAIN_REVOCATION_CHECK_END_CERT` and a retrieval timeout of 10 s). Windows then contacts the certificate authority's servers, and may fetch missing certificates and updates of its list from Microsoft. These connections do not go to the download's source, are not made by the engine's network code and do not appear in its connection log. On macOS the system's verifier is likewise left free to fetch what it wants; on Linux nothing is fetched |
| Works on any Windows machine | **Not reliably.** Windows fetches most authorities the first time its own verifier needs them, and option 1 never uses that verifier. Checked on this machine today: its store holds 60 certificates; of the 112 authorities on Mozilla's list, 24 are in it and 88 are not, Amazon's four among them. Some sites would still verify through an older route, others would fail | Yes | Yes |
| A server that sends an incomplete certificate chain | Fails | Fails | Usually works: Windows fetches the missing certificate, which is one more of those connections |
| An authority the user or an administrator added | Trusted | Trusted | Trusted |
| An authority removed from the system's list | Not trusted | Still trusted if it is on the built-in list | Not trusted |
| Revoked certificates | Not detected | Not detected | Detected, where the authority answers |
| How the list stays current | The system maintains it | The system's part is maintained by the system. The built-in part is as old as the release and changes only with a new one | The system maintains it |
| Licence | Within the policy | `webpki-roots` carries the list under **CDLA-Permissive-2.0**, which is not on the accepted list (`xtask/baselines/licences.txt`) and needs the owner's acceptance. It is a permissive licence for data: the list may be used and redistributed, with the licence text passed along | Within the policy |
| Fit with `architecture.md` §18.2 | Fits | Fits | The list of outbound connections would need a new row for the system's own certificate checks |

**I recommend option 2.** It makes no connection besides the download, and it works on a machine whose store is as sparse as this one's. Its costs are stated in the table: no revocation check, a built-in list that ages with the release, and a licence to accept. My reading of that licence is an engineer's, not legal advice.

Whatever is chosen, certificate errors are never bypassed, TLS 1.2 and 1.3 are the only versions, and there is no setting that weakens either.

### 2.2 Decision B — one check against a real site

Every automated test in this phase talks to servers on this machine. That proves the engine's logic; it does not prove that a transfer works across the internet with a certificate from a public authority.

I propose one download by hand from a public HTTPS address that the owner names, ideally a file whose SHA-256 its publisher states, so the result can be verified. It would be the only connection to a public address in the whole phase, apart from cargo fetching crates.

- **Yes:** please name the address. I run it once after step 9, verify the hash, and report the outcome and the connection log.
- **No:** the report says that HTTPS was tested against local servers only.

### 2.3 Where this plan differs from the approved design, or settles what it left open

Approving the plan approves these. Each is small, but none should pass unnoticed.

| # | Subject | The approved documents say | Phase 4A does | Why |
|---|---|---|---|---|
| 1 | Certificate authorities | "The operating system's trust store" | Decision A | 2.1 |
| 2 | Origin mark on Windows | Through the Attachment Execution Services (`download-engine.md` §18) | The engine writes the mark itself: the file's `Zone.Identifier` stream with `ZoneId=3` and nothing else. The source address is not written into the file | The mark is what makes Windows treat the file as downloaded. The service call does two more things: it asks the registered scanner to examine the file, and it is given the source address and writes it into the mark. Both are decided in Phase 11, where the scanner call is planned |
| 3 | Request spans | Listed under 4B (`roadmap.md` §4) | Built in 4A | One connection to a server that honours ranges already needs them: the first request is itself a span. 4B adds what spans make possible, handing the unrequested part to another connection |
| 4 | Scan of the database for file content | Starts in 4A (`architecture.md` §18.3) | Starts in 4C | In 4A the engine never opens the database, so there is nothing to scan. 4A checks instead that the engine crates cannot reach the storage crate, and that a download creates no file except its partial and its final file |
| 5 | Proxies | The system's proxy by default (`download-engine.md` §12) | None. Proxy settings and proxy environment variables are ignored | The first engine has one kind of connection, and every one of them is in its log. Proxies arrive in 4B |
| 6 | HTTP/2 | A fallback for servers that refuse HTTP/1.1 | HTTP/1.1 only. A server that offers nothing else fails with a clear error | The fallback needs one more library and has no user yet |
| 7 | Content encodings | "Decoded as a browser would save it" | gzip and deflate are decoded. Brotli and zstd end in `encoding_unsupported` | The engine asks for no encoding at all; a server that applies one anyway is already unusual |
| 8 | Engine methods on the protocol | `downloads.*` marked for Phase 4 (`api.md` §1.6) | 4C, when downloads have stored identities | In 4A the harness calls the engine directly |
| 9 | Cloud folders | "OneDrive, Dropbox, iCloud Drive and similar" | OneDrive, which is what Phase 3 can detect. The others in 4B | They need questions to the operating system that arrive with 4B's volume checks |
| 10 | Error codes | The table of `download-engine.md` §15 | Five more: `redirect_limit`, `redirect_invalid`, `encoding_unsupported`, `http_error`, `size_limit` | Cases the table does not name (section 4.4) |
| 11 | Looking up a host name | Not in the list of outbound connections (`architecture.md` §18.2) | Stated: to connect to a named host, the operating system asks the DNS server the user's connection is set up with | It is inherent in every download and belongs in that list |
| 12 | Fuzzing of the parsers | Fuzz targets, nightly on Linux (`architecture.md` §13) | Property tests in 4A; fuzz targets when the Linux CI exists | Fuzzing needs a nightly compiler and a tool that would have to be installed |

## 3. Installations, downloads and what is written

### 3.1 Installations

**None.** No tool, no SDK component, no global package.

This is checked, not assumed: I resolved the whole dependency graph of section 6 in a throw-away manifest and built it once with what is installed (MSVC 14.29 and the Windows 10 SDK). It built, tests included. The one crate with native code, `ring`, ships prebuilt objects for Windows, so neither NASM nor CMake is needed.

### 3.2 Downloads

| What | From | Where it lands | Size |
|---|---|---|---|
| The crates of section 6 | crates.io | `%USERPROFILE%\.cargo\registry` | **Already there.** Resolving the graph for this plan downloaded them on 2026-12-02; the cache grew from about 718 MiB to 825 MiB. A version that has moved on since is fetched when the lockfile is written |
| Build output | — | `C:\download-manager\target` | 5.0 GiB today. Several GiB more are expected; measured and reported |

The throw-away manifest and its 566 MiB of build output have been deleted. Nothing from it is in the repository except the list in `docs/reports/data/phase-4a/planned-dependencies.md`.

### 3.3 What tests and measurements write

| What | Where | Size |
|---|---|---|
| Test files | Scratch folders in `C:\download-manager\target\tmp`, removed by each test | A few MiB each. One test uses the production defaults on a 32 MiB file |
| Measurement files | The same place, each deleted as soon as its run is verified | Up to 8 GiB at a time. About 41 GiB written over the whole measurement session (section 9) |
| Results | `C:\download-manager\docs\reports\data\phase-4a\` | Small text files |

- The harness, run by hand, writes where its user points it. Only when that folder is inside OneDrive does it also use `%LOCALAPPDATA%\dev.dlm.placeholder\partials`. The tests and scripts never do: they pass their own folders.
- Nothing is written to the system's temporary folder.
- C: has 157 GiB free today.

### 3.4 Network use during the phase

| Who | Connects to | When |
|---|---|---|
| cargo | crates.io | When the lockfile changes |
| Every test and every measurement | This machine only: `127.0.0.1` and `::1` | Always. Host names in tests are answered by a resolver the tests supply, so no invented name reaches a DNS server |
| The harness, once, by hand | The address of Decision B | Only if the owner says yes |

Nothing else.

### 3.5 What is not changed

- The system PATH, firewall rules, antivirus exclusions, services, scheduled tasks and start-up entries.
- The system's certificate store. It is read, never written. The certificate authority of the test server exists only in memory, is trusted only by test builds, and is never installed in Windows. No key or certificate file is stored in the repository.
- The desktop program and its interface.
- The nine old drafts in the OneDrive folder.

## 4. How it works, in brief

### 4.1 A download from start to finish

1. The URL is parsed and checked: `http` or `https` only, at most 16 KiB, credentials taken out of it and held in memory, a literal address checked against the address policy.
2. The first request is a ranged GET for the first span. Host names are resolved by the engine's own resolver, which refuses addresses the policy does not allow and records the ones it hands on.
3. Redirects are followed by hand, each target checked like the first URL. Credentials are never sent to another origin, and never from `https` to `http`.
4. The response decides the mode (section 1.1) and supplies name, size, type and validators. The name passes through the sanitiser. The conflict policy is applied to the destination: ask (the default), rename, overwrite or skip.
5. The partial file is created exclusively, next to the destination, or in the application's partials folder when the destination is inside a synchronised folder.
6. Bytes go from the socket into pooled blocks and through a bounded queue to the writer thread. When no block is free the socket is not read, so memory stays bounded whatever the file size or the disk speed.
7. Each further request asks for the next span, sized from the measured rate, on the same connection, with `If-Range` when the server gave a strong ETag. Every response passes the checks of §7 before one byte of it is written.
8. Failures are classified and retried as §15 says, from the last byte written. A changed source restarts the file in a new generation, and writes of the old one are discarded. An expired address is walked again from the original URL, once.
9. At the end: sync, size check, SHA-256 if the user supplied one, a move into place that replaces nothing, the origin mark, and the final state with the integrity level actually reached. The move is a rename; only if the partial file had to live on another volume is it a copy.

### 4.2 Everything the engine sends

Requests are GET or HEAD, never with a body. These are all the headers:

| Header | When |
|---|---|
| `Host`, `Accept: */*`, `Accept-Encoding: identity` | Always |
| `User-Agent: dlm/<version>` | Always. A placeholder until branding is confirmed; it names no machine and no user |
| `Range` | The first request and every span |
| `If-Range` | Follow-up requests, only when the server gave a strong ETag |
| `Authorization: Basic` | Only when the user put credentials in the URL, and only to that origin |
| `Referer` | Only in the single retry after a `403` at the start, and only when a referrer was supplied |

No cookie is stored or sent, and nothing that identifies the machine or the user. A test compares the header names the test server receives with this table.

### 4.3 Defaults

All from the approved design, where they are marked as initial values to be tuned in Phase 10.

| Setting | Value |
|---|---|
| Connect timeout; stall without bytes; idle connection closed after | 15 s; 30 s; 30 s. No overall time limit |
| Redirects | At most 10 |
| Request span | $\operatorname{clamp}(r \cdot \max(10\,\text{s},\ 50 \cdot \text{TTFB}),\ 1\,\text{MiB},\ 256\,\text{MiB})$; the first one is 1 MiB |
| Buffer pool; block | 16 MiB; 1 MiB (the Balanced values; the other modes come in 4B) |
| Backoff | $\min(60\,\text{s},\ 1\,\text{s} \cdot 2^k)$ with ±20 % jitter; after eight failures without progress, a longer wait of up to 10 min |
| `Retry-After` | Honoured, up to 1 h |
| Threads | Asynchronous workers: $\min(4,\ \text{logical cores})$. Blocking threads: at most 8, released after 10 s |

### 4.4 Errors

The codes and automatic behaviour are those of `download-engine.md` §15, as far as one connection and one run can show them. What 4A adds or settles:

| Case | Code | Behaviour |
|---|---|---|
| More than 10 redirects, or a loop | `redirect_limit` | Fail |
| A redirect without a usable target | `redirect_invalid` | Fail |
| A redirect to an address or scheme the policy refuses, or one that would send credentials from `https` to `http` | `url_blocked` | Fail, naming the hop |
| Brotli, zstd or an unknown content encoding | `encoding_unsupported` | Fail before anything is written |
| A status the table does not name | `http_error` with the number | `408` and `425` are retried like a timeout. Other `5xx` are retried like `500`, except `501` and `505`. Everything else fails |
| More bytes than an optional size cap allows | `size_limit` | Stop; the partial file is kept |
| A refused connection | `net_reset` | Backoff retry |

Not shown by 4A, because they need more than one download or stored state: the engine-wide probe for `net_offline`, `part_missing`, `part_corrupt`, and the check for `fs_too_large` before a transfer.

### 4.5 The harness

```text
dlm-engine download <url> --dir <folder> [--name <file name>] [--sha256 <hex>]
                          [--on-conflict ask|rename|overwrite|skip] [--referrer <url>]
                          [--max-bytes <n>] [--max-attempts <n>] [--events text|json|none]
dlm-engine inspect <url>
```

Exit codes: `0` completed, `1` failed, `2` wrong usage, `3` a decision is needed (the file exists, the address expired, credentials are required), `4` the checksum did not match. A decision cannot be answered in 4A; the run ends, says what is needed, and keeps the partial file.

## 5. Work breakdown

Each step ends with a commit and is not followed by the next until its checks pass: format, lints with warnings as errors, all tests, the architecture check and the licence check. A new crate arrives together with its line in the dependency rules, its reviewed third-party crates and, where it needs one, its listed lint exception.

| # | Step | What is built | Checked by |
|---|---|---|---|
| 1 | Test support | The content generator. The fault-injection server, written by hand on TCP so that it can send what a correct server never would, and so that it shares no parsing code with the engine. TLS with certificates made in memory. The catch-all listener | Its own tests with a plain socket client: every fault produces exactly the scripted bytes; any range of the generator agrees with the whole stream |
| 2 | Protocol vocabulary | Error codes, states, integrity levels, identity strength in `ipc-protocol` | Fixed-JSON tests; generated TypeScript up to date |
| 3 | `network-manager`, part 1 | URL rules, address classes and policy, resolver, the request type, the client with the trust list of Decision A, the connection log. The rules: only this crate may use a network library; no request method but GET and HEAD and no request body anywhere in it | Table tests for schemes, encodings, literal addresses and IPv6 forms; the architecture self-test rejects each new deliberate violation |
| 4 | `network-manager`, part 2 | Header parsers, the response checks of §7, the redirect walk, error classification, the decoder | Table and property tests for every parser; each check and each error class against the fault server |
| 5 | `platform-services` | File at offsets, exclusive creation, move without replacing, origin mark, partials folder | Tests on NTFS: an existing destination is never replaced; a planted link is not followed; the mark has exactly the expected content. A filesystem that cannot hold the mark is reported, not hidden; that case is injected, because no such volume is available here |
| 6 | `segment-manager` | Pool, queue, writer, fencing, cursors, sinks with faults, hashing | The pool never exceeds its size under a slow sink; a full disk and a refused write surface as their codes; writes of an old generation are discarded; property tests for the range arithmetic |
| 7 | `download-engine` | Naming and sanitiser; the coordinator; preflight; events | Table and property tests for names; the state machine against the fault server |
| 8 | Harness | `dlm-engine` | Argument tests; a download through the built program |
| 9 | The full test set | Every case of section 7.2 and every check of section 8.1 | All pass; in every completed download the SHA-256 equals the generator's |
| 10 | Audit and scripts | `cargo xtask audit-binary engine` with its baseline; `scripts\engine-measure.ps1`; `scripts\engine-network.ps1`; the workflow file extended | The baseline is reviewed entry by entry; the desktop program's baseline is unchanged |
| 11 | Measurements | Section 9, and the check of Decision B if approved | Raw data and summary under `docs/reports/data/phase-4a/` |
| 12 | Report | `docs/reports/phase-4a.md` in the eight-point format; the documents brought up to date | Delivered to the owner |

### Directory layout added by Phase 4A

```text
C:\download-manager\
├── apps/engine/                 dlm-engine: the harness
├── crates/
│   ├── network-manager/         the only crate with a network library
│   ├── segment-manager/         buffers, queue, writer, hashing
│   └── download-engine/         coordinator, naming, events
├── tests/support/               + generator, fault-injection server, catch-all listener
├── xtask/baselines/imports/     + engine.windows-x86_64.txt
├── scripts/                     + engine-measure.ps1, engine-network.ps1
└── docs/reports/                + phase-4a.md, data/phase-4a/
```

## 6. Dependencies

Versions are those crates.io offered on 2026-12-02. The lockfile fixes the exact ones when step 1 begins; a difference in a minor or patch version is listed in the report, and a different major version stops the work (section 11).

### 6.1 Direct dependencies

| Crate | Version | Licence | Used by | For |
|---|---|---|---|---|
| `reqwest` | 0.13.5 | MIT OR Apache-2.0 | `network-manager` | HTTP client. Default features off; only `rustls-no-provider`. No cookies, no automatic decompression, no HTTP/2, no JSON, no multipart |
| `rustls` | 0.23.46 | Apache-2.0 OR ISC OR MIT | `network-manager` | TLS 1.2 and 1.3, with `ring` as the cryptography provider |
| `rustls-native-certs` | 0.8.5 | Apache-2.0 OR ISC OR MIT | `network-manager` | Reads the system's list of authorities. Options 1 and 2 |
| `webpki-roots` | 1.0.12 | **CDLA-Permissive-2.0** | `network-manager` | The built-in list. Option 2 only |
| `tokio` | 1.54.1 | MIT | All engine crates | The runtime already in use. `network-manager` is the first crate allowed its `net` feature |
| `bytes` | 1.12.2 | MIT | `network-manager` | The buffer type the HTTP client hands out |
| `url` | 2.5.9 | MIT OR Apache-2.0 | `network-manager` | URL parsing by the standard browsers follow |
| `httpdate` | 1.0.3 | MIT OR Apache-2.0 | `network-manager` | Dates in `Last-Modified` and `Retry-After` |
| `flate2` | 1.1.11 | MIT OR Apache-2.0 | `network-manager`, `test-support` | gzip and deflate, with its pure-Rust backend |
| `sha2` | 0.11.3 | MIT OR Apache-2.0 | `segment-manager`, `test-support` | SHA-256 |
| `unicode-normalization` | 0.1.26 | (MIT OR Apache-2.0) AND Unicode-3.0 | `download-engine` | Step 3 of the file-name sanitiser |
| `tokio-rustls` | 0.26.6 | MIT OR Apache-2.0 | `test-support` only | TLS for the test server |
| `rcgen` | 0.14.10 | MIT OR Apache-2.0 | `test-support` only | Test certificates, made in memory |
| `proptest` | 1.12.0 | MIT OR Apache-2.0 | Tests only | Property tests. Without its process-forking features |

`serde`, `serde_json`, `thiserror`, `tracing` and `tempfile` are already in the workspace and are used as they are. Arguments of the harness are parsed by hand, as in the shell.

### 6.2 What they bring with them

The full list, with versions and licences, is `docs/reports/data/phase-4a/planned-dependencies.md`.

| Graph of the engine's own code | Third-party crates |
|---|---|
| Windows, production | 104 |
| Windows, with tests | 123 |
| Linux, production; macOS, production | 102; 105 |

Of the 104 on Windows: 66 are already built today for the existing workspace, 21 are in the lockfile but are built here for the first time (`reqwest`, `hyper` and what they need), and 17 are new to the lockfile:

| Licence | New to the lockfile |
|---|---|
| MIT OR Apache-2.0 | `httpdate`, `rustls-pki-types`, `rustls-platform-verifier`, `tokio-rustls`, and second versions of `getrandom` and `http` |
| Apache-2.0 OR ISC OR MIT | `rustls`, `rustls-native-certs`, `hyper-rustls` |
| ISC | `rustls-webpki`, `untrusted` |
| Apache-2.0 AND ISC | `ring` |
| BSD-3-Clause | `subtle` |
| MIT | `schannel` |
| Apache-2.0 OR MIT | `zeroize` |
| (MIT OR Apache-2.0) AND Unicode-3.0 | `unicode-normalization` |
| CDLA-Permissive-2.0 | `webpki-roots` (option 2 only) |

**Every licence in every one of these graphs is within the policy, except `webpki-roots`.**

### 6.3 Points worth knowing

- **No second TLS library and no HTTP/2.** The graph contains neither `aws-lc`, nor OpenSSL, nor `h2`.
- **Build scripts.** Two of the new crates have one: `ring` compiles its C sources with the installed compiler and links the assembly objects it ships prebuilt; the one in `rustls` does nothing on a stable compiler.
- **The operating system's verifier is compiled in even when it is not used.** `reqwest` pulls in `rustls-platform-verifier` on every system. Under options 1 and 2 the client is given its own TLS configuration and that code is never called. The audit of the built program will list the certificate-chain functions it imports, with this reason, and a runtime test shows that nothing reaches the network through them (section 8.1).
- **A second CDLA-licensed name in the lockfile.** `webpki-root-certs` is named by that verifier for WebAssembly only. It is recorded in the lockfile, never built, and listed by the licence check as "not built", whichever option is chosen. In all, 58 packages of the planned lockfile are of that never-built kind.
- **No `unsafe` code is needed.** Everything in step 5 exists in the standard library, so the rule that forbids `unsafe` stays in force for every crate.

## 7. Tests

Everything below runs on Windows, on this machine. On Linux and macOS nothing runs until CI exists; the report says "not run" for both.

### 7.1 Layers

| Layer | Covers |
|---|---|
| Unit tests | URL rules; address classes including IPv4-mapped and unusual literal forms; every header parser; the response checks; error classification; span arithmetic; backoff; pool and queue; fencing; name sanitiser; move without replacing |
| Property tests | Parsers never panic and never accept what the grammar forbids; a sanitised name is always a single valid component on every supported system, and sanitising it again changes nothing; range arithmetic covers a file exactly |
| Engine integration | Real transfers against the fault-injection server (7.2) |
| Harness | The built `dlm-engine` downloads from the server process and returns the right exit code for each outcome |
| Rules | The architecture check, with a deliberate violation for each new rule |
| Built-program audit | `dlm-engine.exe` against its baseline; `dlm-desktop.exe` against its unchanged one |
| Runtime privacy tests | Section 8 |

### 7.2 Engine integration cases

These are the cases of `architecture.md` §13 that one connection can show. A case passes only if the outcome is the stated one **and**, where a file is completed, its SHA-256 equals the generator's.

| Case of §13 | What the server does | What must happen |
|---|---|---|
| Range | Honours ranges, with a total | Complete on one connection in several spans; the server counts one connection; size verified |
| | Honours ranges, total unknown | Complete by consecutive ranges until the server reports the end |
| | File smaller than the first span; empty file | Complete after one response; an empty file is created |
| No range | Answers `200` | One sequential stream; marked not resumable |
| | No length at all (chunked, or closed at the end) | Complete; integrity reported as unverified |
| Ignored range | Claims `Accept-Ranges` and answers `200` | Treated as no range; the claim changes nothing |
| Wrong `Content-Range` | Missing, malformed, wrong first byte, wrong total, end beyond the request, length that disagrees | Not one byte of that response is written; one retry without `Range`, then sequential mode or `range_invalid` |
| Short body | Closes before the declared length | Retry from the last byte written; no byte missing or doubled |
| | Sends more than declared | Stops at the declared length |
| Resets | Resets the connection at chosen offsets, several times | Each time, continues from the last byte written on a new connection |
| | Refuses connections; the name does not resolve | Backoff retries; `failed` with the last error at the attempt limit |
| Stalls | Stops sending without closing | Noticed at the stall timeout; the connection is replaced; complete |
| Throttling | Limits the rate | Complete; the pool stays within its size. A slow disk (injected) does the same from the other side. With one connection, a limit per connection and a limit overall are the same thing; 4B tells them apart |
| `429` / `503` | With `Retry-After` in seconds and as a date; without it | Waits as told, capped at 1 h; otherwise backoff; then complete |
| Other statuses | `404` or `410` at the start | Fails after one request |
| | `403` at the start | Fails after one request, or after one retry with the referrer if one was supplied |
| | `401` | `auth_required`; with credentials in the URL, complete |
| | `500`, `502`, `504` | Backoff retries, then complete |
| Changing ETag | New ETag and new content between two spans | Restart in a new generation; the file equals the new content exactly, with nothing of the old |
| | A different ETag per request, same size and date | Continues; identity drops to weak; the event is logged |
| | A `200` to a follow-up request | Its body is not read; the changed-source logic runs |
| Expiring URL | `403` or `410` after bytes arrived | The redirects are walked again from the original URL once. Then either the transfer continues from where it was, or the run ends needing a decision, with the partial file kept |
| Redirects | A chain of all five redirect statuses with relative targets | Followed; later spans go to the final address |
| | Eleven hops; a loop; a target with another scheme; a public host redirecting to a private address | `redirect_limit`; `url_blocked` |
| | A redirect to another origin, with credentials in use | The second origin receives no credentials. From `https` to `http` the redirect is refused |
| Missing HEAD | Refuses HEAD (`405`, `403`, `501`) or answers without a size | `inspect` falls back to a GET for one byte and reports what the server claims |
| Forced content encoding | Applies gzip or deflate unasked; applies Brotli | Saved decoded, sequential, not resumable; `encoding_unsupported` |
| Bad certificates | Self-signed, expired, wrong host, unknown authority | `tls_error` after exactly one attempt. No retry, and no option exists to go on |
| | A valid chain, with TLS 1.2 and with TLS 1.3 | Complete |

Further cases, beyond the list of §13: every `Content-Disposition` form, including traversal attempts, reserved device names and disguised extensions; an existing destination under each conflict policy; a destination that appears during the transfer; a destination inside a synchronised folder; a full disk and a refused write (injected); a matching and a mismatching SHA-256; the size cap; a stop in mid-transfer.

### 7.3 Time in tests

Backoff and `Retry-After` delays come from a clock the tests supply, so they take no real time and are asserted exactly. Only the stall and throttling tests wait for real, for less than a second each, with wide margins.

## 8. Privacy checks

These continue `architecture.md` §18.3 for the engine.

### 8.1 What Phase 4A puts in place

| Layer | Check | How |
|---|---|---|
| 1 Restrictions | Only `network-manager` can open a connection | The lint that bans socket, name-lookup and process-starting calls stays on for every crate. Its exception list gains two entries, each a named file: the resolver in `network-manager`, and the listening sockets of the test server |
| 1 | No upload can be written | The request type has two variants, GET and HEAD, and no field for a body. The HTTP client is private to the crate. Inside the crate, every other request method and every way to attach a body is banned by lint and by a source rule |
| 1 | `unsafe` stays forbidden in every crate | Compiler setting, unchanged |
| 1 | File content cannot reach the database | The engine crates do not depend on `storage`, and the dependency rules refuse it |
| 2 Dependency graph | `network-manager` is the only library crate with a network library | Computed from the resolved graph: every other crate is checked with that crate's subtree left out, and each crate is also compiled on its own, so that it cannot lean on a feature another crate switched on |
| 2 | The reviewed lists | Every new third-party crate is recorded with its purpose, and `tokio` and `windows-sys` with the exact features each crate may use |
| 2 | Test code stays out of products | No program depends on `test-support`, and no product build can switch on the test-only trust of the test certificate authority |
| 3 Built program | What `dlm-engine.exe` imports | A new baseline, explained entry by entry: sockets are expected; the system's HTTP stacks (WinHTTP, WinINet) must be absent. The desktop program's baseline must not change |
| 4 Runtime | Method check | The test server fails any test in which it receives a method other than GET or HEAD, or a request body |
| 4 | Connection log | Every engine test asserts that the addresses the engine connected to are exactly the test server's |
| 4 | Headers | The names of all headers received equal the table of section 4.2 |
| 4 | Canary values | Unique strings in the URL, the credentials, the file name and the local folder of a test download. The URL and credential values must arrive at the source and nowhere else; the file name and folder values must appear nowhere on the wire. A second listener records anything else that is sent |
| 4 | No side connection while a certificate is checked | A test certificate that names revocation and issuer addresses pointing at that second listener. Nothing may arrive. Options 1 and 2; under option 3 the test would instead record what Windows does |
| 4 | Credentials stay with their origin | The redirect tests of section 7.2 |
| 4 | Nothing else is written | While it runs, a download has created exactly one file, its partial file. When it is complete there is exactly one, the final file. Nothing appears anywhere else |
| 4 | The built program | `scripts\engine-network.ps1` samples the connections and listening sockets of a running `dlm-engine`: every connection goes to the server process, and it listens on nothing |

### 8.2 What Phase 4A cannot verify

- Sampling without elevation can miss a connection shorter than the sampling interval. A complete capture needs an elevated trace, which I do not run on this machine without the owner's approval.
- The Linux run without a route to the outside and the sandboxed macOS run are written into the workflow and not executed until CI exists.
- What a name lookup sends is decided by the operating system and the user's network settings, not by the engine.
- The scan of the database for file content has nothing to scan until 4C.
- Under option 3 the system's own certificate checks would be outside the engine's log by their nature.

## 9. Measurements

All on this machine, release build, on mains power, with the test server in a process of its own so that its cost is not counted as the engine's. The owner uses the PC during work, so the conditions of each run are recorded and the spread is reported with the median. No antivirus exclusion is added.

| Scenario (`performance.md` §4) | Set-up | Runs |
|---|---|---|
| S2, one connection | 2 GiB over plain HTTP on the loopback interface, at full speed | 5 |
| S2 with TLS | The same over HTTPS | 3 |
| S6 | One 8 GiB file | 3 |
| Memory independent of file size | 256 MiB, compared with the S6 runs | 3 |
| The test server's own ceiling | The generator read by a client that discards everything | 3 |

Recorded for each run:

- Time and throughput.
- The harness's CPU time, and from it the cost of a gibibyte:

$$\text{CPU seconds per GiB} = \frac{t_{user} + t_{kernel}}{\text{bytes} / 2^{30}}$$

- Peak private memory and peak working set, read from the process's own counters after it exits.
- Threads.
- Bytes written by the process, against the file size.
- Connections opened, which must be one.
- The hash result.

The server's CPU time is reported beside the harness's. If a result is limited by the test server and not by the engine, the report says so.

The memory target is the one in `performance.md`:

$$\lvert M_{8\,\text{GiB}} - M_{256\,\text{MiB}} \rvert < 8\,\text{MiB}$$

Also recorded: build times, the size of `dlm-engine.exe`, the size of `target`, and how long the test set takes.

Two notes. The TLS runs need a harness that accepts the test certificate authority; that is a separate measurement build, labelled as such, and the checks refuse the feature in a product build. And S6 has a second half, the cost of a checkpoint, which cannot be measured before 4C.

Disk writes for the whole session: $5 \cdot 2 + 3 \cdot 2 + 3 \cdot 8 + 3 \cdot 0.25 \approx 41\,\text{GiB}$, never more than 8 GiB on disk at once.

## 10. Exit criteria

Phase 4A is complete on Windows when all of these hold:

- [ ] Steps 1 to 12 are done and committed locally.
- [ ] Format, lints, all Rust tests, the interface checks, the architecture check and the licence check pass on Windows.
- [ ] Every case of section 7.2 passes: every non-segmented "Engine integration" case of `architecture.md` §13.
- [ ] In every test that completes a download, the SHA-256 of the file equals the generator's.
- [ ] The memory target of section 9 is met.
- [ ] S2 with one connection and S6 are recorded, with their conditions.
- [ ] Every privacy check of section 8.1 passes, and section 8.2 is reported as it stands.
- [ ] `dlm-engine.exe` matches its reviewed baseline, and the desktop program's baseline is unchanged: it still imports no networking function.
- [ ] The dependency licences have been listed from the resolved graph and reviewed.
- [ ] The phase report is delivered.

Carried forward, not claimed: the CI workflow has not run, and Linux and macOS are "not run". Phase 4A is reported as verified on Windows only.

## 11. Risks and stop conditions

| Risk | Consequence | Response |
|---|---|---|
| The HTTP library hides something a response check needs | A check of §7 cannot be made exactly as written | Each check has a test against the fault server. Where the library makes one impossible I report it and propose the alternative before changing anything |
| Error classes depend on the library's error types | A reset reported as a timeout, or the reverse | One test per class. An error that fits no class is retried within the attempt limit and logged with its full chain |
| Loopback at full speed is limited by the test server | S2 would measure the server | The server's ceiling is measured first and reported beside the result |
| The PC is in use, and the antivirus scans the test files | Noisy numbers | Conditions recorded, runs repeated, spread reported |
| Timing in tests | Tests that fail now and then | Delays come from a supplied clock; only two kinds of test wait for real |
| No CI | Linux and macOS unverified; two privacy runs not executed | Reported as "not run" |
| A crate version has moved on when the lockfile is written | A different patch or minor version than in section 6 | Listed in the report. A different major version stops the work |

**I stop and ask before continuing if:**

1. Any step would need an installation, an elevated command or a change to a system setting. None is planned.
2. A dependency beyond section 6 would be needed, or one of them turns out to need a native tool that is not present, to carry a licence outside the policy, or to be usable only in a different major version.
3. Any command would write outside the locations of section 3.
4. A privacy check fails, or the engine connects to anything but the test server or the address approved under Decision B. I stop before changing anything.
5. A response check of `download-engine.md` §7 or a rule of `security.md` cannot be built as written.
6. An exit criterion could only be met by weakening it.
7. Free space on C: falls below 30 GiB.

## 12. Commitments

No unapproved change will be made. Specifically:

- No engine code is written until this plan is approved.
- Nothing is installed, no elevated command is run, and no system setting is changed.
- No test or measurement contacts an address outside this machine. The only exception is the single download of Decision B, and only if the owner says yes and names the address.
- The system's certificate store is read, never changed.
- The desktop program stays as it is, without networking code.
- No git remote is configured; nothing is pushed or published.
- The nine old drafts are left untouched.
- Branding stays on placeholders and no licence is declared.
- The phase report states what was actually tested and measured, on Windows, and nothing more.

## 13. Documents and lists brought into line after approval

Nothing below is changed before the owner has answered; the approved design stays as approved until then.

| Document | Change |
|---|---|
| `roadmap.md` | Decisions A and B recorded in the decision record; the rows of 4A and 4B (request spans); a new revision |
| `download-engine.md` | §12: the trust list as decided, and proxies placed in 4B. §15: the added codes. §18: the origin mark as built |
| `security.md` | §3: the wording of the TLS control, as decided |
| `architecture.md` | §11: the origin mark. §18.2: the name lookup, and under option 3 the system's certificate checks. §18.3: the database scan starts in 4C |
| `api.md` | §1.8: the added codes |
| `xtask/baselines/licences.txt` | Under option 2 only: CDLA-Permissive-2.0, with the decision that accepts it |

## 14. The owner's answers (2026-12-02)

| Asked in | Answer | Recorded as |
|---|---|---|
| 2.1, Decision A | Option 2: the system's list of authorities plus the built-in list. CDLA-Permissive-2.0 is accepted for it | `roadmap.md` D19; `xtask/baselines/licences.txt` |
| 2.2, Decision B | Yes. The address is `https://cdimage.ubuntu.com/ubuntu-mini-iso/releases/noble/release/ubuntu-mini-iso-24.04.5-mini-iso-amd64.iso` | `roadmap.md` D20 |
| 2.3, the plan and its twelve differences | Approved | `roadmap.md` D21 |

The documents and the licence list of section 13 were brought into line on the same day, before any engine code was written. One detail was added to `download-engine.md` §4.1 while doing so, because "decoded as a browser would save it" requires it: a gzip file that a server labels with both a gzip content type and a gzip content encoding is saved as it arrives, as browsers do.

## 15. Outcome (2026-12-02)

Sections 1 to 14 stand as they were approved. This section records how the phase ended. The full account, with every result and measurement, is `reports/phase-4a.md`.

### 15.1 The exit criteria of section 10 as they stand

- [x] Steps 1 to 12 are done and committed locally. Steps 3 and 4 share one commit.
- [x] Format, lints, all Rust tests, the interface checks, the architecture check and the licence check pass on Windows.
- [x] Every case of section 7.2 passes: every non-segmented "Engine integration" case of `architecture.md` §13. Two rows of that table are built as the design says and not as the table words them (15.2, items 2 and 3).
- [x] In every test that completes a download, the SHA-256 of the file equals the generator's.
- [ ] **The memory target of section 9 is not met as it is written.** Peak private memory was 7.2 MiB for 256 MiB and 20.2 MiB for 8 GiB, a difference of 13.1 MiB where the target says less than 8 MiB. The cause is how many blocks of the buffer pool a transfer comes to use, not its size. With the owner as decision D22 (`roadmap.md`).
- [x] S2 with one connection and S6 are recorded, with their conditions.
- [x] Every privacy check of section 8.1 passes, and section 8.2 is reported as it stands.
- [x] `dlm-engine.exe` matches its reviewed baseline, and the desktop program's baseline is unchanged: it still imports no networking function.
- [x] The dependency licences have been listed from the resolved graph and reviewed.
- [x] The phase report is delivered.

Not claimed, as section 10 says: the CI workflow has not run, and Linux and macOS are "not run".

### 15.2 Where the build differs from sections 1 to 13

The reasons are in `reports/phase-4a.md` §1.3, under the same numbers.

| # | Subject | Sections 1 to 13 say | Built |
|---|---|---|---|
| 1 | A gzip file labelled as gzip-encoded | Saved as it arrives when the content type is a gzip type (section 14) | Also when the name ends in `.gz` or `.tgz` |
| 2 | A response that fails the range checks after part of the file is kept | "One retry without `Range`, then sequential mode or `range_invalid`" (7.2) | The same span is asked for again twice; then the download waits for the user with `range_invalid`. Sequential mode by itself only while nothing has been kept |
| 3 | A part that runs beyond the requested end | Listed in 7.2 among the answers of which nothing is written | Accepted and cut at the requested end, as `download-engine.md` §7 says |
| 4 | The value of `Referer` | The referrer (4.2) | Cut down as browsers cut it by default: the whole page for the same origin, the origin alone for another one, nothing from `https` to `http`. It goes along the redirects of that one retry, so another origin that the retry is redirected to is told the origin of the page |
| 5 | The attempt limit | "At the attempt limit" (7.2) | Counts failures in a row without progress, 30 by default; `--max-attempts` sets it |
| 6 | A file that keeps changing | Restart in a new generation (4.1) | Three restarts by itself, then it waits for the user |
| 7 | A `416` without a size while the total is unknown | Not named | The end of the file, reported as unverified |
| 8 | An address that delivered data and then answers with a redirect | Not named | Treated as expired: walked again from the original address, once |
| 9 | The stall timeout | 30 s without bytes (4.3) | Also bounds the wait for the headers of a response |
| 10 | Threads of the harness | Asynchronous workers: $\min(4,\ \text{logical cores})$ (4.3) | One asynchronous thread, and at most 8 blocking ones. 7 threads at most in every measured run |
| 11 | The policy `skip` | Not in the list of exit codes (4.5) | State `stopped`, exit code 0 |
| 12 | A download nobody holds any more | Not named | Stops, keeping its partial file |
| 13 | A name that is too long | Limited to 255 bytes, preserving the extension (`security.md` §5) | A double extension such as `.tar.gz` is kept whole |
| 14 | The application's folder for partial files | `%LOCALAPPDATA%\dev.dlm.placeholder\partials` (3.3) | `%LOCALAPPDATA%\dev.dlm.placeholder\data\partials`, beside the database |
| 15 | Options of the harness | The list of 4.5 | Three more: `--partials-dir`; `--events none`; and, in the build for measurements only, `--trust-root` |
| 16 | Scripts | `engine-measure.ps1`, `engine-network.ps1` (section 5) | Also `engine-common.ps1` and `engine-harness-test.ps1`, which checks the built program's exit codes |
| 17 | Order of commits | Each step ends with a commit (section 5) | Steps 3 and 4, the two halves of `network-manager`, are one commit |
| 18 | Third-party crates in the engine's graph | 104 on Windows, 102 on Linux, 105 on macOS; 123 with tests (6.2) | 116, 114 and 117; 136 with tests. Every planned crate is there. The twelve more are crates the workspace already had, which the engine uses through `ipc-protocol` and `platform-services` and for its own JSON output; the trial manifest did not contain them |
| 19 | Disk writes of the measurements | About 41 GiB (section 9) | About 45 GiB: the session of section 9, and trial runs of the script before it |

No version of a direct dependency differs from section 6.1. One crate behind them does: the trial had resolved `http` 1.6.0 as a second version beside the 1.5.0 that was already locked; the workspace's lockfile kept the one it had, so 16 crates are new to the lockfile where 6.2 says 17.

### 15.3 Stop conditions of section 11

Conditions 1 to 5 and 7 did not occur. Nothing was installed, no command ran elevated, no system setting was changed, no dependency beyond section 6 was added, nothing was written outside the locations of section 3, no privacy check failed, and the engine connected to the test servers and, once, to the address of decision D20. Free space on C: was 145 GiB before the measurements and 153 GiB when this section was written; while they ran, at most 8 GiB more was in use.

Condition 6 occurred: the memory criterion could have been met only by changing the target, or by changing the engine so that every download takes its whole pool at the start. I did neither, and the question is with the owner as D22.

## 16. The owner's review (2026-12-02)

Section 15 is the outcome as it was delivered. This section records what the owner answered and what followed.

| Asked in | Answer | What followed |
|---|---|---|
| The memory target (15.1; `roadmap.md`, D22) | Option A: keep the engine as built, reword the target as a ceiling that does not depend on file size, and add one measurement that compares the two sizes like with like | `performance.md` §1 now says: the peak memory of one transfer never exceeds the buffer pool of its mode by more than 8 MiB, whatever the file size, and two transfers that both fill the pool differ by less than 8 MiB. Measured with every write held back by 5 ms, so that both sizes fill the pool: 256 MiB peaked at 20.23 to 20.32 MiB in three runs, 8 GiB at 20.23 MiB, 0.07 MiB apart. Over all 18 measured transfers the most any exceeded its pool was 4.36 MiB |
| The referrer on later requests (`roadmap.md`, D23, a) | Yes | Built: once a server has refused the first request without the referrer, the referrer goes with every later request of that download. Six tests, among them a server that demands it with every request and now delivers the whole file |
| The referrer along a redirect to another origin (D23, b) | Yes, as built | No change to the code. The rule is written down in `download-engine.md` §4.4, which now holds the table of everything a download sends; the table of section 4.2 above stays as it was first approved |

With the target in the wording the owner decided, the fifth exit criterion of section 10 is met, and with it all ten. **Phase 4A is closed, verified on Windows only.** Linux, macOS and CI remain "not run".
