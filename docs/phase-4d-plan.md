# Phase 4D Plan — Proxies

| | |
|---|---|
| Status | **Approved by the owner on 2026-12-03**, including the seven differences of section 2.6, with the answers recorded in section 14 (decisions D41 to D46 of `roadmap.md`). **Delivered on 2026-12-04** (`reports/phase-4d.md`), verified on Windows only. The disk writes passed the line of Decision D; the owner approved the closing run beyond it (sections 14.2 and 14.3) |
| Revision | 4 (2026-12-04): the owner's answers to the report (section 14.3), and the phase delivered. Revision 3 (2026-12-04): what was decided while the phase was built (section 14.1), and what did not go as the plan says (section 14.2). Sections 1 to 13 are the plan as it was presented and approved, unchanged. Revision 2 (2026-12-03): the owner's answers recorded in section 14. Revision 1 (2026-12-03): the plan as presented |
| Builds on | `roadmap.md` §4 (row 4D) and D25, `download-engine.md` §12 and §15, `security.md` §3, §4 and §8, `architecture.md` §18.1 (PR-2), §18.2 and §18.3, `phase-4b-plan.md` §2.2, `reports/phase-4c.md` |

## 1. Scope, conditions and order

### 1.1 What Phase 4D builds

A download that goes through a proxy when the user, or the system, says so. With a proxy in force every connection of a download goes to the proxy and nowhere else; without one, nothing changes.

