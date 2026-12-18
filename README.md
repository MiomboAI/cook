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
  <a href="paper/cook_paper.pdf"><strong>Paper (PDF)</strong></a> (<a href="paper/cook_paper.tex">LaTeX</a>) &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/#launch-film">48s film</a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/slides/">Slides</a> &nbsp;·&nbsp;
  <a href="https://github.com/MiomboAI/cook/releases/tag/v0.3.0">v0.3.0</a> &nbsp;·&nbsp;
  <a href="LICENSE">MIT</a>
</p>

## Benchmarks

**Cook beat all seven harnesses** across suites. On **Terminal-Bench 2.0 + CRUST-bench** (34 tasks, 204 trials across 6 harnesses), Cook is **#1 on pass rate (`29/34`, 0 timeouts), median agent time (`69.0 s`), container setup (`0.28 s`), uncached input (`11,974`), and peak RAM (`3.3 MiB`)**. Read the full 15-page systems study: **[The Cost of Letting the Model Cook (PDF)](paper/cook_paper.pdf)** ([LaTeX](paper/cook_paper.tex) · [BibTeX](paper/references.bib)).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-showdown-34-dark.svg">
    <img src="charts/cook-showdown-34-light.svg" width="396" alt="All 6 harnesses on Terminal-Bench 2.0 + CRUST-bench (34 tasks): Cook passed 29/34 (0 timeouts, 69.0 s median wall, 0.28 s setup), Pi 29/34 (1 timeout), Hermes 29/34 (3 timeouts), Freehand 27/34 (1 timeout), OpenClaw 27/34 (1 timeout), and OpenCode 25/34 (4 timeouts).">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-baremetal-dark.svg">
    <img src="charts/cook-baremetal-light.svg" width="396" alt="Memory and runtime performance across all 6 harnesses in isolated ubuntu:22.04 containers: Cook uses 3.3 MiB peak RAM (441x less than OpenClaw), 16.8 ms 1-turn ping (637x faster than Hermes), and 3.0 MiB disk (1,102x smaller than Hermes).">
  </picture>
</p>

### Terminal-Bench 2.0 + CRUST-bench (34 tasks · 6 harnesses)

| Harness | Passed | Timeouts | Median wall | Median setup | Median unc. in |
| :--- | ---: | :---: | ---: | ---: | ---: |
| <img src="assets/cook-first.svg" width="83" alt="#1 Cook"> | **29/34 (85.3%)** | <img src="assets/cook-zero.svg" width="32" alt="0"> | **69.0 s** | **0.28 s** | **11,974** |
| Pi 1.10.0 | 29/34 (85.3%) | 1 | 81.4 s | 20.93 s | 15,929 |
| Hermes v1.0.6 | 29/34 (85.3%) | 3 | 162.0 s | 274.70 s | 16,586 |
| Freehand 0.1.3 | 27/34 (79.4%) | 1 *(+2 SSL)* | 70.1 s | 0.46 s | 13,378 |
| OpenClaw 2026.12 | 27/34 (79.4%) | 1 | 116.3 s | 51.97 s | 14,199 |
| OpenCode 1.19.6 | 25/34 (73.5%) | 4 *(+1 SIGKILL)* | 119.2 s | 110.20 s | 12,705 |

### Memory & Runtime Performance (All 6 Harnesses)

Measured inside clean `ubuntu:22.04` containers against an in-container `0 ms` localhost OpenAI SSE mock, with native warm runtime paths (no `nvm.sh` wrapper tax; Hermes in its warm native `/root/.hermes` home):

