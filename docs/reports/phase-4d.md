# Phase 4D Report — Proxies

| | |
|---|---|
| Phase | 4D, as planned in `phase-4d-plan.md` |
| Date | 2026-12-04 |
| State | **Delivered on 2026-12-04.** Built, tested, measured and documented on Windows; every check of the closing run passed on the final tree (section 5.1). The disk writes of the phase had reached the 45 GiB at which the plan says "I stop and ask"; the owner approved the closing run beyond that line, confirmed the error code `proxy_setting` and approved migration 3 of the database (`roadmap.md`, D48 and D49; sections 6.5 and 7.1) |
| Commits | `ae901a9` (step 1) and `09a54fb` to `6f6f9e2` on `main`; `55eea44`, with the measurements, the documents and this report as it stood before the closing run; and the commit that closes the phase. `main` was on GitHub at `55eea44` before the closing run: it was pushed from this repository at 15:12 that day, and not by me. The commit that closes the phase is pushed after the run (D33) |
| Verified on | Windows 11, this development machine. Linux and macOS: not verified. `main` has been on GitHub with this phase since the push of `55eea44`, and no run of it has been read yet; no job of the workflow has passed that I have been told of (`roadmap.md`, D39; section 8.3) |

Everything below was actually run, and every number was actually measured, on the machine and under the conditions stated with it. Where something was not run, it says so.

## Summary

- **What exists.** The engine can be told which way its connections go: follow the system's setting, use no proxy, or use a named one, with a list of hosts that are reached without it. It speaks to an HTTP proxy (a tunnel for `https` sources, a request the proxy fetches for `http` ones), to a SOCKS5 proxy, and to an HTTP proxy that is reached over TLS, each with or without a user and a password. On Windows it reads the user's own proxy setting, and on Linux the proxy variables of the environment. `dlm-engine` takes `--proxy system|none|<address>` and `--proxy-bypass <list>`, and its report says which way every connection went.
- **With a proxy in force, every connection of a download goes to the proxy and nowhere else, and the name of a source is not looked up on this machine.** That is checked from four sides: the engine's own record of its connections, the record the proxy of the tests keeps, the sockets Windows shows for the running program, and three mistakes made on purpose, each of which the tests find.
- **The tests of the earlier phases were run once more through a proxy of each kind**, as the plan promised: the engine's two test programs, 219 and 81 tests, of which 182 and 77 send their engines through a proxy that wants a sign-in (the others bring a proxy of their own, have no server, or cannot run through one). They pass. On the way they found **two faults of the engine that are older than this phase**, both fixed here, each with a test that failed before:
  - Since Phase 4A, a connection that fell silent in the middle of a file was never given up where the stall timeout is longer than the interval at which a block is written. With the settings of a product build it is: thirty seconds against one. Such a connection was waited on for as long as its server kept it open.
  - Since Phase 4B, a connection that worked ended as soon as its own part of the file was fetched. If the other connections of the download then turned out to answer wrongly, the download waited for the user with a part of the file, or began the file anew, although one connection had worked all along.
- **What a proxy costs the engine**, measured beside the proxy of the tests: nothing that could be told from the spread of the runs for an HTTP or a SOCKS5 proxy; for a proxy that is reached over TLS, about 0.8 seconds of processor time more for each GiB on one connection (1.94 against 1.18), which is the second layer of TLS. Peak memory differs between the ways by about a mebibyte at the most, in either direction; with the buffer pool in full use it differs by less than half a mebibyte and stays 4.0 to 4.4 MiB above the pool, against a ceiling of 8. A first answer comes 0 to 2 ms later through an HTTP or SOCKS5 proxy on this machine, and 2 to 5 ms later through an HTTPS proxy. The machine was in use for other things while this was measured (section 6.1).
- **Every check passed on the final tree** in the closing run: 1,199 Rust tests, the engine's two test programs once more through each kind of proxy, the scripts on the built programs, the smoke test and the page isolation self-test, the three import audits, and forty forced ends through a proxy, none of which cost more than the engine promises (sections 5.1 and 5.2).
- **Decisions the owner took:** automatic detection alone is followed without a proxy (D47); `proxy_setting` as a seventh kind of decision a download waits for, with an error code of the same name and migration 3 of the database (D48); and the closing run beyond the line the plan had set for the disk writes (D49).
- **The disk writes went over the plan:** between 51 and 61 GiB, where 30 were expected. I did not keep the count while the tests of the earlier phases ran through the proxies, and stopped and asked later than the plan says (section 6.5).
- **For the owner to know** (section 7.1): the two older faults, what the tests through a proxy changed in tests that were there, and what a default Windows puts into every report.

## 1. What was implemented

