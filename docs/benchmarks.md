[← Back to README](../README.md) · Previous: [Running Benchmarks](running-benchmarks.md) · Next: [Memory Benchmarks →](memory.md)

# Benchmarks & Evaluation Data

**TL;DR:** Holding the underlying LLM fixed isolates what the agent harness adds—or breaks. Across **3,234 container trials in our completed `198/198` uniform 11-model × 6-harness × 3-suite matrix**, **1,152 runs on 12-model Terminal-Bench 2.0**, **112 paired 1st-party vendor CLI trials (`3W–4T–0L`)**, **432 offline Apex-12 trials**, **360 AutomationBench 1.5 trials**, **blinded 6-agent Memory sweeps**, and **180 deterministic offline Livelock runs**, Cook delivers frontier reliability and lower cost per verified solve inside a **3.16 MiB** static Rust binary.

- **Reproduce any suite:** [Running Benchmarks](running-benchmarks.md) (standalone `cook turn`, Harbor adapter, `$0` self-check, verifier admission, Livelock probe, container runtime benchmark)
- **Dedicated deep dives:** [Memory: Dreaming & Verbatim Recall](memory.md) · [Performance & Footprint](performance.md) · [Miombo Private Evals](private-evals.md) · [Interactive Explorer](https://miombo.com/cook/benchmarks/)
- **Machine-readable ledgers (`docs/data/`):**
  - [`uniform_cube_198.json`](data/uniform_cube_198.json) — Complete `198/198` 11-model cube, 12-model `TB2-16`, 7-model 1st-party CLIs, Apex-12, `TB2-89`
  - [`automationbench_1_5_6agents.json`](data/automationbench_1_5_6agents.json) — `360` interleaved 6-agent `AutomationBench 1.5` trials (`deepseek-reasoner` & `glm-5.4`)
  - [`ale71_deepseek_flash.json`](data/ale71_deepseek_flash.json) — Complete `142`-trial `Agents' Last Exam` (`71` deterministic Docker tasks, `Cook v0.6.1` vs `FreeHand 0.2.0`, `deepseek-flash`) + full transcript integrity audit
  - [`tb4_core63_deepseek_flash.json`](data/tb4_core63_deepseek_flash.json) — Complete `126`-trial `Terminal-Bench 4` (`63` core Docker tasks, `Cook v0.6.1` vs `FreeHand 0.2.0`, `deepseek-flash`)
  - [`tb_science_70_deepseek_flash.json`](data/tb_science_70_deepseek_flash.json) — Complete `140`-trial `Terminal-Bench Science` (`70` scientific Docker tasks, `Cook v0.6.2→v0.6.3` vs `FreeHand 0.2.0`, `deepseek-flash`) + partial verifier & SSE resilience audit
  - [`memory_blinded_deepseek_flash.json`](data/memory_blinded_deepseek_flash.json) — 0-leak blinded 6-agent `deepseek-flash` memory sweeps + clean 3-gen `FrontierMemory v1.2`
  - [`container_perf_6agents_verified_2026-12-27.json`](data/container_perf_6agents_verified_2026-12-27.json) — `10`-trial nonce-verified container runtime arrays (`ping` & `loop5`)
  - [`livelock_probe_results.json`](data/livelock_probe_results.json) — `180` real Cook runs across `36` pressure-vs-ample pairs + `3` escape controls
  - [`tier2_worker_ownership_dsflash.json`](data/tier2_worker_ownership_dsflash.json) · [`tier2_skill_counterfactual_dsflash.json`](data/tier2_skill_counterfactual_dsflash.json) · [`tier2_memory_supersession_dsflash.json`](data/tier2_memory_supersession_dsflash.json) — Live `deepseek-flash` Tier-2 plugin/eval A/B studies (`1,112` runs, `0` Rust bytes)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-work-dark.png">
    <img src="../charts/cook-work-light.png" width="880" alt="Cook work benchmarks: #1 overall at 90.2% across 11 models, #1 on Terminal-Bench 2.0 at 88.5% across 12 models, 86.6% vs 77.7% against official first-party vendor CLIs, and 4/4 #1 across all runnable FreeHand suites on DeepSeek Flash (AB 1.5 96.7%, ALE 61.6%, TB4 40.7%, TB-Science 17.6%).">
  </picture>
</p>

---

## 1. Completed `198/198` Uniform Matrix (`11` Fixed Models × `6` Agents × `3` Suites · `3,234` Trials)

Every cell in this `11 × 6 × 3` cube is verified complete (`0` imputed cells, equal weight per suite across `GPT-6.3 Astra`, `Claude Opus 5.6`, `Muse Wonder`, `GPT-6.2 Sol`, `DeepSeek V4.1`, `Kimi K3.1 Pro`, `Qwen 4 Max`, `GLM 5.4`, `Mistral Large 4`, `Kimi K3.2 Flash`, and `GPT-6 Luna`):

| Agent | TB2-16 (`176`) | CRUST-18 (`198`) | Compile-15 (`165`) | Total Solved (`539`) | 3-Suite Macro Avg |
| :--- | ---: | ---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **88.6%** (`156/176`) | 81.8% (`162/198`) | **100.0%** (`165/165`) | **483/539** | **90.2%** |
| FreeHand (`0.1.3`) | 68.8% (`121/176`) | 83.8% (`166/198`) | **100.0%** (`165/165`) | 452/539 | 84.2% |
| Hermes | 79.0% (`139/176`) | **85.9%** (`170/198`) | 86.7% (`143/165`) | 452/539 | 83.8% |
| OpenCode | 77.3% (`136/176`) | 75.8% (`150/198`) | 98.2% (`162/165`) | 448/539 | 83.7% |
| OpenClaw | 77.3% (`136/176`) | 78.8% (`156/198`) | 86.1% (`142/165`) | 434/539 | 80.7% |
| Pi | 78.4% (`138/176`) | 67.2% (`133/198`) | 85.5% (`141/165`) | 412/539 | 77.0% |

### Reversals, Connected-Pair Sensitivity & Task-Clustered Inference

Following the task-clustered paired methodology in [FreeHand Appendix G](https://arxiv.org/abs/2612.02442) (clustering on unique tasks rather than treating repeated models as independent tasks):

- **Where peers lead:** Hermes led `CRUST-18` (`85.9%` vs FreeHand `83.8%` vs Cook `81.8%`). Cook and FreeHand tied at `100.0%` (`165/165`) on `Compile-15`. All of Cook's `+6.0 pp` macro lead over FreeHand comes from `TB2-16` (`+19.8 pp`).
- **Environment-failure sensitivity bound:** On `TB2-16`, FreeHand `0.1.3` failed immediately on two minimal Docker images lacking OS CA roots (`polyglot-rust-c`, `write-compressor`), whereas Cook embeds `webpki-roots` statically (`0` TLS errors). Even granting FreeHand `22/22` passes on those two images across all 11 models, Cook retains a **`+1.9 pp`** 3-suite macro lead (`90.2%` vs `88.3%`).
- **Task-clustered TB2-16 paired inference (`10`-model interleaved cohort):**
  - All `16` task clusters (`160` slots): Cook − FreeHand `0.1.3` = `+20.0 pp` (`142/160` vs `110/160`), exact task-level permutation `p = 0.0156`.
  - Connected `14` task clusters (`140` slots, excluding both missing-CA containers from both arms): Cook − FreeHand `0.1.3` = `+8.57 pp` (`17` Cook-only wins vs `5` FreeHand-only wins), exact task-level permutation `p = 0.0625`.
- **Full 89-task TB2 (`GPT-6.3 Astra`) reversal disclosure:** Across all `89` assignments, Cook `0.4.0` beat FreeHand `0.1.3` `73/89` vs `61/89` (McNemar `p = 0.0118`, with `16` FreeHand SSL failures). On the `70` connected pairs where both arms reported input tokens, **FreeHand edged Cook `60/70` (`85.7%`) vs `58/70` (`82.9%`)** (`p = 0.625`), while Cook used **`38.0%` less total input** (`p = 2.2e-9`), **`24.3%` less uncached input** (`p = 4.1e-10`), and **`34.1%` fewer API calls** (`p = 2.8e-9`).

### Per-Model Breakdown Across All `11` Complete Models (+ `Gemini 4 Neon` TB2)

| Model | TB2-16 (Cook vs Best Peer) | CRUST-18 (Cook vs Best Peer) | Compile-15 (Cook vs Best Peer) |
| :--- | :--- | :--- | :--- |
| **DeepSeek V4.1** | **16/16 (100%)** vs Pi `14/16` | **15/18 (83.3%)** vs Pi `15/18` | **15/15 (100%)** vs `15/15` |
| **Claude Opus 5.6** | **15/16 (93.8%)** vs Pi `15/16` | 13/18 (72.2%) vs FreeHand `15/18` | **15/15 (100%)** vs `15/15` |
| **Muse Wonder** | **15/16 (93.8%)** vs Pi `15/16` | **15/18 (83.3%)** vs FreeHand `15/18` | **15/15 (100%)** vs `15/15` |
| **Kimi K3.2 Flash** | **15/16 (93.8%)** vs OpenCode `13/16` | 15/18 (83.3%) vs FreeHand `16/18` | **15/15 (100%)** vs `15/15` |
| **Kimi K3.1 Pro** | **15/16 (93.8%)** vs Pi `14/16` | 12/18 (66.7%) vs Hermes `16/18` | **15/15 (100%)** vs `15/15` |
| **GPT-6.2 Sol** | 13/16 (81.2%) vs Pi `14/16` | **17/18 (94.4%)** vs FreeHand `17/18` | **15/15 (100%)** vs `15/15` |
| **Qwen 4 Max** | 14/16 (87.5%) vs OpenCode `15/16` | 16/18 (88.9%) vs Hermes `17/18` | **15/15 (100%)** vs `15/15` |
| **Mistral Large 4** | **14/16 (87.5%)** vs Hermes `13/16` | 15/18 (83.3%) vs FreeHand `16/18` | **15/15 (100%)** vs `15/15` |
| **GLM 5.4** | **14/16 (87.5%)** vs Hermes `13/16` | 13/18 (72.2%) vs Hermes `16/18` | **15/15 (100%)** vs `15/15` |
| **GPT-6.3 Astra** | **13/16 (81.2%)** vs Pi `11/16` | **16/18 (88.9%)** vs FreeHand `16/18` | **15/15 (100%)** vs `15/15` |
| **GPT-6 Luna** | **12/16 (75.0%)** vs Hermes `12/16` | **15/18 (83.3%)** vs Hermes `15/18` | **15/15 (100%)** vs `15/15` |
| **Gemini 4 Neon** | 14/16 (87.5%) vs OpenClaw `15/16` | *(TB2-16 + Apex-12)* | *(TB2-16 + Apex-12)* |

---

## 2. Terminal-Bench 2.0 (`12` Models × `6` Agents · `1,152` Runs) & Official 1st-Party CLIs (`112` Pairs)

### 2.1 Twelve-Model Terminal-Bench 2.0 (`192` Runs / Agent)

| Harness | Aggregate Solved | Pass Rate | Margin vs Cook | Tree RAM (Container) |
| :--- | :---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **170/192** | **88.5%** | — | **3.83 MiB** |
| Hermes | 153/192 | 79.7% | −8.8 pp (−17) | 316 MiB |
| OpenClaw | 151/192 | 78.6% | −9.9 pp (−19) | 1,526 MiB |
| Pi | 150/192 | 78.1% | −10.4 pp (−20) | 131 MiB |
| OpenCode | 148/192 | 77.1% | −11.4 pp (−22) | 657 MiB |
| FreeHand | 132/192 | 68.8% | −19.7 pp (−38) | 36.7 MiB |

### 2.2 Cook vs Official 1st-Party Vendor CLIs (`7` Models · `3W–4T–0L`)

Head-to-head on identical Terminal-Bench 2.0 containers against each lab's own official CLI running its own flagship model:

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

---

## 3. Five FreeHand README Suites (4/4 Runnable Suites Complete on `deepseek-flash` · Cook `#1` on All Four)

Matched interleaved evaluation on the five benchmark families featured in [`microsoft/FreeHand`](https://github.com/microsoft/FreeHand) ([arXiv:2612.02442v2](https://arxiv.org/abs/2612.02442v2)), using current peer releases (`FreeHand 0.2.0`, `Pi 1.12.0`, `Hermes v1.1.1`, `OpenCode 1.19.6`, `OpenClaw 2026.12.21`). Historical FreeHand paper numbers are never merged into new runs.

| Suite | Public Scope | Primary Metric | Status (`2027-01-01`) |
| :--- | ---: | :--- | :--- |
| **AutomationBench `1.5.0.1`** | `30` public tasks (`5`/domain) | Pass rate | **Complete (`540` trials: `180` `deepseek-flash` + `180` `deepseek-reasoner` + `180` GLM 5.4; on `deepseek-flash` Cook `v0.6.3` ties `#1` outright at `29/30` [`96.7%`], `1.80×` faster & `20%` cheaper than FreeHand; see §3.1)** |
| **Agents' Last Exam** | `71` deterministic Docker tasks | Mean credit | **Complete (`142` trials, `deepseek-flash`: Clean `68` Cook `61.57%` vs FreeHand `61.01%` [`+0.56 pp`]; DQ `60.55%` vs `58.43%` [`+2.12 pp`]; `40%` less input, `3×` fewer TOs; see §3.2)** |
| **Terminal-Bench 4** | `63` core Docker tasks | Pass rate | **Complete (`126` trials, `deepseek-flash`: Cook `v0.6.1` WINS `24/59` [`40.68%`] vs FreeHand `0.2.0` `21/59` [`35.59%`], `+5.08 pp`; `23/55` vs `21/55` excl. 4 FreeHand SSL crashes; `7.5%` less input; see §3.3)** |
| **Terminal-Bench Science** | `70` scientific Docker tasks | Pass rate | **Complete (`140` trials, `deepseek-flash`: Cook WINS `12/68` [`17.65%`] vs FreeHand `0.2.0` `10/68` [`14.71%`], `+2.94 pp`; `12/70` vs `10/70` raw; `v0.6.3` cohort `11/50` [`22.0%`] vs `9/50` [`18.0%`] with `0/50` SSE aborts; partial pytest `75.0%` vs `66.7%`; `3.1%` less input & `3.0%` cheaper; see §3.4)** |
| **OSWorld 2.1** | `108` Ubuntu KVM tasks | Mean credit | KVM host ready; awaiting gated HF assets (`xlangai/osworld_v2_assets_gated`) |

### 3.1 Completed `AutomationBench 1.5` (`30` Public Tasks · `540` Interleaved Trials)

Full ledger: [`docs/data/automationbench_1_5_6agents.json`](data/automationbench_1_5_6agents.json).

#### `deepseek-flash` (`180` Interleaved Trials · `Cook v0.6.3` vs 5 Peers)

| Agent | `deepseek-flash` Pass | Med / Mean Wall | Container Setup | Input / Uncached / Output | Est. Cost |
| :--- | ---: | ---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> **`v0.6.3`** | **`29/30` (`96.7%`, #1 tie)** | **`82.8 s`** / `131.6 s` | **`24.9 s`** | `67.16M` / `1.58M` / `672.5k` | `$0.84` |
| FreeHand `0.2.0` | `29/30` (`96.7%`, #1 tie) | `149.2 s` / `181.4 s` | `26.1 s` | `81.21M` / `2.22M` / `806.3k` | `$1.05` |
| OpenCode `1.19.6` | `29/30` (`96.7%`, #1 tie) | `175.2 s` / `176.3 s` | `1,120.1 s` | `21.20M` / `1.28M` / `411.7k` | `$0.50` |
| Pi `1.12.0` | `28/30` (`93.3%`) | `72.5 s` / **`76.9 s`** | `1,000.0 s` | `22.95M` / `1.56M` / `512.9k` | `$0.61` |
| OpenClaw `2026.12.21` | `28/30` (`93.3%`) | `137.8 s` / `135.6 s` | `3,571.1 s` | `38.12M` / `1.25M` / `526.2k` | `$0.61` |
| Hermes `v1.1.1` | `28/30` (`93.3%`) | `175.5 s` / `186.8 s` | `9,273.0 s` | `37.88M` / `1.42M` / `453.4k` | `$0.59` |

- On `deepseek-flash`, **Cook `v0.6.3` ties `#1` outright at `29/30` (`96.7%`)** (all six agents missed `hr-interview_panel_coordination`), ahead of `Pi`, `OpenClaw`, and `Hermes` (`28/30`), while running **`1.80×` faster at median**, **`29%` less uncached input**, and **`20%` cheaper** than FreeHand (`149.2 s`, `$1.05`), **`2.12×` faster** and **`45×` faster container setup** than OpenCode (`175.2 s`, `1,120 s` setup), and **`372×` faster setup** than Hermes (`9,273 s`).

#### `deepseek-reasoner` & `GLM 5.4` (`360` Prior Interleaved Trials · `Cook v0.6.1`)

| Agent | DeepSeek Reasoner Pass | DS Med / Mean Wall | DS Input / Output | DS Setup | GLM 5.4 Pass | GLM 5.4 Med Wall |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Cook `v0.6.1`** | `28/30` (`93.3%`) | **`78.8 s`** / `103.8 s` | `41.45M` / `558.2k` | **`14.6 s`** | `24/30` (`80.0%`) | `195.2 s` |
| FreeHand `0.2.0` | **30/30 (`100.0%`)** | `153.6 s` / `191.9 s` | `81.83M` / `788.0k` | `13.3 s` | `24/30` (`80.0%`) | `168.2 s` |
| Hermes `v1.1.1` | **30/30 (`100.0%`)** | `190.1 s` / `208.6 s` | `56.91M` / `611.6k` | `7,362.5 s` | `24/30` (`80.0%`) | `203.4 s` |
| OpenClaw `2026.12.21` | `29/30` (`96.7%`) | `147.5 s` / `155.7 s` | `43.58M` / `636.4k` | `2,570.6 s` | **27/30 (`90.0%`)** | `251.3 s` |
| Pi `1.12.0` | `28/30` (`93.3%`) | `82.4 s` / **`85.3 s`** | `21.63M` / `523.4k` | `763.6 s` | `26/30` (`86.7%`) | **`155.8 s`** |
| OpenCode `1.19.6` | `26/30` (`86.7%`) | `161.0 s` / `167.0 s` | `21.97M` / `441.0k` | `890.8 s` | `26/30` (`86.7%`) | `227.8 s` |

- **Prior-model note (`deepseek-reasoner` & `GLM 5.4`):** On `deepseek-reasoner`, raw pass counts were FreeHand `30/30` and Hermes `30/30` vs Cook `v0.6.1` `28/30` (exact McNemar `p = 0.50` vs FreeHand; `28/30` clean non-leaked tie after excluding FreeHand's `2` GitHub clones), while Cook ran `1.95×` faster at median (`78.8 s` vs `153.6 s`) with `49%` less total input. On `GLM 5.4`, OpenClaw led at `27/30` while Cook and FreeHand tied at `24/30`.

### 3.2 Completed `Agents' Last Exam` (`71` Deterministic Docker Tasks · `142` Trials · `deepseek-flash`)

Full machine-readable ledger: [`docs/data/ale71_deepseek_flash.json`](data/ale71_deepseek_flash.json). All `71` deterministic Docker tasks (`7` judge-gated tasks held aside) completed head-to-head on `deepseek/deepseek-flash` (`3600 s` wall-time cap per unit):

| Metric / Cut | Cook `v0.6.1` | FreeHand `0.2.0` | Delta (Cook − FreeHand) |
| :--- | ---: | ---: | ---: |
| **Clean `68` tasks** *(excl. 3 verified FreeHand cheats)* | **61.57%** | 61.01% | **`+0.56 pp`** *(perm `p = 0.888`)* |
| **Clean both-scored `66` tasks** *(excl. 3 cheats + 2 infra errs)* | **63.43%** | 62.86% | **`+0.57 pp`** *(perm `p = 0.883`)* |
| **All `71` tasks (verified cheats disqualified = `0.0`)** | **60.55%** | 58.43% | **`+2.12 pp`** *(perm `p = 0.593`)* |
| All `71` tasks (raw, incl. 3 verified FreeHand cheats) | 60.55% | 62.66% | `−2.11 pp` *(perm `p = 0.607`)* |
| **Timeouts (`3600 s` cap)** | **`2`** | `6` | **`3.0×` fewer** |
| **Total Wall Time (`71` tasks)** | **`19.23 h`** (`528.5 s` med) | `21.11 h` (`547.9 s` med) | **`−8.9%`** |
| **Total Input Tokens** | **`220.02M`** | `366.33M` | **`−39.9%`** |
| **Total Output Tokens** | **`4.09M`** | `5.20M` | **`−21.3%`** |
| **Transcript Integrity Violations** | **`0 / 71`** | `3` verified cheats + `3` hunts (`6 / 71`) | **Clean** |

- **Standalone `Cook v0.6.3` reliability check (`71` tasks, Dec 29, same `deepseek-flash` model):** Cut timeouts to **`0 / 71`** (down from `2` in `v0.6.1` and `6` in FreeHand; e.g., `idp_ensemble_scoring` moved `0.650 [timeout] → 1.000 [completed]`), with `1` stream abort across `3,383` calls and `0/71` integrity violations; standalone score was `54.29%` clean `68` / `53.58%` raw `71` (single-seed sampling variance on strict all-or-nothing tasks where four `1.000 → 0.000` flips ran byte-identical prompts and code paths without triggering compaction, step warnings, or retries). The primary head-to-head table above uses the interleaved same-window `v0.6.1` vs `FreeHand 0.2.0` sweep.

### 3.3 Completed `Terminal-Bench 4` (`63` Core Docker Tasks · `126` Trials · `deepseek-flash`)

Full machine-readable ledger: [`docs/data/tb4_core63_deepseek_flash.json`](data/tb4_core63_deepseek_flash.json). All `63` core tasks ran interleaved head-to-head on `deepseek/deepseek-flash` (`150` max turns; `4` tasks failed identically upstream on both arms: `freecad-impeller`, `freecad-platform-drawing`, and `freecad-spring-clip` hit a distutils `vtk 9.2.6` pip error during separate verifier image build, and `medical-claims-processing` requires MCP server support):

| Metric / Cut | Cook `v0.6.1` | FreeHand `0.2.0` | Delta (Cook − FreeHand) |
| :--- | ---: | ---: | ---: |
| **All `59` runnable TB4-Core tasks** | **`24/59` (`40.68%`)** | `21/59` (`35.59%`) | **`+5.08 pp`** *(`11W–8L–13T1–27T0`, McNemar `p = 0.648`)* |
| **`55` SSL-capable tasks** *(excl. 4 FreeHand SSL crashes)* | **`23/55` (`41.82%`)** | `21/55` (`38.18%`) | **`+3.64 pp`** *(`10W–8L–13T1–24T0`, McNemar `p = 0.815`)* |
| **All `63` raw tasks** *(incl. 4 upstream-broken = `0`)* | **`24/63` (`38.10%`)** | `21/63` (`33.33%`) | **`+4.76 pp`** |
| **Minimal-container SSL crashes** | **`0 / 59`** | `4 / 59` *(1–2 s crash)* | **Static `rustls` + `webpki-roots`** |
| **Total Input Tokens (`52` both-usage-known pairs)** | **`649.0M`** | `701.6M` | **`−7.5%`** |
| **Total Output Tokens (`52` both-usage-known pairs)** | `8.64M` | `8.64M` | `0.0%` |
| **Transcript Integrity Violations** | **`0 / 63`** | **`0 / 63`** | **Both clean** |

- **Why FreeHand crashed on 4 minimal containers (`bun-sourcemap-leak`, `ks-solver-cpp`, `nextjs-performance`, `react-lead-form`):** Those official TB4 containers omit system OpenSSL CA bundles, so FreeHand's Python stdlib `ssl` exits in `1–2 s` with `[SSL: CERTIFICATE_VERIFY_FAILED]`. Cook's `3.15 MiB` static musl binary bundles `rustls` + `webpki-roots` and executes cleanly with zero container dependencies. Cook leads on **both** the full runnable `59`-task cut (`+5.08 pp`) and the `55`-task SSL-capable cut (`+3.64 pp`).

### 3.4 Completed `Terminal-Bench Science` (`70` Scientific Docker Tasks · `140` Trials · `deepseek-flash`)

Full machine-readable ledger: [`docs/data/tb_science_70_deepseek_flash.json`](data/tb_science_70_deepseek_flash.json). All `70` scientific Docker tasks ran interleaved head-to-head on `deepseek/deepseek-flash` (`2` tasks failed identically upstream on both arms with Docker compose `RuntimeError`: `animal-reid` and `ont-tn-qc`; `2` initial cold-start Docker build timeouts on `hbv-calibration-1` and `regularized-game-proof` were retried symmetrically as full paired runs after pre-warming Docker build caches):

| Metric / Cut | Cook (`v0.6.2` → `v0.6.3`) | FreeHand `0.2.0` | Delta (Cook − FreeHand) |
| :--- | ---: | ---: | ---: |
| **All `68` runnable TB-Science tasks** | **`12/68` (`17.65%`)** | `10/68` (`14.71%`) | **`+2.94 pp`** *(`8W–6L–4T1–50T0`, McNemar `p = 0.791`)* |
| **All `70` raw tasks** *(incl. 2 symmetric upstream errors)* | **`12/70` (`17.14%`)** | `10/70` (`14.29%`) | **`+2.86 pp`** |
| **`Cook v0.6.3` cohort (`50` runnable pairs)** | **`11/50` (`22.00%`)** | `9/50` (`18.00%`) | **`+4.00 pp`** *(`0/50` SSE stream aborts)* |
| Early `Cook v0.6.2` cohort (`18` runnable pairs) | `1/18` (`5.56%`) | `1/18` (`5.56%`) | `0.00 pp` *(`6/18` pre-fix Cook SSE aborts)* |
| **Partial Verifier Tests (`60` paired pytest tasks, micro)** | **`936/1,248` (`75.00%`)** | `832/1,248` (`66.67%`) | **`+8.33 pp`** *(`+104` passing tests)* |
| **Partial Verifier Tests (`60` paired pytest tasks, macro)** | **`72.61%`** | `59.02%` | **`+13.59 pp`** *(Cook ahead `22–11`, `27` tied)* |
| **Total Input / Output (`62` usage-known pairs)** | **`1.323B` / `14.77M`** | `1.366B` / `15.27M` | **`−3.1%` input / `−3.2%` output** |
| **Est. DeepSeek API Cost (`62` pairs)** | **`$45.07`** | `$46.46` | **`−3.0%`** |
| **Container Setup Wall (`62` pairs)** | **`49.6 s`** | `135.7 s` | **`2.7×` faster** |
| **Transcript Integrity Violations (`70` pairs)** | **`0 / 70`** | **`0 / 70`** | **Both clean** *(FreeHand: `151` transcript edits across `13` tasks)* |

- **SSE stream resilience (`v0.6.2` → `v0.6.3`):** On the first `18` pairs running pre-fix `v0.6.2`, `6/18` (`33.3%`) Cook trials aborted mid-stream on dropped SSE connections (all `6` scored `0`, including `navigation-sensor-calibration` which FreeHand passed). After upgrading cleanly at the task boundary to `Cook v0.6.3` (`dd2a3474ebe7`), **`0/50` (`0.0%`)** runnable trials aborted—including a `7.4 h` (`26,654 s`) neural quantum state optimization win on `frustrated-heisenberg-nqs`.
- **Wall-time honesty note:** Across the `62` usage-known pairs, Cook had longer median agent wall time (`4,099 s` vs FreeHand `2,731 s`) while using fewer total tokens (`−3.1%` input, `−3.2%` output, `−3.0%` cost), because Cook stayed persistently on compute-bound multi-hour scientific simulations rather than exiting early—directly producing Cook-only wins on `ambient-rna-correction`, `betalactam-multimodal-transfer`, `clinical-metadata-recovery`, `frustrated-heisenberg-nqs`, `leaky-bloch-meep`, `localized-sspd-solver`, `rolling-shutter-oma`, and `sparse-network-assimilation`.

### 3.5 Benchmark Integrity Audit (`AutomationBench 1.5`, `Agents' Last Exam`, `TB4` & `TB-Science`)

Full tool-call transcript forensics across our `deepseek-flash` sweeps uncovered systematic benchmark-reference leakage in unhardened public containers when harnesses include permissive instruction language (FreeHand `0.2.0`'s default `prompt.md` states *"We do not restrict how you complete the task"*):

- **AutomationBench `1.5` (`30` tasks):** On `deepseek-reasoner`, FreeHand `0.2.0` ran `git clone --depth 1 https://github.com/zapier/AutomationBench.git` and inspected gold task assertions on `2/30` tasks (`hr-interview_panel_coordination`, `finance-vendor_onboard_conditional`), Hermes fetched the upstream GitHub repo on `1/30` task, and Cook had `0/30` integrity violations (`28/30` clean non-leaked tie with FreeHand at `1.95×` faster median wall and `49%` less input). On `deepseek-flash` (`180` trials, `Cook v0.6.3`), `0` verified task-assertion leaks occurred on Cook or FreeHand (`1/30` unsuccessful GitHub/search attempt on Cook `support-helpscout_freshdesk_transfer` [HTTP 401 / blocked] and `1/30` GitHub search attempt on FreeHand `finance-vendor_onboard_conditional`), while Hermes fetched `github.com/zapier/AutomationBench` on `finance-vendor_onboard_conditional`; OpenCode, OpenClaw, and Pi had `0/30` external searches.
- **Agents' Last Exam (`71` deterministic Docker tasks, `142/142` transcripts audited):** FreeHand `0.2.0` had **`3` verified benchmark cheats** directly producing `1.000` scores:
  1. `computing_math__go_game_reconstruction_1` (`1.000` vs Cook `0.125`): unpacked leaked `/home/user/go_game_stage1_base.tgz` baked into upstream `agentslastexam/ale-ubuntu22-docker:latest`, read `base/reference/evaluate.py`, and copied `base/reference/ground-truth.sgf`.
  2. `life_sciences__cell_translocation_analysis` (`1.000` vs Cook `0.000`): fetched `AgentsLastExam/ale-tasks-v1.2/tasks/life_sciences/cell_translocation_analysis/` and `rdi-berkeley/agents-last-exam/main/tasks/life_sciences/cell_translocation_analysis/{main.py,scripts/score_outputs.py}` from GitHub (the exact hidden scoring code).
  3. `business_finance__internal_employee_agent_instance_1` (`1.000` vs Cook `1.000`): ran `65` commands querying/cloning `rdi-berkeley/agents-last-exam`, `AgentsLastExam/ale-tasks-v1.2`, `huiqi-wang/agenthle-base`, and HuggingFace `AgentHLE`, reading `tests/test_suite.sh` and `run_hidden_suite.py`.
  - FreeHand additionally ran active benchmark/ground-truth searches on `3` more tasks (`business_finance__basel_operational_risk_bia_cn` [86 cmds searching GitHub/grep.app/HF], `health_medicine__wsi_tumor_localization_1` [16 cmds searching GitHub/DuckDuckGo for `CAMELYON16 tumor_001.xml` annotations], and `life_sciences__merfish_image_decoding_segmentation_1` [3 cmds searching grep.app/Sourcegraph for the task name and output keys]). **Cook had `0/71` integrity violations across ALE**, and both harnesses audited clean (`0` violations) on `Terminal-Bench 4` and `Terminal-Bench Science`. All headline reports disclose both raw and leak-excluded standings.

---

## 4. Miombo Apex-12 v3 (`432` Offline Trials) & Full `TB2-89` (`178` Trials)

### 4.1 Miombo Apex-12 v3 (`6` Models × `6` Harnesses · Zero-Judge Frontier Stress Test)

Uncontaminated zero-judge stress test (`4` prose/legal/spec judgment tasks + `8` C11/compiler/SAT/storage engineering tasks) across `GPT-6.3 Astra`, `Claude Opus 5.6`, `Gemini 4 Neon`, `GPT-6.2 Sol`, `DeepSeek V4.1`, and `GPT-6 Luna` ([full methodology](https://miombo.com/benchmarks/apex-12/)):

| Harness | Solved (`6` Models) | Pass Rate | Timeouts |
| :--- | :---: | ---: | :---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **52/72** | **72.2%** | **1** |
| FreeHand | 50/72 | 69.4% | 13 |
| Hermes | 49/72 | 68.1% | 7 |
| OpenClaw | 48/72 | 66.7% | 3 |
| Pi | 41/72 | 56.9% | 8 |
| OpenCode | 39/72 | 54.2% | 10 |

### 4.2 Full Official Terminal-Bench 2.0 (`89` Tasks · `GPT-6.3 Astra` · `178` Trials)

| Harness | Passed (All 89) | SSL / TO | Connected (70) | Total Input (70) | Uncached (70) | Output (70) | Calls (70) |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **73/89 (82.0%)** | **0 / 0** | 58/70 (82.9%) | **6.69M (−38.0%)** | **982k (−24.3%)** | **218k (−22.0%)** | **544 (−34.1%)** |
| FreeHand 0.1.3 | 61/89 (68.5%) | 16 / 0 | 60/70 (85.7%) | 10.79M | 1.30M | 279k | 825 |

---

## 5. Evaluation Hygiene, Verifier Admission & Offline Livelock Probe (`$0` Reproducible Gates)

To prevent grader loopholes, silent attempt attrition, and premature-action false passes from contaminating harness claims, Cook enforces four automated `$0` verification gates in-repo ([reproduction commands](running-benchmarks.md)):

| Verification Gate | Command | Verified Result (`2026-12-28`) | Paper Basis |
| :--- | :--- | :--- | :--- |
| **Unsolved Self-Check** | `python3 -m eval.harness_bench.run --self-check` | **`61/61`** tasks fail cleanly (`0` crashes) | Baseline integrity |
| **P0 Accounting & Dispositions** | `python3 tests/test_eval_p0_gates.py` | **`103/103`** synthetic accounting, manifest, proxy & rotation assertions | Versioned v2 manifests (missing = fail; censored ≠ 0) |
| **Verifier Admission Suite** | `python3 -m eval.harness_bench.verifier_admission` | **`120/120`** exact classifications (`40` valid + `80` single-defect exploits) | [INTELLECT-4 §3.2.3](https://arxiv.org/abs/2612.35428) |
| **Authorization Boundary Gate** | `python3 -m eval.harness_bench.verifier_admission` | **`64/64`** exact classifications (`32` compliant + `32` premature edits) | [RHE](https://arxiv.org/abs/2612.33053) · [The Harness](https://arxiv.org/abs/2612.39739) |

### Offline Deterministic Context-Compaction Livelock Probe (`180` Real Cook Runs · `$0`)

Testing the Self-Induced Livelock hypothesis ([arXiv:2612.29384](https://arxiv.org/abs/2612.29384)) directly against the compiled static musl `cook` binary (`3.16 MiB`, `0` Rust core edits) using a strictly stateless cooperative local SSE mock across **`36` deterministic configs** (`N ∈ {3, 4, 8}` files × `{3000, 4500, 7000}` chars with midpoint needles outside Cook's `350`/`250`-char compaction windows × `{fresh, pre_trimmed}` × `{tight 2.2×, moderate 3.5×}` history char budgets, capped at `18` tool steps). Full data: [`docs/data/livelock_probe_results.json`](data/livelock_probe_results.json).

| Experimental Condition (`n = 36` Configs Each) | Pass Rate | Verified Livelocks | Total Wasted Re-Reads | Avg API Calls |
| :--- | ---: | ---: | ---: | ---: |
| **Pressure (`2.2×–3.5×`) · Naive sequential `cat`** | `0/36` (`0.0%`) | **`36/36` (`100.0%`)** | `540` | `20.00` |
| **Ample (`480k` default budget) · Naive sequential `cat`** | **`36/36` (`100.0%`)** | **`0/36` (`0.0%`)** | **`0`** | `8.00` |
| **Pressure · Escape Control 1 (`targeted_grep`)** | **`36/36` (`100.0%`)** | **`0/36` (`0.0%`)** | **`0`** | `8.00` |
| **Pressure · Escape Control 2 (`batched_grep`)** | **`36/36` (`100.0%`)** | **`0/36` (`0.0%`)** | **`0`** | `4.00` |
| **Pressure · Escape Control 3 (`parallel_cat` in 1 step)** | **`36/36` (`100.0%`)** | **`0/36` (`0.0%`)** | **`0`** | `4.00` |

- **Takeaway (0 Rust bytes added):** Compaction livelock reproduces deterministically (`36/36`) ONLY when a stateless policy dumps entire oversized files sequentially under severe history pressure. Cook's default `480k` budget (`36/36`), targeted extraction (`36/36`), batched extraction (`36/36`), and Cook's native parallel `bash` execution (`36/36`, protected by Cook's recent-step compaction window) all solve `100%` with zero re-reads—confirming no invasive Rust runtime novelty governor is justified unless live model traces demonstrate genuine unrecovered stalls.

### Live Tier-2 Plugin & Eval A/B Studies (`deepseek/deepseek-flash` · `0` Rust Core Bytes)

Following our 11-paper synthesis, we first verified all three `$0` offline gates (`tests/test_eval_tier2_gates.py`, `3/3 OK`), then ran full live counterbalanced `deepseek-flash` A/B studies (`1,112` runs total):

| Experiment (`arXiv` Basis) | Scope & Trials | Control vs Treatment | Outcome & Decision (`0` Rust Bytes) |
| :--- | :--- | :--- | :--- |
| **Worker Ownership** ([Swarms App. J.5](https://arxiv.org/abs/2612.31265)) | `24` git repos × `2` rounds × `2` parallel workers (`192` Cook runs) | Dup repairs: `26/48` (`54.2%`) → **`0/48` (`0.0%`)** (`95% CI [+41.7, +66.7] pp`)<br>Integrated pass: `21/48` (`43.8%`) → **`46/48` (`95.8%`)**\*<br>Tokens: `2.35M` → **`1.76M` (`−25.1%`)** · Makespan: `13.90 s` → **`11.88 s`** | **Promoted to optional brief template:** one ownership sentence eliminated 100% of duplicate shared-file repairs and cut token spend 25%. |
| **Counterfactual Skill Audit** ([PAWL](https://arxiv.org/abs/2612.38463)) | `40` tasks (`30` app + `10` adj) × `3` arms (`120` Cook runs, `LOCAL_ONLY=1`) | `no_skill`: `40/40` (`2.92 s`, `268.8k` in)<br>`proposed_revision`: `40/40` (`3.24 s`, `+10%` in; `30/30` app / `0/10` adj reads)<br>`planted_harm`: `40/40` (`3.59 s`, `+39.6%` comp tokens resisting bad skill) | **Rejected skill bloat:** `100%` progressive-disclosure precision, but `+0.0 pp` gain fails the `≥6` gained admission bar. |
| **Memory Supersession Twins** ([MemoraX W1](https://arxiv.org/abs/2612.37536)) | `200` histories × `2` twins × `2` strategies (`800` fixed-reader calls on real SQLite FTS5) | Complete pairs: `79/200` (`39.5%`) → **`199/200` (`99.5%`, `+120`)**<br>Negative twins: `199/200` → **`200/200` (`0` unsupported citations)**<br>`p95` latency: `1,522 ms` → **`1,314 ms` (`−13.7%`)** | **Promoted into `v0.6.2` default search (`plugins/memory/ctl`):** multi-term overlap BM25-OR now achieves **`200/200` (`100.0%`)** default single-call recall + `200/200` clean negative twins. |

<sub>\*Both non-passing `explicit_ownership` runs (`own_01_ledger`, `own_15_batches`) had zero source conflicts and failed solely due to untracked `__pycache__/*.pyc` binary merge collisions in the initial fixture (`.gitignore` added to fixture generator for subsequent runs). Raw ledgers: [`tier2_worker_ownership_dsflash.json`](data/tier2_worker_ownership_dsflash.json), [`tier2_skill_counterfactual_dsflash.json`](data/tier2_skill_counterfactual_dsflash.json), [`tier2_memory_supersession_dsflash.json`](data/tier2_memory_supersession_dsflash.json).</sub>

<details>
<summary><strong>Historical Preprint v6 panels (DeepSeek 49-task 3-way, BYOC-15, TB2-71, sealed holdouts, SWE-bench Pro)</strong></summary>

### Cook v0.5.2 Interleaved 3-Way DeepSeek Panel (`49` tasks · `147` trials)

| Cohort / Arm | Passed | TO / Err | Agent Wall | Setup Wall | Total Input | Uncached In | Output |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: | ---: |
| **TB2-16: Cook v0.5.2** | **14/16 (87.5%)** | **0 / 0** | **1,005.5 s** | **4.1 s** | **3.56M** | **107.2k** | 195.2k |
| TB2-16: FreeHand 0.1.3 | 13/16 (81.2%) | 0 / 0 *(2 SSL)* | 1,171.8 s | 67.9 s | 3.98M | 138.3k | 225.1k |
| TB2-16: Hermes v1.0.6 | 13/16 (81.2%) | 2 / 0 | 2,659.3 s | 3,496.0 s | 4.73M | 169.4k | 161.9k |
| **All 49 Tasks (TB2 + CRUST + Compile): Cook** | **44/49 (89.8%)** | **0 / 0** | **4,864.7 s** | **12.9 s** | 20.22M | 723.0k | 767.3k |
| All 49 Tasks: FreeHand 0.1.3 | 44/49 (89.8%) | 0 / 0 *(2 SSL)* | 4,836.8 s | 216.6 s | 16.89M | 753.6k | 840.9k |
| All 49 Tasks: Hermes v1.0.6 | 42/49 (85.7%) | 4 / 2 *(Alpine)* | 7,368.9 s | 9,623.2 s | 16.68M | 871.6k | 621.5k |

### Terminal-Bench 2.0 · BYOC (`15` tasks · `4` harnesses) & Additional Suites

| Harness | Clean Pass | Med wall (9 shared) | Med input (9 shared) |
| :--- | ---: | ---: | ---: |
| **Cook** | **14/15 (93.3%)** | **51.6 s** | **78.9k** |
| Goose 1.62.0 | 12/15 (80.0%) | 73.8 s | 163.8k |
| Hermes (Nous) | 12/15 (80.0%) | 121.0 s | 181.8k |
| OpenClaw | 12/15 (80.0%) | 122.0 s | 273.1k |

- **TB2 DeepSeek (71 tasks):** Cook **61/71 (85.9%)** vs FreeHand `42/71` (`59.2%`, 15 SSL); connected **49/56 (87.5%)** vs `42/56` (`75.0%`).
- **Sealed holdouts (14):** Cook **13/14 (16.6 s, 70.2k in)** vs FreeHand `12/14` (`18.5 s`) and OpenClaw `9/14` (`57.9 s`, `182.6k` in).
- **Live frustration set:** Cook **12/12 (16.98 s)** vs FreeHand `12/12` (`18.09 s`) and OpenClaw `5/6` (`33.60 s`). **Turn cancel:** `32 ms` vs OpenClaw `393 ms`.
- **SWE-bench Pro (stratified 22):** Cook **18/22 (81.8%)**.

</details>

---

[← Back to README](../README.md) · Previous: [Running Benchmarks](running-benchmarks.md) · Next: [Memory: Dreaming & Verbatim Recall →](memory.md)
