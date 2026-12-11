# Performance Plan

| | |
|---|---|
| Phase | 2 — Architecture (first baseline in Phase 3, engine baseline in Phase 4, report in Phase 10) |
| Status | Plan approved by the project owner on 2026-12-01. **This document contains no results.** The first measurements, of the empty shell on Windows, are in `reports/phase-3.md` §6. The first measurements of the engine are in `reports/phase-4a.md` §6: one connection on the loopback interface, on Windows (S2 with one connection, the same over TLS, S6, and the comparison of a 256 MiB with an 8 GiB transfer). One target of section 1, "memory independent of file size", was not met in its first wording: a 256 MiB and an 8 GiB transfer, as they ran, differed by 13.1 MiB. The owner reworded it on 2026-12-02 (`roadmap.md`, D22). In its present wording it is met: no measured transfer exceeded its buffer pool by more than 4.4 MiB, and the two sizes differ by 0.07 MiB when both fill the pool (`reports/phase-4a.md` §9). The measurements of Phase 4B are in `reports/phase-4b.md` §6: S2 with eight connections, S3, S4, S6, and the memory target with eight connections. As the engine was first built, eight connections exceeded the target; with the buffer a connection is read into held to 64 KiB (`roadmap.md`, D30) no measured transfer exceeded its pool by more than 5.1 MiB, and the two sizes differ by 0.02 MiB with eight connections. That report also shows that the processor time for a gibibyte cannot be compared between two days on the development machine: it depends on which cores the system gives a run (§6.6). The measurements of Phase 5A, with the engine behind the protocol, are in `reports/phase-5a.md` §6: S5 through the download service in each mode, the engine's side of S12 with 100,000 downloads on record, read in the crate, through the client of the desktop program and through the pipe of `dlm-engine serve`, the memory ceiling over TLS on four threads, what the service costs beside the engine, the digests, a start after an unclean end, and S11 for the desktop program with the engine inside, in turns with the program without it. The ceiling on memory holds for the engine there, 5.5 to 5.7 MiB above the pool; the service has 9 to 11 MiB of its own beside the pool, and how the ceiling is to be worded for that process is put to the owner (§7.1 of that report) |
| Brief sections | §6, §19, §20, §21 |

## 1. Targets and how each is measured

The brief's targets are engineering goals, not promises. Each has one definition so results are comparable across phases and platforms.

| Target | Definition | Method |
|---|---|---|
| Idle CPU below 0.5 % | $100 \cdot \Delta t_{cpu} / \Delta t_{wall}$ for the engine process, as a percentage of one logical core, over 10 minutes with no active download and no window | Process CPU-time counters read at start and end |
| Engine memory below 100 MB | Steady state with three active downloads in Balanced mode. Windows: private working set. Linux: proportional set size. macOS: physical footprint. Peak values also recorded | OS process counters |
| Negligible GPU use | Engine: no graphics library in its dependency graph. UI: GPU utilisation of the WebView's processes with an active list on screen | Dependency check; Windows GPU counters. macOS and Linux measured with platform tools by hand, or reported as not measured |
| 2–4 progress updates per second | Progress messages per second received by a subscriber | Counting subscriber in a protocol test |
| Memory independent of file size | Peak engine memory of one transfer never exceeds the buffer pool of its mode by more than 8 MiB, whatever the file size; and two transfers that both fill the pool differ by less than 8 MiB | Generated-stream tests. The first part is judged over every measured transfer. The second compares a 256 MiB and an 8 GiB transfer whose writes are held back, so that both fill the pool. Reworded on 2026-12-02 by decision D22. The first wording compared the two sizes as they ran, which measures how far the pool filled and not what the size of the file does: a small file that the disk keeps up with ends before it needs its whole pool |
| No unbounded tasks or threads | With 1,000 queued downloads, live async tasks and OS threads stay within the configured ceilings | Runtime metrics and thread count |
| No polling loops | An idle engine has no pending timer other than schedule deadlines | Timer inventory test; context switches per second |
| Stable after frontend reload | A transfer continues and completes across a page reload and a window close | End-to-end test |
| No corrupted files | Hash of every transferred file equals the generator's, including fault-injection and kill tests | Every transfer test |

The UI's own cost (WebView processes) is measured and reported separately from the engine, as the brief specifies.

## 2. Design-time budgets

These are budgets the design is built to stay within, in Balanced mode. They are estimates until measured.