### 1.1 The parts

| Part | What it does |
|---|---|
| `network-manager`: `proxy.rs`, `bypass.rs` | The setting (`ProxySetting`: system, direct, named), the address of a proxy and how it is read, and the list of hosts that need none: names, domains, patterns, addresses and ranges, `<local>`. A name is never looked up to see whether an entry covers it |
| `network-manager`: the way of a request (`session.rs`, `gate.rs`, `connection.rs`) | Decided in one place for every request, from its address alone, before anything is looked up or opened. A second gate looks up the names of the session's own proxies and no other name. A connection through a proxy is opened to the proxy; the address rules for a source are not applied to the proxy's address |
| `network-manager`: `tunnel.rs`, `socks.rs`, `wire.rs` | `CONNECT` and SOCKS5 written by hand on the bytes of a connection, read no further than their end; TLS to a proxy, and TLS to a source inside it |
| `network-manager`: `log.rs`, `manager.rs`, `error.rs` | The fifth part of the record of connections (which destination went through which proxy); what a proxy has shown, remembered for the proxy; failures that say in their words that they were the proxy's |
| `network-manager`: `system_proxy.rs`; `platform-services`: `proxy.rs`, `windows.rs` | The system's setting, read into values and understood form by form: Windows' setting with one proxy or one for each kind, its list of exceptions and its flags; the variables of the environment. One more call to Windows, `RegGetValueW`, the sixth of the one file that may hold `unsafe` code (D41) |
| `download-engine` | The setting in `EngineConfig`, read when a download starts and when it is taken up; a download that waits when the system's setting cannot be followed (`proxy_setting`); notes about the setting in the report |
| `ipc-protocol`, `storage` | The attention kind and the error code `proxy_setting`; migration 3, which adds the word to the list a column takes |
| `dlm-engine` (the harness) | `--proxy`, `--proxy-bypass`; what the report says about the way of each connection; a warning when a password crosses the network unencrypted |
| `tests/support` | A proxy for the tests, of each kind, written by hand: it records what it was asked for and where it connected, and can refuse, be slow, cut a relay, or answer nonsense. `fault-server proxy` is the same as a program |
| `xtask` | The kill loop's round G, through a proxy; the registry section of the import audit |
| Scripts | The harness test and the socket watch with their parts about proxies; `engine-measure-proxy.ps1` |

### 1.2 What a download does with a proxy in force

1. For the address of each request, the list of exceptions decides: to the source, as before, or through the proxy.
2. Through the proxy, the only name that is looked up is the proxy's, if it has one, and the only socket goes to the proxy.
3. The proxy is asked in its own protocol; its user and password go with that and with nothing else.
4. What follows on the connection is what the source is sent without a proxy, and what comes back is checked as it is without one: the certificate of an `https` source, every range, every validator.
5. A permit counts as it always did. What the source shows is remembered for the source, what the proxy shows for the proxy.
6. The report names every destination, which of them went through which proxy, and the names that were left to a proxy to look up.

### 1.3 Where the build differs from the plan and the design

| Difference | Why |
|---|---|
| "Automatically detect settings" alone is followed without a proxy, and the report says so | D47: it is how Windows is installed, and D42 as written would have made every download on such a machine wait |
| An error code `proxy_setting` beside the attention kind of that name | Every waiting state is a kind and a code, and no existing code fits. The owner approved the kind by name, and confirmed the code on 2026-12-04 (D48) |
| Migration 3 of the database | The plan said "the database does not change". The column that holds the attention kind lists the words it takes, so a new word needs the list rebuilt. No column and no row changes (`database.md`, section 3.3). The owner approved it on 2026-12-04 (D48) |
| On Windows, "follow the system" reaches this machine's own hosts without a proxy unless the list says `<-loopback>`; an entry of the list that is not understood is left out, and the report says which | It is what Windows itself does with that setting. Leaving an entry out sends its host through the proxy, never past it |
| The harness and every test say `--proxy none` except where a proxy is the subject | With "follow the system" as the default, a default Windows puts a note about automatic detection into every report |
| The kill loop through a proxy came with step 10 and not with step 7 | It needed the harness's `--proxy` of step 9 |
| The tests of the earlier phases through a proxy came after step 10, as four commits of their own | I had left them out of the steps, found the promise in section 7 of the plan when I closed step 10, and built them then |
| The test of a server that resets further connections measures the wait before the next addition from the last push-back, not from the first | Through a proxy a reset can arrive an epoch late and push the download back once more. It is what the test's own comment says it measures |
| Two faults of the engine and three of the proxy of the tests were fixed | Sections 5.4 and 5.5 |

## 2. Files created

