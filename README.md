<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-lockup-dark.svg">
    <img src="assets/cook-lockup-light.svg" width="200" alt="Cook">
  </picture>
</p>

<p align="center">
  <strong>Small tools for smarter models.</strong><br>
  A minimal persistent agent in Rust.
</p>

<p align="center">
  <a href="https://github.com/MiomboAI/cook/releases/tag/v0.6.1"><img src="https://img.shields.io/badge/release-v0.6.1-08634E?style=flat-square" alt="v0.6.1"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-193536?style=flat-square" alt="MIT License"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/Rust-3.2%20MiB-963E24?style=flat-square" alt="Rust 3.2 MiB"></a>
</p>

<p align="center">
  <a href="#install">Install</a> &nbsp;·&nbsp;
  <a href="#benchmarks">Benchmarks</a> &nbsp;·&nbsp;
  <a href="docs/security.md">Security</a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/">Website</a>
</p>

---

Cook is a **persistent agent**—like OpenClaw, Hermes Agent, or FreeHand—built around [the Bitter Lesson](https://arxiv.org/abs/2612.02442) that less is more.

Modern models already plan well and know how to use a shell. Cook gets out of their way: one 3.2 MiB static Rust binary, two tools (`bash` and `view_image`), plain verbatim files for memory, and zero-dependency Python plugins for everything else.

> Cook gives the model room to work without approval popups or artificial refusals. **You set the OS boundary**—run it in Docker, `bwrap`, a microVM, or a dedicated account ([Security](docs/security.md) · [Containers](docs/container.md)).

### Three ideas

- **It stays with you.** Works in Slack out of the box over Socket Mode (threads, buttons, file uploads, live worker cards—no webhook server). Hands long coding jobs to detached workers using the CLI subscriptions you already pay for (Claude Code, Codex, Kimi Code, Muse, Grok, Antigravity, Pi).
- **It stays small.** One 3.2 MiB static Rust binary (`5` crates, embedded TLS roots), ~3 MiB RAM, and `0.00%` idle CPU—so dozens of isolated agents fit on modest hardware.
- **Make it yours.** Front-ends, memory helpers, and engines are plain Python 3 stdlib scripts over `0600` JSON file spools (zero `pip` installs). Every conversation stays readable in `events.jsonl`, threads fork at any turn, and `cook boot` rolls back automatically on crash.

<details>
<summary>See a Slack thread, architecture sketch &amp; comparison</summary>

```text
You (#infra):     @cook Nightly build broke on arm64 — can you track it down?
Cook (thread):    Spawning Claude Code worker on repo/arm64-fix...
                  [worker done · 4m 12s · 3 files edited · cargo test green · PR #418]

You (next week):  @cook What exact flag fixed that arm64 build last Tuesday?
Cook (thread):    From events.jsonl (2026-12-20): RUSTFLAGS="-C target-feature=+crt-static".
```

```text
  Slack · CLI · Board · Your frontend     (Python 3 stdlib or any language)
                   │  atomic 0600 JSON file spools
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
| 10–30 custom tools & wrappers | `bash` and `view_image` |
| Heavy Node / Python daemon (`130–1,400+ MiB`) | Single `3.2 MiB` static Rust binary (`~3 MiB` RAM) |
| Approval popups & rigid prompt guardrails | Full shell room inside your OS boundary |
| Vector DB + background LLM summarizers | Verbatim `events.jsonl` + SQLite FTS5 (`$0` ingest) |

</details>

## Install

Hand the agent-first runbook to your current coding tool:

```text
Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md
and set up Cook for me on this machine.
```

Or install the SHA-256 verified binary directly:

```sh
curl -fsSL https://raw.githubusercontent.com/MiomboAI/cook/main/install.sh | sh
```

<details>
<summary>Run in Docker or build from source</summary>

```sh
docker run --rm -it -v "$(pwd)":/work -w /work \
  -e OPENAI_API_KEY="$OPENAI_API_KEY" \
  ubuntu:22.04 /usr/local/bin/cook turn openai
```

```sh
git clone https://github.com/MiomboAI/cook.git && cd cook
cargo build --release && ./target/release/cook selftest
```

See [docs/container.md](docs/container.md) and [INSTALL.md](INSTALL.md).

</details>

## Benchmarks

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-benchmarks-3suite-dark.png">
    <img src="charts/cook-benchmarks-3suite-light.png" width="880" alt="Three-suite task reliability across 10 shared models and 6 agents: Cook 90.5% average, OpenCode 85.2%, FreeHand 84.2%, Hermes 83.7% (CRUST-18 best 85.6%), OpenClaw 82.1%, Pi 79.2%.">
  </picture>
</p>

<details>
<summary>Full benchmark tables, reversals &amp; methodology</summary>

- **10-model 3-suite average (`490` tasks/agent):** Cook `90.5%` vs OpenCode `85.2%`, FreeHand `0.1.3` `84.2%`, Hermes `83.7%`, OpenClaw `82.1%`, Pi `79.2%`.
- **Reversals & sensitivity:** Hermes led CRUST-18 (`85.6%` vs Cook `82.8%`). Cook and FreeHand tied `100.0%` on Compile-15. Granting FreeHand `20/20` on two bare-TLS TB2 containers still leaves Cook `+2.1 pp` ahead (`90.5%` vs `88.4%`; connected TB2-16: `+8.8 pp`, 95% task-clustered CI `[+2.1, +16.2] pp`). On full 89-task TB2 (`GPT-6.3 Astra`), Cook finished `73/89` vs `61/89` overall while FreeHand edged the `70` connected pairs `60/70` vs `58/70` as Cook used `38%` less total input.
- **Full tables, 12-model TB2, official vendor CLIs & Apex-12:** [docs/benchmarks.md](docs/benchmarks.md) · [Interactive 2D/3D Explorer](https://miombo.com/cook/benchmarks/)

</details>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-performance-overhead-dark.png">
    <img src="charts/cook-performance-overhead-light.png" width="880" alt="Runtime overhead across 6 current releases inside Ubuntu 22.04 containers: Cook v0.6.1 3.04 MiB RAM and 57.1 ms 5-step loop vs FreeHand 0.2.0 33.7 MiB / 272 ms, Pi 1.12.0 132 MiB / 605 ms, OpenCode 1.19.6 652 MiB / 3.90 s, Hermes v1.1.1 205 MiB / 7.50 s, and OpenClaw 2026.12.21 1,360 MiB / 15.63 s.">
  </picture>
</p>

<details>
<summary>Full 6-agent runtime metrics &amp; $0 reproduction script</summary>

All six current releases were measured together inside isolated `ubuntu:22.04` containers against a `0 ms` localhost streaming SSE mock (median of 3 warm runs; `3.04 MiB` proc RSS / `3.79 MiB` tree RSS / `1.4 KB` turn-1 wire / `1` persistent TCP socket for Cook `v0.6.1`).

- **Reproduce locally (`$0`):** `python3 eval/bench_container_6agents.py --trials 3 --out /tmp/bench.json`
- **Full table & raw JSON:** [docs/performance.md](docs/performance.md) · [container_perf_6agents_2026-12-27.json](docs/data/container_perf_6agents_2026-12-27.json)

</details>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-memory-benchmarks-dark.png">
    <img src="charts/cook-memory-benchmarks-light.png" width="880" alt="Fixed-model GPT-6 Luna memory benchmarks across 6 agents on LongMemEval-S and BEAM 10M tokens, plus separate Cook frontier scaling to 99.0% on Claude Opus 5.6 and 94.4% on GPT-6.3 Astra.">
  </picture>
</p>

<details>
<summary>Full 13,760-trial memory benchmarks &amp; citations</summary>

Cook stores every turn verbatim in `events.jsonl` (`$0` ingest LLM tokens) and searches it on demand with SQLite FTS5—avoiding lossy ingest summarization ([arXiv:2610.29823](https://arxiv.org/abs/2610.29823), [arXiv:2610.34073](https://arxiv.org/abs/2610.34073)).

- **Fixed-model 6-agent comparison (`GPT-6 Luna`):** Cook tied Hermes on LongMemEval-S (`91.0%`) at `17.6×` faster median latency (`3.4 s` vs `60.2 s`) and scored highest on BEAM `10M` tokens (`66.1%` rubric / `76/100` passing, `0` overflows).
- **Zero-code frontier scaling (Full-500 LongMemEval-S):** `99.0%` (`495/500`) on Claude Opus 5.6 and `94.4%` (`472/500`) on GPT-6.3 Astra.
- **Full tables across all 4 suites:** [docs/memory.md](docs/memory.md)

</details>

---

<p align="center">
  <a href="docs/design.md">Design</a> ·
  <a href="ARCHITECTURE.md">Architecture</a> ·
  <a href="PLUGINS.md">Plugins</a> ·
  <a href="docs/security.md">Security</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="CONTRIBUTING.md">Contributing</a> ·
  <a href="paper/cook_paper.pdf">Paper v6 (PDF)</a>
</p>

<details>
<summary>Citation (BibTeX)</summary>

```bibtex
@misc{miombo2026cook,
  title  = {The Cost of Letting the Model Cook: Minimal Persistent Agent Harnesses for Frontier Models},
  author = {Miombo AI},
  year   = {2026},
  url    = {https://github.com/MiomboAI/cook}
}
```

</details>

<p align="center">
  <br><em>Let your model cook.</em><br><br>
  <sub><a href="https://miombo.com">Miombo AI</a> · <a href="https://miombo.com/cook/">Cook Web</a> · <a href="LICENSE">MIT License</a> © 2026 Miombo Inc.</sub>
</p>