| Component | Budget | Basis |
|---|---|---|
| Buffer pool | 16 MiB, hard cap | Fixed pool; see `download-engine.md` §8.1 |
| SQLite page caches | 4 MiB as built; the plan said 6 | One connection that writes and one that reads, 2 MiB each (Phase 5A). The plan had two readers |
| The download service around the engine | 9 to 11 MiB, measured | Private memory of `dlm-engine serve` beside its buffer pool, on Windows in Phase 5A: 11.1 MiB at rest with 100,000 downloads on record. Its runtime of four threads, the router, the database's two connections and the log. For a moment 34.5 MiB at a first start that cuts 575,638 entries of history and makes a snapshot (`reports/phase-5a.md` §6.3) |
| Connection state (TLS and HTTP) | About 0.12 MiB for each connection | Measured on Windows in Phase 4B with eight connections and the pool in full use: 0.82 MiB more than with one. It was 0.48 MiB for each before the buffer a connection is read into was given a size of 64 KiB (`roadmap.md`, D30). Up to 16 connections; sixteen were not measured |
| In-memory download records | Active and queued downloads only | History stays in SQLite |
| Media processing | None in the engine process | Child processes with their own limits |
| Thumbnail generation | None in the engine process; one job at a time | Disk cache capped at 200 MiB |

## 3. What the design already does for each resource

| Resource | Lever |
|---|---|
| CPU | Event-driven I/O; one copy per byte; hashing outside the network path; progress coalesced; no timers when idle; connections added only for measured gain |
| Memory | Fixed pool with backpressure; windowed list queries; history not held in memory; WebView released when the window closes |
| GPU | No engine graphics; no continuous animation; no rendering while hidden |
| Disk | One partial file and no rebuild pass; block-sized positional writes; one sync per checkpoint interval; one database transaction per interval |
| Network | Keep-alive reuse through bounded request spans; per-host ceilings; backoff that respects the server |

## 4. Scenarios

| ID | Scenario | Answers |
|---|---|---|
| S1 | Idle: engine alone; engine with shell in tray; shell with window open | Idle CPU and memory of each part; processes, threads, open sockets, listening ports and wake-ups at idle |
| S2 | Loopback at full speed, 1 and 8 connections | CPU seconds per GiB and peak memory: the engine's own overhead |
| S3 | Server limiting each connection (for example 2 MiB/s, up to 16 connections) | Acceleration factor and time to converge |
| S4 | Server limiting total throughput | That the controller does not add useless connections |
| S5 | 1,000 files of 1 MiB | Per-download overhead, database write volume |
| S6 | One 8 GiB file | Memory flatness, checkpoint cost |
| S7 | Injected latency, loss and resets | Retry overhead and stability |
| S8 | Real downloads over the internet link | Real-world throughput, with variance reported |
| S9 | Three downloads with the window open, minimised and closed | Cost of the UI |
| S10 | A conversion running during a download | Whether media work slows transfers |
| S11 | Start-up: engine to ready; shell to first paint | Start-up time |
| S12 | History of 100,000 records: scroll, sort, search | List responsiveness and memory |

S1–S7 and S9–S12 use the local fault-injection server and are repeatable. S8 depends on the network and is reported with its spread.

## 5. Hardware tiers

| Tier | Available now | Plan |
|---|---|---|
| Mid to high | This development machine: Intel Core i5-12500H (12 cores, 16 threads), 31.7 GB RAM, Windows 11 | Reference for all Windows results |
| Low end | None | Approximated on the same machine by restricting the process to two cores, capping CPU rate and memory. Labelled as an approximation. Real low-end results need real hardware |
| macOS, Linux | None locally | CI runners for functional results; performance numbers need a physical machine and are reported as missing until one is used |

## 6. Comparison with IDM

A comparison is made only under these conditions, and only its measured results are reported:

1. The same files from the same servers, over the same network, in the same session.
2. Equivalent connection settings. IDM's configured maximum is read from its interface and matched.
3. Alternating order (A, B, A, B, …) with at least five runs each, to cancel drift in network conditions.
4. Different URLs or cache-busting where a CDN would favour the second request.
5. Reported per tool: median and range of throughput, CPU time, peak memory, and disk bytes written, using the same OS counters for both.
6. IDM is treated as a black box: it is run and measured, nothing more.

IDM is not installed on the development machine. This comparison waits until the user installs it. Until then the project makes no statement about being faster or lighter than IDM.

## 7. Report format

Every phase report carries actual measurements for the scenarios that phase can run. The first are the shell baselines in `phase-3-plan.md` §7. Each phase report and the Phase 10 benchmark report record:

- Date, commit, build profile, OS version, hardware, power state (mains or battery).
- Scenario, settings and mode.
- Number of runs, median, minimum and maximum.
- Any target missed, the profile evidence, and the planned change.

A target that cannot be met is documented with its cause. Data integrity and reliability are never traded for a number.