| File | What |
|---|---|
| `crates/network-manager/src/{proxy,bypass,tunnel,socks,bytes_io,system_proxy}.rs`, `src/headers/challenge.rs` | The setting, the two protocols, the system's setting understood |
| `crates/network-manager/tests/proxy.rs` | 22 tests of the network layer through a proxy |
| `crates/platform-services/src/proxy.rs` | The system's setting read |
| `crates/storage/migrations/0003_attention_proxy_setting.sql` | Migration 3 |
| `crates/download-engine/tests/engine/proxies.rs`, `tests/resumption/proxied.rs` | 20 and 4 tests of downloads through a proxy |
| `tests/support/src/proxy.rs` | The proxy of the tests |
| `scripts/engine-measure-proxy.ps1` | The measurements of section 6 |
| `docs/phase-4d-plan.md`, this report, `docs/reports/data/phase-4d/` | Plan, report, data |

## 3. Files modified

In `network-manager`: `session.rs`, `connection.rs`, `gate.rs`, `wire.rs`, `log.rs`, `manager.rs`, `error.rs`, `response.rs`, `checked_url.rs`, `lib.rs`. In `download-engine`: `config.rs`, `coordinator.rs`, `ranged.rs`, `inspect.rs`, `types.rs`, `lib.rs`, and the tests of both programs (`shared.rs` most of all). In `platform-services`: `windows.rs`, `lib.rs`. `ipc-protocol` (`error.rs`, `downloads.rs`), `storage` (the migration list, one test). The harness: `arguments.rs`, `output.rs`, `run.rs`. `tests/support`: `server.rs`, `sockets.rs`, `lib.rs`, `examples/fault-server.rs`. `xtask`: `killloop.rs`, `binary.rs`, `sources.rs`, the baselines. Scripts: `engine-common.ps1`, `engine-harness-test.ps1`, `engine-network.ps1`. `.github/workflows/ci.yml`. Documents: `roadmap.md`, `download-engine.md`, `security.md`, `architecture.md`, `database.md`, `api.md`, `phase-4d-plan.md` (its state, and what did not go as it says: section 14.2), `README.md`.

## 4. Tests executed

Every row but the last three ran in the closing run of 2026-12-04, on Windows, on the tree of `55eea44`: the commit that closes the phase differs from it in documents and in the results file of the kill loop, and in nothing that is built. The third column says where a check had run before.

| What | How | Before the closing run |
|---|---|---|
| The interface: types, lints, format, tests | `pnpm typecheck`, `pnpm lint`, `pnpm format:check`, `pnpm test` | Not in this phase: the interface did not change, except for two generated types |
| The release build of the desktop program | `pnpm build` | At step 10 |
| Format, lints, all Rust tests, the engine's tests without records, the measurement build, the desktop program's tests | `cargo fmt --check`, `cargo clippy -D warnings` twice, `cargo test --workspace`, and the three further runs of the workflow | All of them at step 10 (`905e3fa`); on each of the two trees with a fix: format, lints, and every test of `network-manager`, `download-engine` and `dlm-engine` |
| The engine's tests through a proxy | `DLM_TESTS_THROUGH_A_PROXY=http`, `socks5`, `https`: `cargo test -p download-engine --test engine --test resumption` | On the tree that was committed as `34505a7` |
| Generated types, architecture, licences | `cargo xtask check-types`, `check-architecture`, `licenses` | At step 10 |
| Import audits | `cargo xtask audit-binary engine`, `desktop`, `engine-tests` | At step 10 |
| The built harness | `scripts\engine-harness-test.ps1 -Profile release`; `scripts\engine-network.ps1 -Profile release` | At step 10 |
| The desktop program | `scripts\smoke-test.ps1`; `scripts\isolation-test.ps1 -NetworkLog` | At step 10 |
| The kill loop through a proxy | `cargo xtask kill-loop --rounds G` | At step 10, before the two fixes of section 5.4 |
| Mistakes on purpose | Each patched in, run, and taken out | Not part of the closing run: at step 10, and in the runs through a proxy |
| Measurements | `scripts\engine-measure-proxy.ps1` | Not part of the closing run: on the final engine, before it |
| **Not run by me** | Linux and macOS: they are the workflow's, and no run of this phase has been read yet (section 8.3). A real proxy (D45) | |

## 5. Test results

### 5.1 Checks

The closing run, on the final tree (2026-12-04). Everything passed.

