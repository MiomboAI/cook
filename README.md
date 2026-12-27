<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-lockup-dark.svg">
    <img src="assets/cook-lockup-light.svg" width="210" alt="Cook">
  </picture>
</p>

<p align="center">
  <strong>Small tools for smarter models.</strong><br>
  A minimal persistent agent in Rust — built for Slack, long memory, and the coding subscriptions you already own.
</p>

<p align="center">
  <a href="https://github.com/MiomboAI/cook/releases/tag/v0.6.1"><img src="https://img.shields.io/badge/release-v0.6.1-08634E?style=flat-square" alt="v0.6.1"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-193536?style=flat-square" alt="MIT License"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/core-Rust%20%7C%203.2%20MiB-963E24?style=flat-square" alt="Rust 3.2 MiB"></a>
</p>

<p align="center">
  <a href="#quick-start"><strong>Quick Start</strong></a> &nbsp;·&nbsp;
  <a href="docs/benchmarks.md"><strong>Benchmarks</strong></a> &nbsp;·&nbsp;
  <a href="docs/memory.md"><strong>Memory</strong></a> &nbsp;·&nbsp;
  <a href="docs/performance.md"><strong>Performance</strong></a> &nbsp;·&nbsp;
  <a href="docs/security.md"><strong>Security</strong></a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/"><strong>Website</strong></a>
</p>

---

