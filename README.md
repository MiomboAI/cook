<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-lockup-dark.svg">
    <img src="assets/cook-lockup-light.svg" width="210" alt="Cook">
  </picture>
</p>

<p align="center">
  <strong>A minimal Rust harness for AI agents that can modify their own code.</strong><br>
  Two tools &middot; No specialized memory system &middot; 3.2 MiB static binary &middot; 1.63 ms cold boot &middot; 21.8 ms 5-step loop
</p>

<p align="center">
  <a href="#install"><strong>Install v0.6.1</strong></a> &nbsp;·&nbsp;
  <a href="docs/benchmarks.md"><strong>Benchmarks</strong></a> &nbsp;·&nbsp;
  <a href="paper/cook_paper.pdf"><strong>Paper v6 (PDF)</strong></a> &nbsp;·&nbsp;
  <a href="https://miombo.com/benchmarks/apex-12/"><strong>Miombo Apex-12</strong></a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/#harness-compare"><strong>2D/3D Explorer</strong></a> &nbsp;·&nbsp;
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

Across three flagship benchmarks—**Terminal-Bench 2.0** (full `89`-task official GPT-6.3 Astra showdown plus `864` uniform 9-model × 6-harness trials), **Long-Horizon Memory** (LongMemEval-S 6-harness showdown, Full 500 vs Full Context/RAG, and BEAM up to `10M` tokens), and **Miombo Apex-12** (uncontaminated offline frontier stress test)—Cook finishes **#1** while using **3.84 MiB RAM** and **21.8 ms** per 5-step loop.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-flagship-3suite-dark.svg">
    <img src="charts/cook-flagship-3suite-light.svg" width="840" alt="Cook Flagship Three-Suite Benchmark Summary: Terminal-Bench 2.0 (#1 across 9 models x 6 harnesses, 88.9% vs #2 Hermes 79.2%), LongMemEval-S (90.2% Full 500 beating Full Context at 8.4x lower spend & $0 ingest), and Miombo Apex-12 frontier stress test.">
  </picture>
</p>

| Flagship Suite | Headline Result | Deep Dive |
| :--- | :--- | :--- |
| **01 · Terminal-Bench 2.0** | **#1 across 9 models × 6 harnesses (`128/144 = 88.9%`, `+9.7 pp` over #2 Hermes `79.2%`, `864` trials — Solo `#1` on GPT-6.3 Astra `13/16` `+12.5 pp`, DeepSeek V4.1 `16/16`, Kimi K3.2 Flash `15/16`, Kimi K3.1 Pro `15/16`, Mistral Large 4 `14/16`, GLM 5.4 `14/16`, `#1` on Opus 5.6 `15/16`)** · **73/89 (82.0%, 0 SSL)** vs FreeHand `61/89` (`+13.5 pp`, `−38%` input) on full GPT-6.3 Astra | [Benchmarks →](docs/benchmarks.md) · [2D/3D Explorer →](https://miombo.com/cook/#harness-compare) |
| **02 · Long-Horizon Memory** | **Full 500 `90.2%` (`451/500`)** beating Full Context (`88.4%`) at **8.4× lower spend** · **BEAM `10M` 6-Harness `#1` (`66.1%` / `76%` pass**, beating every peer `1.4×`–`7.0×` faster) · **LongMemEval-S 6-Harness `#1` (`91.0%`, `3.4s` med — `17.6×` faster than Hermes)** · `$0` ingest | [Memory →](docs/memory.md) |
| **03 · Miombo Apex-12** | **Uncontaminated offline zero-judge frontier benchmark** (`216` 6-harness trials across GPT-6.3 Astra + DeepSeek V4.1 + GPT-6 Luna): **Cook `#1` at `69.4%` (`25/36`, `0` timeouts)** vs FreeHand `25/36` (`3` TO), Hermes/OpenClaw `22/36`, Pi `21/36`, OpenCode `20/36` · `Claude Opus 5.6 9/12` & `GPT-6.3 Astra 9/12` (`8/8` systems) | [Miombo Apex-12 →](https://miombo.com/benchmarks/apex-12/) |
| **Footprint & Speed (`ubuntu:22.04`)** | **3.2 MiB** static musl binary · **1.63 ms** cold boot · **21.8 ms** 5-step loop (`6.5×` < FreeHand, `447×` < Hermes) · **3.84 MiB** RAM (`381×` < OpenClaw) | [Performance →](docs/performance.md) |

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