| Check | Result |
|---|---|
| The interface: types, lints, format | Passed |
| The interface's tests | 28 passed |
| The release build of the desktop program | Built: `dlm-desktop.exe`, 11,615,744 bytes, the size it had at step 10 |
| Format; lints of the workspace, and of the harness with its measurement feature | Passed |
| All Rust tests | 1,199 passed, 2 ignored (they need a second volume): the 1,194 of step 10 and the five that came with the fixes and with the tests through a proxy |
| The engine's tests without records | 219 passed, 2 ignored |
| Through an HTTP proxy, a SOCKS5 proxy, an HTTPS proxy | `engine` 219 passed, 2 ignored; `resumption` 81 passed; each kind |
| The harness with its measurement feature; the desktop program with its page built in | 85 and 42 passed |
| Generated types, architecture, licences | Passed: 26 generated files are up to date; 15 checks; no package outside the policy |
| Import audits of `dlm-engine`, the desktop program and the engine's test program | Passed against their baselines |
| Harness script, socket watch | 78 and 56 checks passed, on release builds |
| Smoke test, isolation test with the WebView's network log | 26 and 14 checks passed; no program was left running |
| The kill loop through a proxy | Passed (section 5.2) |

Before the closing run, in the order in which the work went:

| Check | Result |
|---|---|
| At step 10 (`905e3fa`): format, lints, tests | Passed. 1,194 Rust tests, 2 ignored |
| At step 10: types, architecture, licences, three audits | Passed. No package outside the policy |
| At step 10: harness script, socket watch | 78 and 56 checks passed, on release builds |
| At step 10: smoke test, isolation test with the WebView's network log | 26 and 14 checks passed |
| After the fix of the stall timeout (`cafc173`): format, lints, `network-manager`, `download-engine`, `dlm-engine` | Passed: 241, 416 and 80 tests |
| After the fix of the connection that works (`9e9b164`): the same | Passed: 241, 417 and 80 tests |
| Through an HTTP proxy, a SOCKS5 proxy, an HTTPS proxy (the tree of `34505a7`) | `engine` 219 passed, 2 ignored; `resumption` 81 passed; each kind |
| After two tests were made independent of what else the machine does (`6f6f9e2`): the lints of `download-engine`, and the two tests, each alone | Passed |

### 5.2 The kill loop through a proxy

Round G ran twice: at step 10, before the two fixes of section 5.4, and in the closing run, on the final engine. Both passed. The numbers are the closing run's.

The built harness was ended by force 40 times while it downloaded through the proxy of the tests on a fixed four connections, 20 times through an HTTP proxy that wants a user and a password, the server by a name only the proxy knows, and 20 times through a SOCKS5 proxy with TLS to the server inside. Every file was completed correctly by the runs that followed. No kill cost more than the engine promises (one checkpoint interval of data, what was in memory and on the wire, and 256 KiB for each connection for what a proxy holds between its two sockets). The most a kill cost was 10.6 MiB in each part, where the promise for that kill stood at 14.6 and at 14.4 MiB; 12 of 20 and 10 of 20 cost more than one interval of data alone, as in the rounds of Phase 4C (13 of 20 in each part at step 10). All 40 runs after a kill found that the database had not been closed, checked it, and found it in order. The proxy was asked by name every time and never had more than four connections; in the first part everything it was asked for came with its user and its password, and it turned nothing away. 40 kills in 75 seconds.

`data/phase-4d/kill-loop-g.txt` is the closing run's. The file of step 10 is in the history of the repository (`905e3fa`).

### 5.3 Privacy checks (`phase-4d-plan.md`, section 8)

