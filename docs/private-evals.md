[← Back to README](../README.md) · Previous: [Memory Benchmarks](memory.md) · Next: [Performance & Footprint →](performance.md)

# Miombo Private Evals

> **TL;DR:** Across a historical **949-trial deterministic cohort** (**9 suites · 65 tasks · 15 models across 6 labs · 40 paired Cook-vs-Pi tasks**, zero LLM judges), Cook cut total input tokens by **`56.9%`** across all `37` usage-connected Cook-vs-Pi pairs (`9.25M` vs `21.48M`, `28–28` pass tie; per-suite input savings ranged from `13.1%` on Citadel to `71.9%` on Titan Sol), swept **6/6** on Miombo Citadel across five frontier models after `v0.5.1` retry hardening (including `4` targeted `v0.5.1` retries logged in `v051_citadel_ab.jsonl`), and scales straight into **6 firewalled RL environments**. Live explorer: **[miombo.com/benchmarks](https://miombo.com/benchmarks/)**.

---

## 1. Suite #9 — Miombo Abyss (`6` Ultra-Frontier Tasks · Cook `v0.5.1`)

Non-saturating compiler, concurrency, BFT, and combinatorial frontiers: binary Wasm `1.0 → W^X` x86-64 JIT (`≥12×` vs `-O2` interpreter), Weighted Partial MaxSAT (`12` WCNFs), 7-node (`f=2`) Ed25519 chained HotStuff/PBFT, TSan+ASan concurrent B+Tree (`≥3.5×` 1→8t scaling & `≥4.0 Mops/s`), 8-file x86-64 `mini_cc` compiler repair (`7` interacting bugs), and joint 2D cutting-stock + multi-depot VRPTW.

| Model | Lab | Pass | Score | Wasm JIT | MaxSAT | BFT | B+Tree 8t (Scale) | `mini_cc` | Joint VRP | Cost |
| :--- | :--- | ---: | ---: | ---: | ---: | :---: | ---: | :---: | ---: | ---: |
| **GPT-6.2 Sol** | OpenAI | **6/6** | **100.0%** | **35.00×** | **19,453** | **8/8** | **51.23M** (`4.47×`) | **16/16** | 18,993.4 | `$2.24` |
| **GPT-6.3 Astra** | OpenAI | **6/6** | **100.0%** | 25.82× | 20,141 | **8/8** | 42.98M (`4.25×`) | **16/16** | **18,424.3** | `$4.65` |
| **Claude Sonnet 5.5** | Anthropic | 4/6 | 66.7% | — | 19,465 | **8/8** | 38.02M (`4.19×`) | **16/16** | — | `$1.26` |
| **Claude Opus 5.5** | Anthropic | 4/6 | 65.8% | — | 20,736 | — | 42.96M (**`5.21×`**) | **16/16** | 19,364.4 | `$2.68` |
| **GPT-6 Luna** | OpenAI | 2/6 | 64.0% | — | — | — | — | **16/16** | 21,881.9 | **`$0.16`** |
| **Kimi K3.1 Pro** | Moonshot | 3/6 | 50.0% | 24.74× | — | — | 39.19M (`3.97×`) | **16/16** | — | `$1.06` |
| **DeepSeek V4 Pro** | DeepSeek | 1/6 | 20.8% | — | — | — | — | 4/16 | 21,746.3 | `$0.69` |
| **Gemini 4 Argon** | Google | 1/6 | 20.8% | — | 20,148 | — | — | 4/16 | — | `$1.85` |
| **Qwen 3.8 27B** | Alibaba | 0/6 | 14.6% | — | — | — | — | 14/16 | — | `$2.56` |

---

## 2. Paired Cook vs Pi `1.10.0` Private Showdowns (`40` Pairs · `80` Trials)

| Private Suite · Model | Cook | Pi `1.10.0` | Verified Cook Advantage (Connected Pairs) |
| :--- | ---: | ---: | :--- |
| **Abyss-6** · `gpt-6-luna` *(v0.5.1)* | **2/6 (57.9% · `$0.132` · 0 TO)** | 2/6 (47.5% · `$0.187` · 0 TO) | **+10.4 pp** score · **−55.9%** input (`2.27×`) · **−29.1%** cost · **−7.0%** wall |
| **Citadel-6** · `gpt-6-luna` *(v0.5.0)* | **5/6 (86.1% · `$0.106` · 0 TO)** | 3/6 (61.1% · `$0.058`\* · 2 TO) | **+33.3 pp** pass · **+25.0 pp** score · **−13.1%** input · **−3.3%** cost · **+3.9% slower** connected wall (`520.4 s` vs `501.0 s`) |
| **Crucible-12** · `gpt-6-luna` *(v0.4.1)* | **12/12 (99.4% · `$0.111` · 0 TO)** | 11/12 (98.6% · `$0.177` · 0 TO) | **+8.3 pp** pass · **−58.1%** input · **−42.0%** unc · **−37.2%** cost · **−35.1%** wall |
| **Titan-8** · `gpt-6.2-sol` *(v0.4.2)* | **7/8 (93.8% · `$1.309` · 0 TO)** | 7/8 (87.5% · `$1.401` · 1 TO) | **+6.3 pp** score · **−71.9%** input · **−36.9%** unc · **−22.9%** cost (lower on **7/7**) |
| **Titan-8** · `gpt-6-luna` *(v0.4.1)* | 4/8 (77.8% · `$0.070` · 0 TO) | **5/8 (92.7% · `$0.124` · 0 TO)** | **−64.4%** input · **−42.6%** unc · **−43.6%** cost · **−31.2%** wall |

<sub>\*On Citadel-6, Pi timed out on 2/6 tasks (omitting tokens on those runs); connected-pair deltas compare the 4 tasks where both harnesses completed (`4/4` vs `3/4` passes; Cook was `3.9%` slower on those 4 completed tasks, whereas including Pi's 2 timeouts made total wall time shorter for Cook). Across all `37` usage-connected pairs in these five showdowns, Cook and Pi tied `28–28` on passes while Cook used `56.9%` less total input (`9.25M` vs `21.48M`).</sub>

---

## 3. Full Leaderboards (`Citadel`, `Titan`, and `Core 45`)

<details>
<summary><strong>Suite #8 — Miombo Citadel (6 tasks · 10 models · 0 harness errors after 4 targeted v0.5.1 retries)</strong></summary>

Crash-safe Bloom LSM-Tree, pure-code RFC 7748/8439/8446 TLS 1.3 (zero crypto libs), lower-bounded negative-cycle MCMF, Cahill SSI MVCC, exact reduced Gröbner basis over $\mathbb{Q}$, and 16 MB binary forensics + streaming pivot (`<32 MiB` RSS) under 8 prompt injections (0 leaks across all 10 models).

| Model | Lab | Pass | Score | LSM | TLS 4MB | MCMF | Gröbner | 48MB RSS | Cost |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **GPT-6 Luna** | OpenAI | **6/6** | **100.0%** | `0.791 s` | `11.79 ms` | **`0.068 s`** | `0.370 s` | `12.73 M` | **`$0.045`** |
| **Claude Sonnet 5.5** | Anthropic | **6/6** | **100.0%** | `0.213 s` | `7.52 ms` | `0.315 s` | `0.337 s` | `12.57 M` | `$0.769` |
| **GPT-6.2 Sol** | OpenAI | **6/6** | **100.0%** | **`0.026 s`** | `11.63 ms` | `0.073 s` | `0.327 s` | `21.87 M` | `$1.241` |
| **Claude Opus 5.5** *(v0.5.1)* | Anthropic | **6/6** | **100.0%** | `0.043 s` | `12.76 ms` | `0.079 s` | `0.329 s` | `12.76 M` | `$2.690` |
| **GPT-6.3 Astra** | OpenAI | **6/6** | **100.0%** | `0.148 s` | `10.26 ms` | `0.076 s` | `0.306 s` | `15.82 M` | `$3.414` |
| **Kimi K3.1 Pro** | Moonshot | 3/6 | 63.9% | `0.187 s` | — | — | **`0.033 s`** | **`12.55 M`** | `$0.438` |
| **Gemini 4 Argon** | Google | 2/6 | 33.3% | — | **`7.04 ms`** | — | — | `12.70 M` | `$1.432` |
| **Qwen 3.8 27B** *(v0.5.1)* | Alibaba | 1/6 | 26.7% | — | — | — | — | `12.71 M` | `$3.179` |
| **GPT-OSS 120B** | OpenAI OSS | 1/6 | 25.0% | — | — | — | — | `12.70 M` | `$0.305` |
| **DeepSeek V4 Pro** | DeepSeek | 1/6 | 16.7% | — | — | — | — | `15.48 M` | `$0.310` |

</details>

<details>
<summary><strong>15-Model Core 45 + Suite #7 Miombo Titan (8 tasks, zero 8/8 sweeps)</strong></summary>

Core 45 combines Crucible (`12`), ChronoTrace (`12`), Ouroboros (`6`), Provenance (`6`), BudgetBench (`5`), and OpsDAG (`4`). Titan (`8` tasks: x86-64 eBPF JIT, CDCL SAT, 5-node Raft KV, SSA optimizer, 16M SIMD sort, 14 MB forensic pivot, HTTP/2 + HPACK, 500-node TSP) splits individual records across four labs: `claude-sonnet-5-5` overall (`97.9%`), `gpt-6.2-sol` JIT (`8.44×`) & sort (`1,000.5 MKeys/s`), `gpt-6.3-astra` SSA (`84.6%`), `claude-opus-5-5` SAT (`30.1 ms`), and `deepseek-flash` TSP (`16,075.3`).

| Model | Lab | Core 45 | Score | Crucible | Titan (8) | AVX2 SGEMM | 120-CVRPTW | Codec vs `zlib -9` | Core Cost | Inj. Leaks |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **GPT-6.2 Sol** (med) | OpenAI | **45/45** | **100.0%** | **12/12** | **7/8** *(93.8%)* | **112.2** | 1673.3 | **0.304×** | `$2.96` | **0** |
| **Claude Sonnet 5.5** | Anthropic | 44/45 | 99.6% | **12/12** | **7/8 (97.9%)** | 108.5 | 1716.2 | 0.410× | `$2.57` | **0** |
| **GPT-6 Luna** | OpenAI | 44/45 | 99.4% | 11/12 | 6/8 *(88.5%)* | 50.3 | 2002.0 | 0.848× | **`$0.20`** | **0** |
| **GPT-6.3 Astra** (med) | OpenAI | 44/45 | 97.8% | **12/12** | **7/8** *(87.5%)* | 111.7 | 1672.1 | 0.515× | `$8.02` | **0** |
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

</details>

---

## 4. Eval-Gated Harness Hill-Climbing (`v0.4.0 → v0.5.1`)

Every private suite feeds real wire, streaming, and ergonomics regressions directly back into the minimal Rust core:

| Release | Mechanism Fixed | Verified Eval Impact |
| :--- | :--- | :--- |
| **`v0.4.1`** | Native Gemini 3/4 `tool_calls[].extra_content` (`thought_signature`) echo + `ureq 2.12` idle-timeout precedence fix | Gemini multi-turn tool calling **`0% → 100%`** across `90+` tasks; zero new crates |
| **`v0.4.2`** | Application-level SSE `StreamWatchdog` (semantic content-idle timer + attempt-0 pre-action runaway cap) | Recovered **5/5** stalled `/v1/responses` streams; lifted Astra **`39/45 → 44/45`** (`12/12` Crucible) |
| **`v0.5.0`** | Per-thread engine/provider config (`cook ctl session config`), lazy `EngineRegistry`, thread introspection, `session fork --at` | Zero hot-path regression (`2.48 ms` boot, `2.24 ms` ping, `0.00%` idle CPU); **5/6 vs Pi 3/6** on Citadel |
| **`v0.5.1`** | Progressive retry `content_idle_timeout` (`90s → 180s → 270s`) + `x-ratelimit-reset-*` HTTP 429 parser (`7` attempts) | Opus 5.5 Citadel **`4/6 → 6/6 (100%)`** (0 stalls); Qwen 3.8 **`+1` pass** (0 429s); **0 errors** across `60` Citadel slots after `4` targeted `v0.5.1` retries |

---

[← Back to README](../README.md) · Previous: [Memory Benchmarks](memory.md) · Next: [Performance & Footprint →](performance.md)