| Harness | Disk (Total / Pkg) | Cold Boot | 1-Turn Ping (1st Req) | 5-Step Loop (Per-Step) | Peak Proc RSS | Tree Peak RSS | Turn-1 Wire (Tools) | TCP Sockets | Aux Calls |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | :---: |
| **Cook v0.3.0** | **3.0 MiB** (3.0) | **3.98 ms** | **16.8 ms** (9.6 ms) | **93.9 ms** (15.4 ms/st) | **3.3 MiB** | **7.6 MiB**\* | **1,747 B** (2) | **1** | **0** |
| Freehand 0.1.3 | 23.0 MiB (1.0) | 61.4 ms | 84.5 ms (70.8 ms) | 141.6 ms (11.4 ms/st) | 25.3 MiB | 30.2 MiB | 3,018 B (1) | 6 | 0 |
| Pi 0.73.1 | 440 MiB (204) | 665 ms | 726 ms (697 ms) | 840 ms (15.3 ms/st) | 175 MiB | 179 MiB | 5,624 B (4) | 1 | 0 |
| OpenCode 1.19.6 | 648 MiB (412) | 398 ms | 1.72 s (1.61 s) | 1.89 s (39.9 ms/st) | 638 MiB | 645 MiB | 30,702 B (10) | 1 | 1 |
| Hermes v1.0.6 | 3,328 MiB (1,219) | 749 ms | 10.72 s (9.87 s) | 9.74 s (153.8 ms/st) | 138 MiB | 501 MiB | 42,204 B (18) | 6 | 4 |
| OpenClaw 2026.12 | 973 MiB (730) | 69.8 ms | 9.22 s (8.78 s) | 10.72 s (295.4 ms/st) | 1,465 MiB | 1,705 MiB | 34,130 B (16) | 1 | 0 |

<sub>*Process-tree Peak RSS samples all container processes every 15 ms (including the outer ~4.3 MiB bench shell for Cook) and captures concurrent daemons spawned by Hermes (`default_plugins` + `gateway` + `pm/worker`: 501 MiB loop / 573 MiB ping) and OpenClaw (1,705 MiB). Sockets = distinct TCP ports across 5 sequential shell steps (1 = persistent keep-alive; 6 = fresh connection every step).</sub>

<details>
<summary><strong>Full Benchmark Tables &amp; Methodology</strong></summary>

All 204 head-to-head container trials ran on identical Docker images requesting `deepseek-reasoner` through DeepSeek Direct. **Passed** is the honest verifier pass rate (whether the benchmark grader accepted the artifacts on disk). Process timeouts, container SSL crashes, and upstream exit-code quirks are tracked separately so passing solutions are never hidden. Output token counts include hidden reasoning.

#### Terminal-Bench 2.0 + CRUST-bench (34 tasks · 6 harnesses)

Cook v0.3.0 (`ba5bfce`), Pi 1.10.0, Hermes v1.0.6, Freehand 0.1.3, OpenClaw 2026.12.14, and OpenCode 1.19.6 ran the exact same 16 Terminal-Bench 2.0 tasks and 18 immutable CRUST-bench tasks. OpenCode 1.19.6 hit an upstream headless Bun `EPIPE` exit-1 bug on 28/34 runs after finishing; those are *not* penalized in Passed (only real timeouts and SIGKILL are listed). Freehand hit 2 Turn-1 container SSL certificate crashes on TB2 (passing 27/32 connected).

| Harness | Passed | Timeouts / Crashes | Med wall | Total wall | Med setup | Total setup | Med unc. in |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **29/34 (85.3%)** | **0** | **69.0 s** | **3,366.5 s** | **0.28 s** | **9.6 s** | **11,974** |
| Pi 1.10.0 | 29/34 (85.3%) | 1 timeout | 81.4 s | 3,619.7 s | 20.93 s | 811.9 s (85×) | 15,929 |
| Hermes v1.0.6 | 29/34 (85.3%) | 3 timeouts | 162.0 s | 6,560.1 s | 274.70 s | 9,669.2 s (1,007×) | 16,586 |
| Freehand 0.1.3 | 27/34 (79.4%) | 1 timeout · 2 SSL | 70.1 s | 4,102.5 s | 0.46 s | 109.5 s (11×) | 13,378 |
| OpenClaw 2026.12 | 27/34 (79.4%) | 1 timeout | 116.3 s | 4,278.9 s | 51.97 s | 1,780.9 s (186×) | 14,199 |
| OpenCode 1.19.6 | 25/34 (73.5%) | 4 TO · 1 SIGKILL | 119.2 s | 5,228.1 s | 110.20 s | 4,409.1 s (459×) | 12,705 |

**23 all-6 shared passes** (every harness solved the exact same 23 tasks). Input totals exclude cached prefix hits; output includes reasoning.