| # | Part | Where | Contents |
|---|---|---|---|
| 1 | The proxies themselves | `crates/network-manager` | An HTTP proxy: a tunnel (`CONNECT`) for `https` and the full address in the request line for `http`. A SOCKS5 proxy, without and with user and password, which is given the name of the host and resolves it itself. An HTTPS proxy: the same as the HTTP one, with TLS to the proxy first |
| 2 | Which way a request goes | `crates/network-manager` | For each address a download asks, redirects included: through the proxy, or directly because the bypass list names its host |
| 3 | The rules in their second form | `crates/network-manager` | The address rules of `security.md` §4, the record of where a download reached out, and the ceilings on connections, as they are when a proxy stands between |
| 4 | The system's setting | `crates/platform-services` | On Windows the user's proxy setting; on Linux the environment (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY`). Read when a download starts, so a change is picked up without a restart |
| 5 | A proxy's credentials | `crates/network-manager`, `apps/engine` | User and password for the proxy, sent to the proxy and never to the source; the answer `407` as `proxy_auth_required` |
| 6 | The harness | `apps/engine` | `--proxy <address> | system | none`, `--proxy-bypass <list>`; the final report says which way every connection went |
| 7 | Test support | `tests/support` | A proxy for the tests, of all three kinds, on the loopback interface, that writes down what it saw and can be made to fail |

### 1.2 What it does not build

- **Proxy scripts (PAC) and automatic detection (WPAD).** They need a JavaScript engine, or the system's own service for them. Section 2.2 asks what the engine does when the system is set to one.
- **Other ways to sign in to a proxy than Basic:** Digest, NTLM, Kerberos. `download-engine.md` §19 leaves them out of v1. A proxy that offers only those leaves the download waiting, and the message names what the proxy offers.
- **SOCKS4, chains of proxies, a proxy for one download only.** One setting holds for the engine.
- **Stored credentials.** The place for stored secrets arrives with Phase 5A (`security.md` §8). Until then a proxy's password is held in memory for one run, as `phase-4b-plan.md` §2.2 foresaw.
- **The settings page.** Phase 5B. In 4D the setting is an option of the harness.
- **The system's setting on macOS.** It is read through a framework of the system, and nothing has run on a Mac yet. It is built when a macOS job passes; until then macOS takes a named proxy or none.
- **The desktop program.** It still contains no networking code.

### 1.3 Conditions and order

The owner's conditions hold unchanged: no installation, elevated command or system setting change without explicit approval; privacy by architecture and runtime tests; only actual results are reported; the eight-point report follows the phase; the nine old drafts stay untouched; branding and the licence stay open. The engine comes before interface polish, and Phase 5A is not begun before this phase is delivered and the owner says so.

Two things are open from Phase 4C and wait for the owner, not for this plan: the restart of Windows in the middle of a download, which the owner has put off, and what the repaired workflow shows on GitHub (branch `ci/repair-workflow`).

## 2. Decisions for the owner

### 2.1 Decision A — how the system's proxy setting is read on Windows

Windows keeps the user's setting in the registry. Reading it needs one of these:

1. **One more call to Windows in the one file that may hold `unsafe` code** (`crates/platform-services/src/windows.rs`; D26 allows five calls there): `RegGetValueW`, which reads one value. `windows-sys` is in the lockfile already. `cargo xtask check-architecture` would allow six calls, by name. **Recommended.**
2. **A crate for the registry** (`winreg`, MIT). No `unsafe` code of ours, but a new crate with its own, and a new entry in the notices.
3. **Not in 4D.** The engine takes a named proxy or none; the system's setting is read from 5B on, when there is a settings page to show what was read.

### 2.2 Decision B — a system that is set to a proxy script or to automatic detection

The engine cannot run a proxy script. When the system's setting says "use this script" or "detect automatically", and the engine was told to follow the system:

1. **It does not guess.** A download waits for the user (`needs_attention`), and the message says why and what can be done: name a proxy, or choose a direct connection. **Recommended:** a user behind such a setting may not want a direct connection made in their name, and the brief asks that what is unsupported is said, not simulated.
2. **It connects directly** and says so in the report of the download.

### 2.3 Decision C — the kinds of proxy

`download-engine.md` §12 names "manual HTTP(S) or SOCKS5".

1. **All three: HTTP, SOCKS5, and HTTPS (TLS to the proxy).** The third is the last step: TLS to the source then runs inside TLS to the proxy. **Recommended**, as designed.
2. **HTTP and SOCKS5 only.** The HTTPS proxy waits. It is the rarest of the three, and the one whose cost in processor time is highest.

### 2.4 Decision D — disk writes

Phase 4C wrote about 120 GiB, and the drive was slow and uneven by the end of it. This phase needs far less: the measurements throw the bytes away where the disk is not what is measured.

- **About 30 GiB in all, and at 45 GiB I stop and ask.** Counted while the work goes on, as in 4C.

### 2.5 Decision E — a check against a real site

Every test talks to servers and proxies on this machine. A check through a real proxy needs one, and I have none to name.

- **Yes, through a proxy the owner names:** one download of the address of D20, with the SHA-256 its publisher states. The owner gives the address of the proxy, and its credentials if it has any, for that one run; they are not written down.
- **No:** the report says that proxies were tested against local ones only. **This is what I expect unless the owner has a proxy at hand.**

### 2.6 Where this plan differs from the approved documents, or settles what they left open

Approving the plan approves these.

| # | Subject | The approved documents say | Phase 4D does | Why |
|---|---|---|---|---|
| 1 | The default | "System proxy by default" (`download-engine.md` §12) | On Windows and Linux, yes. On macOS a named proxy or none, until a job has run there | Section 1.2 |
| 2 | Credentials | "Held in the OS keychain" (§12) | In memory for one run. Stored from 5A on | The store for secrets is 5A's |
| 3 | Proxy scripts | Not mentioned | Not run; Decision B says what happens | No JavaScript engine in the product |
| 4 | Where a name is resolved | "Name resolution happens at the proxy and host-name filtering cannot be enforced locally" (`security.md` §4) | So built, and made exact (section 4.3): the engine never resolves the name of a source it reaches through a proxy, and a test fails if it does | A lookup of its own would tell the local network which hosts the user downloads from, which a proxy is often there to prevent |
| 5 | The address of the proxy itself | Not mentioned | May be a private or a loopback address: the user named it, or the system did. It is not judged by the rules for a source | Proxies usually stand in the local network |
| 6 | A failure of the proxy | `407` as `proxy_auth_required` (§15) | That, and a proxy that cannot be reached or that answers the tunnel with an error is told apart from a failure of the source in the words of the failure. No new error code, unless building shows that a remedy differs; then I ask | The codes exist; the words say which side failed |
| 7 | Environment variables | "Proxy environment variables are ignored" until 4D (D25) | Read on Linux, where they are the system's setting. Ignored on Windows and macOS | One source of the setting for each system |

## 3. Installations, downloads and what is written

- **No installation, no elevated command, no change to a system setting.** The system's proxy setting is read and never written. The tests do not change it either: they give the engine a setting directly.
- **No new crate is expected.** `CONNECT` and SOCKS5 are a few hundred lines in `network-manager`; TLS to a proxy uses the libraries the engine has. With option 1 of Decision A one more feature of `windows-sys` is switched on. Before that step I resolve the graph with cargo's offline switch; if it would need anything that is not in the lockfile, I stop and ask.
- **Written:** build output and test files below `target\`, results below `docs\reports\data\phase-4d\`. Nothing on drive D:, nothing in the system's temporary folder, nothing in the data folder of the desktop program.
- **GitHub:** the commits stay on this machine until the phase is delivered, and then I push `main` (D33).

## 4. Design

### 4.1 The setting

One setting for the engine: follow the system, use no proxy, or use the one that is named. A named proxy is an address of the form `http://host:port`, `https://host:port` or `socks5://host:port`, with a user and a password if the proxy wants them, and a bypass list: hosts, domains and address ranges that are reached directly. The setting is the engine's, not a download's: a download that is taken up again goes the way the setting says at that moment, and its record does not name a proxy. The database does not change.

### 4.2 The way of one connection

1. For the address a request is for, the bypass list decides: directly, as today, or through the proxy.
2. Through the proxy, the engine resolves the proxy's name, if it is one, and connects to the proxy. That is the only lookup and the only connection.
3. **HTTP proxy, `https` source:** `CONNECT host:port`, with `Proxy-Authorization` if credentials are set. A `200` opens the tunnel; TLS to the source runs inside it and is checked exactly as without a proxy. The proxy sees the name and the port of the source, and how much flows; it cannot read or change the content.
4. **HTTP proxy, `http` source:** the request carries the full address, and the proxy fetches it. The proxy sees and can change everything, as any hop of an unencrypted connection can.
5. **SOCKS5:** the handshake of RFC 1928, with user and password by RFC 1929 where set; the source is given by name. Then as without a proxy, over that socket.
6. **HTTPS proxy:** TLS to the proxy first, checked against the same authorities as a source; then as in 3 or 4.
7. The time allowed for connecting covers all of it. A tunnel is one connection: it has one permit, is owned by its user, and is closed when its user lets go of it, as every connection since Phase 4B.

### 4.3 The rules in their second form

- **Address rules.** A source that is given as a literal address is judged when the address is parsed, as today, proxy or not. A source that is given by name and reached through a proxy cannot be judged here: the proxy resolves it. The engine does not look the name up itself, and says in the report of the download that the rules for names were not applied. The proxy's own address is not judged by the rules for a source.
- **The record of connections.** For every connection: what the download asked for, which way it went, what was resolved here, and where the socket went. With a proxy in force the last two name the proxy and nothing else.
- **Ceilings.** A permit still counts against the source's host, the download and the engine: the source's patience is what the ceilings respect. What a host has shown (a refusal, a `429`) is remembered for the source as today; a failure of the proxy is remembered for the proxy.
- **Credentials of the proxy** go into `Proxy-Authorization` on the hop to the proxy, or into the SOCKS5 handshake, and nowhere else: not into a request inside a tunnel, not into a record, a report or the log. Over an HTTP proxy, Basic credentials cross the local network unencrypted; the harness says so when it is given them for one.
- **Redirects** are decided anew, hop by hop: each address goes the way the setting and the bypass list say for it.

### 4.4 The system's setting

- **Windows:** the user's setting as Windows keeps it: whether a proxy is on, its address, with one address for all or one for each kind of source, and the bypass list with its word for local names. A script or automatic detection: Decision B.
- **Linux:** the environment variables, upper case before lower case, `ALL_PROXY` where the specific one is missing, `NO_PROXY` as the bypass list.
- **Read when a download starts** and when it is taken up, not watched: a change holds for the next download, without a timer or a notification.

## 5. Work breakdown

Each step ends with its tests passing and one commit.

| Step | What | Tests |
|---|---|---|
| 1 | Test support: a proxy of each kind on the loopback interface, as a library and in the test server's program. It writes down every tunnel and request it was asked for and whether credentials came with it, and can refuse, answer with an error, be slow, or close in the middle | Its own tests with a plain socket client |
| 2 | The setting: its types, the reading of a proxy's address, the bypass list | Unit and property tests: what an address may and may not be; which hosts a list covers |
| 3 | The way of a request, the record of connections with its new field, the address rules in their second form | A source by name through a proxy is never looked up (the test's resolver fails the test if asked); a literal private address is refused as before; a bypassed host is reached directly |
| 4 | HTTP proxy: tunnel and full-address requests, `Proxy-Authorization`, `407` | Downloads through the test proxy over `http` and `https`, one connection and several, with a hash check; the source never receives the proxy's credentials; `407` without and with wrong credentials |
| 5 | SOCKS5 | The same downloads; the handshake refused, cut short, answered wrongly |
| 6 | HTTPS proxy (if Decision C says so) | The same downloads; a proxy with a certificate that does not check is refused |
| 7 | Failures and retries: a proxy that cannot be reached, that answers the tunnel with an error, that closes in the middle; what is remembered of a proxy; pause, resume and the kill loop through a proxy | Each failure by the test proxy; a download paused and taken up with another setting; one short round of the kill loop through the proxy |
| 8 | The system's setting on Windows and Linux (Decisions A and B) | Windows: every form of the setting, as values handed to the function that understands them; the one call that reads them is tried against this machine's own setting, which is read and not changed. Linux: the variables, as values, and in the job of the workflow |
| 9 | The harness: its options, the report, `inspect` through a proxy | The harness's tests; the scripts of step 10 |
| 10 | Privacy checks (section 8), the two scripts on the built harness with a proxy, the audits of the built programs | Section 8 |
| 11 | Measurements (section 9) | |
| 12 | The report, and the documents brought into line (section 13) | |

## 6. Dependencies and licences

None new is expected (section 3). With option 2 of Decision A: `winreg`, MIT, which the licence list allows. `cargo xtask licenses` runs with every step.

The import audit of `dlm-engine.exe` will show one new function with option 1 of Decision A, `RegGetValueW`, and none for the proxies: they use the sockets the engine has. The baseline is reviewed and the review is part of the report.

## 7. Tests

- **Every test of Phases 4A to 4C passes unchanged.** Without a proxy the engine is what it was; the tests of this phase are added to them.
- **The cases of step 3 to 8** as listed, each against the test proxy, with a hash check wherever a file is completed.
- **The engine's existing tests once more through a proxy,** as far as they can be: the program of 193 engine tests and the 77 of resumption, with every engine given the test proxy, of each kind in turn. What a source may do to a download, it may do through a proxy. In that mode a test that asserts where a socket went is judged by the proxy's record. A test that cannot run through a proxy is listed in the report with the reason; none is changed in what it asserts without one.
- **Not run on this machine:** Linux and macOS, as before; they are the workflow's.

## 8. Privacy checks

1. **With a proxy in force, every socket goes to the proxy.** By the engine's own record, by the test proxy's record, and in the script that asks Windows for the sockets of the running harness.
2. **A source by name is never resolved here** when it is reached through a proxy. The resolver of the tests fails the test if it is asked.
3. **The proxy's credentials reach the proxy only.** The source's requests are compared, header by header, with the table of `download-engine.md` §4.4, as in every test since 4A; the test proxy writes down where credentials arrived.
4. **They are in no record, no report and no log,** by the scan of the database and of what is printed that Phase 4C built.
5. **Without a proxy, nothing changed:** the comparison of every existing test with its servers stays as it is.
6. **The system's setting is read and not written,** and reading it opens no socket.
7. **Mistakes on purpose,** as in 4C: the credentials sent into the tunnel, a name looked up beside the proxy, a connection made directly although a proxy is in force. Each must be found by a test.

## 9. Measurements

On this machine, release build, the test server and the test proxy in processes of their own, compared runs in turns. The proxy of the tests is not a fast one, so its numbers say what the engine costs beside it, not what a proxy costs.

| What | Set-up | Runs |
|---|---|---|
| What a tunnel costs the engine | 2 GiB over TLS, written nowhere, directly and through an HTTP proxy, one connection and a fixed eight: processor time for each GiB, peak memory, threads | 3 each |
| The same through SOCKS5, and through an HTTPS proxy | As above | 3 each |
| Connecting | The time from the request to the first byte, directly and through each kind of proxy | 10 each |
| Memory | 256 MiB with the buffer pool in full use and eight connections through a proxy, against the pool plus 8 MiB (D22) | 3 |
| Ceilings | In every run, the most connections the proxy saw at once against the ceiling in force | Every run |

Disk writes: about 5 GiB for the measurements, since most runs write nothing; Decision D for the phase.

## 10. Exit criteria

Phase 4D is complete on Windows when all of these hold:

- [ ] The steps of section 5 are done and committed.
- [ ] Format, lints, all Rust tests, the interface checks, the architecture check and the licence check pass on Windows.
- [ ] Every test of Phases 4A to 4C passes, unchanged in what it asserts.
- [ ] With a proxy in force, every connection of a download goes to the proxy and nowhere else, for each kind of proxy that was built, and the tests show it.
- [ ] Without a proxy, nothing changes: the same requests, the same connections, the same reports but for the field that says which way a connection went.
- [ ] `407` is reported as `proxy_auth_required`; a proxy that fails is told apart from a source that fails.
- [ ] The address rules hold as far as they can be enforced here, and where they cannot the report of the download says so.
- [ ] Every privacy check of section 8 passes.
- [ ] The measurements of section 9 are recorded with their conditions, and the memory ceiling holds.
- [ ] `dlm-engine.exe` matches its reviewed baseline, and the desktop program's baseline is unchanged.
- [ ] The phase report is delivered.

Carried forward, not claimed: Linux and macOS stay "not run" until the workflow has passed there; the system's setting on macOS; proxy scripts; a real proxy, unless Decision E says yes.

## 11. Risks and stop conditions

| Risk | Consequence | Response |
|---|---|---|
| A connection made beside the proxy | The user's address shown where a proxy was to hide it | The way of a connection is decided in one place, before the socket; three kinds of test look for a socket that went elsewhere (section 8, check 1) |
| A name resolved beside the proxy | The local network learns which hosts are downloaded from | Check 2 |
| Credentials sent to the wrong side | A proxy's password at a source | Check 3; the header is added where the hop to the proxy is built, and nowhere else |
| A proxy of the tests that is kinder than real ones | Faults of real proxies not met | The faults of step 7; Decision E; stated in the report |
| The system's setting in forms I have not seen | A setting read wrongly | Read into a typed value with tests for each form Windows documents; anything else is "not understood", and the download says so and does not guess |
| TLS inside TLS | Processor time, and a second place for a handshake to fail | Measured; the last step, and Decision C can leave it out |

**I stop and ask before continuing if:**

1. Any step would need an installation, an elevated command or a change to a system setting. None is planned.
2. A crate beyond section 6 would be needed, or a version outside the lockfile.
3. `unsafe` code would be needed anywhere but in the one file of D26, or a call in it beyond what Decision A allows.
4. Any command would write outside the locations of section 3, or the writes of the phase reach the line of Decision D.
5. A privacy check fails, or the engine connects to anything but the test servers, the test proxies or what Decision E allows. I stop before changing anything.
6. A test of Phases 4A to 4C could pass only by changing what it asserts.
7. A rule of `download-engine.md` or `security.md` cannot be built as written.
8. An exit criterion could only be met by weakening it.

## 12. Commitments

No unapproved change will be made. Specifically:

- No code for Phase 4D is written until this plan is approved.
- Nothing is installed, no elevated command is run, and no system setting is changed. The system's proxy setting is never written.
- No test and no measurement contacts an address outside this machine, except the one run of Decision E if the owner says yes.
- The desktop program stays as it is, without networking code.
- Nothing is pushed beyond what D33 allows. The nine old drafts are left untouched. Branding stays on placeholders and no licence is declared.
- The bytes written are counted while the work goes on, and the report gives the count.
- The phase report states what was actually tested and measured, on Windows, and nothing more.

## 13. Documents brought into line after approval

| Document | Change |
|---|---|
| `roadmap.md` | The decisions and the approval recorded; the row of 4D; a new revision |
| `download-engine.md` | §12: proxies as decided. §15: a failure of the proxy. §19: what is not in v1 |
| `security.md` | §3 and §4: the rules with a proxy between, and what cannot be enforced. §8: where a proxy's credentials are until 5A |
| `architecture.md` | §18.2: the row of the proxy, made exact. §18.3: the checks of section 8 |
| `README.md` | Status; the options of the harness |
| `xtask/baselines/` | The reviewed import list of `dlm-engine.exe`, if Decision A adds a function to it |

## 14. The owner's answers (2026-12-03)

The plan is approved, with the seven differences of section 2.6.

| Decision | The owner's answer | Recorded as | What follows |
|---|---|---|---|
| A (section 2.1) | **Option 1:** `RegGetValueW` is the sixth call to Windows in `crates/platform-services/src/windows.rs` | D41 | `cargo xtask check-architecture` allows six calls there, by name, and no seventh. No registry crate |
| B (section 2.2) | **Option 1:** when the system is set to a proxy script or to automatic detection, a download waits and says why. It never falls back to a direct connection | D42 | The state is `needs_attention`; the message names what can be done: name a proxy, or choose a direct connection |
| C (section 2.3) | **Option 1:** HTTP, SOCKS5 and HTTPS proxies, the HTTPS proxy as the final step | D43 | Step 6 of section 5 is built |
| D (section 2.4) | **About 30 GiB expected; I stop and ask at 45 GiB** | D44 | Counted while the work goes on |
| E (section 2.5) | **No:** there is no real proxy to supply. The tests use local proxies only | D45 | The report says so. No address outside this machine is contacted in this phase |
| The plan, with section 2.6 | **Approved** | D46 | The documents of section 13 are brought into line with what was decided, each marked as decided and not yet built |

### 14.1 Decided while the phase was built (2026-12-04)

Found while step 8 was prepared: this machine, like every Windows as it is installed, has "Automatically detect settings" switched on and names no proxy and no script. D42 as approved would have let every download on such a machine wait, with the engine following the system by default (section 2.6, difference 1). The two could not both stand, and the owner chose.

| Question | The owner's answer | Recorded as | What follows |
|---|---|---|---|
| A system that is set to detect a proxy automatically, and names none | **A direct connection, and the report of the download says that no proxy was looked for.** A proxy script that is named still makes the download wait (D42) | D47 | The engine follows the system by default on Windows and Linux. On a default Windows the report of every download carries the note. The engine never sends a discovery request to the network |
| The word for a download that waits because the system's setting cannot be followed | **`proxy_setting`,** a new kind of decision in `ipc-protocol` | D48 | Built with it and reported with step 8: an error code of the same name; migration 3 of the database, which lets the column `attention_kind` take the word and changes no column and no row |

What step 8 built beyond what sections 4.4 and 5 say, each put to the owner with the report of the step:

- **Windows itself sends nothing that is meant for this machine to a proxy,** unless the list of exceptions holds `<-loopback>`. An engine that follows the setting of Windows does the same: `localhost`, `127.0.0.0/8` and `::1` are reached directly. The proxy variables of the environment make no such exception, and neither does the engine when it follows them.
- **An entry of the system's list that is not understood is left out,** and the report says which: a host it was meant for then goes through the proxy, which is never more direct than the setting says. An *address of a proxy* that is not understood is not left out: the download waits.
- **`socks=` in the setting of Windows** means a proxy Windows speaks SOCKS4 to, which the engine does not speak. Where a source would have to go through it, the download waits and says how a SOCKS5 proxy is named to the engine.
- **A download that is taken up again** while the setting cannot be followed waits with its record as it was: it ends before it looks at its file.

### 14.2 What did not go as this plan says (2026-12-04)

Both are put to the owner with the report (`reports/phase-4d.md`, sections 1.3, 6.5 and 7.1).

- **Section 7 promises that the engine's existing tests run once more through a proxy of each kind. Section 5 names no step for it,** and I built none until step 10 was closed and I read section 7 again. It was built then, as commits of their own. It found two faults of the engine that are older than this phase, a silence in the middle of a body that the stall timeout did not notice (since Phase 4A) and a connection that worked and ended before the others had answered (since Phase 4B), and three faults of the proxy of the tests. All five are repaired.
- **Decision D: the count of the disk writes passed the line.** About 30 GiB were expected, with a stop at 45, "counted while the work goes on". The work of the first point was not in the estimate: some thirty rounds of the two test programs and some forty rebuilds of them. I did not keep the count while it went on. Counted afterwards, the phase stands between 46 and 55 GiB. I stopped before the closing run of every check on the final tree, which is about 6 GiB more, and asked.

### 14.3 The owner's answers to the report (2026-12-04)

| Question | The owner's answer | Recorded as | What follows |
|---|---|---|---|
| The closing run, about 6 GiB beyond the line of Decision D | **Approved,** which raises the cap of the phase to about 61 GiB | D49 | The run was made and counted while it ran, and everything passed. The phase wrote between 51 and 61 GiB (`reports/phase-4d.md` §6.5) |
| The error code `proxy_setting`, beside the attention kind of that name | **Confirmed** | D48 | The word stays as both |
| Migration 3 of the database, against "the database does not change" | **Approved** | D48 | `crates/storage/migrations/0003_attention_proxy_setting.sql` stays as built |
