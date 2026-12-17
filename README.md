<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-lockup-dark.svg">
    <img src="assets/cook-lockup-light.svg" width="210" alt="Cook">
  </picture>
</p>

<p align="center">
  <strong>A minimal Rust harness for AI agents that can modify their own code.</strong><br>
  Two tools &middot; ~2.9 MiB on Linux &middot; 2.6 ms boot
</p>

<p align="center">
  <a href="#install"><strong>Install Cook</strong></a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/#launch-film">48s film</a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/slides/">Slides</a> &nbsp;·&nbsp;
  <a href="https://github.com/MiomboAI/cook/releases/tag/v0.3.0">v0.3.0</a> &nbsp;·&nbsp;
  <a href="LICENSE">MIT</a>
</p>

## Benchmarks

**Cook beat all seven harnesses** across suites. On **Terminal-Bench 2.0 + CRUST-bench** (34 tasks), Cook had **29 clean passes and zero errors**.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-showdown-34-dark.svg">
    <img src="charts/cook-showdown-34-light.svg" width="396" alt="Cook passed 29 of 34 cleanly, Pi 28 and OpenCode 3. Median setup was 75× faster than Pi. Median output plus reasoning was 28% lower on 24 shared passes. On Terminal-Bench 2.0 Cook passed 14 of 16 cleanly vs Mini-SWE-Agent’s 11.">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-baremetal-dark.svg">
    <img src="charts/cook-baremetal-light.svg" width="396" alt="Cook booted 32× faster than Freehand, used 8.1× less peak RAM in a 10-step shell loop and cancelled turns 12.3× faster than OpenClaw. Cook also beat Goose and Hermes on the 15-task BYOC suite.">
  </picture>
</p>

| Harness | Clean | Errors | Median time |
| :--- | ---: | :---: | ---: |
| <img src="assets/cook-first.svg" width="83" alt="#1 Cook"> | **29/34** | <img src="assets/cook-zero.svg" width="32" alt="0"> | **69.0 s** |
| Pi | 28/34 | 1 | 81.4 s |
| OpenCode | 3/34 | <img src="assets/cook-errors.svg" width="32" alt="30"> | 119.2 s |

<details>
<summary><strong>Full Benchmark Tables &amp; Methodology</strong></summary>

The head-to-head runs used isolated containers and requested `deepseek-reasoner` through DeepSeek Direct. A **raw pass** means the grader accepted the result. A **clean pass** also requires the run to finish without an exception or timeout. Errors include timeouts and can overlap raw passes.

**Shared** means every harness in that comparison passed the same task, using raw passes. Token counts for output include reasoning. Times are in seconds unless marked otherwise. Missing measurements are excluded from medians. A dash means no comparison was reported.

#### Terminal-Bench 2.0 + CRUST-bench (34 tasks)

Cook v0.3.0 (`ba5bfce`), Pi (`pi-coding-agent`) and OpenCode 1.19.6 ran the same 16 Terminal-Bench 2.0 tasks and 18 immutable CRUST-bench tasks. All 34 count toward pass rates.

| Harness | Clean | Raw | Errors |
| :--- | ---: | ---: | ---: |
| **Cook** | **29/34 (85.3%)** | **29/34 (85.3%)** | **0** |
| Pi | 28/34 (82.4%) | 29/34 (85.3%) | 1 |
| OpenCode | 3/34 (8.8%) | 25/34 (73.5%) | 30 |

| Harness | Median wall | Median setup | Total setup |
| :--- | ---: | ---: | ---: |
| **Cook** | **69.0** | **0.28** | **10** |
| Pi | 81.4 | 20.93 | 812 |
| OpenCode | 119.2 | 110.20 | 4,409 |

Pi spent 81× as long on setup in total and OpenCode spent 441× as long. The chart compares **median setup times**. Total setup ratios use the rounded totals shown here.

**24 shared passes** across all three harnesses. Input totals exclude cached tokens.

| Harness | Median wall | Median output | Total input |
| :--- | ---: | ---: | ---: |
| **Cook** | **49.9** | **10,581** | **372.0k** |
| Pi | 54.2 | 14,756 | 408.8k |
| OpenCode | 117.4 | 12,482 | 413.7k |

**Cook and Pi** across all 34 tasks

| Total | Cook | Pi | Change |
| :--- | ---: | ---: | ---: |
| Wall time | **3,367** | 3,620 | −7.0% |
| Output | **749.1k** | 804.5k | −6.9% |
| Uncached input | **608.0k** | 700.2k | −13.2% |

**Cook and OpenCode** on their 25 shared passes

| Median | Cook | OpenCode | Delta |
| :--- | ---: | ---: | ---: |
| Wall time | **45.8** | 116.6 | 2.55× faster |
| Uncached input | **8,689** | 12,238 | −29.0% |
| Output | **9,703** | 10,650 | −8.9% |

#### Terminal-Bench 2.0 · Harbor

Four harnesses ran 8 hard and 8 medium tasks with a 450 s budget per task. Mini refers to Mini-SWE-Agent.

