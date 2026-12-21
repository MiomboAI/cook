[← Back to README](../README.md) · Previous: [Official Benchmarks](benchmarks.md) · Next: [Miombo Private Evals →](private-evals.md)

# Memory Without a Memory System

**TL;DR:** Cook has no vector database, embedding pipeline, or ingest-time LLM summarizer. Across **13,760 public trials** up to **10M tokens**, plain verbatim `events.jsonl` plus deterministic SQLite FTS5 (`$0.00` ingest) beats all 10 published *MemoryTax* systems, Vector RAG, and BM25 at up to **14.6× lower cost** than Full Context.

## Four Official Public Agent-Memory Suites

Interactive explorer: [miombo.com/benchmarks/#memory-benchmarks](https://miombo.com/benchmarks/#memory-benchmarks) · Full tables: [Preprint v5 (PDF)](../paper/cook_paper.pdf).

| Benchmark · Model | Cook (`$0` ingest) | Full Context | Vector RAG | BM25 RAG | Measured Margin |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **LongMemEval-S `sub100`** · `gpt-5.6-luna` | **86.0% (`$0.16`)** | 84.0% (`$2.33`) | 80.0% (`$0.38`) | 68.0% (`$0.08`) | **#1 over all 10 *MemoryTax* systems**; scales **86% → 90% → 92%** |
| **LongMemEval-S Full (`500`)** · `gpt-6-luna` | **88.2% (`$0.40`)** | 88.4% (`$5.83`) | 83.0% (`$1.69`) | 71.2% (`$0.21`) | Matches Full Context (`p = 1.0`) at **14.6× less cost**; beats VecRAG (`p = 0.0011`) |
| **MemoryAgentBench (`361`)** · `gpt-6-luna` | **84.5% (`$0.36`)** | 71.5% (`$4.70`) | 56.0% (`$0.27`) | 46.5% (`$0.30`) | **+62.5 pp** over Vector RAG on Conflict Resolution (`82.5%` vs `20.0%`) |
| **BEAM 4-Scale (`400`, `100K→10M`)** · `gpt-6-luna` | **73.6% (`$1.10`)** | 21.0% *(300 ovf)* | 63.3% (`$1.82`) | 62.0% (`$0.31`) | **+10.3 pp** over VecRAG (`p = 1e-6`) at **1.65× less cost**; **+50.6 pp** on 10M Event Ordering |
| **LoCoMo Standard (`1,540`)** · `gpt-6-luna` | **81.8% (`$1.89`)** | **85.3% (`$6.38`)** | 79.6% (`$1.52`) | 77.4% (`$0.73`) | Beats VecRAG (`p = 0.042`) & BM25; **5.2× cheaper** than Pi on `conv-26` |

## Why Plain Verbatim Files Win

- **Zero ingest loss:** Specialized memory systems pay LLM tokens to compress turns before knowing future queries. Cook stores verbatim ground truth at `$0.00`.
- **Exact chronology & conflict resolution:** SQL + FTS5 queries over ordered `events.jsonl` rows preserve timestamps and superseding updates, driving **+62.5 pp** on MemoryAgentBench Conflict Resolution and **+50.6 pp** on BEAM 10M Event Ordering.
- **Automatic model scaling:** Upgrading only the model on LongMemEval `sub100` lifts Cook **86% → 90% → 92%** with zero memory-code changes.

---

[← Back to README](../README.md) · Previous: [Official Benchmarks](benchmarks.md) · Next: [Miombo Private Evals →](private-evals.md)
