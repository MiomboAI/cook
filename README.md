<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-stacked-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/cook-stacked-light.svg">
    <img alt="Cook" src="assets/cook-stacked-light.svg" width="240">
  </picture>
</p>

<p align="center">
  <strong>The agent that steps back and lets the model cook.</strong><br>
  Minimal, self-modifiable Rust agent harness &middot; ~2.9 MiB native binary (5 direct crates, zero Tokio) &middot; ~2–6 ms boot &middot; 0.00% sampled idle CPU &middot; ~2.4–4.6 MiB RAM
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/License-MIT-yellow.svg"></a>
  <a href="https://www.rust-lang.org"><img alt="Rust" src="https://img.shields.io/badge/rust-2021-orange.svg"></a>
  <a href="https://github.com/MiomboAI/cook/releases/tag/v0.3.0"><img alt="Release: v0.3.0" src="https://img.shields.io/badge/release-v0.3.0-233E3F.svg"></a>
</p>

<p align="center">
  <a href="https://miombo.com/cook/"><strong>Launch Page &amp; Film</strong></a> &middot;
  <a href="https://miombo.com/cook/slides/">Interactive Slides</a> &middot;
  <a href="https://miombo.com/cook/media/cook-v0.3.0-launch-slides.pdf">Slide Deck (PDF)</a> &middot;
  <a href="https://github.com/MiomboAI/cook/releases/tag/v0.3.0">Prebuilt Binaries (v0.3.0)</a>
</p>

## Design

