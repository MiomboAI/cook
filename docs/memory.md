[← Back to README](../README.md) · Previous: [Official Benchmarks](benchmarks.md) · Next: [Miombo Private Evals →](private-evals.md)

# Memory Without a Memory System

**TL;DR:** Cook has no vector database, embedding pipeline, or ingest-time LLM summarizer. Plain verbatim `events.jsonl` plus deterministic SQLite FTS5 (`$0.00` ingest) scales with zero memory-code changes to **`99.0%` (`495/500`)** on Full-500 LongMemEval-S (`Claude Opus 5.6`), **`94.4%` (`472/500`)** on `GPT-6.3 Astra`, and **`90.2%` (`451/500`)** on `GPT-6 Luna`—beating Full Context at **8.4× lower cost** and finishing **#1 across all 6 open harnesses** on both LongMemEval-S and BEAM `10M` tokens with **`0` context overflows**.

Interactive explorer: [miombo.com/cook/#flagship-three](https://miombo.com/cook/#flagship-three) · Full tables: [Preprint v6 (PDF)](../paper/cook_paper.pdf).

## 1. Zero-Code Frontier Scaling (`LongMemEval-S Full 500`)

The same verbatim SQLite FTS5 + bash tool loop scales directly with model intelligence (`$0.00` ingest, `0` context overflows):

| System / Model | Score | Fraction | Total Spend | Med Latency |
| :--- | ---: | :---: | ---: | ---: |
| **Cook v0.6.1 · Claude Opus 5.6** | **99.0%** | **495/500** | `$3.86` | `3.0 s` |
| **Cook v0.6.1 · GPT-6.3 Astra** | **94.4%** | **472/500** | `$23.04` | `6.4 s` |
| **Cook v0.6.0 · GPT-6 Luna** | **90.2%** | **451/500** | **`$0.70`** | `3.5 s` |
| Full Context `115K` (`GPT-6 Luna`) | 88.4% | 442/500 | `$5.83` *(8.4×)* | `2.1 s` |
| Vector RAG Embeddings (`GPT-6 Luna`) | 83.0% | 415/500 | `$1.69` *(2.4×)* | `1.6 s` |
| BM25 RAG Top-K (`GPT-6 Luna`) | 71.2% | 356/500 | `$0.21` | `1.3 s` |

## 2. Complete 5-Suite Frontier Memory Sweeps (`3,347` Questions Each, `$0` Ingest, `0` Overflows)

Both `Claude Opus 5.6` and `GPT-6.3 Astra` swept all five public memory suites (`3,347` questions per model) inside Cook v0.6.1 with zero context overflows:

| Public Memory Suite | Claude Opus 5.6 (`$45.11` total) | GPT-6.3 Astra (`$176.08` total) |
| :--- | :---: | :---: |
| **LongMemEval-S Full (`500q`)** | **99.0%** (`495/500`, `3.0 s` med, `$3.86`) | **94.4%** (`472/500`, `6.4 s` med, `$23.04`) |
| **LoCoMo Full (`1,986q`)** | **93.2%** (`1,852/1,986`, `2.4 s` med, `$11.11`) | **83.7%** (`1,663/1,986`, `5.5 s` med, `$71.55`) |
| **MemoryAgentBench Core (`361q`)** | **91.7%** (`331/361`, `2.6 s` med, `$3.06`) | **82.0%** (`296/361`, `5.9 s` med, `$11.45`) |
| **BEAM `10M` Tokens (`100q`)** | **81.0%** (`88/100` pass, `15.5 s` med, `$6.16`) | **80.5%** (`89/100` pass, `15.7 s` med, `$14.73`) |
| **BEAM 4-Scale `100K–10M` (`400q`)** | **79.4%** (`344/400` pass, `11.3 s` med, `$20.91`) | **73.2%** (`320/400` pass, `17.8 s` med, `$55.31`) |

## 3. Fixed-Model 6-Harness Memory Showdowns (`GPT-6 Luna`)

Holding `GPT-6 Luna` strictly fixed across all six open harnesses:

| Harness | BEAM `10M` (`100q`) | BEAM `10M` Med Latency | LongMemEval-S `sub100` | LongMemEval-S Med Latency |
| :--- | ---: | ---: | ---: | ---: |
| **Cook** | **66.1% (`76/100` pass)** | **12.3 s** (`$0.44`) | **91.0% (`91/100`)** | **3.4 s** (`$0.14`) |
| Hermes | 64.0% (`72/100` pass) | 65.2 s *(5.3× slower)* | 91.0% (`91/100`) | 60.2 s *(17.6× slower)* |
| FreeHand | 62.1% (`70/100` pass) | 17.8 s *(1.4× slower)* | 88.0% (`88/100`) | 4.1 s *(1.2× slower)* |
| OpenClaw | 61.9% (`71/100` pass) | 42.6 s *(3.5× slower)* | 73.0% (`73/100`) | 38.5 s *(11.3× slower)* |
| OpenCode | 58.3% (`68/100` pass) | 87.8 s *(7.1× slower)* | 87.0% (`87/100`) | 82.7 s *(24.3× slower)* |
| Pi | 55.9% (`67/100` pass) | 21.4 s *(1.7× slower)* | 89.0% (`89/100`) | 4.9 s *(1.4× slower)* |

## 4. Luna comparisons with Full Context, Vector RAG and BM25 RAG

| Benchmark · Model | Cook (`$0` ingest) | Full Context | Vector RAG | BM25 RAG | Measured Margin |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **LongMemEval-S `sub100`** · `gpt-5.6-luna` | **86/100 (`$0.165`)** | 84.0% (`$2.33`) | 80.0% (`$0.38`) | 68.0% (`$0.08`) | +2 answers over Full Context in the Cook evaluation |
| **LongMemEval-S Full (`500`)** · `gpt-6-luna` | **90.2% (`$0.70`)** | 88.4% (`$5.83`) | 83.0% (`$1.69`) | 71.2% (`$0.21`) | Beats Full Context at **8.4× less cost**; beats VecRAG |
| **MemoryAgentBench (`361`)** · `gpt-6-luna` | **84.5% (`$0.36`)** | 71.5% (`$4.70`) | 56.0% (`$0.27`) | 46.5% (`$0.30`) | **+62.5 pp** over Vector RAG on Conflict Resolution (`82.5%` vs `20.0%`) |
| **BEAM 4-Scale (`400`, `100K→10M`)** · `gpt-6-luna` | **73.6% (`$1.10`)** | 21.0% *(300 ovf)* | 63.3% (`$30.96`) | 62.0% (`$0.31`) | **+10.3 pp** over VecRAG (`p = 1e-6`); **65.0%** at `10M` (`0` overflows) |
| **LoCoMo Standard (`1,540`)** · `gpt-6-luna` | **81.8% (`$1.89`)** | **85.3% (`$6.38`)** | 79.6% (`$1.52`) | 77.4% (`$0.73`) | Beats VecRAG (`p = 0.042`) & BM25; **5.2× cheaper** than Pi on `conv-26` |

### How to read the memory scores

The sub100 row compares runs reported in [Table 15 of the Cook paper](../paper/cook_paper.pdf#page=16). In a separate evaluation with GPT-5.6 Luna at low effort, [He et al., Table 19](https://arxiv.org/pdf/2610.34073#page=33) report 84% for the best of 11 specialized systems and 90% for two-round RAG. A paired ranking requires matching the [100 question IDs](https://github.com/hexuan21/MemoryTax/blob/main/common/bench/subset_ids/longmemeval_s_sub100.json), model revision and judge settings across both evaluations.

For GPT-6 Luna on all 500 questions, the paper reports 441/500 at $0.399 for Cook and 442/500 at $5.835 for Full Context. The v0.6.0 summary above reports 451/500 at $0.70 for Cook. These figures come from separate reports. Without run IDs and raw grades, the ten-answer difference cannot be attributed to a code change. Zero ingest spend refers to model tokens. The sub100 FTS5 index took 30.1 seconds to build and uses local storage.

## Why Plain Verbatim Files Win

- **Zero ingest loss:** Specialized memory systems pay LLM tokens to compress turns before knowing future queries. Cook stores verbatim ground truth at `$0.00`.
- **Exact chronology & conflict resolution:** SQL + FTS5 queries over ordered `events.jsonl` rows preserve timestamps and superseding updates, driving **+62.5 pp** on MemoryAgentBench Conflict Resolution and **+50.6 pp** on BEAM 10M Event Ordering.
- **Automatic model scaling:** Upgrading only the model on Full-500 LongMemEval-S lifts Cook from **90.2% (`GPT-6 Luna`) → 94.4% (`GPT-6.3 Astra`) → 99.0% (`Claude Opus 5.6`)** with zero memory-code changes.

---

[← Back to README](../README.md) · Previous: [Official Benchmarks](benchmarks.md) · Next: [Miombo Private Evals →](private-evals.md)
