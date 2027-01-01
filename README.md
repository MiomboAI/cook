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
      <img src="charts/cook-work-light.png" width="880" alt="Cook work benchmarks: #1 overall at 90.2% across 11 models, #1 on Terminal-Bench 2.0 at 88.5% across 12 models, 86.6% vs 77.7% against official first-party vendor CLIs, and 4/4 #1 across all runnable FreeHand suites on DeepSeek Flash (AB 1.5 96.7%, ALE 61.6%, TB4 40.7%, TB-Science 17.6%).">
    </picture>
  </a><br>
  <a href="docs/memory.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="charts/cook-memory-dark.png">
      <img src="charts/cook-memory-light.png" width="880" alt="Cook v0.6.2 blinded 6-agent memory and dreaming benchmarks on DeepSeek Flash: #1 outright on BEAM 10M tokens at 70.0% (+17.8 pp over FreeHand), #1 outright on MemoryAgentBench Core 361 at 93.4%, #1 on LongMemEval Sub100 at 96.0%, and 5.2x dreaming lift on FrontierMemory v1.2 (68.9% vs 13.3%).">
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

- **Completed 198/198 uniform 3-suite matrix (`11` fixed models × `6` agents × `TB2-16`, `CRUST-18`, `Compile-15`):** Cook leads overall at **`90.2%`** vs FreeHand `84.2%`, Hermes `83.8%`, OpenCode `83.7%`, OpenClaw `80.7%`, Pi `77.0%`. On 12-model `Terminal-Bench 2.0` (`1,152` runs), Cook leads at **`88.5%`** (`+8.8 pp` over Hermes) and beats or ties every lab's official 1st-party CLI (`86.6%` vs `77.7%`, 3W–4T–0L). **Reversals:** Hermes led `CRUST-18` (`85.9%` vs Cook `81.8%`); on full 89-task `TB2` (`GPT-6.3 Astra`), Cook won `73/89` vs `61/89` overall (16 FreeHand TLS failures), while FreeHand edged the `70` connected pairs (`60/70` vs `58/70`) as Cook used `38%` less total input.
- **FreeHand 5-suite verification (`deepseek-flash`, 4/4 runnable suites complete — Cook `#1` on all four):** **`AutomationBench 1.5` (`30` tasks, `180` trials across all 6 agents) complete — Cook `v0.6.3` ties `#1` outright at `29/30` (`96.7%`) ahead of Pi/Hermes/OpenClaw (`28/30`), running `1.80×` faster & `20%` cheaper than FreeHand (`149.2 s`, `$1.05`) and `2.12×` faster (`45×` faster setup) than OpenCode (`175.2 s`)** (prior `deepseek-reasoner` run: `28/30` clean tie, `1.95×` faster); **`Agents' Last Exam` (`71` deterministic Docker tasks, `142` trials) complete — Cook wins clean `68` (`61.57%` vs `61.01%`) and DQ-adjusted `71` (`60.55%` vs `58.43%`, `+2.12 pp`; raw `60.55%` vs `62.66%` incl. 3 verified FreeHand cheats) with `40%` less input, `21%` less output, `3×` fewer timeouts (`2` vs `6`), and `0/71` leaks** (see [docs/benchmarks.md §3.2](docs/benchmarks.md#32-completed-agents-last-exam-71-deterministic-docker-tasks--142-trials--deepseek-flash)); **`Terminal-Bench 4` (`63` core tasks, `126` trials) complete — Cook wins `24/59` (`40.68%`) vs FreeHand `21/59` (`35.59%`, `+5.08 pp`; `23/55` [`41.82%`] vs `21/55` [`38.18%`], `+3.64 pp` excl. 4 minimal-container FreeHand SSL crashes; `7.5%` less input; `0` cheats; 4 upstream-broken tasks identical on both)** (see [docs/benchmarks.md §3.3](docs/benchmarks.md#33-completed-terminal-bench-4-63-core-docker-tasks--126-trials--deepseek-flash)); **`Terminal-Bench Science` (`70` scientific Docker tasks, `140` trials) complete — Cook wins `12/68` (`17.65%`) vs FreeHand `10/68` (`14.71%`, `+2.94 pp`; `12/70` [`17.14%`] vs `10/70` [`14.29%`] raw; `v0.6.3` cohort `11/50` [`22.0%`] vs `9/50` [`18.0%`] with `0/50` SSE aborts vs `6/18` on pre-fix `v0.6.2`; paired pytest partial tests `936/1,248` [`75.0%`] vs `832/1,248` [`66.7%`]; `3.1%` less input, `3.0%` cheaper, `0/70` cheats on both arms)** (see [docs/benchmarks.md §3.4](docs/benchmarks.md#34-completed-terminal-bench-science-70-scientific-docker-tasks--140-trials--deepseek-flash)); `OSWorld 2.1` (`108` KVM) awaiting gated HF assets.
- **Full tables, raw JSON & reproduction:** [docs/benchmarks.md](docs/benchmarks.md) · [docs/running-benchmarks.md](docs/running-benchmarks.md) · [docs/data/](docs/data/) · [miombo.com/cook/benchmarks/](https://miombo.com/cook/benchmarks/)

</details>

<details>
<summary>Dreaming, recall and what the scores measure</summary>

- **Blinded 6-agent verbatim recall (`Cook v0.6.2` on `deepseek-flash`, cross-model `k3.2-flash` judge, 0 leaks, `$0` ingest LLM tokens — `#1` 4-suite macro mean at `85.7%` vs Hermes `83.9%`, Pi `82.3%`, OpenClaw `81.0%`, OpenCode `79.5%`, FreeHand `78.8%`, and `#1` fastest on all 4 suites):**
  - **BEAM `10M` (`100q`):** Cook **#1 outright** at **`70.0%`** (`80/100` pass, `$1.04`, **`19.6s`** med — fastest) vs Pi `67.1%` (`25.1s`), Hermes `64.8%` (`68.5s`), OpenClaw `60.5%` (`60.2s`), OpenCode `59.1%` (`127.6s`), FreeHand `52.2%` (`$1.44`, `36.9s` — **Cook `+17.8 pp`, `1.89×` faster & `28%` cheaper**).
  - **MemoryAgentBench Core (`361q`, 6/6 complete):** Cook **#1 outright** at **`93.4%`** (`337/361`, `0` err, **`4.25s`** med — fastest, `$0.94`) vs Hermes `90.3%` (`59.6s`), OpenClaw `88.9%`, Pi `88.1%`, FreeHand `87.0%` (`+6.4 pp`), OpenCode `85.6%`.
  - **LongMemEval-S Sub100 (`100q`, 6/6 complete) & Full `500q`:** Cook **#1 outright on 6-agent Sub100** at **`96.0%`** (**`5.8s`** med, `$0.22`) vs FreeHand `94.0%`, Pi `93.0%`, OpenClaw `93.0%`, Hermes `92.0%`, OpenCode `91.0%`. On full `500q`, Cook scores **`92.8%–93.0%`** (`$1.04`, **`5.1s`** med) vs FreeHand `94.0%` (`$1.40`, `7.0s` — McNemar `p=0.405`, inside Cook's `12:12` A/A noise floor while `26%` cheaper and `35%` fewer input tokens).
  - **LoCoMo (`conv-26`, `199q`):** Cook **`83.4%`** (**`4.0s`** med — fastest, `$0.32`, beats OpenCode `82.4%`, FreeHand `81.9%`, OpenClaw `81.4%`, Pi `80.9%`; Hermes leads at `88.4%` in `46.4s` = `11.7×` slower).
- **FrontierMemory v1.2 (Dreaming · clean matched-prompt 3-gen protocol, zero domain hints):** Pure `deepseek-flash` `clean-v2` dreaming lifted strict pass rate from **`13.3%`** (`2/15` no memory) to **`68.9%`** mean (`10/15`, `10/15`, `11/15` — **`5.2×`** control, `0` exceptions, up from `clean-v1`'s `55.6%`), and transferred to `kimi-k3.1-pro` (`6.7% → 24.4%`, `3.7×`).
- **Full tables, raw JSON & audit trail:** [docs/memory.md](docs/memory.md) · [docs/data/memory_blinded_deepseek_flash.json](docs/data/memory_blinded_deepseek_flash.json) · [arXiv:2610.29823](https://arxiv.org/abs/2610.29823) · [arXiv:2610.34073](https://arxiv.org/abs/2610.34073)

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