| Harness | Clean | Raw | Errors |
| :--- | ---: | ---: | ---: |
| **Cook** | **14/16 (87.5%)** | **14/16 (87.5%)** | **0** |
| Pi | 13/16 (81.2%) | 14/16 (87.5%) | 1 |
| Mini | 11/16 (68.8%) | 11/16 (68.8%) | 3 |
| OpenCode | 2/16 (12.5%) | 11/16 (68.8%) | 13 |

**9 shared passes** across all four harnesses. Input medians exclude cached tokens.

| Harness | Median wall | Median setup | Median input |
| :--- | ---: | ---: | ---: |
| **Cook** | **15.8** | **0.30** | **2,633** |
| Pi | 19.7 | 22.63 | 4,096 |
| Mini | 56.5 | 44.34 | 8,495 |
| OpenCode | 103.2 | 149.66 | 5,551 |

| Harness | Median output | Total output |
| :--- | ---: | ---: |
| **Cook** | **1,883** | **48,867** |
| Pi | 2,752 | 63,092 |
| Mini | 12,256 | 133,383 |
| OpenCode | 2,778 | 54,003 |

**All 16 tasks** including failures

| Harness | Raw hard | Raw medium | Median wall |
| :--- | ---: | ---: | ---: |
| **Cook** | **6/8** | **8/8** | **41.3** |
| Pi | 7/8 | 7/8 | 55.7 |
| Mini | 4/8 | 7/8 | 72.3 |
| OpenCode | 4/8 | 7/8 | 103.2 |

| Harness | Median output | Total output |
| :--- | ---: | ---: |
| **Cook** | **6,815** | **261.4k** |
| Pi | 9,824 | 324.2k |
| Mini | 14,480 | 451.6k |
| OpenCode | 5,558 | 203.4k recorded |

Cook used 19.4% fewer output tokens in total than Pi and 42.1% fewer than Mini. OpenCode failed immediately on `write-compressor` without a token reading and failed four more tasks. On the nine shared passes, Cook’s median output was 32.2% lower than OpenCode’s.

#### Immutable CRUST-bench

The frozen grader (`grade.py` v2) allowed 360 s per task. Broken upstream tests in `utf8` and `holdem-odds` limited the attainable score to 16/18. All three harnesses also missed `genetic-neural-network-for-simple-control`. We kept all 18 tasks in the denominator.

| Harness | Clean | Raw | Errors |
| :--- | ---: | ---: | ---: |
| **Cook** | **15/18 (83.3%)** | **15/18 (83.3%)** | **0** |
| Pi | 15/18 (83.3%) | 15/18 (83.3%) | 0 |
| OpenCode | 1/18 (5.6%) | 14/18 (77.8%) | 17 |

| Harness | Median wall | Median setup |
| :--- | ---: | ---: |
| **Cook** | **77.9** | **0.26** |
| Pi | 90.4 | 20.12 |
| OpenCode | 131.4 | 98.12 |

| Harness | Median uncached input | Median output |
| :--- | ---: | ---: |
| **Cook** | **16,738** | **20,830** |
| Pi | 18,176 | 23,860 |
| OpenCode | 16,902 | 17,374 |

#### Terminal-Bench 2.0 · BYOC

Four harnesses ran 15 tasks each for 60 trials. Medians cover the nine shared passes.

| Harness | Clean | Median wall | Median input |
| :--- | ---: | ---: | ---: |
| **Cook** | **14/15 (93.3%)** | **51.6** | **78.9k** |
| Goose | 12/15 (80.0%) | 73.8 | 163.8k |
| Hermes | 12/15 (80.0%) | 121.0 | 181.8k |
| OpenClaw | 12/15 (80.0%) | 122.0 | 273.1k |

Goose 1.62.0 had 13/15 raw passes. Passing code was on disk when Harbor timed out at 900 s on one task. Hermes (Nous) failed two headless installs because `libXi.so.6` was missing.

#### Freehand, OpenClaw and additional suites

| TB2 | Cook | Freehand |
| :--- | ---: | ---: |
| Full | **61/71 (85.9%)** | 42/71 (59.2%) |
| Connected | **49/56 (87.5%)** | 42/56 (75.0%) |

Freehand hit 15 container SSL errors on the full Terminal-Bench 2.0 run. No task passed only on Freehand.

| Test | Cook | Freehand | OpenClaw |
| :--- | ---: | ---: | ---: |
| Sealed | **13/14 (16.6 s)** | 12/14 (18.5 s) | 9/14 (57.9 s) |
| Live | **12/12 (16.98 s)** | 12/12 (18.09 s) | 5/6 (33.60 s) |
| Cancel | **32 ms** | — | 393 ms |

Sealed holdouts used 70.2k input tokens with Cook and 182.6k with OpenClaw (2.6×). The live production frustration set had six cases, run twice for Cook and Freehand. Cancel measures turn cancellation latency.

Cook passed **14/15 (93.3%)** on the full CompileBench suite and **18/22 (81.8%)** on a stratified SWE-bench Pro sample.

