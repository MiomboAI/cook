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
      <img src="charts/cook-work-light.png" width="880" alt="Cook work benchmarks: #1 overall at 90.2% across 11 models, #1 on Terminal-Bench 2.0 at 88.5% across 12 models, and 86.6% vs 77.7% against official first-party vendor CLIs.">
    </picture>
  </a><br>
  <a href="docs/memory.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="charts/cook-memory-dark.png">
      <img src="charts/cook-memory-light.png" width="880" alt="Cook blinded 6-agent memory and dreaming benchmarks on DeepSeek Flash: #1 outright on BEAM 10M tokens at 67.4% (+15.2 pp over FreeHand), #1 outright on MemoryAgentBench Core 361 at 91.4%, and 5.2x dreaming lift on FrontierMemory v1.2 (68.9% vs 13.3%).">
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
- **Live FreeHand 5-suite verification (`deepseek-flash`):** `AutomationBench 1.5` (`30` tasks) complete (FreeHand `30/30` at `191.9s` vs Cook `28/30` at `103.8s`, 1.85× faster & 25% cheaper, McNemar `p=0.50`); `Terminal-Bench 4` (`63` core), `Terminal-Bench Science` (`70`), and `Agents' Last Exam` (`71` deterministic Docker tasks) running live, with `OSWorld 2.1` (`108` KVM) staged next.
- **Full tables, raw JSON & reproduction:** [docs/benchmarks.md](docs/benchmarks.md) · [docs/running-benchmarks.md](docs/running-benchmarks.md) · [docs/data/](docs/data/) · [miombo.com/cook/benchmarks/](https://miombo.com/cook/benchmarks/)

</details>

<details>
<summary>Dreaming, recall and what the scores measure</summary>

- **Blinded 6-agent verbatim recall (`deepseek-flash`, cross-model `k3.2-flash` judge, 0 leaks, `$0` ingest LLM tokens):**
  - **BEAM `10M` (`100q`):** Cook **#1 outright** at **`67.4%`** (`$1.14`, **`22.1s`** med — fastest) vs Pi `67.1%` (`25.3s`), Hermes `64.8%` (`68.9s`), OpenClaw `60.5%` (`60.5s`), OpenCode `59.1%` (`127.9s`), FreeHand `52.2%` (`$1.44`, `36.9s` — **Cook `+15.2 pp` & 21% cheaper**).
  - **LongMemEval-S (`500q`, 0-leak blinded):** Cook **`93.0%`** (`465/500`, `$1.04`, `5.6s` med) vs FreeHand `94.0%` (`470/500`, `$1.40`, `7.0s` med; McNemar `p=0.405`, inside Cook's own `12:12` A/A noise floor while `26%` cheaper and `33%` fewer input tokens).
  - **MemoryAgentBench Core (`361q`, 6/6 complete):** Cook **#1 outright** at **`91.4%`** (`0` err, `5.6s` med) vs Hermes `90.3%` (`59.6s`), OpenClaw `88.9%`, Pi `88.1%`, FreeHand `87.0%`, OpenCode `85.6%`.
  - **LoCoMo (`conv-26` standard `152q`):** Hermes `92.8%`, Cook `91.4%` (`$0.35`), OpenCode `91.4%`, FreeHand `90.8%`, Pi `89.5%`, OpenClaw `88.8%`.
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
