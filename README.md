<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-lockup-dark.svg">
    <img src="assets/cook-lockup-light.svg" width="210" alt="Cook">
  </picture>
</p>

<p align="center">
  <strong>A minimal Rust harness for AI agents that can modify their own code.</strong><br>
  Two tools &middot; No specialized memory system &middot; 3.1 MiB static binary &middot; 3.98 ms cold boot
</p>

<p align="center">
  <a href="#install"><strong>Install v0.5.0</strong></a> &nbsp;·&nbsp;
  <a href="docs/benchmarks.md"><strong>Benchmarks</strong></a> &nbsp;·&nbsp;
  <a href="paper/cook_paper.pdf"><strong>Paper v4 (PDF)</strong></a> &nbsp;·&nbsp;
  <a href="https://miombo.com/benchmarks/"><strong>Miombo Evals</strong></a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/#launch-film">48s film</a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/">Web</a> &nbsp;·&nbsp;
  <a href="LICENSE">MIT</a>
</p>

---

## Guiding Ethos

Most agent harnesses grow into fragile frameworks full of overlapping tools, heavy runtimes, and lossy memory pipelines. Cook follows [The Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html): strip the harness down to general primitives that scale automatically as models get smarter.

- **Two tools, full trust.** Give the model `bash` and `view_image` in a real shell—no sprawling tool zoo, no framework tax.
- **No specialized memory system.** Plain append-only `events.jsonl` and on-demand SQLite FTS5 (`$0` ingest). No vector database, no embeddings, no extraction daemon.
- **One static Rust binary.** Five direct crates, zero Tokio, embedded TLS roots (`webpki-roots`), native OpenAI Responses/Chat, Anthropic, and Gemini SSE with an application-level `StreamWatchdog`, per-thread multi-engine/multi-provider overrides (`cook ctl session config`), and point-in-time session branching (`session fork --at`).
- **Self-modifying with automatic rollback.** Cook can edit and rebuild its own code; `cook boot` verifies the replacement kernel and rolls back if it crashes while detached workers survive reloads.

## Results at a Glance

Across **707 official container trials**, **13,760 public agent-memory trials**, and **811 private deterministic Miombo Eval trials**, Cook finishes **#1** on pass rate, token efficiency, container portability, long-horizon memory, and bare-metal footprint.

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

| Dimension | Headline Result | Details |
| :--- | :--- | :--- |
| **Terminal-Bench 2.0 (89 tasks · GPT-6.3-Astra)** | **73/89 (82.0%, 0 SSL)** vs Freehand `61/89` (`+13.5 pp`, `p = 0.0118`) · **−38.0%** input · **−34.1%** calls | [Benchmarks →](docs/benchmarks.md) |
| **Multi-Model & 6-Harness Suites (707 trials)** | **#1** across TB2, CRUST (`18/18` Astra), CompileBench (`15/15` incl. Alpine `musl`), 6-harness DeepSeek (`29/34`, `0` TO) | [Benchmarks →](docs/benchmarks.md) |
| **Long-Horizon Memory (`13,760` trials, to `10M`)** | **86.0%** LongMemEval (`#1` over all 10 *MemoryTax* systems, `$0` ingest) · **84.5%** MemoryAgentBench · **73.6%** BEAM `10M` | [Memory →](docs/memory.md) |
| **Private Frontier Evals (`59` tasks · `15` models)** | **5/6 vs Pi 3/6** on Citadel (`v0.5.0`) · **−58% to −72%** input vs Pi on Crucible & Titan · **5/5** stalled streams recovered | [Private Evals →](docs/private-evals.md) |
| **Footprint & Speed (`ubuntu:22.04`)** | **3.1 MiB** binary · **3.98 ms** cold boot · **3.3 MiB** peak RAM (`441×` < OpenClaw) · **16.8 ms** ping (`637×` < Hermes) | [Performance →](docs/performance.md) |

## Install

Give this to any coding agent:

```text
Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md
and set up Cook for me on this machine.
```

Or build and test from source ([prebuilt v0.5.0 binaries](https://github.com/MiomboAI/cook/releases/tag/v0.5.0)):

```sh
cargo build --release && ./target/release/cook selftest
COOK_ROOT=/tmp/my-cook ./target/release/cook boot --mock  # terminal 1
COOK_ROOT=/tmp/my-cook ./target/release/cook plugin cli   # terminal 2
```

## Documentation

Read deeper at your own pace:

| Guide | What you will find |
| :--- | :--- |
| [**Design & Ethos**](docs/design.md) | Why two tools, no memory subsystem, native Rust core, multi-model workers, atomic file IPC, and references |
| [**Official Benchmarks**](docs/benchmarks.md) | All 707 container trials across 7 harnesses, 4 suites, 3 frontier model families, charts, and the Freehand forensic audit |
| [**Memory Without a Memory System**](docs/memory.md) | All 13,760 public agent-memory trials across LongMemEval, MemoryAgentBench, BEAM (up to 10M tokens), and LoCoMo |
| [**Miombo Private Evals**](docs/private-evals.md) | 15-model / 6-lab rankings across 7 private suites (53 tasks), Miombo Titan, paired Cook-vs-Pi showdowns, and v0.4.2 gains |
| [**Performance & Footprint**](docs/performance.md) | Full 6-harness memory, latency, socket reuse, and wire-size tables plus bare-metal Cook vs Freehand microbenchmarks |
| [**Install Guide**](INSTALL.md) | Agent-executable setup runbook, macOS/Linux service templates, `.env` setup, and cloning |
| [**Architecture**](ARCHITECTURE.md) | File-spool microkernel, module map (`src/`), `cook boot` rollback gate, and on-disk state layout |
| [**Plugins**](PLUGINS.md) | Comms adapters (Slack, Board, Vercel Board, CLI), engine plugins, memory index, and writing custom plugins |
| [**Systems Paper v4 (22p PDF)**](paper/cook_paper.pdf) | Full scientific preprint: *The Cost of Letting the Model Cook* ([LaTeX](paper/cook_paper.tex) · [BibTeX](paper/references.bib)) |

---

<sub>[Miombo AI](https://miombo.com) · [Cook Web](https://miombo.com/cook/) · [Launch Slides (PDF)](https://miombo.com/cook/media/cook-v0.3.0-launch-slides.pdf) · [MIT License](LICENSE) © 2026 Miombo Inc.</sub>