- **Bare-metal performance & low memory footprint:** a top design consideration so many concurrent agents can run on modest hardware — compiled to a single native Rust binary (`~2.2 MiB` macOS arm64 / `~2.9 MiB` x86_64 glibc / `~3.0 MiB` static musl, `5` direct crates, zero Tokio, zero interpreter in the hot loop). Boots in `~2–6 ms` (build- and hardware-dependent sample), idles at `0.00%` sampled CPU over 3 s on OS `inotify`/`kqueue`, runs at `~2.4–4.6 MiB` warm peak RAM (`7–8×` less than Python harnesses), executes tool batches in parallel, dispatches `cook ctl` in-process (`1.2 ms`), and reuses persistent TLS keep-alive sockets across chunked SSE turns.
- **Built for smarter, autonomous models:** thin, full-trust primitives that get out of the model's way ([The Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html), [Unhobbling Agent Harnesses](https://claude.dev/blog/unhobbling-agent-harnesses/)) — direct execution without approval friction, free cross-thread context, and autonomous operation that surfaces blocking questions, issues, or final outcomes rather than routine check-ins.
- **Orchestrator & workers (coding CLIs + subscriptions):** a fast, responsive front-end orchestrator handles chat, memory, and coordination, while delegating long, heavy, or parallel tasks to detached workers (`cook ctl workers`) that run independently, outlive restarts, and notify the orchestrator on completion. Plug in **Claude Code**, **Codex**, **Antigravity (`agy`)**, **Pi**, **Kimi**, **Grok**, **Muse**, or native `openai`/`anthropic` for either role — mixing any models and offloading heavy execution to flat-rate coding subscriptions to minimize metered API spend.
- **Filesystem bus & open comms:** atomic `0600` files in `state/inbox/` and `state/outbox/` (no local IPC sockets; spooled locally across kernel reloads up to each adapter's platform acknowledgement boundary) — designed to work natively with **Slack**, **Vercel Board**, self-hosted **Board**, **CLI**, or any integration following the [plugin protocol](PLUGINS.md).
- **3-tier memory ($0 ingest):** verbatim `events.jsonl` (L2), on-demand SQLite FTS5/SQL (L1), optional `memory.md` (L0) — no lossy extractors ([MemoryTax](https://arxiv.org/abs/2610.29823), [The Bitter Lesson for Agent Memory](https://hatchery.build/blog/the-bitter-lesson-for-agent-memory)).
- **Safe self-modification & zero-dep plugins:** `cook boot` supervises kernel + daemons, validates via `cook ctl check`, live-reloads, and auto-rolls back an unverified promotion if the candidate crashes inside the verification window; extensible with stdlib-only Python 3 plugins (`memory`, `workers`, `capabilities`, `heartbeat`, `clone`).

## Install

Paste into your coding agent (Claude Code, Codex, Cursor, Antigravity, Pi, etc.):

```text
Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md and set up Cook for me on this machine.
```

See [INSTALL.md](INSTALL.md).

## Benchmarks

All runs use **DeepSeek Direct (`deepseek-reasoner`)** in isolated Docker containers/sandboxes. Output token counts are apples-to-apples inclusive of reasoning tokens (`output + reasoning`).

### Held-Out Multi-Harness Showdown — 34 Tasks (16 Terminal-Bench 2.0 + 18 Immutable CRUST-bench)

| Harness | Clean Pass (0 err) | Raw Pass | Errors / Timeouts | Med Wall (all 34) | Med Setup | Shared Med Wall (`N=24`) | Shared Med Out+Reas (`N=24`) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Cook (`v0.3.0`)** | **29/34 (85.3%)** | **29/34 (85.3%)** | **0/34** | **69.0s** | **0.28s** | **49.9s** | **10,581** |
| Pi (`pi-coding-agent`) | 28/34 (82.4%) | 29/34 (85.3%) | 1/34 | 81.4s | 20.93s | 54.2s | 14,756 |
| OpenCode (`1.19.6`) | 3/34 (8.8%) | 25/34 (73.5%) | 30/34 | 119.2s | 110.20s | 117.4s | 12,482 |

<sub>Fixed 34-task denominator across Harbor Terminal-Bench 2.0 (`N=16`: 8 Hard + 8 Medium, 450s budget) and Immutable CRUST-bench (`N=18`, 360s budget, frozen-test grader; all three harnesses hit the same 2 broken upstream frozen tests in `utf8` and `holdem-odds`, making `16/18` the honest CRUST-18 ceiling). Total setup across 34 tasks: Cook `10s` vs Pi `812s` (`81×`) vs OpenCode `4,409s` (`441×`). Shared-pass (`N=24`) total uncached input: Cook `372.0k` vs Pi `408.8k` vs OpenCode `413.7k`.</sub>

### Terminal-Bench 2.0 — 4-Way Harbor Showdown (16 tasks: 8 Hard + 8 Medium, 450s)

| Harness | Clean Pass | Raw Pass | Errors / Timeouts | Shared Med Wall (`N=9`) | Shared Med Setup | Shared Med Uncached In | Shared Med Out+Reas |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Cook (`v0.3.0`)** | **14/16 (87.5%)** | **14/16 (87.5%)** | **0/16** | **15.8s** | **0.30s** | **2,633** | **1,883** |
| Pi (`pi-coding-agent`) | 13/16 (81.2%) | 14/16 (87.5%) | 1/16 | 19.7s | 22.63s | 4,096 | 2,752 |
| Mini-SWE-Agent | 11/16 (68.8%) | 11/16 (68.8%) | 3/16 | 56.5s | 44.34s | 8,495 | 12,256 |
| OpenCode (`1.19.6`) | 2/16 (12.5%) | 11/16 (68.8%) | 13/16 | 103.2s | 149.66s | 5,551 | 2,778 |

<sub>Shared medians across the 9 tasks passed by all four harnesses. All-16 totals (output+reasoning): Cook `261.4k` vs Pi `324.2k` (`-19.4%`) vs Mini-SWE-Agent `451.6k` (`-42.1%`). On Immutable CRUST-bench (`N=18`), Cook (`15/18`, `0` errs, `77.9s` med wall, `0.26s` setup, `20.8k` med out+reas) also beat Pi on speed, setup, and median tokens (`15/18`, `90.4s`, `20.12s`, `23.9k`) and beat OpenCode (`14/18`, `17` errs, `131.4s`, `98.12s`).</sub>

### Terminal-Bench 2.0 — 4-Way BYOC Showdown (15 tasks, 60 trials)

| Agent | Clean Pass | Median Wall | Median Input |
| :--- | :---: | :---: | :---: |
| **Cook** | **14/15 (93.3%)** | **51.6s** | **78.9k** |
| Goose (`1.62.0`) | 12/15 (80.0%)\* | 73.8s | 163.8k |
| Hermes (Nous) | 12/15 (80.0%) | 121.0s | 181.8k |
| OpenClaw | 12/15 (80.0%) | 122.0s | 273.1k |

<sub>Medians across the 9 all-pass tasks. *Goose hit Harbor's 900s timeout on 1 extra task with passing code on disk (`13/15` raw); Hermes failed 2 headless container installs (`libXi.so.6`).</sub>

### Additional Benchmarks & Head-to-Head vs Freehand & OpenClaw

| Benchmark | Cook | Freehand | OpenClaw |
| :--- | :---: | :---: | :---: |
| **Terminal-Bench 2.0** (71 tasks) | **61/71 (85.9%)** | 42/71 (59.2%)† | — |
| **Terminal-Bench 2.0** (56 connected) | **49/56 (87.5%)** | 42/56 (75.0%) | — |
| **CompileBench** (full 15 tasks) | **14/15 (93.3%)** | — | — |
| **SWE-bench Pro** (stratified 22 tasks) | **18/22 (81.8%)** | — | — |
| **Sealed holdouts** (14 tasks) | **13/14** (16.6s) | 12/14 (18.5s) | 9/14 (57.9s) |
| **Production frustration** (6 × 2r) | **12/12** (16.98s) | 12/12 (18.09s) | 5/6 (33.60s) |
| **Turn cancel latency** | **32 ms** | — | 393 ms |

<sub>†Freehand hit 15 container SSL errors on full TB2; `0` Freehand-only passes across all 71 tasks. Sealed holdout input tokens: Cook `70.2k` vs OpenClaw `182.6k` (`2.6×`).</sub>

### Bare-Metal Performance & Memory vs Freehand (Localhost SSE)

Low memory footprint and bare-metal speed are first-class constraints so fleets of concurrent agents run comfortably on modest hardware — zero interpreter overhead, zero async runtime, direct OS `inotify`/`kqueue`, and POSIX process-group control — representative x86_64 glibc sample measured on a bare `cook kernel` against a local HTTP/1.1 SSE mock via [`eval/bench_local.py`](eval/bench_local.py) (idle CPU sampled over a 3 s window; exact numbers vary by target build and host):

| Metric | Cook (Rust) | Freehand (Python) | Delta |
| :--- | :---: | :---: | :---: |
| **Cold boot** | **2.6 ms** | 82.3 ms | **32× faster** |
| **Idle CPU (3s)** | **0.00%** (`inotify`/`kqueue`, sampled) | — | **OS-watched idle** |
| **Peak RAM (warm ping)** | **4.16 MiB** | 29.40 MiB | **7.1× less RAM** |
| **Peak RAM (10-step `bash`)** | **4.43 MiB** | 35.76 MiB | **8.1× less RAM** |
| **Peak RAM (150-turn history)** | **6.72 MiB** | 34.00 MiB | **5.1× less RAM** |
| **Warm 1-turn ping** | **1.18 ms** | 8.29 ms | **7.0× faster** |
| **10-step `bash` loop** | **35.7 ms** (`3.57 ms/step`) | 140.3 ms (`14.03 ms/step`) | **3.9× faster** |
| **4× 200 ms parallel `bash`** | **414.2 ms** | 1,075.5 ms | **2.6× faster** |
| **1.5 MB stdout tail capture** | **30.8 ms** (`4.33 MiB`) | 49.7 ms (`33.50 MiB`) | **1.6× faster, 7.7× less RAM** |
| **10× control CLI (`ctl`)** | **12.3 ms** (`1.23 ms/call`) | 146.6 ms | **11.9× faster** |
| **16-address fan-out** | **26.8 ms** (`4.95 MiB`) | — | **Lock-free parallel** |
| **Base wire prompt** | **2.51 KB** | 3.11 KB | **−19% smaller** |
| **HTTP/1.1 keep-alive** | **1 socket / 5 chunked SSE turns** | Fresh TLS/step (`+12.6 ms`) | **Zero re-handshake** |

## Quick Start

```sh
cargo build --release && ./target/release/cook selftest
COOK_ROOT=/tmp/my-cook ./target/release/cook boot --mock     # terminal 1
COOK_ROOT=/tmp/my-cook ./target/release/cook plugin cli      # terminal 2
```

## Docs

[INSTALL.md](INSTALL.md) &middot; [ARCHITECTURE.md](ARCHITECTURE.md) &middot; [PLUGINS.md](PLUGINS.md) &middot; [LICENSE](LICENSE) (MIT, &copy; 2026 Miombo Inc.)
