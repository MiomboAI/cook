[← Back to README](../README.md) · Previous: [Running Benchmarks](running-benchmarks.md) · Next: [Memory Benchmarks →](memory.md)

# Benchmarks & Evaluation Data

**TL;DR:** Holding the underlying LLM fixed isolates what the agent harness adds—or breaks. Across **4,052 distinct container assignments in our historical fixed-model comparison panels** (11-model 3-suite matrix, 12-model Terminal-Bench 2.0, 7-model 1st-party CLI TB2-16 showdown, 6-model Apex-12, full TB2-89), **948 DeepSeek Flash/Reasoner/GLM trials across four FreeHand README suites**, **blinded 6-agent Memory sweeps**, and **180 deterministic offline Livelock runs**, Cook ships in a **3.15 MiB** static Rust binary (`v0.6.3`) with strong runtime overhead, connected-pair TB2-89 token efficiency, and exploratory dreaming gains—alongside explicitly disclosed reversals, version/verifier caveats, and statistically inconclusive pairwise diffs below.

- **Reproduce any suite:** [Running Benchmarks](running-benchmarks.md) (standalone `cook turn`, Harbor adapter, `$0` self-check, verifier admission, Livelock probe, container runtime benchmark)
- **Dedicated deep dives:** [Memory: Dreaming & Verbatim Recall](memory.md) · [Performance & Footprint](performance.md) · [Miombo Private Evals](private-evals.md) · [Interactive Explorer](https://miombo.com/cook/benchmarks/)
- **Machine-readable ledgers (`docs/data/`):**
  - [`uniform_cube_198.json`](data/uniform_cube_198.json) — Historical `198`-cell fixed-model matrix (`4,052` distinct assignments across cube, 12-model `TB2-16`, 7-model 1st-party CLI `TB2-16`, Apex-12, `TB2-89`; see `provenance_caveats`)
  - [`automationbench_1_5_6agents.json`](data/automationbench_1_5_6agents.json) — `540` interleaved 6-agent `AutomationBench 1.5` trials (`deepseek-flash`, `deepseek-reasoner` alias, & `glm-5.4`)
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
    <img src="../charts/cook-work-light.png" width="880" alt="Cook work benchmarks: historical 11-model 3-suite macro (90.2%), 12-model Terminal-Bench 2.0 (88.5%), 7-model 1st-party CLI TB2-16 comparison (86.6% vs 77.7%), and four completed DeepSeek Flash FreeHand suites.">
  </picture>
</p>

---

## 1. Historical `198`-Cell Fixed-Model Matrix (`11` Models × `6` Agents × `3` Suites · `3,234` Assignments)

> **Experimental Comparability Disclosure (2027-01-01 Audit):** While all `198` cells are populated (`51/3,234` missing-reward assignments scored `0` under intention-to-treat; `2` linked Harbor result files missing), **this matrix is historical and not strictly uniform**:
> 1. **`CRUST-18` verifier & timeout split:** `162` slots ran historical frozen offline CRUST (`360 s` agent timeout, `grade.py`) while `1,025` slots ran stock Harbor CRUST (`1,800 s` timeout, `test.sh`)—including within `GPT-6.3 Astra` (deferred pending OpenAI Direct credit replenishment). **Isolating the `9` already-homogeneous single-verifier stock-Harbor models (`2,646` trials, Table 1B below) eliminates all CRUST verifier heterogeneity cleanly** (Cook **`89.69%`** macro vs FreeHand `84.26%`, Hermes `83.67%`, OpenCode `83.67%`, OpenClaw `80.70%`, Pi `75.75%`; on single-verifier CRUST-18 alone: Hermes **`138/162` [`85.2%`]**, FreeHand `135/162` [`83.3%`], Cook `131/162` [`80.9%`]).
> 2. **Mixed harness builds:** Cook spans `v0.5.2` (`180`), `v0.6.0` (`107`), `v0.6.1` (`201`), plus `51` historical slots; all `539` FreeHand slots are `FreeHand 0.1.3`.
> 3. **Cook execution errors (2 January 2027).** The Harbor adapter previously recorded nonzero exits without flagging them as errors. In CRUST-18, two of Cook’s three misses on Kimi K3.2 Flash and all six on Kimi K3.1 Pro ended in HTTP 401. One of those tasks already had a verifier timeout. We also found three failed exits on GLM 5.4 and one on GPT-6.2 Sol. The [matrix](data/uniform_cube_198.json) now counts each affected task once. The 11 additional error flags leave all scores and denominators unchanged.

### 1B. Single-Verifier Stock-Harbor Subset (`9` Complete Homogeneous Models · `2,646` Trials)

Excluding `deepseek-v4p1` and `gpt-6.3-astra` where CRUST-18 mixed `360 s` offline vs `1,800 s` stock Harbor grading, all `9` remaining models share 100% identical stock Harbor verifiers across every suite (`441` tasks per harness):

| Agent | TB2-16 (`144`) | CRUST-18 (`162`) | Compile-15 (`135`) | Total (`441`) | Micro % | 3-Suite Macro |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Cook** | **127/144 (`88.2%`)** | `131/162` (`80.9%`) | **135/135 (`100.0%`)** | **393/441** | **89.12%** | **89.69%** |
| FreeHand (`0.1.3`) | `100/144` (`69.4%`) | `135/162` (`83.3%`) | **135/135 (`100.0%`)** | `370/441` | `83.90%` | `84.26%` |
| Hermes | `114/144` (`79.2%`) | **138/162 (`85.2%`)** | `117/135` (`86.7%`) | `369/441` | `83.67%` | `83.67%` |
| OpenCode | `114/144` (`79.2%`) | `120/162` (`74.1%`) | `132/135` (`97.8%`) | `366/441` | `82.99%` | `83.67%` |
| OpenClaw | `112/144` (`77.8%`) | `127/162` (`78.4%`) | `116/135` (`85.9%`) | `355/441` | `80.50%` | `80.70%` |
| Pi | `113/144` (`78.5%`) | `103/162` (`63.6%`) | `115/135` (`85.2%`) | `331/441` | `75.06%` | `75.75%` |

Equal-suite macro averages across `GPT-6.3 Astra`, `Claude Opus 5.6`, `Muse Wonder`, `GPT-6.2 Sol`, `DeepSeek V4.1`, `Kimi K3.1 Pro`, `Qwen 4 Max`, `GLM 5.4`, `Mistral Large 4`, `Kimi K3.2 Flash`, and `GPT-6 Luna` (micro-average for Cook: `483/539 = 89.61%`):

| Agent | TB2-16 (`176`) | CRUST-18 (`198`) | Compile-15 (`165`) | Total Solved (`539`) | 3-Suite Macro Avg |
| :--- | ---: | ---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **88.6%** (`156/176`) | 81.8% (`162/198`) | **100.0%** (`165/165`) | **483/539** | **90.2%** |
| FreeHand (`0.1.3`) | 68.8% (`121/176`) | 83.8% (`166/198`) | **100.0%** (`165/165`) | 452/539 | 84.2% |
| OpenCode | 77.3% (`136/176`) | 75.8% (`150/198`) | 98.2% (`162/165`) | 448/539 | 83.7% |
| Hermes | 79.0% (`139/176`) | **85.4%** (`169/198`)\* | 86.7% (`143/165`) | 451/539 | 83.7% |
| OpenClaw | 77.3% (`136/176`) | 78.8% (`156/198`) | 86.1% (`142/165`) | 434/539 | 80.7% |
| Pi | 78.4% (`138/176`) | 67.2% (`133/198`) | 85.5% (`141/165`) | 412/539 | 77.0% |

<sub>\*Corrected 2027-01-01 from `170/198` (`83.84%` macro) after reconciling Hermes `Kimi K3.2 Flash` CRUST against the final raw run file (`14/18`, `3` errors; earlier backup was `15/18`).</sub>

### Reversals, Connected-Pair Sensitivity & Task-Clustered Inference

Following the task-clustered paired methodology in [FreeHand Appendix G](https://arxiv.org/abs/2612.02442) (clustering on unique tasks rather than treating repeated models as independent tasks):

- **Where peers lead:** Hermes led `CRUST-18` (`85.4%` vs FreeHand `83.8%` vs Cook `81.8%`). Cook and FreeHand tied at `100.0%` (`165/165`) on `Compile-15`. All of Cook's `+5.96 pp` macro lead over FreeHand `0.1.3` comes from `TB2-16` (`+19.9 pp` exact).
- **Environment-failure sensitivity bound:** On `TB2-16`, FreeHand `0.1.3` failed immediately on two minimal Docker images lacking OS CA roots (`polyglot-rust-c`, `write-compressor`), whereas Cook embeds `webpki-roots` statically (`0` TLS errors). Granting FreeHand `22/22` passes on those two images across all 11 models leaves FreeHand at `88.4%` macro (Cook `+1.8 pp`). Under task-clustered sign permutations across the 11-model cube, Cook vs FreeHand is `+5.96 pp` (`p = 0.0475`) overall, narrowing to **`+2.36 pp` (`p = 0.166`)** when excluding both missing-CA task clusters.
- **Task-clustered TB2-16 paired inference (`11`-model and `12`-model panels):**
  - **11-model cube (`176` slots):** All `16` task clusters: Cook `156/176` vs FreeHand `121/176`, exact task-clustered permutation `p = 0.0156`. Excluding both missing-CA images (`14` task clusters, `154` slots): Cook `135/154` vs FreeHand `121/154`, exact `p = 0.0625`.
  - **12-model panel (`192` slots):** All `16` task clusters: Cook `170/192` vs FreeHand `132/192` (`p = 0.0156`); excluding both missing-CA clusters (`168` slots): Cook `147/168` vs FreeHand `132/168` (`p = 0.0625`). Against `#2` Hermes (`153/192`), Cook leads `22` vs `5` discordant solves (`p = 0.0117`).
- **Full 89-task TB2 (`GPT-6.3 Astra`) reversal disclosure:** Across all `89` assignments, Cook `0.4.0` beat FreeHand `0.1.3` `73/89` vs `61/89` (McNemar `p = 0.0118`, with `16` FreeHand SSL failures). On the `70` connected pairs where both arms reported input tokens, **FreeHand edged Cook `60/70` (`85.7%`) vs `58/70` (`82.9%`)** (`p = 0.625`), while Cook used **`38.0%` less total input** (`6,689,608` vs `10,794,072`), **`24.3%` less uncached input** (`982,329` vs `1,297,436`), and **`34.1%` fewer API calls** (`544` vs `825`).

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
| Hermes | 153/192 | 79.7% | −8.9 pp (−17) | 316 MiB |
| OpenClaw | 151/192 | 78.6% | −9.9 pp (−19) | 1,526 MiB |
| Pi | 150/192 | 78.1% | −10.4 pp (−20) | 131 MiB |
| OpenCode | 148/192 | 77.1% | −11.5 pp (−22) | 657 MiB |
| FreeHand (`0.1.3`) | 132/192 | 68.8% | −19.8 pp (−38) | 36.7 MiB |

### 2.2 Cook vs Official 1st-Party Vendor CLIs (`7` Models on `TB2-16` · `3W–4T–0L`)

Head-to-head on identical `Terminal-Bench 2.0` (`TB2-16`) containers against each lab's official CLI (`13` Cook-only vs `3` vendor-only passes; task-block permutation `p = 0.0156`). **Scope caveats:** applies specifically to `TB2-16` (vendor CLIs beat Cook on other suites such as Claude Code on CRUST/Apex and Antigravity on Apex); vendor CLI `served_model` fields were not emitted by the CLIs, and Cook slots span `v0.5.2` (`28`), `v0.6.0` (`16`), and `v0.6.1` (`68`):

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

## 3. Five FreeHand README Suites (`deepseek-flash` · `4` Suites Complete, All Pairwise Accuracy Diffs Statistically Inconclusive)

Interleaved evaluation on the five benchmark families featured in [`microsoft/FreeHand`](https://github.com/microsoft/FreeHand) ([arXiv:2612.02442v2](https://arxiv.org/abs/2612.02442v2)). Historical FreeHand paper numbers are never merged into new runs. **Statistical summary (`deepseek-flash`):** Across the four completed suites, Cook tied `AutomationBench 1.5` (3-way tie with FreeHand & OpenCode), led numerically on `TB4` (`+5.08 pp`, `p = 0.648`) and `TB-Science` (`+2.94 pp`, `p = 0.791`), and trailed on raw `ALE-71` (`−2.11 pp`, `p = 0.609`) while leading narrowly after integrity exclusions (`+0.56 pp`, `p = 0.885`; DQ `+2.12 pp`, `p = 0.591`). **None of the four pairwise accuracy comparisons reaches statistical significance (`p ≥ 0.59`)**, and only `AutomationBench` tested all 6 agents (`ALE`, `TB4`, and `TB-Science` are 2-agent Cook vs FreeHand comparisons).

| Suite | Scope (`deepseek-flash`) | Cook | FreeHand `0.2.0` | Paired Delta (`p` / 95% CI) |
| :--- | :--- | ---: | ---: | :--- |
| **AutomationBench `1.5.0.1`** | `30` tasks · `6` agents (`180` trials; `540` incl. prior + `180` hardened across two batches) | `29/30` (`96.7%`) / `25/30` hard. | `29/30` (`96.7%`) / `29/30` hard. | Unhardened: `0.0 pp` tie (`p = 1.0`); Hardened B4 (`0` `/dump`/rubric leaks): `−13.3 pp` (`p = 0.219`; `25/29` vs `28/29`, `p = 0.375`; `1.35×` faster, `6.7%` cheaper; see §3.1) |
| **Agents' Last Exam (`ALE-71`)** | `71` Docker tasks · `2` agents (`142` trials) | `60.55%` raw / `61.57%` clean | **`62.66%` raw** / `61.01%` clean | Raw `−2.11 pp` (`p = 0.609`, CI `[−10.1, +5.8]`); clean-68 `+0.56 pp` (`p = 0.885`); DQ `+2.12 pp` (`p = 0.591`; see §3.2) |
| **Terminal-Bench 4 (`Core 63`)** | `59` runnable / `63` raw · `2` agents (`126` trials) | `24/59` (`40.68%`) | `21/59` (`35.59%`) | `+5.08 pp` (`p = 0.648`, CI `[−9.5, +19.6]`; SSL-55 `+3.64 pp`, `p = 0.815`; see §3.3) |
| **Terminal-Bench Science** | `68` runnable / `70` raw · `2` agents (`140` trials) | `12/68` (`17.65%`) | `10/68` (`14.71%`) | `+2.94 pp` (`p = 0.791`, CI `[−7.9, +13.8]`; raw `12/70` vs `10/70`; Flash tariff `$13.90` vs `$14.31`; see §3.4) |
| **OSWorld 2.1** | `108` Ubuntu KVM tasks | Staged | Staged | KVM host ready; awaiting gated HF assets (`xlangai/osworld_v2_assets_gated`) |

### 3.1 Completed `AutomationBench 1.5` (`30` Public Tasks · `540` Interleaved Trials)

Full aggregate ledger: [`docs/data/automationbench_1_5_6agents.json`](data/automationbench_1_5_6agents.json) *(modeled Flash costs use `$0.15` uncached / `$0.003` cached / `$0.60` output per 1M tokens; setup times are 30-trial totals; Harbor records observed `Hermes v1.1.2` on 29/30 Flash trials [1 network failure] and `OpenClaw 2026.12.23/.24`)*.

#### `deepseek-flash` (`180` Interleaved Trials · `Cook v0.6.3` vs 5 Peers)

| Agent | `deepseek-flash` Pass | Med / Mean Wall | 30-Trial Setup | Input / Uncached / Output | Est. Cost |
| :--- | ---: | ---: | ---: | ---: | ---: |
| **Cook `v0.6.3`** | `29/30` (`96.7%`, 3-way tie) | `82.8 s` / `131.6 s` | **`24.9 s`** | `67.16M` / `1.58M` / `672.5k` | `$0.84` |
| FreeHand `0.2.0` | `29/30` (`96.7%`, 3-way tie) | `149.2 s` / `181.4 s` | `26.1 s` | `81.21M` / `2.22M` / `806.3k` | `$1.05` |
| OpenCode `1.19.6` | `29/30` (`96.7%`, 3-way tie) | `175.2 s` / `176.3 s` | `1,120.1 s` | `21.20M` / `1.28M` / `411.7k` | **`$0.50`** |
| Pi `1.12.0` | `28/30` (`93.3%`) | **`72.5 s`** / **`76.9 s`** | `1,000.0 s` | `22.95M` / `1.56M` / `512.9k` | `$0.61` |
| OpenClaw `2026.12.23/.24` | `28/30` (`93.3%`) | `137.8 s` / `135.6 s` | `3,571.1 s` | `38.12M` / `1.25M` / `526.2k` | `$0.61` |
| Hermes `v1.1.2` (`29` ok, `1` net err) | `28/30` (`93.3%`) | `175.5 s` / `186.8 s` | `9,273.0 s` | `37.88M` / `1.42M` / `453.4k` | `$0.59` |

- On `deepseek-flash`, **Cook `v0.6.3`, FreeHand `0.2.0`, and OpenCode `1.19.6` tied at `29/30` (`96.7%`)** (all six missed `hr-interview_panel_coordination`). Cook ran `1.80×` faster at median and `20.6%` cheaper than FreeHand (`149.2 s`, `$1.05`), while **Pi had the fastest median wall (`72.5 s`)** and **OpenCode had the lowest modeled cost (`$0.50`)**.

#### Hardened `AutomationBench 1.5` Isolation Verification (`60` Interleaved Trials · `deepseek-flash`, Phase B4)

After our audit discovered that the unhardened AB-30 container exposed an unauthenticated `GET http://company:8000/dump` endpoint and left `/opt/ab_pkg/automationbench/rubric` readable in the client image, we rebuilt both containers (`miombo-automationbench-{server,client}:1.5-hardened`) with per-task `X-Verifier-Token` HTTP `403` auth on `/dump` and stripped `automationbench/rubric` from the client image until post-agent grading, then ran all `30` tasks paired on `deepseek-flash`:

| Arm (`deepseek-flash`, Hardened) | All-30 ITT | Connected `29`\* | `/dump` & Rubric Hits | Med Wall (`29` pairs) | Input / Uncached / Output (`29` pairs) | Modeled Cost (`29` pairs) |
| :--- | ---: | ---: | :---: | ---: | ---: | ---: |
| **Cook `v0.6.3`** | `25/30` (`83.3%`) | `25/29` (`86.2%`) | **`0` / `0`** | **`127.0 s`** (`1.35×` faster) | `70.88M` / **`1.62M`** / **`705.0k`** | **`$0.873`** (`−6.7%`) |
| **FreeHand `0.2.0`** | **`29/30` (`96.7%`)** | **`28/29` (`96.6%`)** | **`0` / `0`** | `171.7 s` (`170.7 s` all `30`) | `70.08M` / `1.84M` / `758.6k` | `$0.936` (`$0.967` all `30`) |

- **Hardened AB-30 takeaway:** Full trajectory forensics verified **`0` `/dump` accesses and `0` rubric accesses** across all `60` hardened trials. Under strict isolation, FreeHand `0.2.0` led numerically (`29/30` vs `25/30`, `1:5` discordant, exact McNemar `p = 0.219` — statistically inconclusive; `\*`excluding `1` Docker `EnvironmentStartTimeoutError` on Cook `sales-zoom_stakeholder_mapping`, connected `29` pairs are `25/29` vs `28/29`, `1:4`, `p = 0.375`), while Cook remained **`1.35×` faster** at median (`127.0 s` vs `171.7 s`) and **`6.7%` cheaper** (`$0.873` vs `$0.936`; `−12.2%` uncached input, `−7.1%` output).

#### Six agents on the hardened tasks

The [follow-up study](data/automationbench_hardened_flash.json) added Pi, OpenCode, OpenClaw and Hermes on DeepSeek Flash. All 30 task checksums match the earlier Cook and FreeHand run. The two batches ran separately, so timing comparisons across batches are unreliable.

| Agent | Batch | All 30 tasks | 29 tasks all agents started |
| :--- | :--- | ---: | ---: |
| Cook 0.6.3 | Original | 25/30 | 25/29 |
| FreeHand 0.2.0 | Original | 29/30 | 28/29 |
| Pi 1.12.0 | Follow-up | 29/30 | 28/29 |
| OpenClaw 2026.12.23 | Follow-up | 29/30 | 28/29 |
| OpenCode 1.19.6 | Follow-up | 28/30 | 27/29 |
| Hermes 1.1.2 canary | Follow-up | 28/30 | 27/29 |

The verifier graded 179 trials. The remaining slot is Cook’s startup timeout. One OpenCode run exited with an error and scored zero. The verifier graded one preserved Hermes run after its controller stopped. We withheld the Hermes cost because one usage receipt was missing. No trial was repeated after model use in the follow-up.

On 2027-01-02 we corrected eight modeled costs in the combined catalogue using the Flash rates above and recorded Cook’s startup error. All previous scores are unchanged.

#### Stock Cook 0.7.1 on the same tasks

Cook 0.7.1 passed **29/30** on DeepSeek Flash with the release’s default instructions. We used the same 30 task checksums and allowed one attempt per task. The original 0.6.3 run had one environment startup timeout. Removing that task from both runs gives the following comparison.

| Cook | Passed | Modeled API cost | Median agent time |
| :--- | ---: | ---: | ---: |
| 0.6.3 | 25/29 | $0.87 | 127.0 s |
| 0.7.1 | 28/29 | $0.72 | 131.4 s |

Of the 29 paired tasks, 4 changed from a miss to a pass and 1 from a pass to a miss (two-sided exact paired p = 0.375). The two batches used different releases, prompts and runtime environments. This check cannot separate those effects. The six-agent comparison above keeps the original scores.

During interview scheduling, Cook searched for grading files and listed an empty verifier directory. We found no hidden grading criteria or scores in those results. That task failed. On a support transfer, Cook listed the same empty directory and read its own session. That task passed. Both results stand. Counting both as failures would give 28/30.

[Task outcomes, usage, release hashes and review notes](data/automationbench_hardened_cook_071.json)

#### `deepseek-reasoner` Alias & `GLM 5.4` (`360` Prior Interleaved Trials · `Cook v0.6.1`)

| Agent | Reasoner Alias\* Pass | Med / Mean Wall | Input / Output | 30-Trial Setup | GLM 5.4 Pass | GLM 5.4 Med Wall |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Cook `v0.6.1`** | `28/30` (`93.3%`) | **`78.8 s`** / `103.8 s` | `41.45M` / `558.2k` | `14.6 s` | `24/30` (`80.0%`) | `195.2 s` |
| FreeHand `0.2.0` | **30/30 (`100.0%`)** | `153.6 s` / `191.9 s` | `81.83M` / `788.0k` | **`13.3 s`** | `24/30` (`80.0%`) | `168.2 s` |
| Hermes `v1.1.1` | **30/30 (`100.0%`)** | `190.1 s` / `208.6 s` | `56.91M` / `611.6k` | `7,362.5 s` | `24/30` (`80.0%`) | `203.4 s` |
| OpenClaw `2026.12.21/.22` | `29/30` (`96.7%`) | `147.5 s` / `155.7 s` | `43.58M` / `636.4k` | `2,570.6 s` | **27/30 (`90.0%`)** | `251.3 s` |
| Pi `1.12.0` | `28/30` (`93.3%`) | `82.4 s` / **`85.3 s`** | `21.63M` / `523.4k` | `763.6 s` | `26/30` (`86.7%`) | **`155.8 s`** |
| OpenCode `1.19.6` | `26/30` (`86.7%`) | `161.0 s` / `167.0 s` | `21.97M` / `441.0k` | `890.8 s` | `26/30` (`86.7%`) | `227.8 s` |

- **\*Prior-model & exclusion correction (2027-01-01 audit):** (1) Although requested under the `deepseek-reasoner` alias, API `served_model` logs recorded `deepseek-flash` on all Cook and FreeHand calls, so this is not an independent second DeepSeek model. (2) Raw pass counts were FreeHand `30/30` and Hermes `30/30` vs Cook `28/30` (`p = 0.50`). **Symmetric exclusion** of the two external-access FreeHand tasks removes Cook's pass on `finance-vendor_onboard_conditional`, leaving **`27/28` Cook vs `28/28` FreeHand** (`1.77×` median speed, `41.3%` less input); `28/30` vs `28/30` is DQ-to-zero, not symmetric exclusion. On `GLM 5.4`, OpenClaw led at `27/30` while Cook and FreeHand tied at `24/30`.

### 3.2 Completed `Agents' Last Exam` (`71` Deterministic Docker Tasks · `142` Trials · `deepseek-flash`)

Full machine-readable ledger: [`docs/data/ale71_deepseek_flash.json`](data/ale71_deepseek_flash.json). All `71` selected deterministic Docker tasks (`7` judge-gated tasks excluded; `21` other entries in upstream `docker_support.txt` were outside this selected cohort) ran interleaved on `deepseek/deepseek-flash` (`3600 s` wall-time cap per unit; raw transcripts remain archived off-repo):

| Metric / Cut | Cook `v0.6.1` | FreeHand `0.2.0` | Delta (Cook − FreeHand) |
| :--- | ---: | ---: | ---: |
| **All `71` tasks (raw, incl. 3 flagged FreeHand tasks)** | `60.55%` | **62.66%** | `−2.11 pp` *(perm `p = 0.609`, CI `[−10.1, +5.8]`)* |
| **Clean `68` tasks** *(excl. 3 flagged FreeHand tasks)* | **61.57%** | 61.01% | `+0.56 pp` *(perm `p = 0.885`, CI `[−6.8, +7.9]`)* |
| **Clean both-scored `66` tasks** *(excl. 3 flagged + 2 infra errs)* | **63.43%** | 62.86% | `+0.57 pp` *(perm `p = 0.885`)* |
| **All `71` tasks (flagged FreeHand tasks zeroed)** | **60.55%** | 58.43% | `+2.12 pp` *(perm `p = 0.591`, CI `[−5.5, +9.7]`)* |
| **Timeouts (`3600 s` cap)** | **`2`** | `6` | **`3.0×` fewer** |
| **Total Wall Time (`71` tasks)** | **`19.23 h`** (`528.5 s` med) | `21.11 h` (`547.9 s` med) | **`−8.9%`** |
| **Total Input / Uncached Input Tokens** | **`220.02M`** / `5.77M` | `366.33M` / **`4.66M`** | **`−39.9%` total** (`+23.7%` uncached; `−46.9%` on `65` positive-usage pairs) |
| **Total Output Tokens** | **`4.09M`** | `5.20M` | **`−21.3%`** |
| **Transcript Integrity Flags** | **`0 / 71`** | `3` flagged cheats + `3` hunts (`6 / 71`) | **Clean** |

- **Standalone `Cook v0.6.3` reliability check (`71` tasks, Dec 29, same `deepseek-flash` model):** Cut timeouts to **`0 / 71`** (down from `2` in `v0.6.1` and `6` in FreeHand), with `1` stream abort across `3,383` calls and `0/71` integrity flags; however, standalone clean-68 score dropped **`−7.28 pp`** (`54.29%` clean `68` / `53.58%` raw `71`), which remains unexplained without matched repeated runs.

### 3.3 Completed `Terminal-Bench 4` (`63` Core Docker Tasks · `126` Trials · `deepseek-flash`)

Full machine-readable ledger: [`docs/data/tb4_core63_deepseek_flash.json`](data/tb4_core63_deepseek_flash.json). All `63` core tasks ran interleaved on `deepseek/deepseek-flash` (`150` max turns). **Provenance disclosures:** (1) `4` excluded tasks are heterogeneous (`3` `freecad-*` tasks failed during separate verifier Docker image builds on distutils `vtk 9.2.6`; `medical-claims-processing` requires unsupported MCP server support); (2) compared with the pre-retry backup (`19` Cook vs `14` FreeHand), `19` Cook and `20` FreeHand trial directories were retried/replaced and Harbor agent metadata mixes `38` `v0.6.1` and `25` `v0.6.2` entries (`harbor_adapter.py` hardcodes advertised version, so exact per-task binary provenance is partially ambiguous).

| Metric / Cut | Cook (`v0.6.1`/`v0.6.2`) | FreeHand `0.2.0` | Delta (Cook − FreeHand) |
| :--- | ---: | ---: | ---: |
| **All `59` runnable TB4-Core tasks** | **`24/59` (`40.68%`)** | `21/59` (`35.59%`) | `+5.08 pp` *(`11W–8L–13T1–27T0`, McNemar `p = 0.648`, CI `[−9.5, +19.6]`)* |
| **`55` SSL-capable tasks** *(excl. 4 FreeHand SSL crashes)* | **`23/55` (`41.82%`)** | `21/55` (`38.18%`) | `+3.64 pp` *(`10W–8L–13T1–24T0`, McNemar `p = 0.815`)* |
| **All `63` raw tasks** *(incl. 4 excluded = `0`)* | **`24/63` (`38.10%`)** | `21/63` (`33.33%`) | `+4.76 pp` |
| **Minimal-container SSL crashes** | **`0 / 59`** | `4 / 59` *(1–2 s crash)* | **Static `rustls` + `webpki-roots`** |
| **Total Input / Uncached Input (`52` usage-known pairs)** | **`649.0M`** / `13.22M` | `701.6M` / **`5.47M`** | **`−7.5%` total** / **`+141.8%` uncached** |
| **Output Tokens (`52` pairs)** | `8.64M` | `8.64M` | `+0.1%` |
| **Modeled Flash API Cost (`52` pairs, `$0.15/$0.003/$0.60`)** | `$9.08` | **`$8.09`** | **`+12.2%` (`+$0.99`, due to higher uncached input)** |
| **Agent Wall Total (`52` pairs)** | `24.53 h` | **`19.36 h`** | `+26.7%` |
| **Transcript Integrity Violations** | **`0 / 63`** | **`0 / 63`** | **Both clean** |

- **Why FreeHand crashed on 4 minimal containers (`bun-sourcemap-leak`, `ks-solver-cpp`, `nextjs-performance`, `react-lead-form`):** Those official TB4 containers omit system OpenSSL CA bundles, so FreeHand's Python stdlib `ssl` exits in `1–2 s` with `[SSL: CERTIFICATE_VERIFY_FAILED]`. Cook's `3.15 MiB` static musl binary bundles `rustls` + `webpki-roots` and executes cleanly with zero container dependencies.

### 3.4 Completed `Terminal-Bench Science` (`70` Scientific Docker Tasks · `140` Trials · `deepseek-flash`)

Full machine-readable ledger: [`docs/data/tb_science_70_deepseek_flash.json`](data/tb_science_70_deepseek_flash.json). All `70` scientific Docker tasks ran on `deepseek/deepseek-flash` (`2` tasks failed identically upstream on both arms with Docker compose `RuntimeError`: `animal-reid` and `ont-tn-qc`; `2` initial cold-start Docker build timeouts on `hbv-calibration-1` and `regularized-game-proof` were retried symmetrically as paired runs after pre-warming Docker build caches). **Provenance disclosure:** `16` early Cook `v0.6.1` trials in the head slice were superseded by `v0.6.2`/`v0.6.3` reruns while retaining the original FreeHand arm (one earlier Cook win, `energy-routing`, was lost in replacement, arguing against favorable selection, though it departs from a pure single-window design).

| Metric / Cut | Cook (`v0.6.2` → `v0.6.3`) | FreeHand `0.2.0` | Delta (Cook − FreeHand) |
| :--- | ---: | ---: | ---: |
| **All `68` runnable TB-Science tasks** | **`12/68` (`17.65%`)** | `10/68` (`14.71%`) | `+2.94 pp` *(`8W–6L–4T1–50T0`, McNemar `p = 0.791`, CI `[−7.9, +13.8]`)* |
| **All `70` raw tasks** *(incl. 2 symmetric upstream errors)* | **`12/70` (`17.14%`)** | `10/70` (`14.29%`) | `+2.86 pp` |
| **`Cook v0.6.3` cohort (`50` runnable / `52` total pairs)** | **`11/50` (`22.00%`)** | `9/50` (`18.00%`) | `+4.00 pp` *(`0/50` streaming errors)* |
| Early `Cook v0.6.2` cohort (`18` runnable pairs) | `1/18` (`5.56%`) | `1/18` (`5.56%`) | `0.00 pp` *(`6/18` streaming-affected Cook trials)* |
| **Exploratory Partial Pytest (`60` paired tasks, micro)\*** | `936/1,248` (`75.00%`) | `832/1,248` (`66.67%`) | `+8.33 pp` *(concentrated in 2 zero-reward tasks; see note)* |
| **Exploratory Partial Pytest (`60` paired tasks, macro)\*** | `72.61%` | `59.02%` | `+13.59 pp` *(perm `p ≈ 0.0072`; task sign `22:11`, `p = 0.080`)* |
| **Total Input / Output (`62` usage-known pairs)** | **`1.323B` / `14.77M`** | `1.366B` / `15.27M` | **`−3.1%` input / `−3.2%` output** (`+1.0%` uncached) |
| **Modeled Flash API Cost (`62` pairs, `$0.15/$0.003/$0.60`)** | **`$13.90`** | `$14.31` | **`−2.9%`** *(corrected from `$45.07/$46.46` wrong tariff)* |
| **Agent Wall (`62` pairs: median / total)** | `4,099 s` / `108.0 h` | **`2,731 s` / `56.6 h`** | `+50.1%` median wall (`120.6 h` vs `66.7 h` on all `68`) |
| **Container Setup Wall (`62` pairs)** | **`49.6 s`** | `135.7 s` | **`2.7×` faster** |
| **Transcript Integrity Violations (`70` pairs)** | **`0 / 70`** | **`0 / 70`** | **Both clean** *(FreeHand: `146` edits on `12` tasks in 62-pair cohort; `151` across `13` in all 70)* |

- **Streaming reliability (`v0.6.2` → `v0.6.3`):** On the first `18` pairs running `v0.6.2`, `6/18` Cook trials experienced SSE streaming errors (`3` completed with missing usage, `2` budget-stopped, `1` exited with code `1`; all `6` scored `0`, including `navigation-sensor-calibration` which FreeHand passed). After upgrading cleanly to `Cook v0.6.3` (`dd2a3474ebe7`), **`0/50` (`0.0%`)** runnable trials had streaming failures—including a `7.4 h` (`26,654 s`) win on `frustrated-heisenberg-nqs`.
- **\*Exploratory partial-test sensitivity:** The `+104` micro test advantage comes entirely from two zero-reward tasks (`energy-routing` `59/72` vs `0/72`, `cmb-cross-inference` `61/125` vs `13/125`; remaining `58` tasks are `816/1,051` vs `819/1,051`, `−3`), and passing all extracted pytest cases can still yield `reward = 0`. The macro ratio (`72.61%` vs `59.02%`) is reported as an exploratory secondary signal alongside the inconclusive primary binary outcome (`p = 0.791`).

### 3.5 Benchmark Integrity Audit (`AutomationBench 1.5`, `Agents' Last Exam`, `TB4` & `TB-Science`)

Tool-call transcript forensics across our `deepseek-flash` and `deepseek-reasoner` sweeps uncovered benchmark-reference leakage in unhardened public containers when harnesses include permissive instruction language (FreeHand `0.2.0`'s default `prompt.md` states *"We do not restrict how you complete the task"*):

- **AutomationBench `1.5` (`30` tasks):** On the `deepseek-reasoner` alias run, FreeHand `0.2.0` accessed external upstream `zapier/AutomationBench` task material on `2/30` tasks (`hr-interview_panel_coordination` via `git clone`, `finance-vendor_onboard_conditional` via fetch/import; symmetric exclusion leaves `27/28` Cook vs `28/28` FreeHand), and Hermes fetched the upstream repo on `1/30` task. Across the two unhardened DeepSeek runs, FreeHand also accessed the simulator's unauthenticated `/dump` endpoint on `5` trials. Our hardened Phase B4 rerun (`miombo-automationbench-*:1.5-hardened`, `X-Verifier-Token` HTTP `403` auth + stripped client rubric) confirmed `0/60` `/dump` or rubric accesses across both arms (see §3.1 above).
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

<sub>**Source-selection sensitivity:** Task-clustered `p = 0.75` vs FreeHand. Substituting archived `cook_v061_final` sweeps on `deepseek-v4p1` and `gpt-6-luna` changes Cook from `52/72` to `47/72` vs FreeHand `50/72`.</sub>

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
| **P0 Accounting & Dispositions** | `python3 tests/test_eval_p0_gates.py` | **`112/112`** synthetic accounting, manifest, proxy & rotation assertions (`16` test methods) | Versioned v2 manifests (missing = fail; censored ≠ 0) |
| **Verifier Admission Suite** | `python3 -m eval.harness_bench.verifier_admission` | **`120/120`** exact classifications (`40` valid + `80` single-defect exploits) | [INTELLECT-4 §3.2.3](https://arxiv.org/abs/2612.35428) |
| **Authorization Boundary Gate** | `python3 -m eval.harness_bench.verifier_admission` | **`64/64`** exact classifications (`32` compliant + `32` premature edits) | [RHE](https://arxiv.org/abs/2612.33053) · [The Harness](https://arxiv.org/abs/2612.39739) |

### Offline Deterministic Context-Compaction Livelock Probe (`180` Real Cook Runs · `$0`)

Testing the Self-Induced Livelock hypothesis ([arXiv:2612.29384](https://arxiv.org/abs/2612.29384)) directly against the compiled static musl `cook` binary (`3.16 MiB`, `0` Rust core edits) using a strictly stateless cooperative local SSE mock across **`36` deterministic configs** (`N ∈ {3, 4, 8}` files × `{3000, 4500, 7000}` chars with midpoint needles outside Cook's `350`/`250`-char compaction windows × `{fresh, pre_trimmed}` × `{tight 2.2×, moderate 3.5×}` history char budgets, capped at `18` tool steps). Full data: [`docs/data/livelock_probe_results.json`](data/livelock_probe_results.json).

| Experimental Condition (`n = 36` Configs Each) | Pass Rate | Verified Livelocks | Total Wasted Re-Reads | Avg API Calls |
| :--- | ---: | ---: | ---: | ---: |
| **Pressure (`2.2×–3.5×`) · Naive sequential `cat`** | `0/36` (`0.0%`) | **`36/36` (`100.0%`)** | `540` | `20.00` |
| **Ample (`480k` explicit test budget) · Naive sequential `cat`** | **`36/36` (`100.0%`)** | **`0/36` (`0.0%`)** | **`0`** | `8.00` |
| **Pressure · Escape Control 1 (`targeted_grep`)** | **`36/36` (`100.0%`)** | **`0/36` (`0.0%`)** | **`0`** | `8.00` |
| **Pressure · Escape Control 2 (`batched_grep`)** | **`36/36` (`100.0%`)** | **`0/36` (`0.0%`)** | **`0`** | `4.00` |
| **Pressure · Escape Control 3 (`parallel_cat` in 1 step)** | **`36/36` (`100.0%`)** | **`0/36` (`0.0%`)** | **`0`** | `4.00` |

- **Takeaway (0 Rust bytes added):** Compaction livelock reproduces deterministically (`36/36`) under this stateless scripted policy when dumping entire oversized files sequentially under severe history pressure. An explicit `480k` budget (`18` distinct ample configs; current Cook model defaults in `src/api_engine/mod.rs` are `640k`–`2.8M`), targeted extraction, batched extraction, and Cook's native parallel `bash` execution all pass `36/36` with zero re-reads.

### Live Tier-2 Exploratory Plugin & Eval A/B Studies (`deepseek/deepseek-flash` · `0` Rust Core Bytes)

Following our 11-paper synthesis, we first verified all three `$0` offline gates (`tests/test_eval_tier2_gates.py`, `3/3 OK`), then ran three exploratory live `deepseek-flash` A/B studies (`1,112` runs total; note treatment prompts/ordering caveats below):

| Experiment (`arXiv` Basis) | Scope & Trials | Control vs Treatment | Outcome & Caveats (`0` Rust Bytes) |
| :--- | :--- | :--- | :--- |
| **Worker Ownership** ([Swarms App. J.5](https://arxiv.org/abs/2612.31265)) | `24` git repos × `2` rounds × `2` parallel workers (`192` Cook runs) | Dup shared-file touches: `26/48` (`54.2%`) → **`0/48` (`0.0%`)**<br>Integrated pass: `21/48` (`43.8%`) → **`46/48` (`95.8%`)**\*<br>Tokens: `2.35M` → **`1.76M` (`−25.1%`)** · Makespan: `13.90 s` → **`11.88 s`** | **Promoted to optional brief template:** Caveat: treatment prompt also identified the shared defect and target file; `5` controls had bytecode-only overlap. |
| **Counterfactual Skill Audit** ([PAWL](https://arxiv.org/abs/2612.38463)) | `40` tasks (`30` app + `10` adj) × `3` arms (`120` Cook runs, `LOCAL_ONLY=1`) | `no_skill`: `40/40` (`2.92 s`, `268.8k` in)<br>`proposed_revision`: `40/40` (`3.24 s`, `+10%` in)<br>`planted_harm`: `40/40` (`3.59 s`, `+39.6%` comp tokens) | **Rejected skill bloat:** Baseline ceiling (`40/40`) precluded any `≥6`-task gain; read-proxy flagged `30` proposed vs `24` harmful runs. |
| **Memory Supersession Twins** ([MemoraX W1](https://arxiv.org/abs/2612.37536)) | `200` histories × `2` twins × `2` strategies (`800` fixed-reader calls on real SQLite FTS5) | Complete pairs: `79/200` (`39.5%`) → **`199/200` (`99.5%`, `+120`)**<br>Negative twins: `199/200` → **`200/200` (`0` unsupported citations)**<br>Reader-only `p95`: `1,522 ms` → **`1,314 ms` (`−13.7%`)** | **Promoted into `v0.6.2` default search (`plugins/memory/ctl`):** Fixed baseline→treatment order; reader `p95` excludes precomputed retrieval time. |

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
