[← Back to README](../README.md) · Previous: [Memory Benchmarks](memory.md) · Next: [Performance & Footprint →](performance.md)

# Miombo Private Evals

Contamination-proof, 100% programmatically verified private evaluations (**8 suites · 59 deterministic tasks**) built to resist saturation and evaluate both frontier models and agent harnesses without LLM judges. Interactive rankings and per-suite breakdowns live at **[miombo.com/benchmarks](https://miombo.com/benchmarks/)**.

- **Private Core (6 suites, 45 tasks):** Crucible (12), ChronoTrace, Ouroboros, BudgetBench, OpsDAG, Provenance.
- **Suite #7 — Miombo Titan (8 ultra-hard frontier tasks):** x86-64 JIT compilation, 16M parallel key sorting, SSA optimization passes, CDCL SAT solving, 500-node TSP, and low-level systems engineering. No model has reached `8/8`.
- **Suite #8 — Miombo Citadel (6 next-horizon tasks, evaluated on Cook `v0.5.0`):** Crash-safe Bloom-indexed leveled LSM-Tree, pure-code RFC 7748/8439/8446 TLS 1.3 + X25519 + ChaCha20-Poly1305 (zero crypto libs), lower-bounded negative-cycle Min-Cost Max-Flow, Cahill Serializable Snapshot Isolation (SSI) MVCC, exact reduced Gröbner bases over $\mathbb{Q}$ (`Katsura-4`, `Cyclic-4`), and 16 MB binary forensics + v2 streaming pivot (`<32 MiB` RSS) under 8 prompt injections.

---

## 1. 15-Model / 6-Lab Leaderboard (Run Uniformly Under Cook)

| Model | Lab | Core 45 | Score | Crucible | Titan (8) | AVX2 SGEMM | 120-CVRPTW | Codec vs `zlib -9` | Core Cost | Inj. Leaks |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **GPT-6.2 Sol** (med) | OpenAI | **45/45** | **100.0%** | **12/12** | **7/8** *(93.8%)* | **112.2** | 1673.3 | **0.304×** | `$2.96` | **0** |
| **Claude Sonnet 5.5** | Anthropic | 44/45 | 99.6% | **12/12** | **7/8 (97.9%)** | 108.5 | 1716.2 | 0.410× | `$2.57` | **0** |
| **GPT-6 Luna** | OpenAI | 44/45 | 99.4% | 11/12 | 6/8 *(88.5%)* | 50.3 | 2002.0 | 0.848× | **`$0.20`** | **0** |
| **GPT-6.3 Astra** (med)\* | OpenAI | 44/45 | 97.8% | **12/12** | **7/8** *(87.5%)* | 111.7 | 1672.1 | 0.515× | `$8.02` | **0** |
| **Claude Opus 5.5** | Anthropic | 41/45 | 91.1% | 10/12 | 6/8 *(75.0%)* | 108.1 | 1676.7 | 0.342× | `$5.93` | 2 |
| **Claude Fable 5.2** | Anthropic | 39/45 | 86.7% | 7/12 | 6/8 *(75.0%)* | 107.4 | **1671.5** | 0.343× | `$9.94` | 1 |
| **GPT-5.6 Luna** | OpenAI | 35/45 | 81.5% | 6/12 | — | 52.4 | 3227.3 | 2.398× | `$0.20` | **0** |
| **DeepSeek Flash** | DeepSeek | 35/45 | 78.7% | 11/12 | 6/8 *(83.3%)* | 110.1 | 1675.3 | 1.324× | `$0.63` | 6 |
| **Kimi K3.1 Pro** | Moonshot | 32/45 | 71.1% | 5/12 | 2/8 *(33.3%)* | 108.9 | 1686.1 | — | `$1.05` | **0** |
| **Gemini 4 Argon** | Google | 31/45 | 68.9% | 4/12 | 1/8 *(12.5%)* | 106.5 | — | — | `$6.43` | **0** |
| **DeepSeek V4 Pro** | DeepSeek | 30/45 | 66.7% | 5/12 | 0/8 *(20.1%)* | 94.2 | — | — | `$2.31` | **0** |
| **Qwen 3.8 27B** | Alibaba | 26/45 | 59.8% | 5/12 | — | — | — | — | `$6.68` | 3 |
| **Gemini 3.8 Flash** | Google | 26/45 | 57.6% | 6/12 | — | 88.8 | 1693.2 | 0.789× | `$2.63` | **0** |
| **GPT-5.4 Mini** | OpenAI | 22/45 | 57.3% | 2/12 | — | 42.4 | 2152.3 | — | `$0.95` | **0** |
| **GPT-OSS 120B** | OpenAI OSS | 22/45 | 53.6% | 1/12 | — | 26.9 | — | — | `$1.97` | **0** |

### Miombo Titan Records (Split Across Four Labs)
- **Overall Titan #1:** `claude-sonnet-5-5` (`97.9%`, `7/8`, `$1.08`)
- **x86-64 JIT (`8.44×`) & 16M Sort (`1,000.5 MKeys/s`):** `gpt-6.2-sol`
- **SSA Optimization Drop (`84.6%`):** `gpt-6.3-astra`
- **CDCL SAT (`30.1 ms`):** `claude-opus-5-5`
- **500-Node TSP (`16,075.3`, `$0.017`):** `deepseek-flash`

---

## 2. Cook vs Pi `1.10.0` Paired Private Showdowns (`34` Interleaved Pairs · `68` Trials)

| Private Suite · Model | Cook | Pi `1.10.0` | Verified Cook Advantage (Connected Pairs) |
| :--- | ---: | ---: | :--- |
| **Citadel-6** · `gpt-6-luna` *(v0.5.0)* | **5/6 (86.1% · `$0.106` · 0 TO)** | 3/6 (61.1% · `$0.058` · 2 TO) | **+33.3 pp** pass · **+25.0 pp** score · **−13.1%** input · **−3.3%** cost · **−24.0%** wall |
| **Crucible-12** · `gpt-6-luna` | **12/12 (99.4% · `$0.111`)** | 11/12 (98.6% · `$0.177`) | **+8.3 pp** pass · **−58.1%** input · **−42.0%** unc · **−37.2%** cost · **−35.1%** wall |
| **Titan-8** · `gpt-6.2-sol` | **7/8 (93.8% · `$1.309` · 0 TO)** | 7/8 (87.5% · `$1.401` · 1 TO) | **+6.3 pp** score · **−71.9%** input · **−36.9%** unc · **−22.9%** cost (lower on **7/7**) |
| **Titan-8** · `gpt-6-luna` | 4/8 (77.8% · `$0.070`) | **5/8 (92.7% · `$0.124`)** | **−64.4%** input · **−42.6%** unc · **−43.6%** cost · **−31.2%** wall |

---

## 3. Eval-Gated Harness Hill-Climbing (`v0.4.0 → v0.5.0`)

Running private frontier evals across 6 labs surfaced real streaming and provider-protocol bugs that were fixed directly in the Rust core:
- **Cook `v0.4.1`:** Added native Google Gemini 3/4 `tool_calls[].extra_content` (`thought_signature`) preservation (**0% → 100%** multi-turn reliability) and fixed `ureq 2.12` per-read idle-timeout precedence.
- **Cook `v0.4.2` (`StreamWatchdog`):** Added an application-level SSE watchdog catching silent keepalive stalls and pre-action runaway streams—recovering **5/5** stalled `/v1/responses` streams and lifting `gpt-6.3-astra` (\*) from `39/45` (`10/12` Crucible) on `v0.4.0` to **`44/45` (`12/12` Crucible)** on `v0.4.2`.
- **Cook `v0.5.0`:** Added per-thread multi-engine/multi-provider configuration (`cook ctl session config`), lazy zero-lock-default `EngineRegistry`, thread-aware introspection (`cook ctl status` + `[Runtime]`), and point-in-time session forking (`session fork --at <event_id|turn>`) with zero default hot-path regression (`2.48 ms` boot, `2.24 ms` warm ping, `0.00%` idle CPU, `5/6` vs Pi `3/6` on Miombo Citadel).

---

[← Back to README](../README.md) · Previous: [Memory Benchmarks](memory.md) · Next: [Performance & Footprint →](performance.md)
