# Verified Benchmark Data (`docs/data/`)

Machine-readable JSON ledgers backing the charts and tables in [`docs/benchmarks.md`](../benchmarks.md), [`docs/memory.md`](../memory.md), [`docs/performance.md`](../performance.md), and [`miombo.com/cook/benchmarks/`](https://miombo.com/cook/benchmarks/).

| File | Contents | Scope & Reproducibility |
| :--- | :--- | :--- |
| [`uniform_cube_198.json`](uniform_cube_198.json) | Complete `198/198` 11-model × 6-harness × 3-suite matrix, 12-model `TB2-16` (`1,152` runs), 7-model 1st-party CLI showdown (`112` pairs), 6-model Apex-12 (`432` runs), full `TB2-89` (`178` runs) | `5,108` container trials total · `0` imputed cells |
| [`automationbench_1_5_6agents.json`](automationbench_1_5_6agents.json) | Interleaved 6-agent `AutomationBench 1.5.0.1` (`30` public tasks) on `deepseek-reasoner` and `glm-5.4` | `360` container trials (`180` per model) |
| [`memory_blinded_deepseek_flash.json`](memory_blinded_deepseek_flash.json) | 0-leak blinded 6-agent `deepseek-flash` recall (`BEAM 10M`, `MemoryAgentBench Core 361`, `LongMemEval-S 500` + ablations, `LoCoMo conv-26`) + clean 3-gen `FrontierMemory v1.2` dreaming | `$0` ingest LLM tokens · `k3.2-flash` cross-model judge (`jbad = 0`) |
| [`container_perf_6agents_verified_2026-12-27.json`](container_perf_6agents_verified_2026-12-27.json) | Raw per-trial arrays for 6 current persistent agents inside `ubuntu:22.04` against a `0 ms` local SSE mock | `10/10` nonce-verified trials (`ping` & `loop5`) · reproduce via `eval/bench_container_6agents.py` (`$0`) |
| [`livelock_probe_results.json`](livelock_probe_results.json) | Deterministic Context-Compaction Livelock reproduction (`36` pressure-vs-ample pairs + `3` zero-Rust-byte escape controls) | `180` real static musl `cook` runs · reproduce via `python3 -m eval.harness_bench.livelock_probe` (`$0`) |
| [`tier2_worker_ownership_dsflash.json`](tier2_worker_ownership_dsflash.json) | Live counterbalanced worker-ownership A/B (`24` git repos × `2` rounds × `2` parallel workers on `deepseek-flash`) | `192` Cook worker runs · duplicate repairs `54.2% → 0.0%`, integrated passes `43.8% → 95.8%` |
| [`tier2_skill_counterfactual_dsflash.json`](tier2_skill_counterfactual_dsflash.json) | Live PAWL counterfactual skill audit (`30` applicable + `10` adjacent controls × `3` arms on `deepseek-flash`) | `120` Cook runs · `30/30` app / `0/10` adj read precision, `+0.0 pp` gain (rejects skill bloat) |
| [`tier2_memory_supersession_dsflash.json`](tier2_memory_supersession_dsflash.json) | Live MemoraX supersession & evidence-removal twins (`200` pos + `200` neg twins × `2` strategies on `deepseek-flash`) | `800` fixed-reader calls on real SQLite FTS5 · `79/200 → 199/200` complete pairs (`0` unsupported citations) |
| [`cook_headline_metrics.json`](cook_headline_metrics.json) | Consolidated headline summary across work, memory, runtime, and eval integrity gates | `schema_version: 3.1` |

See [`docs/running-benchmarks.md`](../running-benchmarks.md) for standalone `cook turn`, Harbor adapter, and `$0` verification commands.
