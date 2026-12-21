<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-lockup-dark.svg">
    <img src="assets/cook-lockup-light.svg" width="210" alt="Cook">
  </picture>
</p>

<p align="center">
  <strong>A minimal Rust harness for AI agents that can modify their own code.</strong><br>
  Two tools &middot; No specialized memory system &middot; 3.15 MiB static binary &middot; 1.63 ms cold boot &middot; 21.8 ms 5-step loop
</p>

<p align="center">
  <a href="#install"><strong>Install v0.5.2</strong></a> &nbsp;·&nbsp;
  <a href="docs/benchmarks.md"><strong>Benchmarks</strong></a> &nbsp;·&nbsp;
  <a href="paper/cook_paper.pdf"><strong>Paper v6 (PDF)</strong></a> &nbsp;·&nbsp;
  <a href="https://miombo.com/benchmarks/"><strong>Miombo Evals</strong></a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/#launch-film">48s film</a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/">Web</a> &nbsp;·&nbsp;
  <a href="LICENSE">MIT</a>
</p>

---

## Ethos

Cook follows [The Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html): strip the harness to general primitives that scale automatically as frontier models improve.

- **Two tools, full trust.** `bash` and `view_image` in a real shell—no sprawling tool zoo.
- **No specialized memory system.** Verbatim `events.jsonl` plus on-demand SQLite FTS5 (`$0` ingest)—no vector DB, embeddings, or extraction daemon.
- **One static Rust binary.** Five direct crates, zero Tokio, embedded TLS roots, native OpenAI/Anthropic/Gemini SSE (`StreamWatchdog` + 429 reset backoff), per-thread engine routing (`cook ctl session config`), and point-in-time branching (`session fork --at`).
- **Self-modifying with automatic rollback.** `cook boot` verifies rebuilt kernels and rolls back on crash while detached workers stay alive.

## Results at a Glance

Across **854 official container trials**, **13,760 public memory trials**, and **949 private deterministic Miombo trials** (`65` tasks · `9` suites · `15` models · `40` Cook-vs-Pi pairs), Cook finishes **#1** on pass rate, token efficiency, container portability, long-horizon recall, and bare-metal footprint.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-tb2-89-dark.svg">
    <img src="charts/cook-tb2-89-light.svg" width="396" alt="Full Official Terminal-Bench 2.0 (89 tasks, GPT-6.3-Astra): Cook v0.4 passed 73/89 (82.0%, 0 SSL failures) vs Freehand 61/89 (68.5%, 16 SSL failures, p=0.0118), with 38.0% less total input and 34.1% fewer API calls.">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-baremetal-dark.svg">
    <img src="charts/cook-baremetal-light.svg" width="396" alt="Bare-metal memory and runtime across 6 harnesses: Cook uses 3.3 MiB peak RAM (441x less than OpenClaw), 16.8 ms 1-turn ping (637x faster than Hermes), and 3.0 MiB disk (1,102x smaller than Hermes).">
  </picture>
</p>

| Dimension | Headline Result | Deep Dive |
| :--- | :--- | :--- |
| **Terminal-Bench 2.0 (`89` · Astra)** | **73/89 (82.0%, 0 SSL)** vs Freehand `61/89` (`+13.5 pp`, `p=0.0118`) · **−38.0%** input · **−34.1%** calls | [Benchmarks →](docs/benchmarks.md) |
| **7-Harness Public Suites (`854` trials)** | **#1** on TB2-16 3-way (`14/16`, `0` TO), CRUST-18 Astra (`16/18`, lower tokens/wall on `18/18`), CompileBench (`15/15` incl. Alpine `musl`), 6-harness DeepSeek (`29/34`) | [Benchmarks →](docs/benchmarks.md) |
| **Long-Horizon Memory (`13,760` trials)** | **86.0%** LongMemEval (`#1` over all 10 *MemoryTax* systems, `$0` ingest) · **84.5%** MAB · **73.6%** BEAM `10M` | [Memory →](docs/memory.md) |
| **Private Frontier Evals (`65` · `9` suites)** | **+10.4 pp** score / **−55.9%** input vs Pi on Abyss (`v0.5.1`) · **5/6 vs 3/6** Citadel · **0** errors across `60` Citadel trials | [Private Evals →](docs/private-evals.md) |
| **Footprint & Speed (`ubuntu:22.04`)** | **3.15 MiB** binary · **1.63 ms** boot · **21.8 ms** 5-step loop (`6.5×` < Freehand, `447×` < Hermes) · **3.84 MiB** RAM | [Performance →](docs/performance.md) |

## Install

Point any coding agent at the runbook:

```text
Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md
and set up Cook for me on this machine.
```

Or build from source ([prebuilt `v0.5.1` binaries](https://github.com/MiomboAI/cook/releases/tag/v0.5.1)):

```sh
cargo build --release && ./target/release/cook selftest
COOK_ROOT=/tmp/my-cook ./target/release/cook boot --mock  # terminal 1
COOK_ROOT=/tmp/my-cook ./target/release/cook plugin cli   # terminal 2
```

## Documentation

| Guide | What you will find |
| :--- | :--- |
| [**Design & Ethos**](docs/design.md) | Two tools, zero memory subsystem, native Rust core, multi-engine routing, and session forking |
| [**Official Benchmarks**](docs/benchmarks.md) | All `707` container trials across `7` harnesses, `4` public suites, `3` model families, and forensic audits |
| [**Memory Benchmarks**](docs/memory.md) | All `13,760` public memory trials across LongMemEval, MemoryAgentBench, BEAM (`10M`), and LoCoMo |
| [**Miombo Private Evals**](docs/private-evals.md) | `949` private trials across `65` tasks (`9` suites, `15` models), Abyss, Citadel, Titan, `40` Pi pairs, and `v0.4→v0.5.1` gains |
| [**Performance & Footprint**](docs/performance.md) | Full `6`-harness RAM, latency, socket reuse, and binary footprint tables plus bare-metal benchmarks |
| [**Install**](INSTALL.md) · [**Architecture**](ARCHITECTURE.md) · [**Plugins**](PLUGINS.md) | Setup runbook, file-spool microkernel module map, comms adapters, and custom plugin interface |
| [**Systems Paper v6 (25p PDF)**](paper/cook_paper.pdf) | *The Cost of Letting the Model Cook* ([LaTeX](paper/cook_paper.tex) · [BibTeX](paper/references.bib)) |

---

<sub>[Miombo AI](https://miombo.com) · [Cook Web](https://miombo.com/cook/) · [RL Environments](https://miombo.com/environments/) · [MIT License](LICENSE) © 2026 Miombo Inc.</sub>
