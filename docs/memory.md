[← Back to README](../README.md) · Previous: [Official Benchmarks](benchmarks.md) · Next: [Miombo Private Evals →](private-evals.md)

# Memory: Dreaming & Verbatim Recall

**TL;DR:** Cook separates two distinct memory problems:
1. **Recall from past conversations (`$0` ingest model calls):** Cook appends every turn verbatim to `events.jsonl` and searches it on demand with local SQLite FTS5—no vector database, no ingest embeddings, and no background LLM summarizer ([arXiv:2610.29823](https://arxiv.org/abs/2610.29823), [arXiv:2610.34073](https://arxiv.org/abs/2610.34073)).
2. **Continual learning / Dreaming (`FrontierMemory v1.2`):** An optional offline consolidation workflow reads past execution trajectories (`800` trajectories) and writes a plain markdown memory folder (`MEMORY.md` + linked guides) that future tasks read. Unlike verbatim archive search, Dream generation consumes model calls at consolidation time.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-memory-dark.png">
    <img src="../charts/cook-memory-light.png" width="880" alt="FrontierMemory v1.2 dreaming results and four verbatim recall benchmarks (LongMemEval-S blinding rerun, BEAM 10M, MemoryAgentBench Core, and LoCoMo).">
  </picture>
</p>

> **Integrity & Blinding Notice (2026-12-27):**
> 1. **LongMemEval-S quarantined for blind rerun:** An internal audit found that our cached `LongMemEval-S` loader exposed raw dataset session IDs (`answer_*`) in transcript headers and `_abs` suffixes in event addresses across all 500 histories. Even without measuring whether a model exploited those strings, all pre-blinding LongMemEval-S scores (`495/500`, `472/500`, `451/500`, and Luna `91.0%`) have been **withdrawn** from headlines and tables. The loader has been fixed to opaque sequential session IDs (`s001`, `s002`, ...) and salted hash corpus addresses (`0` leaks verified across 500/500 histories), and fresh blinded 6-agent sweeps are running. `BEAM`, `MemoryAgentBench`, and `LoCoMo` were audited separately and confirmed free of label leaks.
> 2. **BEAM 4-scale & LoCoMo cost reconciliation:** Earlier text reported Vector RAG's BEAM 4-scale cost as `$30.96` by charging each corpus index 20 times (once per question). Charging index construction once per corpus yields **`$1.82` for Vector RAG** vs **`$1.10` for Cook** across 400 queries (predicting a cost crossover near **`~38` queries per corpus** where a one-time index starts paying back). Earlier LoCoMo standard (`1,540` questions) costs also included the `446` adversarial questions; corrected `1,540`-question costs are reported below.
> 3. **Incomparable latency headline removed:** Previous Luna memory tables compared Cook's native search timing against peers whose adapter paths included container bootstrap/export overhead (`17.6×`). That latency ratio has been withdrawn pending harmonized ready-to-answer timing.

---

## 1. FrontierMemory v1.2 (Continual Learning / Dreaming)

[FrontierMemory v1.2](https://frontiermemory.com) evaluates whether an agent can learn generalizable skills from `800` prior execution trajectories (with outcome-only feedback) into a portable `MEMORY.md` folder (`≤ 8 MiB`), then solve `15` held-out multi-step software/operations tasks.

### Local DeepSeek V4 Pro Screen (Strict Task Pass, `reward ≥ 1.0`)

| Configuration | Strict Pass (`k=1`) | Multi-Attempt (`k=3`) | Notes & Caveats |
| :--- | ---: | ---: | :--- |
| **Cook · No memory** | `3/15` (`20.0%`) | — | Mean partial reward `25.56%` (`3` passes + `1 × 5/6`) |
| **Cook · Dream v5 (`148 KB` folder)** | **`11/15` (`73.3%`)** | **`31/45` (`68.9%`)** | Same `147,585 B` generated memory (`k=3` includes the initial `11/15`, plus `20/30` on attempts 2–3) |
| **Cook · Dream v5 -> `Kimi K3.1 Pro low` reader** | `10/15` (`66.7%`) | — | Cross-model transfer using the same generated memory |

**Mandatory protocol disclosures (before any leaderboard or causal claim):**
- **Prompt confound under repair:** An audit of saved session transcripts found that `tasks-cook-v12-mr2-k1-ds4pro` included one extra documentation/example execution line in `TASK_SYSTEM_PROMPT_BASE` on `15/15` treated runs vs `0/15` no-memory controls, and the development coordinator prompt contained structured domain checklists. Furthermore, `3/15` APEX tasks used `deepseek/deepseek-chat` grading instead of the reference `openai/gpt-5.6-sol` grader (excluding those three yields `1/12` vs `8/12`, `23/36`, still subject to the prompt difference).
- **Single-generation scope:** `31/45` reflects 3 attempts against **one** generated memory folder, not 3 independent generations.
- **Unconfounded replication in progress:** A byte-identical base-prompt control, generic domain-agnostic consolidation prompt, and 3 independent memory generations are queued before comparing against external FrontierMemory leaderboard entries (`No memory 6.7%`, `Letta Dream DeepSeek 26.7%`, `Opus 5.6 77.8%`).

---

## 2. Verbatim Recall Benchmarks (`$0` Ingest LLM Tokens)

### Fixed-Model 6-Agent Showdown on BEAM `10M` Tokens (`GPT-6 Luna`, `100` Questions, `5` Chats)

Holding `GPT-6 Luna` fixed across all six persistent and coding agents against identical read-only workspace corpora (`0` label leaks verified):

| Agent | Mean Rubric Score | Passing (`≥ 0.5`) | Context Overflows |
| :--- | ---: | ---: | :---: |
| **Cook** | **66.1%** | **76/100** | **0** |
| Hermes | 64.0% | 72/100 | 0 |
| FreeHand | 62.1% | 70/100 | 0 |
| OpenClaw | 61.9% | 71/100 | 0 |
| OpenCode | 58.3% | 68/100 | 0 |
| Pi | 55.9% | 67/100 | 0 |

<sub>Statistical note: BEAM `10M` comprises `5` distinct 10M-token conversations (`20` questions each). Per-chat Cook − FreeHand differences are `+11.1, −0.1, +11.3, +15.4, −17.3 pp` (mean `+4.1 pp`); with `5` clusters, the minimum two-sided cluster-swap `p`-value is `0.0625`, so this indicates a positive point estimate rather than a decisive rank claim. Fresh 6-agent sweeps on `BEAM 10M`, blinded `LongMemEval-S`, `LoCoMo`, and `MemoryAgentBench` are actively running on `Kimi K3.1 Pro` and `GLM 5.4`.</sub>

### Cook vs Full Context, Vector RAG & BM25 RAG (`GPT-6 Luna`, Uncontaminated Suites)

| Benchmark · Scope | Cook (`$0` ingest) | Full Context | Vector RAG | BM25 RAG | Notes & Reversals |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **BEAM 4-Scale (`400q`, `100K–10M`)** | **73.6%** (`$1.10`) | 21.0% *(300 skipped\*)* | 63.3% (`$1.82`\*\*) | 62.0% (`$0.31`) | `+10.3 pp` rubric / `+11.75 pp` binary (`327` vs `280/400`, exact McNemar `p = 8.2e-7`; whole-chat swap `p = 4.0e-5`). At `100K` alone, Full Context leads (`84.2%` vs `78.0%`). |
| **MemoryAgentBench Core (`361q`, `19` contexts)** | **84.5%** (`$0.36`) | 71.5% *(40 skipped\*)* (`$4.70`) | 56.0% (`$0.27`) | 46.5% (`$0.30`) | Capped 10-source selection (`runner.py:319–335`). `+62.5 pp` over Vector RAG on Conflict Resolution (`82.5%` vs `20.0%`); Vector RAG is cheaper (`$0.27` vs `$0.36`). |
| **LoCoMo Standard (`1,540q`)** | 81.8% (`$1.43`) | **85.3%** (`$4.94`) | 79.6% (`$1.17`) | 77.4% (`$0.56`) | **Honest reversal:** Full Context leads on standard `1,540` questions; on the separate `446` adversarial questions, BM25 (`84.8%`) leads Cook (`67.5%`). |
| **LongMemEval-S (`500q`)** | *Blinded rerun* | *Blinded rerun* | *Blinded rerun* | *Blinded rerun* | Pre-blinding scores withdrawn due to `answer_*` / `_abs` ID leak in cached loader. |

<sub>\*Full Context rows marked "skipped" were preempted by the adapter's context-length guard (`0` API calls) when history exceeded the model window.<br>
\*\*Corrected single-ingest Vector RAG cost: `$1.534` index build (charged once per corpus across `20` corpora) + `$0.288` query spend = **`$1.822`** (`analyze_all.py` double-count fixed). Holding marginal query costs constant (`$1.102/400` vs `$0.288/400`), Vector RAG breaks even on total token cost after **`~38` queries per static corpus**—motivating Cook's core thesis: use `$0`-ingest verbatim search on living/low-reuse archives, and precompute indexes or consolidated guides only when query reuse justifies fixed ingest and refresh cost.</sub>

### Frontier Model Sweeps on Uncontaminated Recall Suites (`Cook v0.6.1`, `$0` Ingest, `0` Overflows)

| Uncontaminated Public Suite | Claude Opus 5.6 | GPT-6.3 Astra |
| :--- | :---: | :---: |
| **LoCoMo Full (`1,986q`, std + adv)** | **93.2%** (`1,852/1,986`, `$11.11`) | **83.7%** (`1,663/1,986`, `$71.55`) |
| **MemoryAgentBench Core (`361q`)** | **91.7%** (`331/361`, `$3.06`) | **82.0%** (`296/361`, `$11.45`) |
| **BEAM `10M` Tokens (`100q`)** | **81.0%** (`88/100` pass, `$6.16`) | **80.5%** (`89/100` pass, `$14.73`) |
| **BEAM 4-Scale `100K–10M` (`400q`, includes `10M` above)** | **79.4%** (`344/400` pass, `$20.91`) | **73.2%** (`320/400` pass, `$55.31`) |

<sub>Note: `LongMemEval-S Full (500q)` is omitted here until the blinded rerun completes. `BEAM 10M (100q)` is a nested subset of `BEAM 4-Scale (400q)`; distinct uncontaminated questions across the three families above total `2,747` (plus `500` blinded `LongMemEval-S` once complete = `3,247` distinct questions).</sub>

---

[← Back to README](../README.md) · Previous: [Official Benchmarks](benchmarks.md) · Next: [Miombo Private Evals →](private-evals.md)