| Check | Result |
|---|---|
| 1. With a proxy in force, every socket goes to the proxy | Holds by the engine's record and by the proxy's in every test of a download through a proxy (the 46 tests of this phase about proxies, and the 259 other tests of the engine's two programs that send their engines through a proxy when a run is told to; 254 of those were there when Phase 4C was delivered), in all 87 measured runs through a proxy, and by what Windows shows of the running harness: connections to the proxy and to nothing else, never more than the ceiling of four |
| 2. A source by name is never looked up here | The resolver of the tests writes down every name it is asked for. For a download through a proxy it is asked for none; for a host on the list of exceptions, for that host alone |
| 3. The proxy's user and password reach the proxy only | The requests at the sources are compared with the table of `download-engine.md` §4.4 header by header; the proxy records the sign-in of everything it is asked for |
| 4. They are in no record, no report and no log | The database and its log are searched at every look while a download through a proxy with a sign-in runs, is paused and is taken up; everything the harness prints is searched; the record of a download does not hold the proxy's address |
| 5. Without a proxy, nothing changed | Every test of Phases 4A to 4C passes, with the changes listed in section 7.1, item 5 |
| 6. The system's setting is read and not written, and reading it opens no socket | The one function of the registry `dlm-engine` imports reads a value; a function that writes would fail the audit. With the system's setting, every connection Windows shows for the harness is one the engine says it made |
| 7. Mistakes on purpose | Below |

| Mistake | Found by |
|---|---|
| The proxy's user and password sent with every request, also inside a tunnel | 5 tests of this phase and one of the harness. Through a SOCKS5 proxy, 168 tests of `engine` and 75 of `resumption` |
| The name of a source looked up beside the gate although a proxy is in force | 32 tests of this phase. Through a SOCKS5 proxy, 23 and 6, twelve of them tests of the earlier phases: only a test whose source has a name can see it |
| A source without TLS connected to directly although a proxy is in force | 39 tests of this phase, and 39 again when the gate was told to expect the name. Through an HTTP proxy, 175 tests of `engine` and 78 of `resumption` |

**A limit:** in the built program a lookup beside the gate would be in no record of the engine. The tests see one through their resolver; outside them it would take a trace of the name traffic (`architecture.md`, section 18.3).

### 5.4 Two faults of the engine, found and fixed

**A silence in the middle of a body was not noticed (`cafc173`; since Phase 4A).** The time a connection may deliver nothing was counted inside the call that waits for the next piece of a body. The engine gives that call up and makes a new one every time the timer comes round at which a block that is not full is written, once a second in a product build, and each new call began to count again. A stall timeout longer than that interval never ran out. The two tests of a stall had set it to 300 ms and 800 ms, below the interval of one second: the one order in which it worked. With the timeout at three seconds, a connection that the test server held silent for twenty seconds was waited on for twenty seconds. Now the silence is counted from the first call that finds nothing to the piece that ends it, however many calls lie between. Three tests, each seen to fail before.

It was found by accident: the proxy of the tests held back the end of an answer over TLS, and the downloads stood still at the last block instead of failing after the five seconds the tests allow.

**The connection that worked ended before the others had answered (`9e9b164`; since Phase 4B).** `download-engine.md` §7 says that a further connection whose answers cannot be used is given up, and that the download goes on with the connections that work. A connection ended as soon as its own part of the file was fetched and nothing was left to divide. If the further connections had not answered by then, the rest of the file was theirs; each was given up in turn, and the last was judged as the only connection of a download is: the download waited for the user (`range_invalid`) or began the file anew. It takes further connections that answer more slowly than the first fetches its part, as they do over a long way or through a proxy that is reached over TLS. The test of such a host failed once in about ten runs through the HTTPS proxy; with the wrong answers held back by 400 ms it failed every time without any proxy. Now a connection that has shown that it works waits, with its connection at rest, until the others have shown what they are, and takes what comes back.

### 5.5 What else the runs through a proxy found

- **Three faults of the proxy of the tests**, none of the engine. Over TLS it kept the end of an answer back when its client had been slow to read. Asked to fetch from a source that had just ended the connection, it opened a second connection to the source, or answered `502` and kept its client on the line, so that a source counted connections no client had opened. It now shows its client what the source did. A real proxy may do either, and section 7.2 says what follows from that.
- **Eight tests cannot run through a proxy**, six as a whole and two in one case each. Each says why where it makes its lab, and a run through a proxy prints it:

  | Test of the program `engine` | Why it goes to its server directly |
  |---|---|
  | `failures::a_name_that_does_not_resolve_is_retried_and_fails_with_net_dns` | It is about a name the engine looks up and cannot find. An engine that is sent through a proxy looks no source up: the proxy does |
  | `failures::with_a_limit_of_zero_retries_the_first_failure_ends_the_download` | Its failure is such a name |
  | `inspect::failures_are_reported_with_their_codes_and_not_retried`, in one case | That case is such a name |
  | `redirects::link_local_addresses_are_refused_before_anything_is_sent`, in one case | That case is a name that leads to such an address, which is seen when the name has been looked up |
  | `transfer::a_host_name_is_resolved_by_the_engines_own_resolver_and_written_down` | It is about the engine's own resolver |
  | `failures::a_refused_connection_is_retried_with_growing_waits_and_fails_at_the_limit` | It is about a connection of the engine that is refused. Through a proxy it is the proxy whose connection is refused; what a proxy says then is in the tests of the proxies |
  | `segmented::a_server_that_refuses_a_fourth_connection_is_left_with_three` | The same, for connections the server's system refuses |
  | `proxies::without_a_proxy_nothing_goes_through_one_and_the_list_alone_changes_nothing` | It is about an engine that is told to use no proxy, and brings that setting |

  That accounts for the rest of the two programs as well. Of the 221 tests of `engine`, 182 go through the proxy of the run; the twenty of `proxies` bring proxies of their own in every run; five are the ones of this table that go directly as a whole; two need a second volume and are not run here; and twelve check a helper of the tests and have no server. Of the 81 of `resumption`, 77 go through the proxy of the run, and the four of `proxied` bring their own.
- **Three tests failed once each while the machine was in use for other things**, and passed when run again: one reads how much room the volume lost during a download, and another program wrote 621 MB in those two seconds; one asked two thousand times whether a pause had come to rest, and the disk took longer; in one of the harness a pause arrived after its download had ended. The first two were made independent of that (`6f6f9e2`). The third was left as it is.

## 6. Performance measurements

### 6.1 Conditions

Windows 11 Pro, i5-12500H (16 logical processors), 31.7 GiB of memory, on mains power; release build; the loopback interface; the test server and the test proxy each in a process of its own; the ways of each scenario in turns, run by run. **Other programs were running**: the owner was at the machine. In the 36 runs that last seconds, Windows counted the sixteen processors as busy for 29 to 64 % of the time, 53 % in the median. The harness, the server and the proxy of a run account for about 4 to 15 of those, by their own processor time, which leaves about 24 to 57 % for everything else, 43 % in the median. For the runs of section 6.3, which last less than a tenth of a second, that figure says nothing. Throughput is therefore lower and more uneven than on a quiet machine, and two ways cannot be told apart by it. Processor time and memory are the harness's own, as Windows counted them. The proxy is the proxy of the tests: its numbers say what the engine costs beside it, and not what a proxy costs.

`scripts\engine-measure-proxy.ps1`; 116 runs in 4.2 minutes; `data/phase-4d/proxy-runs.csv`, `proxy-summary.json`. Medians of three runs, with the lowest and the highest.

### 6.2 What a tunnel costs the engine

2 GiB over TLS, written nowhere. An HTTP proxy is asked for a tunnel; over an HTTPS proxy that is TLS inside TLS.

| Way | Connections | Processor time, s for each GiB | Peak private memory, MiB | Threads | MiB/s |
|---|---|---|---|---|---|
| Directly | 1 | 1.18 (1.02 to 1.27) | 4.65 | 7 | 524 (461 to 669) |
| HTTP proxy | 1 | 0.82 (0.82 to 1.41) | 4.61 | 7 | 546 (522 to 599) |
| SOCKS5 proxy | 1 | 1.14 (0.98 to 1.75) | 5.68 | 7 | 389 (339 to 608) |
| HTTPS proxy | 1 | 1.94 (1.81 to 2.68) | 4.91 | 7 | 298 (238 to 379) |
| Directly | 8, fixed | 2.13 (1.69 to 2.52) | 13.91 | 8 | 371 (316 to 569) |
| HTTP proxy | 8, fixed | 1.88 (1.62 to 2.37) | 13.98 | 8 | 389 (336 to 568) |
| SOCKS5 proxy | 8, fixed | 1.55 (1.41 to 1.83) | 12.95 | 8 | 593 (475 to 675) |
| HTTPS proxy | 8, fixed | 2.47 (2.20 to 2.48) | 14.15 | 8 | 350 (216 to 429) |

What can be said: through an HTTP or a SOCKS5 proxy the engine's processor time is within the spread of the direct runs, in both rows. Through an HTTPS proxy it is higher in every run with one connection, by about 0.8 s for each GiB, and by about a third of a second with eight: everything is decrypted twice. Memory does not differ by more than about a mebibyte between the ways, and the number of threads not at all: seven in every run with one connection, eight with eight. The table has the most that was seen in a run, and the script looks five times a second; one of the twelve runs with eight connections showed seven. What cannot be said from these runs: which way is faster. The order of the throughputs changed from run to run with what else the machine was doing.

### 6.3 A first answer

From the line in which the harness says that it is connecting to the line in which it says that the download has started, by its own clock, which counts whole milliseconds. A file of 1 MiB; ten runs each; the proxy on this machine.

| Way | Source without TLS, ms | Source with TLS, ms |
|---|---|---|
| Directly | 4 (3 to 4) | 5 (5 to 7) |
| HTTP proxy | 3 (3 to 6) | 6 (6 to 8) |
| SOCKS5 proxy | 4 (3 to 5) | 7 (5 to 7) |
| HTTPS proxy | 6 (6 to 8) | 10 (9 to 13) |

A local HTTP or SOCKS5 proxy adds between nothing and two milliseconds. An HTTPS proxy adds two to five: one more handshake. A proxy elsewhere adds the way to it, which this does not measure.

### 6.4 Memory with the buffer pool in full use

256 MiB over TLS on a fixed eight connections, with every write to the disk held back by 5 ms so that the pool fills. In every run all sixteen blocks of the pool were in use.

| Way | Peak private memory, MiB | Above the pool of 16 MiB |
|---|---|---|
| Directly | 19.98 (19.97 to 20.06) | 3.98 |
| HTTP proxy | 19.99 (19.96 to 19.99) | 3.99 |
| SOCKS5 proxy | 19.96 (19.89 to 19.96) | 3.96 |
| HTTPS proxy | 20.39 (20.37 to 20.43) | 4.39 |

The ceiling is the pool plus 8 MiB (D22). The most in any of the 116 runs was 4.43 MiB above the pool. It holds. The harness had eight threads in these runs; one of the three through the HTTP proxy showed nine, which I have not looked into.

### 6.5 Ceilings, and what was written

In all 87 runs through a proxy the proxy saw at most as many connections at once as the ceiling in force, one or eight, and so did the server behind it; every socket of the download went to the proxy; nothing was looked up here.

**Disk writes (D44, D49).** About 30 GiB were expected, and the plan says that I stop and ask at 45. Before the closing run the count stood between 46 and 55 GiB. About 46 GiB I can account for item by item: 13.5 GiB to the end of step 9; step 10's closing run 2.5 and its kill loop 1.1; the runs through a proxy, with the two faults they found, about 16.5 (some thirty rounds of the two test programs at 0.46 GiB a round, measured with Windows' own counters) and about 9 of rebuilt test programs (some forty rebuilds); the measurements 3.2. The upper figure allows for the runs of step 10 before its closing run, which I am not sure the 13.5 contains. **I did not keep the count while the afternoon's work went on.** A count before the measurements left the rebuilt test programs out and said 34 GiB; counted with them, as the earlier counts of this phase were, it was about 43 GiB before the measurements and about 46 after them. So the line was passed with the measurements at the latest, and by the upper figure earlier in the afternoon. I stopped before the closing run and asked, and the owner approved it (D49).

