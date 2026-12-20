[← Back to README](../README.md) · Previous: [Official Benchmarks](benchmarks.md) · Next: [Miombo Private Evals →](private-evals.md)

# Memory Without a Memory System

Cook has **no specialized memory subsystem**: no vector database, no embedding pipeline, no ingest-time LLM summarization, and no background memory daemon.

Instead, Cook appends every turn verbatim to `state/memory/events.jsonl` (**`$0.00` LLM ingest**) and lets the model query that verbatim history directly on demand through a deterministic, rebuildable SQLite FTS5 / SQL index (`plugins/memory/ctl`), plus an optional agent-edited plain-text `memory.md`.

Across **13,760 public agent-memory trials** spanning all **4 official public agent-memory suites**—up to **10M tokens** of conversation history—plain verbatim files outperform vector RAG, BM25 RAG, and specialized memory systems while costing a fraction of full-context replay.

## Results Across All 4 Public Agent-Memory Suites

Interactive explorer and per-category breakdowns live at [miombo.com/benchmarks](https://miombo.com/benchmarks/#memory) and in [Preprint v4 (PDF)](../paper/cook_paper.pdf).

| Benchmark · Model | Cook (`$0` ingest) | Full Context | Vector RAG | BM25 RAG | Headline Result |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **LongMemEval-S `sub100`** · `gpt-5.6-luna` (low) | **86.0% (`$0.16`)** | 84.0% (`$2.33`) | 80.0% (`$0.38`) | 68.0% (`$0.08`) | **#1 over all 10 *MemoryTax* specialized systems**; scales **86% → 90% → 92%** with zero code edits |
| **LongMemEval-S Full (`500`)** · `gpt-6-luna` | **88.2% (`$0.40`)** | 88.4% (`$5.83`) | 83.0% (`$1.69`) | 71.2% (`$0.21`) | Matches Full Context (`p = 1.0`) at **14.6× lower cost**; beats VecRAG (`p = 0.0011`) |
| **MemoryAgentBench (`361`)** · `gpt-6-luna` | **84.5% (`$0.36`)** | 71.5% (`$4.70`) | 56.0% (`$0.27`) | 46.5% (`$0.30`) | **+62.5 pp** over Vector RAG on Conflict Resolution (`82.5%` vs `20.0%`) |
| **BEAM 4-Scale (`400`, `100K→10M`)** · `gpt-6-luna` | **73.6% (`$1.10`)** | 21.0% *(300 ovf)* | 63.3% (`$1.82`) | 62.0% (`$0.31`) | **+10.3 pp** over VecRAG (`p = 1e-6`) at **1.65× lower cost**; **+50.6 pp** on 10M Event Ordering |
| **LoCoMo Full Std (`1,540`)** · `gpt-6-luna` | **81.8% (`$1.89`)** | 85.3% (`$6.38`) | 79.6% (`$1.52`) | 77.4% (`$0.73`) | Beats VecRAG (`p = 0.042`) & BM25 (`p = 2.2e-5`); **5.2× cheaper** than Pi on `conv-26` |

## Why Plain Verbatim Files Win

1. **Zero MemoryTax at ingest:** Specialized memory pipelines burn LLM tokens summarizing every turn at write time—and inevitably discard details they didn't know a future query would need. Cook spends `$0.00` at ingest and keeps the ground truth intact.
2. **Temporal & conflict fidelity:** Vector embeddings blur timestamps and superseded facts. Direct SQL + FTS5 queries over ordered `events.jsonl` records preserve exact chronology—driving Cook's **+62.5 pp** margin on MemoryAgentBench Conflict Resolution (`82.5%` vs `20.0%`) and **+50.6 pp** margin on BEAM 10M Event Ordering.
3. **Scales directly with model intelligence:** On the exact *MemoryTax* `LongMemEval-S sub100` subset, upgrading only the underlying model—with **zero changes to Cook's memory code**—lifts accuracy smoothly from **86% → 90% → 92%**.
4. **Scales past context windows:** At 1M–10M tokens on BEAM, full-context replay overflows (`300/400` tasks), while Cook searches selectively on disk at `$1.10` total across all 400 queries (`1.65×` cheaper than Vector RAG and `+10.3 pp` more accurate).

---

[← Back to README](../README.md) · Previous: [Official Benchmarks](benchmarks.md) · Next: [Miombo Private Evals →](private-evals.md)
