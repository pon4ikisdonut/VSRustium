# Workbench performance

Measurements from one Ryzen 7 7800X3D system with 16 logical CPUs, 63.1 GiB of usable RAM and Rust 1.101.0. Builds used Cargo's release profile. Windows used x86_64 GNU on build 26300 for the local builds and the official x64 MSVC binary for the release launch tests. Linux used Debian 12 under WSL2, kernel 6.18.58.1, Xvfb at 1600×1000 and software OpenGL. No language server or extension was required by the text fixture.

## [0.2.1 release](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.2.1)

Measured the shipped [Windows ZIP executable and Linux standalone file](https://github.com/pon4ikisdonut/VSRustium/actions/runs/52180616590) from commit `e1f8f74`. Each row summarizes three processes. Window time ends at the first visible OS handle or X11 window. Indexing and painting may still be in progress. The project scenario uses 1,024 text files totaling 4 MiB.

| Platform | Window | Executable cache | Median | Observed range | Memory | Idle CPU |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| Windows MSVC | Empty | Uncontrolled | 245.79 ms | 243.50–245.85 ms | 76.3 MiB | 6.44% |
| Windows MSVC | Project | Uncontrolled | 260.09 ms | 248.41–287.00 ms | 79.3 MiB | 0.31% |
| Linux X11 | Empty | Cold | 312.84 ms | 300.40–906.13 ms | 113.0 MiB | 0.00% |
| Linux X11 | Empty | Warm | 149.28 ms | 130.39–232.17 ms | 113.2 MiB | 0.00% |
| Linux X11 | Project | Cold | 606.28 ms | 492.92–1136.08 ms | 116.4 MiB | 0.12% |
| Linux X11 | Project | Warm | 363.22 ms | 362.20–464.56 ms | 116.9 MiB | 0.00% |

Both tools wait five seconds after detecting a window. Windows samples the process working set for five seconds. Linux samples RSS for eight seconds using an ext4 filesystem in WSL2 on an external hard disk. Only the executable pages are controlled on Linux. The file and library caches on the host may stay warm. Idle CPU is relative to one logical core. The Windows and Linux display stacks and memory counters differ.

### Local builds from the release source

The Rust benchmark measures editor and workspace operations independently of the window. Each cell reports median and p95. Both builds used the release profile and a warm filesystem cache.

| Operation | Samples | Windows GNU | Debian WSL2 |
| --- | ---: | ---: | ---: |
| Open 8 MiB plus a BOM | 21 | 18.921 / 22.366 ms | 25.022 / 25.957 ms |
| Insert in a long Unicode line | 501 | 2.500 / 3.400 µs | 3.758 / 4.047 µs |
| Insert in a short Unicode line | 501 | 1.100 / 2.000 µs | 2.645 / 2.955 µs |
| Index 1,024 files | 21 | 19.029 / 21.930 ms | 4.288 / 5.277 ms |
| Filter Quick Open | 21 | 498.000 / 662.500 µs | 294.531 / 320.496 µs |
| Search 4 MiB | 21 | 29.026 / 31.195 ms | 6.624 / 7.651 ms |

These are standalone observations. Use the paired Windows measurements below to assess the specific file loading and position conversion changes.

## Development branch since 0.2.1

The Windows release measurements above include a short wake-up for the desktop update timer even with `update.mode` set to `none`. To isolate it, two instrumented Windows GNU debug builds used the same source snapshot with only the update controller and its tests changed. The single-file project ran first, then an empty window. Each window used a separate profile with Hot Exit and update checks off. CPU time came from the process counter once a second for 14 seconds, starting 400 ms after window detection.

Before the change the empty window used about 359 ms of CPU time in the fifth sample and 31 ms in the sixth. All other samples were below the counter’s resolution. After the change all 14 samples for the empty window were below that resolution. The project window had a single 16 ms sample in each run. The repaint trace no longer contained the update timer. These are individual diagnostic runs. Use the release measurements above for startup and memory comparisons.

### Packaged desktops

Compared the public 0.2.1 MSVC executable with the [first post-release development build](https://github.com/pon4ikisdonut/VSRustium/actions/runs/52190996215) at `ee00fd4`. Both report version 0.2.1. Each of six passes opened an empty window and then the 1,024-file test project. The order was dev, stable, stable, dev, dev, stable. Each row reports medians across three processes. The script polls for a window every 10 ms, waits five seconds and samples for another five seconds. Memory is the mean working set over that sample. CPU is a percentage of one logical core.

| Windows x64 | Window | Window detected | Working set | Idle CPU |
| --- | --- | ---: | ---: | ---: |
| 0.2.1 | Empty | 252.47 ms | 76.36 MiB | 6.078% |
| ee00fd4 | Empty | 296.00 ms | 76.15 MiB | 0.000% |
| 0.2.1 | Project | 312.11 ms | 79.20 MiB | 0.000% |
| ee00fd4 | Project | 314.09 ms | 79.81 MiB | 0.000% |

The empty development window appeared 43.53 ms later in this comparison. The project medians were within 2 ms. A zero means the counter did not register activity during that sample. The empty window results are consistent with the update timer change above. Three launches cannot isolate the cause of the startup difference.

The Linux artifact at `ee00fd4` ran under WSL2 with Xvfb at 1360×840, three launches per condition and a five-second settling and sample period each. The empty window took 626.88 ms with cold executable pages and 359.87 ms warm. Project medians were 762.10 and 502.00 ms. Median RSS ranged from 153.30 to 155.72 MiB, and median CPU usage from below counter resolution to 0.199% of a core. Background work and the different display size limit comparisons with earlier Linux runs.

### Text on screen

[The input benchmark](../scripts/measure-input.sh) starts an isolated Xvfb display at 1600×1000 with software OpenGL. Each launch opens one plain text fixture with 128-byte lines. It records the first observation of the settled text rectangle on the top line, then calibrates two distinct images by typing a letter at the start of the document and pressing Backspace. The timing starts just before injecting the key into X11. It ends when the whole rectangle matches the expected image, polling at roughly 1 ms intervals. The script saves and verifies the entire file after each run. Timings include X11 and sampling overhead. A physical keyboard, monitor scanout and other parts of the window are outside this measurement.

Three processes per case produced 60 insertions and 60 deletions, separated by 50 ms pauses. Each process used a new profile with Auto Save and the update check disabled. The first column of times is the median from process launch to observed text. Each editing column gives median, 95th percentile and maximum in milliseconds. The maximum includes stalls that can be missed by the 95th percentile.

| Linux x86_64 | File | Recovery | First text | Insert | Backspace |
| --- | --- | --- | ---: | ---: | ---: |
| 0.2.1 | 4 KiB | On | 271.41 | 9.02 / 9.34 / 155.90 | 9.04 / 9.38 / 201.79 |
| 0.2.1 | 8 MiB | On | 289.12 | 9.06 / 13.89 / 365.49 | 8.97 / 9.57 / 1480.38 |
| ee00fd4 | 4 KiB | On | 276.16 | 9.12 / 9.50 / 195.77 | 9.06 / 9.64 / 221.61 |
| ee00fd4 | 8 MiB | On | 287.28 | 9.25 / 10.34 / 487.39 | 9.23 / 10.84 / 567.49 |
| ee00fd4 | 4 KiB | Off | 283.25 | 9.03 / 9.74 / 10.40 | 9.03 / 9.52 / 10.50 |
| ee00fd4 | 8 MiB | Off | 299.12 | 9.15 / 9.57 / 19.20 | 9.22 / 9.52 / 23.08 |

The recovery-off comparison isolated the periodic checkpoint. It disabled recovery only in disposable profiles. The measurements include the WSL2 virtual disk hosted on an external drive. Outliers on another machine can differ substantially.

### Background recovery

Two local Linux release builds differed only by the checkpoint change and the measurement script. The baseline was [1f17268](https://github.com/pon4ikisdonut/VSRustium/commit/1f17268a15bf2d31c372c895a089f774cd97b8a8). SHA-256 prefixes were `35714813f91e3a7b` for the baseline and `32dc359d6693eb8c` for the revised executable. Both used Hot Exit. Four passes ran in the order revised, baseline, baseline, revised. Each row combines six independent launches and 120 samples per key. Timing columns follow the convention above.

| Recovery writer | File | First text | Insert | Backspace | Events over 50 ms |
| --- | --- | ---: | ---: | ---: | ---: |
| Foreground | 4 KiB | 333.06 | 9.41 / 11.05 / 232.46 | 9.33 / 15.04 / 234.08 | 7 of 240 |
| Background | 4 KiB | 289.03 | 9.42 / 15.12 / 26.22 | 9.44 / 13.98 / 23.51 | 0 of 240 |
| Foreground | 8 MiB | 313.89 | 9.46 / 14.81 / 1238.83 | 9.37 / 13.45 / 1763.27 | 10 of 240 |
| Background | 8 MiB | 318.54 | 9.53 / 11.43 / 18.38 | 9.52 / 10.39 / 17.02 | 0 of 240 |

Typical latency remained around 9.5 ms. The 4 KiB insertion p95 rose about 4 ms. The largest improvement was in occasional long waits at the recovery interval. The revised build had no samples above 50 ms in these runs. This fixture has no breakpoints and does not measure closing a window, which can still wait for the writer. Repeat on native filesystems and Windows before generalizing.

## Command Palette checks on 2026-12-31

The release test `command_palette_large_catalog_orders_equal_titles_by_id_and_keeps_late_exact_hits` registered 2,048 extension commands in reverse ID order. They all had the title `Launch Sample`. It checked the full order, repeated the search with the list reversed, and found the last command by ID.

On Debian 12 under WSL, the median time to build results was 0.993 ms for `>launch sample` (2,048 matches) and 0.902 ms for `>sample.run0000` (one match). Each median covers seven fresh processes after one warm-up. Other builds were active. The timers cover the search and result construction only. Profile loading, UI input and painting are outside these measurements.

## Quick Open checks on 2026-12-31

The development build after 0.2.4 highlights matches in both the directory and file name. The release-mode `benchmark_quick_open_100` checked equal results before timing a full sort and a bounded top 100 on 100,000 synthetic paths. The table shows median milliseconds across seven runs per method, alternating the order. The host was also building other targets. Compare methods within each row. These samples do not measure key-to-paint time or a change since the preceding release.

| Query | Windows full sort | Windows top 100 | Debian 12 full sort | Debian 12 top 100 |
| --- | ---: | ---: | ---: | ---: |
| Empty | 72.50 | 13.69 | 129.96 | 5.60 |
| `rs` | 81.98 | 36.89 | 120.10 | 39.21 |
| `main.rs` | 51.92 | 36.70 | 58.90 | 42.56 |
| `язык` | 41.28 | 34.90 | 49.24 | 39.85 |

In the UI, a scoped or nonempty query over an index with at least 4,096 entries runs on a worker. A pending `Alt+Enter` retains the request to open beside the active editor until results arrive. Editing the query or changing the index invalidates a deferred selection. The unscoped empty picker can take its first candidates directly.

## Development checks on 2026-12-29

The recovery, tab and notebook changes were tested with local 0.2.3 development builds. The SHA-256 prefixes of the Windows GNU and Linux executables were `77b018fcea6c8933` and `ddf958dc210bd7fb`. The host and measurement scripts are described above. These results also establish the baseline for further launch work.

| Operation | Windows GNU | Debian 12 in WSL2 |
| --- | ---: | ---: |
| Open 8 MiB UTF-8 BOM, CRLF | 23.19 ms | 20.14 ms |
| Insert text on a 32,768-character Unicode line | 4.50 µs | 4.02 µs |
| Index 1,024 small files | 17.58 ms | 7.26 ms |
| Search those files for a literal | 24.97 ms | 7.55 ms |
| Rank `rs` over 100,000 paths with a full sort | 48.44 ms | 56.14 ms |
| Rank `rs` over the same list keeping 100 matches | 24.35 ms | 24.09 ms |

Values are medians. The [ranking benchmark](#quick-open-ranking) checks the selected results against a full sort. Filtering was much closer for `язык` on Linux at 23.73 and 23.27 ms. The two ranking algorithms share the same scoring pass.

With recovery enabled, [the X11 input test](#text-on-screen) ran three launches and 60 insertions and deletions per file size. The 4 KiB file took 8.95 ms median and 9.50 ms p95 for visible insertion. At 8 MiB, insertion took 9.06 ms median and 9.62 ms p95. Backspace took 9.06 ms median and 10.37 ms p95. The slowest of the 240 key events took 15.60 ms. These measurements cover an already visible editor.

Startup on this WSL2 installation was slower. With warm executable pages on ext4, a fresh empty window took 1,505 ms median and a project took 2,579 ms. Median resident memory was 114.3 and 118.4 MiB respectively. The virtual disk resided on an external drive. In a separate alternating comparison using memory-backed executable copies and fresh ext4 profiles, the public 0.2.3 Linux build took 1,490 ms for an empty window and the development build took 1,477 ms. Each median covers four launches. A system call trace of the development build found 639 file checks just for six undiscovered developer tools on the inherited 71-entry search path. Four language registrations searched for the same TypeScript server.

### Background tool discovery

The desktop now defers the first language server and debug adapter scan to a worker. It shares a lookup for repeated commands within that scan. The Debug view can still accept a manual choice. An adapter rescan checks the current environment again. Resolving a tool for launch and approving a folder are separate operations.

The comparison used two optimized Linux builds with the same application source except for tool discovery. The SHA-256 prefixes were `ddf958dc210bd7fb` before and `b961d8381e75ec6b` after. Both ran from memory-backed storage under Xvfb with the inherited 71-entry search path. Each process opened an empty window with a fresh profile, the update check off and Hot Exit off. Four pairs ran per profile location, reversing the build order for the middle two pairs. The timer ended at the first visible X11 window. The poll loop waited 10 ms between queries.

| Profile location | Before, median | After, median | After, range |
| --- | ---: | ---: | ---: |
| ext4 on the WSL2 virtual disk | 1,553.54 ms | 221.57 ms | 201.10–229.21 ms |
| tmpfs | 1,508.23 ms | 217.29 ms | 205.07–911.66 ms |

A separate system call trace found no searches for those six missing commands on the main thread after this change. The worker checked the TypeScript server once per directory. The profile on tmpfs had one slower launch. This comparison measures the delay to a visible window on one unusually long search path. The file, first painted text and completion of the background scan can arrive later. The measurements do not predict a similar improvement on a short local search path.

### Desktop checks on bfbaa11

The [development build](https://github.com/pon4ikisdonut/VSRustium/commit/bfbaa11) also ran the normal desktop benchmarks. Each Linux row covers three Xvfb processes on WSL2. The executable SHA-256 starts with `5a3d31b8d88b6d7d`. The project contains 1,024 files totaling 4 MiB. Only the executable cache was controlled. Times stop at the first visible window. The cold project launches included one run above a second.

| Window | Executable cache | Median | Observed range | Median mean RSS | Median idle CPU |
| --- | --- | ---: | ---: | ---: | ---: |
| Empty | Cold | 382.14 ms | 374.36–392.54 ms | 113.93 MiB | 0.000% |
| Empty | Warm | 237.03 ms | 222.32–240.19 ms | 114.55 MiB | 0.000% |
| Project | Cold | 542.03 ms | 520.16–1,250.74 ms | 118.52 MiB | 0.124% |
| Project | Warm | 344.76 ms | 337.79–359.53 ms | 118.67 MiB | 0.124% |

With recovery enabled, the input benchmark measured three launches and 20 insert/backspace pairs per launch at each size. The last two columns measure the time until the line visibly changed. They report the median and p95 of 60 operations each.

| File | First settled text, median | Insert | Backspace |
| --- | ---: | ---: | ---: |
| 4 KiB | 270.35 ms | 8.98 / 9.61 ms | 8.86 / 9.86 ms |
| 8 MiB | 286.66 ms | 9.25 / 9.78 ms | 9.27 / 9.96 ms |

The Windows GNU comparison used an isolated Win32 desktop, a fresh profile for each process, Hot Exit and update checks off, and an empty 1024×768 window. Four pairs ran after a pilot. The order reversed for the middle two pairs. The harness waited four seconds and sampled the working set and CPU for five seconds. Close time starts with a close message to that process's window and ends at process exit. Each column gives the median of four runs.

| Source | Executable SHA-256 prefix | First visible window | Close time | Working set | Idle CPU |
| --- | --- | ---: | ---: | ---: | ---: |
| `f50b40b` | `77b018fcea6c8933` | 484.31 ms | 267.92 ms | 89.09 MiB | 0.00% |
| `bfbaa11` | `c10c8a16acd37092` | 420.17 ms | 104.26 ms | 89.20 MiB | 0.00% |

The Windows comparison includes every change between those revisions. It cannot isolate the effect of background discovery. Idle CPU is measured against one logical core. A zero reading means no increase at the sampling resolution.

## Replace All across short gaps

Run `cargo run --release --locked -p vsr-editor --example replace_all`. To repeat the baseline, copy the same example into a checkout of [5c0a1a6](https://github.com/pon4ikisdonut/VSRustium/commit/5c0a1a6) without changing the library. Each Debian 12 WSL2 process discarded one warm-up and timed 21 commands per layout. The source repeats `δ alpha ` with CRLF line endings. Each command changes 8,192 instances of `alpha` to `βeta`.

| Rows | Hits per row | Median before | Median on dev | p95 before | p95 on dev |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 8,192 | 1 | 28.363 ms | 0.936 ms | 29.275 ms | 1.009 ms |
| 64 | 128 | 39.060 ms | 0.687 ms | 39.406 ms | 0.724 ms |

Both layouts reduced 8,192 separate journal and syntax edits to one each. The command includes search, planning, text changes and recording Undo. Building and destroying the fixture, checking the result, undoing and drawing are outside the timer. Every iteration checked the hit count, journal and syntax edit counts, final text and exact restoration on Undo. Wide gaps and replacements that remove line endings can still require many edits. These timings apply to the dense layouts above.

## Finding many short matches

[The editor Find widget](https://github.com/pon4ikisdonut/VSRustium/commit/5c0a1a6) stores match lengths and gaps in characters with a checkpoint every 64 results. It resolves a full byte and line range only when a command needs one.

Run `cargo run --release --locked -p vsr-app --example workbench_bench` and inspect `editor_find`. The benchmark searches 32,768 copies of `aЖ\r\n` (163,840 UTF-8 bytes) for case-sensitive `Ж`. Each implementation must return 32,768 matches. The times below cover 21 samples per implementation in the same process, including regex compilation and reading the buffer. Timing stops before result verification, drawing or dropping the results.

| x86-64 host | Full list median | Full list p95 | Compact index median | Compact index p95 |
| --- | ---: | ---: | ---: | ---: |
| Windows GNU | 34.091 ms | 45.071 ms | 0.661 ms | 0.923 ms |
| Debian 12 on WSL2 | 50.155 ms | 56.531 ms | 0.823 ms | 0.978 ms |

Both hosts retained 2,097,152 bytes for the list and 73,728 bytes for the index, a 96.48% reduction in result storage for this fixture. These figures measure vector capacity. They exclude the input, temporary allocations, allocator overhead and total process memory. Larger gaps and matches use more bytes. A separate regression exercises 262,144 consecutive matches and navigation to the very last one.

## Grouping a burst of typed characters

Replacing a selection and typing the rest of a word could produce two undo steps. The first replacement was treated differently once the burst reached three keys. Checking each earlier operation on every input also made long uninterrupted runs progressively more expensive. [The fix](https://github.com/pon4ikisdonut/VSRustium/commit/3d583d4) checks the current boundary and cursor snapshots.

The release example `workbench_bench` now includes `typing_history`. Compare the same benchmark code on [da95df2](https://github.com/pon4ikisdonut/VSRustium/commit/da95df2) and [e04ad6b](https://github.com/pon4ikisdonut/VSRustium/commit/e04ad6b). Each sample builds one undo step from consecutive single-character insertions. Synthetic timestamps 50 ms apart control coalescing. The elapsed time includes preparing operations and pushing them into history. It excludes text insertion into the rope, rendering and undo playback.

| Platform | Keys | Before, median / p95 | After, median / p95 |
| --- | ---: | ---: | ---: |
| Windows GNU | 2,048 | 4.381 / 5.002 ms | 0.216 / 0.297 ms |
| Windows GNU | 8,192 | 69.749 / 73.561 ms | 1.015 / 1.480 ms |
| Debian 12 WSL2 | 2,048 | 4.618 / 5.302 ms | 0.184 / 0.233 ms |
| Debian 12 WSL2 | 8,192 | 72.285 / 76.779 ms | 0.673 / 0.742 ms |

These are totals for a full burst on one machine, with one warmup and 21 measured samples per length. Other build work ran on the same host. Do not extrapolate these timings to end-to-end keyboard latency.

## Editor operations

The [benchmark](../crates/vsr-app/examples/workbench_bench.rs) runs on a warm filesystem cache and discards one initial iteration. It records the median and nearest-rank 95th percentile. The Windows measurements bracket [the file loading and position changes](https://github.com/pon4ikisdonut/VSRustium/commit/9b4268e). The [initial harness](https://github.com/pon4ikisdonut/VSRustium/commit/ab43232) and the optimized run used the same inputs.

| Operation | Samples | Before median | Before p95 | After median | After p95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Open 8 MiB plus a UTF-8 BOM, 65,536 CRLF lines | 21 | 37.434 ms | 41.005 ms | 23.068 ms | 23.658 ms |
| Insert one character midway along a 32,768-scalar Unicode line | 501 | 157.4 µs | 202.4 µs | 4.2 µs | 5.9 µs |
| Insert one character into a 64-scalar Unicode line | 501 | 2.7 µs | 3.7 µs | 1.1 µs | 2.4 µs |
| Index 1,024 files | 21 | 21.965 ms | 24.890 ms | 21.546 ms | 22.367 ms |
| Filter Quick Open on the existing index | 21 | 562.8 µs | 594.8 µs | 599.0 µs | 614.1 µs |
| Literal search across 4 MiB | 21 | 31.457 ms | 34.389 ms | 33.884 ms | 36.471 ms |

Opening checks a lossless round trip. Typing measures `EditorDocument::insert_text` and checks the cursor, journal and syntax edits. These timings exclude rendering, keyboard input and display latency. The workspace consists of 64 folders with 16 files of 4 KiB each, plus three ignored files. Search must find 256 occurrences on 128 lines. The second run was slower for Quick Open and search. Repeat on larger repositories before drawing conclusions about either measurement.

## Quick Open ranking

The [bounded ranking change](https://github.com/pon4ikisdonut/VSRustium/commit/bbd8877) compares a full sort with a heap of 100 results over the same list of generated paths. The benchmark checks the order against the original implementation. Each timing below is the median of seven runs with 100,000 paths on the machine described above. The Windows build uses GNU and the Linux build runs in Debian 12 under WSL2.

| Query | Windows full sort | Windows top 100 | Linux full sort | Linux top 100 |
| --- | ---: | ---: | ---: | ---: |
| Empty | 51.25 ms | 11.99 ms | 53.08 ms | 5.16 ms |
| `rs` | 69.48 ms | 32.73 ms | 59.71 ms | 23.28 ms |
| `main.rs` | 41.96 ms | 32.27 ms | 35.56 ms | 24.00 ms |
| `язык` | 34.66 ms | 28.92 ms | 26.82 ms | 21.34 ms |

These are ranking costs only. File discovery, painting, open tabs and input latency are outside the timed section. The workbench uses an immutable index, narrows an empty query before ranking and keeps one live result. At 4,096 indexed paths, typed or scoped queries switch to a worker. Changing the query, folder or index invalidates a deferred Enter.

```sh
cargo test --locked --release -p vsr-workspace --lib benchmark_quick_open_100 -- --ignored --nocapture --test-threads=1
```

## Desktop launches

Each run opens a new process and a fresh profile with update checks and Hot Exit disabled. “Project” opens the same 1,024 text files as a workspace, without opening each file as a tab. The result covers the editor process alone. Memory and CPU are medians of three run averages. CPU is expressed as a percentage of one logical CPU. A reported zero can mean less than one measurable clock tick.

### Linux development baseline

[Development build](https://github.com/pon4ikisdonut/VSRustium/commit/99a13de), 33,375,624 bytes. Each run waits five seconds after window detection and then samples for eight seconds. The launch detector asks X11 for a visible window belonging to the child PID, with a 10 ms delay between polls.

| Window | Executable pages cached | Median | Observed range | RSS | CPU |
| --- | ---: | ---: | ---: | ---: | ---: |
| Empty | 0 of 8,149 | 215.94 ms | 212.40–264.09 ms | 112.9 MiB | 0.00% |
| Empty | 8,149 of 8,149 | 213.65 ms | 213.39–215.87 ms | 113.0 MiB | 0.00% |
| Project | 0 of 8,149 | 215.22 ms | 199.84–347.36 ms | 116.7 MiB | 0.00% |
| Project | 8,149 of 8,149 | 211.89 ms | 174.09–221.07 ms | 116.7 MiB | 0.12% |

The cold case evicts pages only from a temporary copy of the executable. `mincore` verifies the 4 KiB pages immediately before launch. Libraries, fonts, project files, device and host caches may remain warm. This is a limited cold-start test. The median differences are below the polling delay. A mapped window may still be waiting for its first paint or project index.

### Windows development baseline

The early GNU build measured with [the Windows script](../scripts/measure-windows.ps1) was 24,275,456 bytes. It predates the startup timer change. Main window handles were polled at 10 ms intervals with no cache control, followed by five seconds to settle and five seconds of sampling. The first empty window took 697.74 ms. The Windows handle and X11 measurements use different display stacks and different detection methods.

| Window | Median | Observed range | Working set | CPU |
| --- | ---: | ---: | ---: | ---: |
| Empty | 279.47 ms | 266.36–697.74 ms | 76.3 MiB | 6.74% |
| Project | 287.65 ms | 253.77–316.67 ms | 79.4 MiB | 0.92% |

## Repeat the measurements

Build the target first. Use an isolated profile for tests, leave the launch windows untouched and keep other CPU and disk activity low. Keep the raw JSON with the commit, hardware, toolchain and display configuration.

```sh
cargo build --release --locked -p vsr-app
cargo run --release --locked -p vsr-app --example workbench_bench
```

Linux requires Python 3, Xvfb, xauth, xdotool and an executable, file-backed temporary directory. Set `TMPDIR` to a private directory on ext4 if the default temporary filesystem cannot evict pages.

```sh
xvfb-run -a -s "-screen 0 1600x1000x24 -nolisten tcp" env LIBGL_ALWAYS_SOFTWARE=1 \
  python3 scripts/measure-linux.py target/release/vsr-app --runs 3 --settle 5 --sample 8
```

The input benchmark sets up its own Xvfb server and requires libX11 and libXtst. Run it from the repository on a quiet machine. It creates the file, profile and settings in a temporary directory. The second command is an optional comparison that disables Hot Exit in the temporary profile.

```sh
bash scripts/measure-input.sh target/release/vsr-app --runs 3 --pairs 20
bash scripts/measure-input.sh target/release/vsr-app --runs 3 --pairs 20 --no-recovery
```

On Windows use PowerShell 7.3 or later. The optional `-Executable` parameter selects a different extracted build.

```powershell
./scripts/measure-windows.ps1 -Runs 3 -SettleSeconds 5 -SampleSeconds 5
```

With `CARGO_TARGET_DIR` set, supply the actual release binary path. Each launch script reports the measured binary size and SHA-256. Neither script closes unrelated applications.
