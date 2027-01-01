<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-lockup-dark.svg">
    <img src="assets/cook-lockup-light.svg" width="180" alt="Cook">
  </picture>
</p>

# Cook

A minimal **persistent agent** that lets the model cook.

Built for the models of tomorrow: models are getting smarter every release—they don't need handholding, modal popups, or bloated frameworks.

**Already use Antigravity, Claude Code, or Codex?**
You can run Cook **entirely on top of your existing coding CLI and subscription**. Keep chat and background workers on your signed-in CLI with paid API fallback off, and Cook adds **$0 in direct API charges** (your plan's normal limits apply).

Cook lives in Slack out of the box (or a local web board or terminal), keeps every conversation verbatim in plain files you can search months later, and lets you write front-ends or plugins in stdlib Python—no `pip` or build step.

**Prefer an API key?**
Cook's direct engine is a single **3.15 MiB** (`v0.6.3`) static Rust binary built around [the Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html) that less is more: two tools (`bash` and `view_image`), no approval popups, and no artificial self-blocking. You enforce the sandbox at the OS ([Security](docs/security.md) · [Containers](docs/container.md)).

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
      <img src="charts/cook-work-light.png" width="880" alt="Cook work benchmarks: historical 11-model 3-suite macro (90.2%), 12-model Terminal-Bench 2.0 (88.5%), 7-model 1st-party CLI TB2-16 comparison (86.6% vs 77.7%), and four completed DeepSeek Flash FreeHand suites.">
    </picture>
  </a><br>
  <a href="docs/memory.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="charts/cook-memory-dark.png">
      <img src="charts/cook-memory-light.png" width="880" alt="Cook v0.6.2 blinded 6-agent memory and dreaming benchmarks on DeepSeek Flash: BEAM 10M (70.0%), MemoryAgentBench Core 361 (93.4%), LongMemEval Sub100 (96.0%), and FrontierMemory v1.2 dreaming (68.9% vs 13.3%).">
    </picture>
  </a><br>
  <a href="docs/performance.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="charts/cook-runtime-dark.png">
      <img src="charts/cook-runtime-light.png" width="880" alt="Cook container runtime overhead across six persistent agents (10 verified trials): 3.8 MiB tree RAM, 0.06s 5-step loop, and 0.02s cold start.">
    </picture>
  </a>
</p>

<details>
<summary>Task scores, losses and setup failures</summary>

- **Historical `198`-cell fixed-model matrix (`11` models × `6` agents × `TB2-16`, `CRUST-18`, `Compile-15`):** Cook averages **`90.2%`** equal-suite macro (`89.6%` micro) vs FreeHand `0.1.3` `84.2%`, OpenCode `83.7%`, Hermes `83.7%`, OpenClaw `80.7%`, Pi `77.0%`. On 12-model `TB2-16` (`1,152` runs), Cook leads at **`88.5%`** (`+8.9 pp` over Hermes, task-clustered `p = 0.0117`) and leads 1st-party CLIs on `TB2-16` (`86.6%` vs `77.7%`, `p = 0.0156`). **Key caveats & reversals:** `CRUST-18` mixed two verifier/timeout setups (`360 s` vs `1,800 s`, incl. within Astra; clean rebuild underway); Hermes led `CRUST-18` (`85.4%` vs `81.8%`); excluding `2` missing-CA containers narrows the 11-model cube Cook–FreeHand gap to `+2.36 pp` (`p = 0.166`); on full `TB2-89` (`GPT-6.3 Astra`), Cook won `73/89` vs `61/89` (`16` FreeHand TLS crashes), while FreeHand edged the `70` connected pairs (`60/70` vs `58/70`) as Cook used `38%` less input.
- **FreeHand README suites on `deepseek-flash` (`4` complete — all pairwise accuracy diffs statistically inconclusive, `p ≥ 0.59`):** **`AutomationBench 1.5`** (`30` tasks, `6` agents): Cook `v0.6.3`, FreeHand `0.2.0`, and OpenCode tied `29/30` (`96.7%`, `p = 1.0`; Cook `1.80×` faster & `20.6%` cheaper vs FreeHand; Pi fastest `72.5 s`; OpenCode cheapest `$0.50`; prior `deepseek-reasoner` alias run served `deepseek-flash`: `27/28` vs `28/28` on symmetric clean exclusion); **`Agents' Last Exam`** (`71` tasks, `2` agents): raw Cook trailed **`60.55%` vs `62.66%`** (`p = 0.609`), narrowly led clean-68 (`61.57%` vs `61.01%`, `p = 0.885`) and DQ-71 (`60.55%` vs `58.43%`, `p = 0.591`) with `40%` less total input (`+23.7%` uncached) and `0/71` vs `3` flagged FreeHand cheats ([docs/benchmarks.md §3.2](docs/benchmarks.md#32-completed-agents-last-exam-71-deterministic-docker-tasks--142-trials--deepseek-flash)); **`Terminal-Bench 4`** (`63` core, `2` agents): Cook `24/59` (`40.68%`) vs FreeHand `21/59` (`35.59%`, `+5.08 pp`, `p = 0.648`; SSL-55 `23/55` vs `21/55`, `p = 0.815`; `−7.5%` total input, `+141.8%` uncached / `+$0.99` modeled cost; `0` cheats) ([docs/benchmarks.md §3.3](docs/benchmarks.md#33-completed-terminal-bench-4-63-core-docker-tasks--126-trials--deepseek-flash)); **`Terminal-Bench Science`** (`70` tasks, `2` agents): Cook `12/68` (`17.65%`) vs FreeHand `10/68` (`14.71%`, `+2.94 pp`, `p = 0.791`; `12/70` vs `10/70` raw; `v0.6.3` cohort `11/50` vs `9/50` with `0/50` streaming errors vs `6/18` on `v0.6.2`; Flash tariff `$13.90` vs `$14.31` [`−2.9%`]; `0/70` cheats) ([docs/benchmarks.md §3.4](docs/benchmarks.md#34-completed-terminal-bench-science-70-scientific-docker-tasks--140-trials--deepseek-flash)); `OSWorld 2.1` awaits gated HF assets.
- **Full tables, caveats, raw JSON & reproduction:** [docs/benchmarks.md](docs/benchmarks.md) · [docs/running-benchmarks.md](docs/running-benchmarks.md) · [docs/data/](docs/data/) · [miombo.com/cook/benchmarks/](https://miombo.com/cook/benchmarks/)

</details>

<details>
<summary>Dreaming, recall and what the scores measure</summary>

- **Blinded 6-agent verbatim recall (`Cook v0.6.2` on `deepseek-flash`, 0 leaks, `$0` ingest LLM tokens — `85.7%` 4-suite macro mean vs Hermes `83.9%` [exploratory `p ≈ 0.31`], Pi `82.3%`, OpenClaw `81.0%`, OpenCode `79.5%`, FreeHand `78.8%`; Hermes memory costs quarantined due to `cached > input` telemetry bug):**
  - **BEAM `10M` (`100q`):** Cook **`70.0%`** (`80/100` pass, `$1.04`, **`19.6 s`** med) vs Pi `67.1%` (`p = 0.313`), Hermes `64.8%`, OpenClaw `60.5%`, OpenCode `59.1%`, FreeHand `52.2%` (`$1.44`, `36.9 s`, 5-corpus `p = 0.0625`).
  - **MemoryAgentBench Core (`361q`, deterministic judges):** Cook **`93.4%`** (`337/361`, `0` err, **`4.3 s`** med, `$0.94`) vs Hermes `90.3%` (context-clustered `p = 0.172`), OpenClaw `88.9%`, Pi `88.1%`, FreeHand `87.0%` (`+6.4 pp`, context-clustered `p = 0.0049`), OpenCode `85.6%`.
  - **LongMemEval-S Sub100 (`100q`) & Full `500q`:** Cook leads 6-agent Sub100 at **`96.0%`** (`5.8 s`, `$0.22`) vs FreeHand `94.0%`, Pi `93.0%`, OpenClaw `93.0%`, Hermes `92.0%`, OpenCode `91.0%`. On full `500q`, **FreeHand leads numerically (`94.0%`, `$1.40`, `7.0 s`) vs Cook `v0.6.2` (`92.8%`, `$1.04`, `5.1 s`; exact McNemar `p = 0.345`, CI `[−3.27, +0.87] pp`)** while Cook spends `26%` less and reads `35%` fewer input tokens.
  - **LoCoMo (`conv-26`, `199q`, single conversation):** Hermes leads (`88.4%`, `46.4 s`); Cook **`83.4%`** (**`4.0 s`**, `$0.32`) ahead of OpenCode `82.4%`, FreeHand `81.9%`, OpenClaw `81.4%`, Pi `80.9%`.
- **FrontierMemory v1.2 (Dreaming · clean matched-prompt 3-gen protocol, `15` held-out tasks, `~$2.48` offline Flash consolidation cost):** Pure `deepseek-flash` `clean-v2` dreaming lifted strict passes from **`13.3%`** (`2/15` shared control) to **`68.9%`** mean (`10/15`, `10/15`, `11/15` — **`5.2×`**, individual exact `p = 0.0078, 0.0078, 0.0039`). Prior `clean-v1` notes tested on `kimi-k3.1-pro` moved `6.7% → 24.4%` (`p = 0.625/0.50/0.125`, `4` HTTP 401 trials).
- **Full tables, caveats, raw JSON & audit trail:** [docs/memory.md](docs/memory.md) · [docs/data/memory_blinded_deepseek_flash.json](docs/data/memory_blinded_deepseek_flash.json) · [arXiv:2610.29823](https://arxiv.org/abs/2610.29823) · [arXiv:2610.34073](https://arxiv.org/abs/2610.34073)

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

- **Docs:** [Benchmarks](docs/benchmarks.md) · [Running Benchmarks](docs/running-benchmarks.md) · [Memory](docs/memory.md) · [Performance](docs/performance.md) · [Design](docs/design.md) · [Architecture](ARCHITECTURE.md) · [Plugins](PLUGINS.md) · [Security](docs/security.md) · [Containers](docs/container.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md)
- **Research:** [Preprint v6 (PDF — erratum: LongMemEval-S section superseded by 0-leak blinded runs; v7 in preparation)](paper/cook_paper.pdf) · [Interactive Explorer](https://miombo.com/cook/benchmarks/) · [License (MIT)](LICENSE)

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