**The closing run was counted while it ran**, each part in a job of Windows of its own, which adds up what every program of the part wrote through the system's calls:

| Part of the closing run | Seconds | Written by its programs, MiB |
|---|---|---|
| The interface checks | 37 | 0.1 |
| The release build of the desktop program | 173 | 49 |
| Format, lints, every test, the three kinds of proxy, the project's rules, the audits, the two scripts on the harness | 539 | 4,347 |
| Smoke test and isolation test | 34 | 6 |
| The kill loop, round G | 78 | 924 |
| **All of it** | 861 | **5,327: 5.2 GiB** |

That count does not see a file that is written through a mapping, as a linker may write a program: the programs and symbol files that were linked in that time are 0.8 GiB. So the closing run wrote between 5.2 and 6.0 GiB, and **the phase between 51 and 61 GiB**.

**What this way of counting does not hold.** All counts of this phase and of Phase 4C are of what the programs of a run wrote. They are not what reached the drive. In the fourteen minutes of the closing run the volume took 12.0 GiB from every program on the machine together. With nothing of mine running it took about 2 MiB a second when I looked, which would be under 2 GiB of those 12. Whose the remaining 4 to 5 GiB were I cannot tell: other programs' in bursts, or what the file system writes around the many small writes the tests have put on the disk one by one. Section 8.4 says what follows for the next plan.

