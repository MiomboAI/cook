[← Back to README](../README.md) · Previous: [Official Benchmarks](benchmarks.md) · Next: [Performance & Footprint →](performance.md)

# Memory: Dreaming & Verbatim Recall

**TL;DR:** Cook separates two distinct memory problems without bolting a vector database or ingest daemon onto the core:
1. **Verbatim recall (`$0` ingest LLM tokens):** Cook appends every turn verbatim to `events.jsonl` and searches it on demand with local SQLite FTS5 ([arXiv:2610.29823](https://arxiv.org/abs/2610.29823), [arXiv:2610.34073](https://arxiv.org/abs/2610.34073)). Under our 0-leak blinded 6-agent `deepseek-flash` sweep, **`Cook v0.6.2`** leads the 4-suite macro mean (`85.69%`, `+1.80 pp` over Hermes [corpus-blocked exploratory `p ≈ 0.31`], `+6.91 pp` over FreeHand) and is fastest on every suite: **BEAM `10M` (`69.98%` dev / `69.52%` prespecified untouched holdout chats 6–10 — `10/10` corpora vs FreeHand, exact 10-corpus `p = 0.00195`; `80/100` pass on both splits)**, **MemoryAgentBench Core (`93.35%`, `337/361`, `0` errors, `4.3 s` med, `+6.37 pp` vs FreeHand, context-clustered `p = 0.0049`)**, and **LongMemEval-S Sub100 (`96.0%`, `5.8 s` med)**. On full `500`-question `LongMemEval-S`, FreeHand leads numerically (`94.0%` vs Cook `v0.6.2` `92.8%`, exact McNemar `p = 0.345`, 95% CI `−3.27` to `+0.87 pp`) while Cook spends **`26%` less** (`$1.04` vs `$1.40`) and reads **`35%` fewer input tokens**; two exact same-config A/A repeats of frozen `Cook v0.6.2` scored `461/500` (`92.2%`) and `465/500` (`93.0%`) (`3`-run mean `92.67%`, `SD = 0.42 pp`, `4.0%–5.8%` pairwise flips vs `5.6%` Cook-vs-FreeHand flips).
2. **Continual learning / Dreaming (`FrontierMemory v1.2`):** An optional offline consolidation pass (`~$2.48` total Flash spend across `54` consolidation logs / `2,576` calls; `$0` ingest applies only to verbatim recall) reads `800` prior execution trajectories (outcome-only feedback) into a portable plain-markdown memory folder (`MEMORY.md` + linked guides). Under our **clean matched-prompt 3-generation protocol** (`clean-v2`: zero domain checklists, byte-identical base prompt, `0` exceptions across `45/45` treated + `45/45` control trials on `15` held-out tasks), pure `deepseek-flash` dreaming lifted strict passes **`5.2×`** (`6/45 = 13.33%` across `k=3` frozen no-memory controls [`2/15, 2/15, 2/15`, `SD = 0.00 pp`, mean reward `0.1889`] → `31/45 = 68.89%` across 3 independent generations [`10/15, 10/15, 11/15`, mean reward `0.6889`]; exact 15-task two-sided sign-flip permutation **`p = 0.0029`**, `10` tasks improved / `1` regressed / `4` tied). Prior `clean-v1` notes tested on `kimi-k3.1-pro` moved `6.7% → 24.4%` (`p = 0.625, 0.50, 0.125`, with `4` HTTP 401 trials including `2` controls).

Raw machine-readable dataset: [`docs/data/memory_blinded_deepseek_flash.json`](data/memory_blinded_deepseek_flash.json) · Reproduction guide: [`docs/running-benchmarks.md`](running-benchmarks.md).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-memory-dark.png">
    <img src="../charts/cook-memory-light.png" width="880" alt="Cook blinded 6-agent memory benchmarks on DeepSeek Flash (BEAM 10M, latency) and clean 3-generation FrontierMemory v1.2 dreaming results.">
  </picture>
</p>

> **Blinding & Integrity Audit Trail (2026-12-27 → 2026-12-28):**
> - **Zero-leak blinded loader (`v2`):** An internal audit caught raw `answer_*` session IDs and `_abs` corpus suffixes in our early cached `LongMemEval-S` loader. All pre-blinding `LongMemEval-S` scores were permanently withdrawn, the loader was rebuilt with opaque sequential session IDs (`s001..sNNN`) and salted corpus hashes (`0` leaks verified across `500/500` histories), and all numbers below come exclusively from the 0-leak blinded suites.
> - **Clean matched-prompt FrontierMemory protocol:** Our initial local `DeepSeek V4 Pro` screen had a one-line base-prompt difference between treated and control runs plus structured domain hints. We replaced it with a byte-identical base-prompt control, domain-agnostic consolidation, and `3` independent memory generations (Section 1 below; early screen archived in `<details>`).
> - **Cost & telemetry reconciliation (2027-01-01 audit):** (1) Vector RAG's BEAM 4-scale cost is computed with single-ingest indexing (`$1.82` across 20 corpora, predicting a `~38`-query/corpus break-even crossover vs Cook's `$1.10`). (2) **Hermes memory token/cost quarantine:** Audit found `759/760` Hermes memory records report `cached_tokens > input_tokens` (disjoint vs inclusive provider usage), causing `arms.py` to clamp uncached input to `0` and understate Hermes spend (e.g. BEAM `$0.54` vs `~$1.29` under disjoint accounting). All Hermes memory token and cost cells below are quarantined (`—*`) pending provider-level reconciliation.

---

## 1. FrontierMemory v1.2 — Clean 3-Generation Continual Learning (Dreaming)

[FrontierMemory v1.2](https://frontiermemory.com) measures whether an agent can distill generalizable operational skills from `800` historical trajectories (outcome-only feedback) into a portable `MEMORY.md` folder (`≤ 8 MiB`), then solve `15` held-out multi-step software and operations tasks (strict pass, `reward ≥ 1.0`).

**Protocol invariants:** Byte-identical base system prompt for control and treated runs, generic domain-agnostic consolidation instructions (zero task/domain checklists), and **3 independent memory generations** evaluated separately (`45` held-out trials per reader model):

| Reader Model (Protocol) | No-Memory Control | Gen 1 | Gen 2 | Gen 3 | 3-Gen Mean (`45` Trials) | Lift vs Control |
| :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| **`deepseek/deepseek-flash` (`clean-v2`)** | **`6/45` (`13.33%`, `k=3`: `2/15 × 3`)** | `10/15` (`66.7%`) | `10/15` (`66.7%`) | `11/15` (`73.3%`) | **`31/45` (`68.89%`)** | **`5.2×` (`+55.6 pp`, `p = 0.0029`)** |
| `deepseek/deepseek-flash` (`clean-v1` prior) | `6/45` (`13.33%`, `k=3`) | `9/15` (`60.0%`) | `8/15` (`53.3%`) | `8/15` (`53.3%`) | `25/45` (`55.6%`) | `4.2×` (`+42.2 pp`, `p = 0.0078`) |
| `kimi-k3.1-pro` (low, `clean-v1`\* ) | `1/15` (`6.7%`, `k=1`) | `3/15` (`20.0%`) | `3/15` (`20.0%`) | `5/15` (`33.3%`) | `11/45` (`24.4%`) | `3.7×` (`+17.8 pp`) |

- **Consistency & `k=3` control validation (`clean-v2`, pure `deepseek-flash`):** All `45/45` treated trials and `45/45` frozen no-memory control trials completed with `0` runtime/infra exceptions (`10–12` markdown files, `134–175 KiB` per dreamed folder). Every one of the `k=3` frozen no-memory runs scored identically (`2/15 = 13.33%`, mean reward `0.1889`, `SD = 0.00 pp`: `enterpriseops-csm-26d1b04a` `3/3`, `cookie-store-compositional-changelog` `2/3`, `apex-brightpath-market-share` `1/3`, `apex-eurogrid-curtailment` `0.833` partial on `3/3`, `0/3` on the remaining `11` tasks). Across `3` independent dreaming generations, `9/15` held-out tasks passed **`3/3`** and `12/15` (`80.0%`) passed in at least one generation; paired across all `15` tasks, dreaming beat the `k=3` control by **`+55.56 pp`** (**exact 15-task two-sided sign-flip permutation `p = 0.00293`** on full-pass rate, `p = 0.00391` on mean reward; `10` tasks improved, `1` regressed, `4` tied). Offline consolidation cost `~$2.48` across `54` logs (`2,576` Flash calls); `3/15` APEX tasks use Flash in the grader loop.
- **\*Kimi transfer caveat:** Kimi was evaluated on `clean-v1` notes (not `clean-v2`), hit `4` HTTP 401 failures (including `2` control trials), and had individual paired `p = 0.625, 0.50, 0.125`.

---

## 2. Blinded 6-Agent Verbatim Recall (`deepseek/deepseek-flash`)

All six persistent and coding agents (`Cook v0.6.2`, `FreeHand 0.2.0`, `Pi 1.12.0`, `Hermes v1.1.1`, `OpenCode 1.19.6`, `OpenClaw 2026.12.21`) were evaluated on the exact same model (`deepseek/deepseek-flash`) and identical opaque-ID read-only corpora (`$0` ingest LLM tokens, `0` leaks). **Scoring & integration notes:** BEAM, LongMemEval, and LoCoMo use cross-model `kimi-code/k3.2-flash` judging (`jbad = 0`), whereas MemoryAgentBench Core (`361q`) uses benchmark-native deterministic checks (`200` substring exact-match, `90` ICL, `71` detective). Execution wrappers in `cook-mem-bench/bench/arms.py` differ in host vs container isolation across peers, so wall-clock latency reflects harness + integration overhead together; reported medians use an upper-middle order statistic (`±0.02 s` vs conventional median).

### 2.0 Four-Suite Blinded 6-Agent Summary (`Cook v0.6.2` vs `v0.6.1` Baseline & 5 Peers)

In `v0.6.2`, adding Lucene-style multi-term overlap BM25-OR supplementation to `plugins/memory/ctl` (requiring `≥2` matched terms when exact-AND already returns hits) and one sentence of clean abstention/advice guidance in `src/kernel/prompt.rs` (zero formatting restrictions) improved Cook on **every** 6-agent suite with zero regressions:

| Agent | BEAM 10M (`100q`) | MAB Core (`361q`) | LongMemEval Sub100 (`100q`) | LoCoMo conv-26 (`199q`) | 4-Suite Macro Mean |
| :--- | ---: | ---: | ---: | ---: | ---: |
| **Cook `v0.6.2`** | **69.98%** (`19.6 s`) | **93.35%** (`4.3 s`) | **96.00%** (`5.8 s`) | `83.42%` (**`4.0 s`**) | **85.69%** (**#1**) |
| Hermes `v1.1.1` | 64.81% (`68.5 s`) | 90.30% (`59.6 s`) | 92.00% (`50.9 s`) | **88.44%** (`46.4 s`) | 83.89% (`−1.80 pp`) |
| *Cook `v0.6.1` (prior)* | *67.38%* (`22.0 s`) | *91.41%* (`5.6 s`) | *90.00%* (`6.0 s`) | *82.91%* (`3.9 s`) | *82.93%* (`+2.76 pp` in `v0.6.2`) |
| Pi `1.12.0` | 67.06% (`25.1 s`) | 88.09% (`5.7 s`) | 93.00% (`6.9 s`) | 80.90% (`5.0 s`) | 82.26% (`−3.43 pp`) |
| OpenClaw `2026.12.21` | 60.52% (`60.2 s`) | 88.92% (`54.2 s`) | 93.00% (`35.8 s`) | 81.41% (`38.2 s`) | 80.96% (`−4.73 pp`) |
| OpenCode `1.19.6` | 59.13% (`127.6 s`) | 85.60% (`19.2 s`) | 91.00% (`109.6 s`) | 82.41% (`17.1 s`) | 79.54% (`−6.15 pp`) |
| FreeHand `0.2.0` | 52.23% (`36.9 s`) | 86.98% (`5.0 s`) | 94.00% (`6.8 s`) | 81.91% (`4.3 s`) | 78.78% (`−6.91 pp`) |

### 2.1 BEAM `10M` Tokens (`100` Questions · `5` Ten-Million-Token Conversations)

| Agent | Mean Rubric | Passing (`≥ 0.5`) | Errors | Median Latency | Input Tokens | Output Tokens | Query Cost |
| :--- | ---: | ---: | :---: | ---: | ---: | ---: | ---: |
| **Cook `v0.6.2`** | **69.98%** | **80/100** | **0** | **19.6 s** | `35.20M` | `545.3k` | `$1.04` |
| *Cook `v0.6.1` (prior)* | *67.38%* | *74/100* | *0* | *22.0 s* | *38.51M* | *576.1k* | *$1.14* |
| Pi `1.12.0` | 67.06% | `76/100` | 0 | 25.1 s | `63.43M` | `564.3k` | `$1.27` |
| Hermes `v1.1.1` | 64.81% | `74/100` | 0 | 68.5 s | `—*` | `610.4k` | `—*` |
| OpenClaw `2026.12.21` | 60.52% | `69/100` | 0 | 60.2 s | `65.10M` | `657.6k` | `$1.25` |
| OpenCode `1.19.6` | 59.13% | `72/100` | 0 | 127.6 s | `58.06M` | `678.0k` | `$1.41` |
| FreeHand `0.2.0` | 52.23% | `60/100` | 0 | 36.9 s | `52.01M` | `691.0k` | `$1.44` |

- **Cook `v0.6.2` vs FreeHand on BEAM 10M:** **`+17.75 pp`** rubric score (**`+20`** passing questions: `80/100` vs `60/100`; 5-conversation permutation `p = 0.0625`), **`1.89×` faster** median response (`19.6 s` vs `36.9 s`), **`28%` lower cost** (`$1.04` vs `$1.44`), and **`32%` fewer input tokens**. Against `Pi` (`67.06%`), 5-conversation permutation `p = 0.3125`.
- **Prespecified untouched BEAM `10M` Holdout (`chats 6..10`, `100` new questions, zero tuning on frozen `Cook v0.6.2`):** Because Cook `v0.6.2` ran development sweeps `r3..r8` (`63.3%..70.0%`) on `chats 1..5` before publishing `r7` (`69.98%`), we ran a prespecified holdout evaluation on the five completely untouched BEAM `10M` conversations (`chats 6..10`, `100` new questions, `10M` tokens each):

| Agent (`chats 6..10` Holdout) | Holdout Rubric (`100q`) | Pass (`≥ 0.5`) | Errors | Med Latency | Query Cost | Combined All `10` Corpora (`200q`) |
| :--- | ---: | ---: | :---: | ---: | ---: | ---: |
| **Cook `v0.6.2` (frozen)** | **69.52%** | **80/100** | **0** | `38.7 s` | **`$1.13`** | **69.75%** (`160/200`, `$2.17`) |
| Pi `1.12.0` | `68.71%` | `79/100` | `1` | **`36.0 s`** | `$1.42` | `67.88%` (`155/200`, `$2.69`) |
| FreeHand `0.2.0` | `47.08%` | `54/100` | `0` | `57.4 s` | `$1.69` | `49.66%` (`114/200`, `$3.12`) |

- **Holdout takeaway:** Frozen `Cook v0.6.2` matched its dev score (`69.52%` vs `69.98%`, `80/100` pass on both splits), confirming zero dev-set overfitting. Cook beat FreeHand on **5/5 untouched holdout corpora** (**`+22.44 pp`**, 95% CI `[+13.79, +31.09] pp`, 5-corpus `p = 0.0625`, McNemar `32:6`, `p = 2.4e-5`; `33.1%` cheaper, `46.5%` less input) and **10/10 corpora combined (`69.75%` vs `49.66%`, `+20.10 pp`, exact 10-corpus permutation `p = 0.00195`, McNemar `53:7`, `p < 1e-9`)**. Against Pi, the lead is statistically inconclusive (`+0.81 pp` holdout, `p = 1.0`; `+1.87 pp` combined 10-corpus, `p = 0.314`) while Cook uses `50.9%` less input and `20.6%` less spend on the holdout. `—*` Hermes memory input/cost quarantined (`cached_tokens > input_tokens` in `759/760` rows).

### 2.2 MemoryAgentBench Core (`361` Questions · `19` Contexts)

| Agent | Score (`n`) | Passing | Errors | Median Latency | Input Tokens | Query Cost | Status |
| :--- | ---: | ---: | :---: | ---: | ---: | ---: | :--- |
| **Cook `v0.6.2`** | **93.35%** (`361`) | **337/361** | **0** | **`4.3 s`** | `18.73M` | `$0.94` | Complete |
| *Cook `v0.6.1` (prior)* | *91.41%* (`361`) | *330/361* | *0* | *5.6 s* | *24.21M* | *$1.20* | Complete |
| Hermes `v1.1.1` | 90.30% (`361`) | `326/361` | 0 | `59.6 s` | `—*` | `—*` | Complete |
| OpenClaw `2026.12.21` | 88.92% (`361`) | `321/361` | 8 | `54.2 s` | `47.13M` | `$1.03` | Complete |
| Pi `1.12.0` | 88.09% (`361`) | `318/361` | 4 | `5.7 s` | `45.59M` | `$1.19` | Complete |
| FreeHand `0.2.0` | 86.98% (`361`) | `314/361` | 0 | `5.0 s` | `26.94M` | `$1.19` | Complete |
| OpenCode `1.19.6` | `85.60%` (`361`) | `309/361` | 13 | `19.2 s` | `26.51M` | `$1.02` | Complete |

- Cook `v0.6.2` ranks highest on both accuracy and median latency, beating FreeHand by **`+6.37 pp`** (`+23` questions, context-clustered `p = 0.0049`, `21%` cheaper) and Hermes by `+3.05 pp` (question-level `p = 0.0347`, context-clustered `p = 0.172`, `14.0×` faster) with `0` runtime errors.

### 2.3 Blinded `LongMemEval-S` Full `500` Questions (`0`-Leak Opaque IDs) & 6-Agent Sub100

| Arm / Variant | Accuracy (`500` Qs) | Errors | Median Latency | Input Tokens | Output Tokens | Query Cost |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: |
| **Cook `v0.6.2` (orig `r7`)** | `92.80%` (`464/500`) | **0** | **`5.1 s`** | **`17.58M`** (`−35%`) | `487.2k` | **`$1.04`** (`−26%`) |
| Cook `v0.6.2` (true A/A rep 1) | `92.20%` (`461/500`) | **0** | `6.3 s` | `18.53M` | `522.2k` | `$1.07` |
| Cook `v0.6.2` (true A/A rep 2) | `93.00%` (`465/500`) | **0** | `6.2 s` | `19.83M` | `541.6k` | `$1.10` |
| **Cook `v0.6.1` (`sym`, symmetric workspace)** | `93.00%` (`465/500`) | **0** | `5.6 s` | `18.02M` (`−33%`) | `512.0k` | `$1.04` (`−26%`) |
| Cook `v0.6.1` (`filesonly`, no FTS CLI) | `93.00%` (`465/500`) | 0 | `5.3 s` | `19.59M` | `523.3k` | `$1.11` |
| Cook `v0.6.1` (`ctlv2` search ablation) | `92.60%` (`463/500`) | 0 | `5.7 s` | `21.97M` | `525.1k` | `$1.22` |
| Cook `v0.6.1` (initial blind run) | `92.20%` (`461/500`) | 0 | `5.8 s` | `19.20M` | `484.4k` | `$1.07` |
| FreeHand `0.2.0` | **94.00%** (`470/500`) | 0 | `7.0 s` | `26.92M` | `684.1k` | `$1.40` |

- **Statistical interpretation & true same-config A/A noise:** On full `500q` `LongMemEval-S`, FreeHand `0.2.0` leads numerically (`470/500` vs Cook `v0.6.2` `464/500`, `11:17` discordant, **exact McNemar `p = 0.345`**, approx. 95% CI `−3.27` to `+0.87 pp`; older `Cook v0.6.1 sym` `465/500` vs FreeHand had `9:14` discordant, `p = 0.405`). To measure true stochastic variance (replacing the invalid `sym` vs `filesonly` comparison), two exact same-configuration A/A repeats of frozen `Cook v0.6.2` scored **`461/500` (`92.20%`)** and **`465/500` (`93.00%`)** (`0` errors each): 3-run mean **`92.67%` (`SD = 0.42 pp`)**, majority-of-3 **`467/500` (`93.40%`, vs FreeHand `8:11`, `p = 0.648`)**, back-to-back A/A flips **`20/500` (`4.00%`, `8:12`, `p = 0.503`)**, and all-pair A/A flips **`20–29/500` (`4.0%–5.8%`)**—matching the `28/500` (`5.6%`) Cook-vs-FreeHand discordance. Cook `v0.6.2` remains **`26%` cheaper (`$1.04` vs `$1.40`)**, **`27%` faster (`5.1 s` vs `7.0 s`)**, and uses **`35%` fewer input tokens (`17.58M` vs `26.92M`)**.
- **6-Agent `LongMemEval-S Sub100` (`100q`):** **Cook `v0.6.2` `96.0%` (`5.8 s` fastest, `$0.22`)**, FreeHand `94.0%` (`6.8 s`, `$0.28`; on the same `100` IDs inside the full `500q` runs the gap narrows to `96:95`), Pi `93.0%` (`6.9 s`, `$0.31`), OpenClaw `93.0%` (`35.8 s`, `$0.27`), Hermes `92.0%` (`50.9 s`, cost quarantined), OpenCode `91.0%` (`109.6 s`, `$0.29`) *(Cook `v0.6.1` prior: `90.0%`)*.

### 2.4 Blinded `LoCoMo conv-26` (`199` Questions: `152` Standard + `47` Adversarial · Single Conversation)

| Agent | Standard (`152` Qs) | Adversarial (`47` Qs) | Full (`199` Qs) | Median Latency | Query Cost |
| :--- | ---: | ---: | ---: | ---: | ---: |
| **Hermes `v1.1.1`** | **92.8%** | **74.5%** | **88.44%** (`176/199`) | `46.4 s` | `—*` |
| **Cook `v0.6.2`** | `90.8%` | `59.6%` | `83.42%` (`166/199`) | **`4.0 s`** | `$0.32` |
| *Cook `v0.6.1` (prior)* | *91.4%* | *55.3%* | *82.91%* (`165/199`) | *3.9 s* | *$0.35* |
| OpenCode `1.19.6` | `91.4%` | `53.2%` | `82.41%` (`164/199`) | `17.1 s` | `$0.50` |
| FreeHand `0.2.0` | `90.8%` | `53.2%` | `81.91%` (`163/199`) | `4.3 s` | `$0.38` |
| OpenClaw `2026.12.21` | `88.8%` | `57.4%` | `81.41%` (`162/199`) | `38.2 s` | `$0.43` |
| Pi `1.12.0` | `89.5%` | `53.2%` | `80.90%` (`161/199`) | `5.0 s` | `$0.40` |

- **Honest reversal:** On `LoCoMo conv-26`, Hermes leads both standard (`92.8%`) and adversarial unanswerable questions (`74.5%`, abstaining conservatively), whereas `Cook v0.6.2` finishes **`11.7×` faster** (`4.0 s` vs `46.4 s`), improved adversarial accuracy `+4.3 pp` over `v0.6.1`, and beats OpenCode, FreeHand, OpenClaw, and Pi on overall accuracy (`83.42%`).

---

## LongMemEval-S with Astra and Opus

All six agents scored 100/100 with Claude Opus 5.6. Four scored 98/100 with GPT-6.3 Astra. This 100-question sample leaves little room to separate agents. The [four-test recall comparisons](#2-blinded-6-agent-verbatim-recall-deepseekdeepseek-flash) use separate runs.

| Agent | Astra | Astra, all six answered | Opus |
| :--- | ---: | ---: | ---: |
| Cook | 98/100 | 94/95 | 100/100 |
| FreeHand | 98/100 | 94/95 | 100/100 |
| Pi | 94/100 | 93/95 | 100/100 |
| OpenCode | 98/100 | 93/95 | 100/100 |
| OpenClaw | 98/100 | 93/95 | 100/100 |
| Hermes | 97/100 | 93/95 | 100/100 |

Each agent received the same 100 questions in fresh environments, using the same histories and maximum reasoning effort. We anonymized session IDs and kept reference answers outside the worker. Opus graded Astra and Astra graded Opus. The grading prompt omitted the agent and model names. We reused a verdict for identical inputs to the same grader.

We scored each first paid attempt. Five Astra trials ended without usable answers, one for FreeHand and four for Pi. They count as zero. The middle column drops those five questions for every agent. We lack two Pi usage receipts, so we withheld its Astra cost. Cook ran at v0.6.2 for this comparison.

[Versions, protocol, scores and usage](data/longmemeval_astra_opus_sub100.json) · [All 1,200 results](data/longmemeval_astra_opus_sub100.csv)

### Release check

We repeated Cook’s trials with v0.7.1. Both versions completed the same 100 questions on each model. On Astra, v0.7.1 missed two questions that v0.6.2 had answered correctly. The difference is too small to establish a reliable change in performance.

| Model | Cook 0.6.2 | Cook 0.7.1 | Newly correct | Newly missed |
| :--- | ---: | ---: | ---: | ---: |
| GPT-6.3 Astra | 98/100 | 96/100 | 0 | 2 |
| Claude Opus 5.6 | 100/100 | 100/100 | 0 | 0 |

All four Astra misses for v0.7.1 involved combining information from multiple sessions. We then supplied Astra with the entire history for **all 27 questions** in that category. It answered 24 correctly, recovering one miss. Model calls cost $24.73 for full history versus $5.04 for Cook v0.7.1. We selected this category after scoring. The prompts and tools also differed, so this check cannot isolate the effect of search.

[Release comparison](data/longmemeval_release_check.json) · [Paired scores](data/longmemeval_release_check.csv) · [Full-history check](data/longmemeval_multisession_diagnostic.json)

## 3. Baseline Paradigms & Economics (`GPT-6 Luna` · Uncontaminated Suites)

Comparing Cook's `$0`-ingest verbatim search against Full Context, Vector RAG, and BM25 RAG (holding `GPT-6 Luna` fixed, `0` leaks):

| Benchmark · Scope | Cook (`$0` ingest) | Full Context | Vector RAG | BM25 RAG | Notes & Reversals |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **BEAM 4-Scale (`400q`, `100K–10M`)** | **73.6%** (`$1.10`) | 21.0% *(300 skipped\*)* | 63.3% (`$1.82`\*\*) | 62.0% (`$0.31`) | `+10.3 pp` rubric / `+11.75 pp` binary (`327` vs `280/400`, McNemar `p = 8.2e-7`; whole-chat swap `p = 4.0e-5`). At `100K` alone, Full Context leads (`84.2%` vs `78.0%`). |
| **MemoryAgentBench Core (`361q`, `19` contexts)** | **84.5%** (`$0.36`) | 71.5% *(40 skipped\*)* (`$4.70`) | 56.0% (`$0.27`) | 46.5% (`$0.30`) | `+62.5 pp` over Vector RAG on Conflict Resolution (`82.5%` vs `20.0%`); Vector RAG is cheaper (`$0.27` vs `$0.36`). |
| **LoCoMo Standard (`1,540q`)** | 81.8% (`$1.43`) | **85.3%** (`$4.94`) | 79.6% (`$1.17`) | 77.4% (`$0.56`) | **Honest reversal:** Full Context wins when histories fit; on the separate `446` adversarial questions, BM25 (`84.8%`) leads Cook (`67.5%`). |

<sub>\*Full Context rows marked "skipped" were preempted by the context-window guard (`0` API calls) when history exceeded the model window.<br>
\*\*Single-ingest Vector RAG cost: `$1.534` index build (charged once per corpus across `20` corpora) + `$0.288` query spend = **`$1.822`**. Holding marginal query costs constant, Vector RAG breaks even on total token cost near **`~38` queries per static corpus**—motivating Cook's architecture: use `$0`-ingest verbatim search on living/low-reuse archives, and build consolidated guides (Dreaming) only when reuse justifies offline consolidation.</sub>

<details>
<summary><strong>Additional historical sweeps (GPT-6 Luna 6-agent BEAM 10M, Opus 5.6 / Astra frontier recall, early DeepSeek V4 Pro Dream screen)</strong></summary>

### Fixed-Model 6-Agent BEAM `10M` (`GPT-6 Luna`, `100q`)

| Agent | Mean Rubric | Passing (`≥ 0.5`) | Context Overflows |
| :--- | ---: | ---: | :---: |
| **Cook** | **66.1%** | **76/100** | **0** |
| Hermes | 64.0% | 72/100 | 0 |
| FreeHand | 62.1% | 70/100 | 0 |
| OpenClaw | 61.9% | 71/100 | 0 |
| OpenCode | 58.3% | 68/100 | 0 |
| Pi | 55.9% | 67/100 | 0 |

### Frontier Model Sweeps on Uncontaminated Recall Suites (`Cook v0.6.1`, `$0` Ingest)

| Uncontaminated Public Suite | Claude Opus 5.6 | GPT-6.3 Astra |
| :--- | :---: | :---: |
| **LoCoMo Full (`1,986q`, std + adv)** | **93.3%** (`1,852/1,986`, `$11.11`) | **83.7%** (`1,663/1,986`, `$71.55`) |
| **MemoryAgentBench Core (`361q`)** | **91.7%** (`331/361`, `$3.06`) | **82.0%** (`296/361`, `$11.45`) |
| **BEAM `10M` Tokens (`100q`)** | **81.0%** (`88/100` pass, `$6.16`) | **80.5%** (`89/100` pass, `$14.73`) |
| **BEAM 4-Scale `100K–10M` (`400q`)** | **79.4%** (`344/400` pass, `$20.91`) | **73.2%** (`320/400` pass, `$55.31`) |

### Early Local FrontierMemory Screen (`DeepSeek V4 Pro` — Superseded by Section 1)

- Local `DeepSeek V4 Pro` screen scored `3/15` (`20.0%`) no-memory vs `11/15` (`73.3%`, `k=1`) and `31/45` (`68.9%`, `k=3` on one `148 KB` folder) with `10/15` (`66.7%`) transfer to `Kimi K3.1 Pro low`.
- **Why superseded:** Audit found a 1-line system-prompt difference on treated runs, domain-specific consolidation checklists, and `3/15` APEX tasks graded with `deepseek/deepseek-chat` instead of the reference grader. Section 1 above reports our clean, unconfounded 3-generation protocol.

</details>

---

[← Back to README](../README.md) · Previous: [Official Benchmarks](benchmarks.md) · Next: [Performance & Footprint →](performance.md)