| Harness | Med wall | Total wall | Med unc. in | Total unc. in | Med output | Total output |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **45.8 s** | **1,672.9 s** | **8,689** | **269.4k** | **9,703** | **364.8k** |
| Pi 1.10.0 | 42.0 s | 1,641.3 s | 7,416 | 330.3k | 11,601 | 371.1k |
| Freehand 0.1.3 | 67.0 s | 2,176.8 s | 9,468 | 296.4k | 8,436 | 412.1k |
| OpenClaw 2026.12 | 65.0 s | 2,063.0 s | 10,737 | 310.3k | 9,245 | 322.1k |
| OpenCode 1.19.6 | 116.6 s | 3,094.7 s | 12,238 | 309.9k | 10,650 | 305.6k |
| Hermes v1.0.6 | 157.9 s | 3,897.0 s | 17,169 | 476.2k | 13,625 | 375.5k |

**Pairwise shared passes vs Cook** (all 5 competitors beaten on median wall time and total uncached input): Pi (`n=28`: 60.4 s vs 67.2 s, 444k vs 481k unc.), Hermes (`n=28`: 49.9 s vs 158.2 s, 433k vs 675k), Freehand (`n=26`: 49.9 s vs 67.4 s, 430k vs 442k), OpenClaw (`n=26`: 49.9 s vs 80.1 s, 327k vs 359k), OpenCode (`n=25`: 45.8 s vs 116.6 s, 375k vs 417k).

#### Terminal-Bench 2.0 · Harbor (16 tasks · 7 harnesses)

8 hard and 8 medium tasks, 450 s outer budget per task. Includes Mini-SWE-Agent as a seventh comparator.

| Harness | Passed | Timeouts | Med wall | Med setup | Med unc. in | Med output |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **14/16 (87.5%)** | **0** | **41.3 s** | **0.30 s** | **2,917** | **6,815** |
| Pi 1.10.0 | 14/16 (87.5%) | 1 | 55.7 s | 22.68 s | 4,992 | 9,824 |
| Hermes v1.0.6 | 14/16 (87.5%) | 1 | 154.0 s | 275.84 s | 5,336 | 5,441 (n=15) |
| OpenClaw 2026.12 | 13/16 (81.2%) | 0 | 92.4 s | 56.36 s | 8,397 | 9,574 |
| Freehand 0.1.3 | 12/16 (75.0%) | 0 *(2 SSL)* | 29.4 s\* | 0.51 s | 5,975 (n=14) | 5,687 (n=14) |
| OpenCode 1.19.6 | 11/16 (68.8%) | 2 | 103.2 s | 149.30 s | 5,949 (n=15) | 5,558 (n=15) |
| Mini-SWE-Agent | 11/16 (68.8%) | 3 | 72.3 s | 51.34 s | 9,248 (n=15) | 14,480 (n=15) |

*Freehand’s raw TB2 median includes its two instant Turn-1 SSL crashes; on the 11 shared TB2 passes with Cook, Cook took **15.8 s** vs Freehand’s 28.9 s (1.83× faster), 2,837 vs 5,914 median uncached input (−52.0%), and 1,883 vs 4,158 median output (−54.7%).

#### Immutable CRUST-bench (18 tasks · 6 harnesses)

Frozen grader (`grade.py` v2), 360 s budget per task. Broken upstream fixtures in `utf8` and `holdem-odds` cap the deterministic ceiling at 16/18; all 18 remain in the denominator.

| Harness | Passed | Timeouts / Crashes | Med wall | Med setup | Med unc. in | Med output |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **15/18 (83.3%)** | **0** | **77.9 s** | **0.26 s** | **16,738** | **20,830** |
| Pi 1.10.0 | 15/18 (83.3%) | 0 | 90.4 s | 20.12 s | 18,176 | 23,860 |
| Hermes v1.0.6 | 15/18 (83.3%) | 2 timeouts | 197.0 s | 256.39 s | 23,184 (n=16) | 27,722 (n=16) |
| Freehand 0.1.3 | 15/18 (83.3%) | 1 timeout | 115.7 s | 0.42 s | 19,174 | 28,881 |
| OpenClaw 2026.12 | 14/18 (77.8%) | 1 timeout | 119.6 s | 47.99 s | 18,347 (n=17) | 22,676 (n=17) |
| OpenCode 1.19.6 | 14/18 (77.8%) | 2 TO · 1 SIGKILL | 131.4 s | 98.12 s | 16,902 | 17,374 |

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