## 7. Known issues

### 7.1 Decided with this report, and for the owner to know

Three things were put to the owner with this report as it stood before the closing run, and answered on 2026-12-04:

1. **The closing run, beyond the line of D44: approved** (D49). It ran, and everything passed (section 5.1). The phase wrote between 51 and 61 GiB.
2. **The error code `proxy_setting`: confirmed** (D48). The word is the attention kind and the error code.
3. **Migration 3 of the database: approved** (D48), against the plan's "the database does not change": the list of words a column takes was rebuilt for the new kind. No column and no row changes. One literal in a test of Phase 4C changed with it (schema version 2 to 3).

For the owner to know:

4. **The two faults of section 5.4** were in what Phases 4A and 4B delivered. Their reports do not know of them.
5. **What changed in tests of the earlier phases**, all of it listed in the commits `34505a7`, `6f6f9e2` and `b40bf61`: eight tests say that they cannot run through a proxy; three places ask a helper where the answers came from, which is the download's own record in every ordinary run; two tests that count trusted authorities add the one an HTTPS proxy of the run brings; the cool-down test of section 1.3; three tests keep their lab until their comparison is made; three tests were made independent of what else the machine does (the checkpoint timer, the room on the volume, the pause in one breath); the shared check of a record learned one case (a download taken up while the setting cannot be followed leaves its record as it was). None asserts less than it did in an ordinary run, except the cool-down test, which no longer fails for a second push-back.
6. **With the default "follow the system", a default Windows puts a note into every report** that automatic detection was not probed. It is D47 at work.
7. **Two things did not go as the plan says**, and `phase-4d-plan.md`, section 14.2, records both: the tests of the earlier phases through a proxy had no step and were built late; and the count of the disk writes was not kept while that work went on, so that I asked later than at 45 GiB.