Cook is a **persistent agent**—in the same category as OpenClaw, Hermes Agent, and FreeHand—built around [the Bitter Lesson](https://arxiv.org/abs/2612.02442) that less is more.

Modern models are already strong planners and careful tool users. Most agent frameworks wrap them in dozens of custom tools, prompt guardrails, and background summarization jobs that add latency and break in edge cases. Cook takes the opposite bet: a single 3.2 MiB Rust binary, two tools (`bash` and `view_image`), plain verbatim files for memory, and zero-dependency Python plugins for everything else.

> **Security boundary:** Cook gives the model room to work without approval popups or artificial refusals. **You set the OS boundary**—run Cook inside Docker, `bwrap`, a microVM, or a dedicated account. See [Security](docs/security.md) and [Container Setup](docs/container.md).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-benchmarks-3suite-dark.png">
    <img src="charts/cook-benchmarks-3suite-light.png" width="880" alt="Cook 3-suite task reliability across 10 shared models and 6 agents: Cook 90.5% 3-suite average (88.8% TB2-16, 82.8% CRUST-18, 100.0% Compile-15), OpenCode 85.2%, FreeHand 84.2%, Hermes 83.7% (CRUST-18 best 85.6%), OpenClaw 82.1%, Pi 79.2%.">
  </picture>
</p>

Across 10 shared models and 490 tasks per agent, Cook has the highest 3-suite average (**90.5%** vs OpenCode 85.2% and FreeHand 84.2%). Reversals matter too: **Hermes led CRUST-18** (`85.6%` vs Cook `82.8%`), Cook and FreeHand tied `100.0%` on Compile-15, and on the 70 connected tasks of full 89-task Terminal-Bench 2.0 (`GPT-6.3 Astra`), FreeHand `0.1.3` edged Cook `60/70` vs `58/70` while Cook finished `73/89` vs `61/89` overall using `38%` less input. See [Official Benchmarks](docs/benchmarks.md) for task-clustered CIs, 12-model TB2, official vendor CLIs, and Apex-12.

## Quick Start

**1. Let your current agent set it up** *(recommended — agent-first docs)*:

```text
Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md
and set up Cook for me on this machine.
```

**2. Or install the SHA-256 verified binary directly:**

```sh
curl -fsSL https://raw.githubusercontent.com/MiomboAI/cook/main/install.sh | sh
```

**3. Or try it inside an isolated container** ([full Docker / `bwrap` guide](docs/container.md)):

```sh
docker run --rm -it -v "$(pwd)":/work -w /work \
  -e OPENAI_API_KEY="$OPENAI_API_KEY" \
  ubuntu:22.04 /usr/local/bin/cook turn openai
```

---

## Three Ideas Behind Cook

### 1. It stays with you

Cook is built to live where your team already works, starting with **Slack out of the box**. It connects over Socket Mode using plain Python 3 stdlib—no public webhook URL, no `pip install`, no reverse proxy—and handles threads, interactive buttons, file uploads, and live worker progress cards natively.

When a task takes twenty minutes of deep coding, Cook doesn't double-charge you on raw API tokens. It hands the job to detached **CLI subscription workers** using the tools you already pay for—Claude Code, Codex, Kimi Code, Muse, Grok, Antigravity, or Pi—and reports back in the same Slack thread when it's done.

```text
You (#infra):     @cook Nightly build broke on arm64 — can you track it down?
Cook (thread):    Spawning Claude Code worker on repo/arm64-fix...
                  [live progress card · 4m 12s · 3 files edited · cargo test green]
                  Root cause was a musl target mismatch in ci.yml. Opened PR #418.

You (next week):  @cook What exact flag fixed that arm64 build last Tuesday?
Cook (thread):    Found it in events.jsonl (2026-12-20): RUSTFLAGS="-C target-feature=+crt-static".
```

### 2. It stays small

Most persistent agents bundle hundreds of megabytes of Node or Python dependencies and burn memory sitting idle. Cook compiles to **one 3.2 MiB static Rust binary** (`5` direct crates, zero Tokio, embedded TLS roots so it works even in bare Linux containers without `ca-certificates`). It idles at `0.00%` CPU, holds a single persistent HTTP/1.1 connection across tool calls, and uses a few megabytes of RAM—so you can run dozens of isolated agents on a cheap VPS or laptop.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-performance-overhead-dark.png">
    <img src="charts/cook-performance-overhead-light.png" width="880" alt="Runtime overhead comparison across 6 current releases inside isolated Ubuntu 22.04 containers: Cook v0.6.1 3.04 MiB RAM and 57.1 ms 5-step loop vs FreeHand 0.2.0 33.7 MiB / 272 ms, Pi 1.12.0 132 MiB / 605 ms, OpenCode 1.19.6 652 MiB / 3.90 s, Hermes v1.1.1 205 MiB / 7.50 s, and OpenClaw 2026.12.21 1,360 MiB / 15.63 s.">
  </picture>
</p>

Everything in Cook follows one rule: keep the core tiny and move integrations outside the kernel.

```text
  Slack · CLI · Board · Your frontend     (plain Python 3 stdlib or any language)
                   │  atomic 0600 JSON files in state/inbox & state/outbox
                   ▼
         ┌─────────────────────┐
         │   cook (3.2 MiB)    │  bash · view_image · events.jsonl + SQLite FTS5
         └─────────┬───────────┘
        ┌──────────┴───────────┐
        ▼                      ▼
  Direct LLM APIs      CLI Subscription Workers
  (OpenAI / Anthropic  (Claude Code · Codex · Kimi
   / Gemini SSE)        · Muse · Grok · AGY · Pi)
```

| Typical persistent agent | Cook |
| :--- | :--- |
| 10–30 bespoke tools & JSON wrappers | `bash` and `view_image` — models already know Unix |
| Heavy Node / Python daemon (`130–1,400+ MiB`) | Single `3.2 MiB` static Rust binary (`~3 MiB` RAM) |
| Approval popups or rigid refusal prompts | Model gets full shell room; you enforce the OS sandbox |
| Vector DB + background LLM summarizers | Verbatim `events.jsonl` + on-demand SQLite FTS5 (`$0` ingest) |

### 3. Make it yours

Because Cook's core stays small, extending it is simple. **Front-ends, memory helpers, and worker engines are plain Python 3 stdlib scripts** communicating over atomic `0600` JSON file spools—no SDK lock-in, no local HTTP server, and no dependency tree to maintain.

Everything Cook knows lives in readable files on disk (`identity.md`, `memory.md`, `events.jsonl`, `sessions/`). You can inspect any thread with `cook ctl`, branch a conversation from an earlier turn (`session fork --at`), clone isolated agents in seconds, or edit Cook's own plugins and Rust source—`cook boot` verifies the rebuilt binary on startup and rolls back automatically if a health check fails while detached workers stay alive.

---

## Memory Without a Memory System

Most memory frameworks pay an LLM to summarize past conversations before anyone knows what will be asked later—throwing away exact timestamps, flags, and corrections (a trade-off analyzed in [*MemoryTax*](https://arxiv.org/abs/2610.29823) and [*Memory Tax*](https://arxiv.org/abs/2610.34073)). Cook logs every turn verbatim to `events.jsonl` (`$0` ingest LLM tokens) and lets the model search it on demand with SQLite FTS5 and Unix tools.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-memory-benchmarks-dark.png">
    <img src="charts/cook-memory-benchmarks-light.png" width="880" alt="Fixed-model GPT-6 Luna memory comparison across 6 agents on LongMemEval-S and BEAM 10M tokens, plus separate Cook frontier scaling to 99.0% on Claude Opus 5.6 and 94.4% on GPT-6.3 Astra.">
  </picture>
</p>

Holding `GPT-6 Luna` fixed across all six agents, Cook tied Hermes on LongMemEval-S (`91.0%`) at **17.6× faster median latency** (`3.4 s` vs `60.2 s`) and scored highest at 10 million tokens on BEAM (`66.1%` mean rubric, `76/100` passing, `0` context overflows). Upgrading only the model—with zero memory-code changes—lifts Full-500 LongMemEval-S to **`99.0%` (`495/500`)** on Claude Opus 5.6 and **`94.4%` (`472/500`)** on GPT-6.3 Astra. See [Memory Benchmarks](docs/memory.md) for all 13,760 trials.

---

## Documentation

| Guide | What's inside |
| :--- | :--- |
| [**INSTALL.md**](INSTALL.md) · [**install.sh**](install.sh) | Agent-first runbook, Slack Socket Mode setup, and SHA-256 verified binary installer |
| [**docs/security.md**](docs/security.md) · [**docs/container.md**](docs/container.md) | Trust model, OS isolation recipes (Docker, `bwrap`, microVMs), and Slack allowlists |
| [**docs/benchmarks.md**](docs/benchmarks.md) | Full 10-model 3-suite cohort, 12-model TB2, official vendor CLIs, Apex-12, and CIs |
| [**docs/performance.md**](docs/performance.md) | Reproducible 6-agent `ubuntu:22.04` RAM, latency, wire bytes, and socket tables |
| [**docs/memory.md**](docs/memory.md) | All 13,760 trials across LongMemEval, BEAM `10M`, MemoryAgentBench, and LoCoMo |
| [**docs/design.md**](docs/design.md) · [**ARCHITECTURE.md**](ARCHITECTURE.md) · [**PLUGINS.md**](PLUGINS.md) | Design principles, file-spool microkernel map, and writing Python plugins |
| [**CHANGELOG.md**](CHANGELOG.md) · [**SECURITY.md**](SECURITY.md) · [**CONTRIBUTING.md**](CONTRIBUTING.md) | Release history, vulnerability reporting, and contribution guide |
| [**Paper v6 (25p PDF)**](paper/cook_paper.pdf) | *The Cost of Letting the Model Cook* ([LaTeX](paper/cook_paper.tex) · [BibTeX](paper/references.bib)) |

<details>
<summary><strong>Citation (BibTeX)</strong></summary>

```bibtex
@misc{miombo2026cook,
  title  = {The Cost of Letting the Model Cook: Minimal Persistent Agent Harnesses for Frontier Models},
  author = {Miombo AI},
  year   = {2026},
  url    = {https://github.com/MiomboAI/cook}
}
```

</details>

---

<p align="center">
  <em>Let your model cook.</em><br><br>
  <sub><a href="https://miombo.com">Miombo AI</a> · <a href="https://miombo.com/cook/">Cook Web</a> · <a href="LICENSE">MIT License</a> © 2026 Miombo Inc.</sub>
</p>