#### Bare metal · Cook vs Freehand

[Local benchmark](eval/bench_local.py) using the bare Rust `cook kernel` and Freehand (Python) against a local HTTP/1.1 SSE mock on x86_64 glibc. Results vary by build and host. The chart compares ratios of elapsed time or peak RAM. Turn cancellation comes from the separate OpenClaw test.

| Task | Cook | Freehand | Gain |
| :--- | ---: | ---: | ---: |
| Cold boot | **2.6 ms** | 82.3 ms | 32× |
| Warm ping | **1.18 ms** | 8.29 ms | 7.0× |
| 10 shell steps | **35.7 ms** | 140.3 ms | 3.9× |
| Per step | **3.57 ms** | 14.03 ms | 3.9× |
| 4 parallel 200 ms calls | **414.2 ms** | 1,075.5 ms | 2.6× |
| 1.5 MB stdout tail | **30.8 ms** | 49.7 ms | 1.6× |
| 10 ctl calls | **12.3 ms** | 146.6 ms | 11.9× |
| Per ctl call | **1.23 ms** | 14.66 ms | 11.9× |

| Peak RAM | Cook | Freehand | Ratio |
| :--- | ---: | ---: | ---: |
| Warm ping | **4.16 MiB** | 29.40 MiB | 7.1× |
| 10 shell steps | **4.43 MiB** | 35.76 MiB | 8.1× |
| 150-turn history | **6.72 MiB** | 34.00 MiB | 5.1× |
| Stdout tail | **4.33 MiB** | 33.50 MiB | 7.7× |

- Cook sampled **0.00% idle CPU** over 3 s with OS file watchers. A lock-free, 16-address fan-out took **26.8 ms** and peaked at **4.95 MiB**.
- The base prompt used **2.51 KB** versus Freehand’s 3.11 KB (19% smaller).
- Cook reused **one connection** for five chunked SSE turns. Freehand opened a new TLS connection each step (+12.6 ms).

</details>

## Install

Paste this into your coding agent.

```text
Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md
and set up Cook for me on this machine.
```

[Install guide](INSTALL.md) · [Prebuilt binaries](https://github.com/MiomboAI/cook/releases/tag/v0.3.0) · [Launch deck (PDF)](https://miombo.com/cook/media/cook-v0.3.0-launch-slides.pdf)

### Quick start from source

```sh
cargo build --release && ./target/release/cook selftest
COOK_ROOT=/tmp/my-cook ./target/release/cook boot --mock  # terminal 1
COOK_ROOT=/tmp/my-cook ./target/release/cook plugin cli   # terminal 2
```

## Design

- **Two tools.** The model runs `bash` and `view_image` with full trust. Use Cook in an environment where it can run commands without approval.
- **Detached workers.** Cook handles chat and coordination while workers run long jobs, survive restarts and report back.
- **Searchable memory.** Cook saves events verbatim and searches them with SQLite on demand. No model calls at ingest.
- **Automatic rollback.** `cook boot` verifies a replacement kernel and rolls back if it crashes during verification.

<details>
<summary>Runtime, integrations and design references</summary>

**Native core.** Five direct Rust crates, no Tokio or interpreter in the hot loop. Approximate sizes are 2.2 MiB on macOS arm64, 2.9 MiB on Linux x86_64 glibc and 3.0 MiB on static musl. Sampled boots span 2–6 ms and warm peaks span 2.4–4.6 MiB. Cook uses `inotify` or `kqueue`, POSIX process groups, parallel tool batches and persistent TLS.

**Models.** Mix Claude Code, Codex, Antigravity (`agy`), Pi, Kimi, Grok, Muse or direct OpenAI and Anthropic APIs across the orchestrator and workers. Use `cook ctl workers` to inspect jobs. Workers can use coding subscriptions. The orchestrator shares context across threads and surfaces blockers and results.

**Messaging.** Atomic `0600` files in `state/inbox/` and `state/outbox/` survive kernel reloads up to each adapter’s acknowledgement boundary. Slack, Board, Vercel Board and the CLI use the same [plugin protocol](PLUGINS.md), with no local IPC sockets.

**Memory and plugins.** Keep `events.jsonl` (L2), query SQLite FTS5/SQL (L1) and optionally maintain `memory.md` (L0). Python 3 plugins use the standard library for memory, workers, capabilities, heartbeat and cloning. The supervisor manages kernel and daemons, checks builds with `cook ctl check` and supports live reloads.

[The Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html) · [Unhobbling Agent Harnesses](https://claude.dev/blog/unhobbling-agent-harnesses/) · [MemoryTax](https://arxiv.org/abs/2610.29823) · [The Bitter Lesson for Agent Memory](https://hatchery.build/blog/the-bitter-lesson-for-agent-memory)

</details>

## Docs

[Install](INSTALL.md) · [Architecture](ARCHITECTURE.md) · [Plugins](PLUGINS.md) · [MIT License](LICENSE) © 2026 Miombo Inc.
