<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-lockup-dark.svg">
    <img src="assets/cook-lockup-light.svg" width="210" alt="Cook">
  </picture>
</p>

<p align="center">
  <strong>A minimal, self-modifying persistent Rust agent built for modern frontier models.</strong><br>
  Persistent agent (like OpenClaw, Hermes Agent, and FreeHand) &middot; Two tools &middot; 3.2 MiB static binary &middot; 3.84 MiB RAM &middot; 1.63 ms cold boot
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

Cook is a **persistent agent**—in the same category as OpenClaw, Hermes Agent, and FreeHand—built around [The Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html): strip the agent down to general primitives that scale automatically as frontier models improve.

- **Two tools, full trust.** `bash` and `view_image` in a real shell—no sprawling tool zoo.
- **No specialized memory system.** Verbatim `events.jsonl` plus on-demand SQLite FTS5 (`$0` ingest)—no vector DB, embeddings, or extraction daemon.
- **Slack-native & extensible, with CLI subscription workers.** Works in Slack channels, threads, and DMs (or any frontend over atomic `0600` file spools), and delegates long jobs to Claude Code, Codex, Kimi Code, or Muse subscription workers.
- **One static Rust binary.** Five direct crates, zero Tokio, embedded TLS roots, native OpenAI/Anthropic/Gemini SSE (`StreamWatchdog` + 429 reset backoff), per-thread engine routing (`cook ctl session config`), and point-in-time branching (`session fork --at`).
- **Self-modifying & introspectable with automatic rollback.** Inspect state in plain JSON/JSONL/SQLite, fork sessions or clone isolated 3.84 MiB instances, and let `cook boot` verify rebuilt kernels and roll back on crash while detached workers stay alive.

## Results at a Glance

Across three flagship benchmarks—**Terminal-Bench 2.0** (`1,152` uniform 12-model × 6-agent trials, `112` paired tasks against every lab's own official first-party CLI, plus full `89`-task GPT-6.3 Astra), **Long-Horizon Memory** (scaling with zero code changes to `99.0%` on Full-500 LongMemEval-S and `0` overflows at `10M` tokens), and **Miombo Apex-12** (`432` offline zero-judge frontier trials across `6` models)—Cook finishes **#1 among leading persistent and coding agents** while using **3.84 MiB RAM** and **21.8 ms** per 5-step loop.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-flagship-3suite-dark.svg">
    <img src="charts/cook-flagship-3suite-light.svg" width="840" alt="Cook Flagship Three-Suite Benchmark Summary: Terminal-Bench 2.0 (#1 across 12 models x 6 harnesses, 88.5% vs #2 Hermes 79.7%; 86.6% vs 77.7% official vendor CLIs), LongMemEval-S (99.0% Opus 5.6, 94.4% Astra, 90.2% Luna at $0 ingest), and Miombo Apex-12 (solo #1 across 6 models x 6 harnesses, 72.2% vs #2 FreeHand 69.4%).">
  </picture>
</p>

| Flagship Suite | Headline Result | Deep Dive |
| :--- | :--- | :--- |
| **01 · Terminal-Bench 2.0** | **#1 aggregate across all 12 models × 6 persistent & coding agents (`170/192 = 88.5%`, `+8.8 pp` / `+17` tasks over #2 Hermes Agent `79.7%`, `1,152` trials; `6` outright wins, `3` shared firsts, `3` lower)** · **vs Official 1st-Party Vendor CLIs (`112` paired tasks across `7` models — Claude Code, Codex CLI, Kimi Code CLI, Antigravity CLI): Cook `86.6%` (`97/112`) vs Vendor CLIs `77.7%` (`87/112`, `3W–4T–0L`, `+8.9 pp`)** · **73/89 (`82.0%`, `0` errors)** vs FreeHand `61/89` (`+13.5 pp`, `−38%` input) on full GPT-6.3 Astra | [Benchmarks →](docs/benchmarks.md) · [2D/3D Explorer →](https://miombo.com/cook/#harness-compare) |
| **02 · Long-Horizon Memory** | **Zero-code frontier scaling on Full-500 LongMemEval-S:** **`99.0%` (`495/500`)** on Claude Opus 5.6 (`5/5` public memory suites swept: `3,347` questions, `93.2%` LoCoMo Full, `91.7%` MAB Core, `81.0%` BEAM 10M, `0` overflows), **`94.4%` (`472/500`)** on GPT-6.3 Astra (`5/5` suites swept: `3,347` questions, `83.7%` LoCoMo Full, `82.0%` MAB Core, `80.5%` BEAM 10M, `0` overflows), **`90.2%` (`451/500`)** on GPT-6 Luna beating Full Context (`88.4%`) at **8.4× lower spend** · **#1 across all 6 agents** on LongMemEval-S (`91.0%`, `17.6×` faster than Hermes Agent) and BEAM 10M (`66.1%`, `+2.1 pp` over #2 Hermes Agent) · **`$0` ingest** | [Memory →](docs/memory.md) |
| **03 · Miombo Apex-12** | **Uncontaminated offline zero-judge frontier benchmark (`432` trials across 6 models × 6 persistent & coding agents — Astra, Opus 5.6, Gemini 4 Neon, Sol, DeepSeek V4.1, Luna):** **Cook solo `#1` at `72.2%` (`52/72`, `1` TO)** vs #2 FreeHand `69.4%` (`50/72`), #3 Hermes Agent `68.1%` (`49/72`), #4 OpenClaw `66.7%` (`48/72`), #5 Pi `56.9%` (`41/72`), #6 OpenCode `54.2%` (`39/72`) | [Miombo Apex-12 →](https://miombo.com/benchmarks/apex-12/) |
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
| [**Official Benchmarks**](docs/benchmarks.md) | All container trials across `7` persistent & coding agents, `4` public suites, `12` model families, and forensic audits |
| [**Memory Benchmarks**](docs/memory.md) | All `13,760` public memory trials across LongMemEval, MemoryAgentBench, BEAM (`10M`), and LoCoMo |
| [**Miombo Private Evals**](docs/private-evals.md) | `949` private trials across `65` tasks (`9` suites, `15` models), Abyss, Citadel, Titan, `40` Pi pairs, and `v0.4→v0.5.1` gains |
| [**Performance & Footprint**](docs/performance.md) | Full `6`-agent RAM, latency, socket reuse, and binary footprint tables plus bare-metal benchmarks |
| [**Install**](INSTALL.md) · [**Architecture**](ARCHITECTURE.md) · [**Plugins**](PLUGINS.md) | Setup runbook, file-spool microkernel module map, comms adapters, and custom plugin interface |
| [**Systems Paper v6 (25p PDF)**](paper/cook_paper.pdf) | *The Cost of Letting the Model Cook* ([LaTeX](paper/cook_paper.tex) · [BibTeX](paper/references.bib)) |

---

<sub>[Miombo AI](https://miombo.com) · [Cook Web](https://miombo.com/cook/) · [RL Environments](https://miombo.com/environments/) · [MIT License](LICENSE) © 2026 Miombo Inc.</sub>
