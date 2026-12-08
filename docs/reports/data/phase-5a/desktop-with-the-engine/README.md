# The desktop program with the download engine inside

Measured and tested on 2026-12-08 for step 11 of Phase 5A, on Windows, on the development machine,
while other programs were in use on it.

| File | What it is |
|---|---|
| `measurements.json` | `scripts\measure.ps1` with its defaults: ten starts, ten minutes idle in each of three window states with the sockets of the program read all the while, and five minutes with the WebView's own network log |
| `startup.csv` | The ten starts, one row each |
| `idle-samples.csv` | Every reading of the idle states: processor time, memory, threads and handles of each process |
| `smoke-test.txt` | `scripts\smoke-test.ps1` in the closing run of the step |
| `isolation-with-network-log.txt` | `scripts\isolation-test.ps1 -NetworkLog` in the closing run of the step |

The measurements were made on the build of 2026-12-08 10:07:13 local time (16876544 bytes, SHA-256
`6cd6c29ebc936a52da484e886eb616cc10d14d359953cd39f741d96669a8695f`), from a tree with changes that were not committed yet:
the commit of step 11 is that tree. The closing run of the step built the program again from the same
sources (16876544 bytes, SHA-256 `70668ec5bfc810c0aa11eb9170c8759170d5822689c376eb23deea1d5cc5126a`); the two text files are of that build.
The audit of what the program imports, the smoke test and the isolation self-test passed on both builds.

The start-up times cannot be set beside those of Phase 3 (`../../phase-3`): the build of Windows and the
WebView2 runtime are others than then, the machine was in use, and even the time before any code of the
program runs was 1.7 times as long (50 ms where it was 30, the middle value of ten). A comparison needs
the program without the engine and the program with it started in turn in one session, which was not done.
