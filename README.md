<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-lockup-dark.svg">
    <img src="assets/cook-lockup-light.svg" width="180" alt="Cook">
  </picture>
</p>

# Cook

Cook is a minimal **persistent agent**—like OpenClaw, Hermes Agent, or FreeHand—that can pick up where you left off.

**Already use Antigravity, Claude Code, or Codex?**
You can run Cook **entirely on top of your existing coding CLI and subscription**. Keep chat and background workers on your signed-in CLI with paid API fallback off, and Cook adds **$0 in direct API charges** (your plan's normal limits apply).

Cook lives in Slack out of the box (or a local web board or terminal), keeps every conversation verbatim in plain files you can search months later, and lets you write front-ends or plugins in stdlib Python—no `pip` or build step.

**Prefer an API key?**
Cook's direct engine is a single **3.16 MiB** static Rust binary built around [the Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html) that less is more: two tools (`bash` and `view_image`), no approval popups, and no artificial self-blocking. You enforce the sandbox at the OS ([Security](docs/security.md) · [Containers](docs/container.md)).

## Get started

Give your coding CLI this request:

```text
Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md
Help me set up Cook with this signed-in CLI and my subscription.
Use it for chat and any workers. Leave paid API fallback off.
Show me how to start a conversation.
```

[Setup guide](INSTALL.md) · [Run in a container](docs/container.md) · [Website](https://miombo.com/cook/)

## Benchmarks

<p align="center">
  <a href="docs/benchmarks.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="charts/cook-work-dark.png">
      <img src="charts/cook-work-light.png" width="880" alt="Five work benchmarks from FreeHand's README across six persistent agents (public task scope, historical FreeHand scope, and live verification status).">
    </picture>
  </a><br>
  <a href="docs/memory.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="charts/cook-memory-dark.png">
      <img src="charts/cook-memory-light.png" width="880" alt="FrontierMemory v1.2 dreaming results (3/15 no memory to 11/15 k=1 and 31/45 k=3 on local DeepSeek V4 Pro screen) and four verbatim recall benchmarks (BEAM 10M, MemoryAgentBench Core, LoCoMo, and LongMemEval-S blinding rerun).">
    </picture>
  </a><br>
  <a href="docs/performance.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="charts/cook-runtime-dark.png">
      <img src="charts/cook-runtime-light.png" width="880" alt="Nonce-verified local container runtime overhead across six persistent agents (10 trials each): Cook v0.6.1 23.8 ms ping, 60.0 ms 5-step loop, 2.94 MiB single / 3.83 MiB tree RAM.">
    </picture>
  </a>
</p>

<details>
<summary>Task scores, losses and setup failures</summary>

- **Five FreeHand README suites (active 6-agent sweep):** `Terminal-Bench 4` (`66` tasks), `Terminal-Bench Science` (`70` tasks), `Agents' Last Exam` (`99` Docker tasks), `OSWorld 2.1` (`108` Ubuntu KVM tasks), and `AutomationBench` (`30` public `1.5.0.1` tasks) against `FreeHand 0.2.0`, `Pi 1.12.0`, `Hermes v1.1.1`, `OpenCode 1.19.6`, and `OpenClaw 2026.12.21`. Rows update directly from verified ledgers as each suite finishes.
- **Completed historical 3-suite matrix (`10` shared models, `490` tasks/agent):** Cook `90.5%` vs OpenCode `85.2%`, FreeHand `0.1.3` `84.2%`, Hermes `83.7%`, OpenClaw `82.1%`, Pi `79.2%`. **Reversals:** Hermes led `CRUST-18` (`85.6%` vs Cook `82.8%`); on full 89-task `TB2` (`GPT-6.3 Astra`), Cook won `73/89` vs `61/89` overall (16 FreeHand TLS failures), while FreeHand edged the `70` pairs where both reported input (`60/70` vs `58/70`) as Cook used `38%` less total input.
- **Full tables & interactive explorer:** [docs/benchmarks.md](docs/benchmarks.md) · [miombo.com/cook/benchmarks/](https://miombo.com/cook/benchmarks/)

</details>

<details>
<summary>Dreaming, recall and what the scores measure</summary>

- **FrontierMemory v1.2 (Dreaming · `800` trajectories -> `15` tasks):** Local DeepSeek V4 Pro screen moved strict pass rate (`reward ≥ 1.0`) from `3/15` (`20.0%`, `25.6%` partial) to `11/15` (`73.3%`) on `k=1` and `31/45` (`68.9%`) across `3` tries reading the same `148 KB` markdown folder (`10/15` transferred to `Kimi K3.1 Pro low`). *Disclosure:* treated base prompts included one extra line vs control and `3/15` APEX tasks used local DeepSeek grading; a matched-prompt control and 3 independent generations are queued before external leaderboard comparison.
- **Verbatim recall (`$0` ingest LLM tokens · `events.jsonl` + SQLite FTS5):**
  - **BEAM `10M` (`100q`, `5` chats, 6 agents on `GPT-6 Luna`):** Cook `66.1%` (`76/100` pass, `0` overflows) vs Hermes `64.0%`, FreeHand `62.1%`, OpenClaw `61.9%`, OpenCode `58.3%`, Pi `55.9%`. Across BEAM 4-scale (`400q`), Cook (`$1.10`) vs single-ingest Vector RAG (`$1.82`) predicts a cost crossover near `~38` queries/corpus.
  - **MemoryAgentBench Core (`361q`, `GPT-6 Luna`):** Cook `84.5%` (`$0.36`) vs Full Context `71.5%`, Vector RAG `56.0%` (`$0.27`), BM25 `46.5%`.
  - **LoCoMo Standard (`1,540q`, `GPT-6 Luna`):** Full Context `85.3%` (`$4.94`) leads Cook `81.8%` (`$1.43`) when histories fit in context; on `446` adversarial questions, BM25 (`84.8%`) leads Cook (`67.5%`).
  - **LongMemEval-S (`500q`):** Pre-blinding scores (`99.0%` / `94.4%` / `91.0%`) were withdrawn after auditing a session-ID leak in the cached loader; 0-leak blinded 6-agent sweeps are running.
- **Full tables & audit trail:** [docs/memory.md](docs/memory.md) · [arXiv:2610.29823](https://arxiv.org/abs/2610.29823) · [arXiv:2610.34073](https://arxiv.org/abs/2610.34073)

</details>

<details>
<summary>Runtime measurements and how to repeat them</summary>

Measured inside isolated `ubuntu:22.04` containers against a `0 ms` localhost streaming SSE mock (`10/10` nonce-verified trials per workload per agent; timer stopped before RSS sampler join; direct headless CLI engine only — excludes remote model latency and optional Python daemons / external CLI workers):

| Agent | Disk | 1-Turn Ping (IQR) | 5-Step Loop (IQR) | Single RAM | Tree RAM | Wire 1 / Total | Sockets |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **Cook `v0.6.1`** | **3.16 MiB** | **23.8 ms** `[22.1, 26.9]` | **60.0 ms** `[51.2, 64.1]` | **2.94 MiB** | **3.83 MiB** | **1.4 / 12.3 KB** | **1** |
| FreeHand `0.2.0` | 4.35 MiB\* | 196 ms `[183, 218]` | 346 ms `[321, 605]` | 33.5 MiB | 36.7 MiB | 2.0 / 18.1 KB | 6 |
| Pi `1.12.0` | 289 MiB | 516 ms `[506, 538]` | 705 ms `[668, 736]` | 131 MiB | 131 MiB | 5.4 / 36.4 KB | 1 |
| Hermes `v1.1.1` | 3,394 MiB | 7.03 s `[6.66, 7.28]` | 8.17 s `[7.93, 8.41]` | 203 MiB | 316 MiB | 37.2 / 227 KB | 2 |
| OpenCode `1.19.6` | 531 MiB | 3.20 s `[3.02, 3.61]` | 4.36 s `[3.98, 5.08]` | 648 MiB | 657 MiB | 30.7 / 190 KB | 1 |
| OpenClaw `2026.12.21` | 755 MiB | 16.19 s `[15.13, 17.13]` | 16.52 s `[15.53, 17.51]` | 1,343 MiB | 1,526 MiB | 38.1 / 232 KB | 1 |

<sub>\*FreeHand disk excludes system Python 3.10 (`~23 MiB`). Reproduce locally for `$0`: `python3 eval/bench_container_6agents.py --trials 10 --out /tmp/bench.json`.</sub>

[Full distributions & methodology](docs/performance.md) · [Verified JSON (2026-12-27)](docs/data/container_perf_6agents_verified_2026-12-27.json)

</details>

<details>
<summary>Direct install, Slack, Python plugins, paper &amp; citation</summary>

Install the SHA-256 verified Rust binary directly (Linux `x86_64` static musl or macOS Apple Silicon):

```sh
curl -fsSL https://raw.githubusercontent.com/MiomboAI/cook/main/install.sh | sh
```

Or build from source:

```sh
git clone https://github.com/MiomboAI/cook.git && cd cook
cargo build --release && ./target/release/cook selftest
```

- **Docs:** [Design](docs/design.md) · [Architecture](ARCHITECTURE.md) · [Plugins](PLUGINS.md) · [Security](docs/security.md) · [Containers](docs/container.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md)
- **Research:** [Preprint v6 (PDF)](paper/cook_paper.pdf) · [Interactive Explorer](https://miombo.com/cook/benchmarks/) · [License (MIT)](LICENSE)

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
  <sub><a href="https://miombo.com">Miombo AI</a> · <a href="https://miombo.com/cook/">miombo.com/cook</a> · <a href="LICENSE">MIT License</a> © 2026 Miombo Inc.</sub>
</p>