### 7.2 Other known issues

- **Only local proxies** (D45). The proxy of the tests is kinder than real ones in ways I cannot list. Two are known: a real proxy may open a second connection to a source for one of the engine's, and may answer in the source's place. Through an HTTP proxy that fetches an `http` source, how many connections the source sees is then the proxy's doing, and a status the proxy makes up is taken for the source's.
- **Names behind a proxy are not judged.** A source by name is placed by the proxy; the report says which names. Such a source counts as a public host for redirects, so its redirect to a host on the list of exceptions that is a local address is refused unless the user overrides it for that download.
- **Not built:** proxy scripts and automatic detection, SOCKS4, sign-in schemes other than a user and a password, the system's setting on macOS. The proxy's password is held in memory until Phase 5A and is asked for again after a restart.
- **A password for an HTTP or SOCKS5 proxy crosses the network to the proxy unencrypted**, as those protocols have it. The harness says so.
- **An HTTPS proxy could not be tried with the plain built harness**, which trusts no test authority. It is covered by the tests and by the measurement build.
- **The harness test that failed once under load** (section 5.5) was not changed.
- **Linux and macOS:** nothing of this phase is known to have run there. The reading of the environment is tested as values on Windows, and the one test that reads the real environment needs a runner; whether a run of `main` has reached it, the owner will see (section 8.3).

## 8. Remaining tasks

### 8.1 The exit criteria of the plan

| Criterion | State |
|---|---|
| The steps of section 5 are done and committed | Done |
| Format, lints, all Rust tests, the interface checks, the architecture check and the licence check pass on Windows | Passed on the final tree (section 5.1) |
| Every test of Phases 4A to 4C passes, unchanged in what it asserts | They pass, also through each kind of proxy; with the changes of section 7.1, item 5 |
| With a proxy in force, every connection goes to the proxy and nowhere else, for each kind | Met (section 5.3) |
| Without a proxy, nothing changes | Met |
| `407` is `proxy_auth_required`; a proxy that fails is told apart from a source that fails | Met, with the one case that cannot be told apart (`download-engine.md` §15) |
| The address rules hold as far as they can be enforced, and the report says where they cannot | Met |
| Every privacy check of section 8 passes | Met |
| The measurements are recorded with their conditions, and the memory ceiling holds | Met, on a machine that was in use |
| `dlm-engine.exe` matches its reviewed baseline, and the desktop program's baseline is unchanged | Met on the final tree: the old sections of both are unchanged; the new registry section is reviewed |
| The phase report is delivered | This document |

One thing the plan set was not kept: the stop at 45 GiB of disk writes came late (section 6.5).

### 8.2 Nothing of the phase is left to build

The closing run is made, and `main` is pushed with the commit that closes the phase. What remains is the owner's review, and what the workflow shows (section 8.3).

### 8.3 The workflow on GitHub (D39)

This phase added two steps to the workflow: the engine's tests through each kind of proxy, in all three jobs, and on Linux the one test that reads the proxy variables of the real environment. No run that I have been told of has tried them.

The push of `55eea44` was the first of `main` since `5cd13dc`. It carries the repairs that followed the fourth run of the workflow, which until then were on the branch `ci/repair-workflow` (`6abdfeb`) alone, and everything of this phase. A run of `main` from that push on is therefore the first to try both. What its jobs show, the owner tells me (D33). On Linux and macOS the import audits fail until their baselines are recorded from what such a run prints, reviewed and committed.

The workflow ends a run that is still going when the same branch is pushed again. The commit that closes the phase is such a push: if a run of `55eea44` was still going, it shows as cancelled, and a run of the same code with the final documents takes its place.

### 8.4 Carried forward

- Phase 5A: the credential store, and with it the proxy's password; the setting in the interface.
- The plan of Phase 5A: how the disk writes are counted. From its first run on, by a job of Windows for every run, as the closing run of this phase was, and beside it what the volume took; and a line that is checked before a run and not after a day's work (section 6.5).
- Phase 10: proxy scripts and automatic detection, if wanted; the stall timeout and the connection that waits, looked at again under the profiler; the measurements of this phase on a quiet machine.
- A real proxy, when there is one to try (D45).

### 8.5 Next

Phase 5A, after its plan has been approved.

## Data

`docs/reports/data/phase-4d/`:

| File | What |
|---|---|
| `kill-loop-g.txt` | Round G of the kill loop in the closing run: every kill and the summary |
| `proxy-runs.csv` | Every measured run |
| `proxy-summary.json` | Conditions, medians and spreads, the memory target |
