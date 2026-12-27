[← Back to README](../README.md) · Previous: [Design & Ethos](design.md) · Next: [Memory Benchmarks →](memory.md)

# Official Container Benchmarks

**TL;DR:** Across **12 frontier and open model families** and **6 leading persistent and coding agents** (`1,152` uniform Terminal-Bench 2.0 Docker trials, `112` paired tasks against every lab's official first-party CLI, `432` offline zero-judge Miombo Apex-12 trials, and `192/198` verified cells across the 3-suite uniform cube), Cook—our persistent Rust agent—finishes **#1** on pass rate, reliability, and footprint (**3.2 MiB** static Rust binary · **3.84 MiB RAM**). Interactive 2D/3D explorer: [miombo.com/cook/#harness-compare](https://miombo.com/cook/#harness-compare).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-benchmarks-3suite-dark.png">
    <img src="../charts/cook-benchmarks-3suite-light.png" width="840" alt="Cook 3-suite task reliability across 10 shared models and 6 persistent & coding agents: Cook 90.5% macro avg (88.8% TB2-16, 82.8% CRUST-18, 100.0% Compile-15), OpenCode 85.2%, FreeHand 84.2%, Hermes 83.7% (CRUST-18 best 85.6%), OpenClaw 82.1%, Pi 79.2%.">
  </picture>
</p>

## 1. Three-Suite Common Cohort (`10` Shared Models · `490` Tasks / Agent)

Across all ten models where every agent has verified full-suite coverage (`GPT-6.3 Astra`, `Claude Opus 5.6`, `Muse Wonder`, `GPT-6.2 Sol`, `DeepSeek V4.1`, `Kimi K3.1 Pro`, `Qwen 4 Max`, `Mistral Large 4`, `Kimi K3.2 Flash`, `GPT-6 Luna`), equal weight per suite:

| Agent | TB2-16 (`160`) | CRUST-18 (`180`) | Compile-15 (`150`) | 3-Suite Macro Avg |
| :--- | ---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **88.8%** (`142/160`) | 82.8% (`149/180`) | **100.0%** (`150/150`) | **90.5%** |
| OpenCode | 78.8% (`126/160`) | 78.9% (`142/180`) | 98.0% (`147/150`) | 85.2% |
| FreeHand (`0.1.3`) | 68.8% (`110/160`) | 83.9% (`151/180`) | **100.0%** (`150/150`) | 84.2% |
| Hermes | 78.8% (`126/160`) | **85.6%** (`154/180`) | 86.7% (`130/150`) | 83.7% |
| OpenClaw | 78.1% (`125/160`) | 82.2% (`148/180`) | 86.0% (`129/150`) | 82.1% |
| Pi | 79.4% (`127/160`) | 72.2% (`130/180`) | 86.0% (`129/150`) | 79.2% |

### Reversals, Connected-Pair Sensitivity & Task-Clustered CIs

Following the task-clustered paired methodology in [Freehand Appendix G](https://arxiv.org/abs/2612.02442) (clustering on unique tasks rather than treating repeated models as independent tasks):

- **Where peers lead:** Hermes led `CRUST-18` (`85.6%` vs FreeHand `83.9%` vs Cook `82.8%`). Cook and FreeHand tied at `100.0%` on `Compile-15`. All of Cook's 3-suite macro lead over FreeHand (`+6.3 pp`) comes from `TB2-16` (`+20.0 pp`).
- **Environment-failure sensitivity bound:** On `TB2-16`, FreeHand `0.1.3` failed immediately on two minimal Docker images lacking OS CA roots (`polyglot-rust-c`, `write-compressor`), whereas Cook embeds `webpki-roots` statically (`0` TLS errors). Even granting FreeHand `20/20` passes on those two images across all ten models, Cook retains a **`+2.1 pp`** 3-suite macro lead (`90.5%` vs `88.4%`).
- **Task-clustered TB2-16 paired inference (`10` interleaved models):**
  - All `16` task clusters: Cook − FreeHand = **`+19.4 pp`**, 95% task-clustered bootstrap CI **`[+6.3, +36.3] pp`**, exact task-level permutation `p = 0.0156`.
  - Connected `14` task clusters (excluding both missing-CA containers from both arms): Cook − FreeHand = **`+8.8 pp`**, 95% task-clustered bootstrap CI **`[+2.1, +16.2] pp`**, exact task-level permutation `p = 0.0625` (`17` Cook-only wins vs `5` FreeHand-only wins).
- **Full 89-task TB2 (`GPT-6.3 Astra`) reversal disclosure:** On all `89` assignments, Cook beat FreeHand `0.1.3` `73/89` vs `61/89` (`p = 0.0118`, with `16` FreeHand TLS crashes and `3` upstream policy blocks). On the `70` connected pairs where both reached the API, **FreeHand edged Cook `60/70` (`85.7%`) vs `58/70` (`82.9%`)** (`p = 0.625`), while Cook used **`38.0%` less total input** (`p = 2.2e-9`) and **`24.3%` less uncached input** (`p = 4.1e-10`).
- **Scope note vs FreeHand's paper (`arXiv:2612.02442`):** FreeHand's README header averages five different suites (`Terminal-Bench 4`, `Terminal-Bench Science`, `Agents' Last Exam`, `OSWorld 2.1`, `AutomationBench`) across `GPT-6-astra` and `Claude Opus 5.5` (and shipped `v0.2.0` on Dec 26). We have **not** yet run those five suites; a preregistered `63`-task **Terminal-Bench 4** Cook vs FreeHand `0.2.0` replication is planned as a separate follow-up release under matched commits, endpoints, and task-clustered reporting.

## 2. Terminal-Bench 2.0 · 12-Model × 6-Agent Matrix (`1,152` Trials)

Identical 16-task Terminal-Bench 2.0 Docker split across `12` fixed models (`GPT-6.3 Astra`, `Gemini 4 Neon`, `Claude Opus 5.6`, `GPT-6.2 Sol`, `Muse Wonder`, `DeepSeek V4.1`, `Kimi K3.1 Pro`, `Qwen 4 Max`, `GLM 5.4`, `Mistral Large 4`, `Kimi K3.2 Flash`, `GPT-6 Luna`):

| Harness | Aggregate Solved | Pass Rate | Margin vs Cook | Idle RAM |
| :--- | :---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **170/192** | **88.5%** | — | **3.84 MiB** |
| Hermes | 153/192 | 79.7% | −8.8 pp (−17) | 138 MiB |
| OpenClaw | 151/192 | 78.6% | −9.9 pp (−19) | 1,465 MiB |
| Pi | 150/192 | 78.1% | −10.4 pp (−20) | 175 MiB |
| OpenCode | 148/192 | 77.1% | −11.4 pp (−22) | 638 MiB |
| FreeHand | 132/192 | 68.8% | −19.7 pp (−38) | 25.3 MiB |

- **Per-model placement:** `6` outright wins, `3` shared firsts, `3` lower.

## 3. Cook vs Official 1st-Party Vendor CLIs (`7` Models · `112` Paired Tasks)

Head-to-head on identical Terminal-Bench 2.0 containers against each lab's own official CLI running its own model:

| Model | Official 1st-Party CLI | Cook v0.6.1 | Vendor CLI | Delta |
| :--- | :--- | :---: | :---: | :---: |
| **GPT-6.3 Astra** | OpenAI `Codex CLI` | **13/16 (81.2%)** | 10/16 (62.5%) | **+3** |
| **Gemini 4 Neon** | Google `Antigravity CLI` | **14/16 (87.5%)** | 14/16 (87.5%) | Tie |
| **Claude Opus 5.6** | Anthropic `Claude Code` | **15/16 (93.8%)** | 15/16 (93.8%) | Tie |
| **GPT-6.2 Sol** | OpenAI `Codex CLI` | **13/16 (81.2%)** | 13/16 (81.2%) | Tie |
| **Kimi K3.2 Flash** | Moonshot `Kimi Code CLI` | **15/16 (93.8%)** | 15/16 (93.8%) | Tie |
| **Kimi K3.1 Pro** | Moonshot `Kimi Code CLI` | **15/16 (93.8%)** | 13/16 (81.2%) | **+2** |
| **GPT-6 Luna** | OpenAI `Codex CLI` | **12/16 (75.0%)** | 7/16 (43.8%) | **+5** |
| **Total (`7` Models)** | **All 1st-Party CLIs** | **97/112 (86.6%)** | **87/112 (77.7%)** | **+10 (+8.9 pp, 3W–4T–0L)** |

## 4. Miombo Apex-12 v3 (`6` Models × `6` Harnesses · `432` Offline Trials)

Uncontaminated zero-judge frontier stress test (`4` prose/legal/spec judgment tasks + `8` C11/compiler/SAT/storage engineering tasks) across `GPT-6.3 Astra`, `Claude Opus 5.6`, `Gemini 4 Neon`, `GPT-6.2 Sol`, `DeepSeek V4.1`, and `GPT-6 Luna` ([full methodology](https://miombo.com/benchmarks/apex-12/)):

| Harness | Solved (`6` Models) | Pass Rate | Timeouts |
| :--- | :---: | ---: | :---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **52/72** | **72.2%** | **1** |
| FreeHand | 50/72 | 69.4% | 13 |
| Hermes | 49/72 | 68.1% | 7 |
| OpenClaw | 48/72 | 66.7% | 3 |
| Pi | 41/72 | 56.9% | 8 |
| OpenCode | 39/72 | 54.2% | 10 |

## 5. Full Official Terminal-Bench 2.0 (`89` Tasks · `GPT-6.3 Astra`)

178 randomized 1-shot interleaved trials (`reasoning_effort=high`, zero retries):

| Harness | Passed (All 89) | SSL / TO | Connected (70) | Total Input (70) | Uncached (70) | Output (70) | Calls (70) |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **73/89 (82.0%)** | **0 / 0** | 58/70 (82.9%) | **6.69M (−38.0%)** | **982k (−24.3%)** | **218k (−22.0%)** | **544 (−34.1%)** |
| Freehand 0.1.3 | 61/89 (68.5%) | 16 / 0 | 60/70 (85.7%) | 10.79M | 1.30M | 279k | 825 |

- **Pass advantage:** **+13.5 pp** (exact McNemar `p = 0.0118`). Freehand hit **16/89** OS CA SSL crashes; Cook embeds `webpki-roots` statically (**0/89** SSL errors, solving **15/16**).
- **Connected-pair efficiency (`n = 70`):** Cook used less uncached input on **66/70** (`p = 4.1e-10`), less total input on **61/70** (`p = 2.2e-9`), less output on **59/70** (`p = 6.0e-8`), and fewer calls on **54/70** (`p = 2.8e-9`).

## 6. Multi-Suite Uniform Matrix (`192/198` Verified Cells · `10/11` Models 100% Complete)

Interactive 2D & 3D explorer across all models, harnesses, and suites: [miombo.com/cook/#harness-compare](https://miombo.com/cook/#harness-compare).

| Model | TB2-16 (Cook vs Best Peer) | CRUST-18 (Cook vs Best Peer) | Compile-15 (Cook vs Best Peer) |
| :--- | :--- | :--- | :--- |
| **GPT-6.3 Astra** | **13/16 (81.2%)** vs Pi 11/16 | **16/18 (88.9%)** vs OpenCode 16/18 | **15/15 (100%)** vs 15/15 |
| **Gemini 4 Neon** | 14/16 (87.5%) vs OpenClaw 15/16 | *(flagship TB2 + Apex-12)* | *(flagship TB2 + Apex-12)* |
| **Claude Opus 5.6** | **15/16 (93.8%)** vs Pi 15/16 | 13/18 (72.2%) vs OpenClaw 15/18 | **15/15 (100%)** vs 15/15 |
| **Muse Wonder** | **15/16 (93.8%)** vs Pi 15/16 | **15/18 (83.3%)** vs OpenClaw 15/18 | **15/15 (100%)** vs 15/15 |
| **GPT-6.2 Sol** | 13/16 (81.2%) vs Pi 14/16 | **17/18 (94.4%)** vs FreeHand 17/18 | **15/15 (100%)** vs 15/15 |
| **DeepSeek V4.1** | **16/16 (100%)** vs Pi 14/16 | **15/18 (83.3%)** vs Pi 15/18 | **15/15 (100%)** vs 15/15 |
| **Kimi K3.1 Pro** | **15/16 (93.8%)** vs Pi 14/16 | 12/18 (66.7%) vs Hermes 16/18 | **15/15 (100%)** vs 15/15 |
| **Qwen 4 Max** | 14/16 (87.5%) vs OpenCode 15/16 | 16/18 (88.9%) vs Hermes 17/18 | **15/15 (100%)** vs 15/15 |
| **GLM 5.4** | **14/16 (87.5%)** vs Hermes 13/16 | *61/108 saved (Z.ai reset)* | **15/15 (100%)** vs 15/15 |
| **Mistral Large 4** | **14/16 (87.5%)** vs Hermes 13/16 | 15/18 (83.3%) vs Hermes 16/18 | **15/15 (100%)** vs 15/15 |
| **Kimi K3.2 Flash** | **15/16 (93.8%)** vs OpenCode 13/16 | 15/18 (83.3%) vs OpenClaw 16/18 | **15/15 (100%)** vs 15/15 |
| **GPT-6 Luna** | **12/16 (75.0%)** vs Hermes 12/16 | **15/18 (83.3%)** vs OpenCode 15/18 | **15/15 (100%)** vs 15/15 |

<details>
<summary><strong>Historical Preprint v6 panels (DeepSeek 49-task 3-way, 204-trial 6-harness, BYOC-15, TB2-71, sealed holdouts)</strong></summary>

### Cook v0.5.2 Interleaved 3-Way DeepSeek Panel (`49` tasks · `147` trials)

| Cohort / Arm | Passed | TO / Err | Agent Wall | Setup Wall | Total Input | Uncached In | Output |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: | ---: |
| **TB2-16: Cook v0.5.2** | **14/16 (87.5%)** | **0 / 0** | **1,005.5 s** | **4.1 s** | **3.56M** | **107.2k** | 195.2k |
| TB2-16: Freehand 0.1.3 | 13/16 (81.2%) | 0 / 0 *(2 SSL)* | 1,171.8 s | 67.9 s | 3.98M | 138.3k | 225.1k |
| TB2-16: Hermes v1.0.6 | 13/16 (81.2%) | 2 / 0 | 2,659.3 s | 3,496.0 s | 4.73M | 169.4k | 161.9k |
| **All 49 Tasks (TB2 + CRUST + Compile): Cook** | **44/49 (89.8%)** | **0 / 0** | **4,864.7 s** | **12.9 s** | 20.22M | 723.0k | 767.3k |
| All 49 Tasks: Freehand 0.1.3 | 44/49 (89.8%) | 0 / 0 *(2 SSL)* | 4,836.8 s | 216.6 s | 16.89M | 753.6k | 840.9k |
| All 49 Tasks: Hermes v1.0.6 | 42/49 (85.7%) | 4 / 2 *(Alpine)* | 7,368.9 s | 9,623.2 s | 16.68M | 871.6k | 621.5k |

### Terminal-Bench 2.0 · BYOC (`15` tasks · `4` harnesses) & Additional Suites

| Harness | Clean Pass | Med wall (9 shared) | Med input (9 shared) |
| :--- | ---: | ---: | ---: |
| **Cook** | **14/15 (93.3%)** | **51.6 s** | **78.9k** |
| Goose 1.62.0 | 12/15 (80.0%) | 73.8 s | 163.8k |
| Hermes (Nous) | 12/15 (80.0%) | 121.0 s | 181.8k |
| OpenClaw | 12/15 (80.0%) | 122.0 s | 273.1k |

- **TB2 DeepSeek (71 tasks):** Cook **61/71 (85.9%)** vs Freehand `42/71` (`59.2%`, 15 SSL); connected **49/56 (87.5%)** vs `42/56` (`75.0%`).
- **Sealed holdouts (14):** Cook **13/14 (16.6 s, 70.2k in)** vs Freehand `12/14` (`18.5 s`) and OpenClaw `9/14` (`57.9 s`, `182.6k` in).
- **Live frustration set:** Cook **12/12 (16.98 s)** vs Freehand `12/12` (`18.09 s`) and OpenClaw `5/6` (`33.60 s`). **Turn cancel:** `32 ms` vs OpenClaw `393 ms`.
- **SWE-bench Pro (stratified 22):** Cook **18/22 (81.8%)**.

</details>

---

[← Back to README](../README.md) · Previous: [Design & Ethos](design.md) · Next: [Memory Without a Memory System →](memory.md)
