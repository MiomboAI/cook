<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cook-lockup-dark.svg">
    <img src="assets/cook-lockup-light.svg" width="210" alt="Cook">
  </picture>
</p>

<p align="center">
  <strong>A minimal Rust harness for AI agents that can modify their own code.</strong><br>
  Two tools &middot; No specialized memory system &middot; 3.1 MiB static binary &middot; 3.98 ms cold boot &middot; OpenAI Responses, Chat, Anthropic &amp; Gemini native
</p>

<p align="center">
  <a href="#install"><strong>Install Cook v0.4.2</strong></a> &nbsp;·&nbsp;
  <a href="paper/cook_paper.pdf"><strong>Paper v4 (22p PDF)</strong></a> (<a href="paper/cook_paper.tex">LaTeX</a> · <a href="paper/references.bib">BibTeX</a>) &nbsp;·&nbsp;
  <a href="https://miombo.com/benchmarks/"><strong>Miombo Evals</strong></a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/#launch-film">48s film</a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/slides/">Slides</a> &nbsp;·&nbsp;
  <a href="https://miombo.com/cook/">Web</a> &nbsp;·&nbsp;
  <a href="LICENSE">MIT</a>
</p>

## Benchmarks

Across **707 containerized benchmark trials** spanning **4 official suites** (Terminal-Bench 2.0, CRUST-bench, CompileBench, SWE-bench Pro), **3 frontier reasoning families** (`gpt-6.3-astra`, `deepseek-reasoner`, `kimi-k3p1-pro-ultrafast`), and **7 harnesses**, plus **13,760 public agent-memory trials** and **811 private deterministic Miombo Eval trials** (15 models across 6 labs, 7 private suites / 53 tasks, and 28 paired Cook-vs-Pi private showdowns), **Cook** finishes #1 on pass rate, efficiency, container portability, bare-metal footprint, and long-horizon memory. Read the full 22-page systems preprint: **[The Cost of Letting the Model Cook (PDF)](paper/cook_paper.pdf)** ([LaTeX](paper/cook_paper.tex) · [BibTeX](paper/references.bib)).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-tb2-89-dark.svg">
    <img src="charts/cook-tb2-89-light.svg" width="396" alt="Full Official Terminal-Bench 2.0 (89 tasks, GPT-6.3-Astra, 178 interleaved trials): Cook v0.4 passed 73/89 (82.0%, 0 SSL failures) vs Freehand 61/89 (68.5%, 16 SSL failures, p=0.0118). On 70 connected pairs, Cook used 38.0% less total input, 24.3% less uncached input (66/70 lower), 22.0% less output, and 34.1% fewer API calls.">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-astra-34-dark.svg">
    <img src="charts/cook-astra-34-light.svg" width="396" alt="GPT-6.3-Astra 3-Way Interleaved (TB2-16 + CRUST-18, 34 tasks, 102 trials): Cook v0.4 passed 29/34 (0 TO, 3,182 s, 3.76M total input, 181k output) vs Pi 29/34 (3 TO, 4,978 s, 9.45M input, 291k output) and Freehand 28/34 (2 SSL, 2 TO, 4,200 s, 6.69M input, 243k output).">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-showdown-34-dark.svg">
    <img src="charts/cook-showdown-34-light.svg" width="396" alt="All 6 harnesses on Terminal-Bench 2.0 + CRUST-bench (34 tasks, DeepSeek): Cook passed 29/34 (0 timeouts, 69.0 s median wall, 0.28 s setup), Pi 29/34 (1 timeout), Hermes 29/34 (3 timeouts), Freehand 27/34 (1 timeout), OpenClaw 27/34 (1 timeout), and OpenCode 25/34 (4 timeouts).">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="charts/cook-baremetal-dark.svg">
    <img src="charts/cook-baremetal-light.svg" width="396" alt="Memory and runtime performance across all 6 harnesses in isolated ubuntu:22.04 containers: Cook uses 3.3 MiB peak RAM (441x less than OpenClaw), 16.8 ms 1-turn ping (637x faster than Hermes), and 3.0 MiB disk (1,102x smaller than Hermes).">
  </picture>
</p>

### Full Official Terminal-Bench 2.0 (`89` tasks · `gpt-6.3-astra` `/v1/responses`)

178 strict 1-shot randomized interleaved trials (`reasoning_effort=high`, zero retries):

| Harness | Passed (All 89) | SSL / TO | Connected (70) | Total Input (70) | Uncached Input (70) | Output (70) | API Calls (70) |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: | ---: |
| <img src="assets/cook-first.svg" width="83" alt="#1 Cook"> | **73/89 (82.0%)** | **0 / 0** | 58/70 (82.9%) | **6.69M (−38.0%)** | **982k (−24.3%)** | **218k (−22.0%)** | **544 (−34.1%)** |
| Freehand 0.1.3 | 61/89 (68.5%) | 16 / 0 | 60/70 (85.7%) | 10.79M | 1.30M | 279k | 825 |

<sub>Overall pass advantage: **+13.5 pp** (McNemar exact `p = 0.0118`). Freehand failed **16/89 (18.0%)** minimal containers in `0.8 s` with OS CA SSL errors; Cook embeds `webpki-roots` statically (`0/89` SSL failures, **15/16** solved). On the 70 connected pairs (pass parity `p = 0.625`), Cook used less uncached input on **66/70** (`p = 4.1e-10`), less total input on **61/70** (`p = 2.2e-9`), less output on **59/70** (`p = 6.0e-8`), fewer calls on **54/70** (`p = 2.8e-9`), and less wall time on **50/70** (`p = 1.7e-3`).</sub>

### Cross-Model Interleaved Generalization (3 Frontier Families)

| Suite · Model | Cook | Freehand 0.1.3 | Pi 1.10.0 | Key Takeaway |
| :--- | ---: | ---: | ---: | :--- |
| **TB2-16 + CRUST-18 (34)** · `gpt-6.3-astra` | **29/34 (0 TO)** | 28/34 *(2 SSL · 2 TO)* | 29/34 *(3 TO)* | Cook **−36.1%** wall / **−60.2%** input / **−37.7%** out vs Pi (`p < 1e-6`); **18/18** CRUST sweep |
| **CompileBench-15 (15)** · `deepseek-reasoner` | **15/15 (100%)** | 15/15 (100%) | 13/15 *(2 Alpine)* | Cook **−34.9%** uncached input vs Freehand; Pi crashed (`exit 127`) on 2/2 Alpine `musl` containers |
| **TB2-16 (16)** · `kimi-k3p1-pro-ultrafast` | **14/16 (87.5%)** | 12/16 *(2 SSL)* | 14/16 (87.5%) | Tied #1 with Pi; Cook **−6.9%** output vs Pi; Freehand hit 2 SSL crashes again |

<sub>**188-trial Freehand `transcript_edits` forensic audit** across all 3 model families: only **7/188 (3.7%)** recorded any edit (`14` edits, all on `gpt-6.3-astra` TB2-89); **12/14 (85.7%)** were Python base64 image insertions compensating for no native `view_image` tool, and only **2/188 (1.06%)** pruned history (`caffe-cifar-10`, `make-doom-for-mips`) — both dropping server cached tokens to **0** on the next call (`31,118 → 0` and `62,908 → 0`).</sub>

### Terminal-Bench 2.0 + CRUST-bench (34 tasks · 6 harnesses · DeepSeek)

| Harness | Passed | Timeouts | Median wall | Median setup | Median unc. in |
| :--- | ---: | :---: | ---: | ---: | ---: |
| <img src="assets/cook-first.svg" width="83" alt="#1 Cook"> | **29/34 (85.3%)** | <img src="assets/cook-zero.svg" width="32" alt="0"> | **69.0 s** | **0.28 s** | **11,974** |
| Pi 1.10.0 | 29/34 (85.3%) | 1 | 81.4 s | 20.93 s | 15,929 |
| Hermes v1.0.6 | 29/34 (85.3%) | 3 | 162.0 s | 274.70 s | 16,586 |
| Freehand 0.1.3 | 27/34 (79.4%) | 1 *(+2 SSL)* | 70.1 s | 0.46 s | 13,378 |
| OpenClaw 2026.12 | 27/34 (79.4%) | 1 | 116.3 s | 51.97 s | 14,199 |
| OpenCode 1.19.6 | 25/34 (73.5%) | 4 *(+1 SIGKILL)* | 119.2 s | 110.20 s | 12,705 |

### No Specialized Memory System (`13,760` Public Memory Trials · Up to `10M` Tokens)

Cook stores verbatim turns in `events.jsonl` and searches them on demand with deterministic SQLite FTS5 (`$0.00` LLM ingest — no vector DB, no embeddings, no extraction daemon). Across all 4 official agent-memory suites ([full tables & private model rankings →](https://miombo.com/benchmarks/)):

| Benchmark · Model | Cook (`$0` ingest) | Full Context | Vector RAG | BM25 RAG | Headline Result |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **LongMemEval-S `sub100`** · `gpt-5.6-luna` (low) | **86.0% (`$0.16`)** | 84.0% (`$2.33`) | 80.0% (`$0.38`) | 68.0% (`$0.08`) | **#1 over all 10 *MemoryTax* specialized systems**; scales **86% → 90% → 92%** with zero code edits |
| **LongMemEval-S Full (`500`)** · `gpt-6-luna` | **88.2% (`$0.40`)** | 88.4% (`$5.83`) | 83.0% (`$1.69`) | 71.2% (`$0.21`) | Matches Full Context (`p = 1.0`) at **14.6× lower cost**; beats VecRAG (`p = 0.0011`) |
| **MemoryAgentBench (`361`)** · `gpt-6-luna` | **84.5% (`$0.36`)** | 71.5% (`$4.70`) | 56.0% (`$0.27`) | 46.5% (`$0.30`) | **+62.5 pp** over Vector RAG on Conflict Resolution (`82.5%` vs `20.0%`) |
| **BEAM 4-Scale (`400`, `100K→10M`)** · `gpt-6-luna` | **73.6% (`$1.10`)** | 21.0% *(300 ovf)* | 63.3% (`$1.82`) | 62.0% (`$0.31`) | **+10.3 pp** over VecRAG (`p = 1e-6`) at **1.65× lower cost**; **+50.6 pp** on 10M Event Ordering |
| **LoCoMo Full Std (`1,540`)** · `gpt-6-luna` | **81.8% (`$1.89`)** | 85.3% (`$6.38`) | 79.6% (`$1.52`) | 77.4% (`$0.73`) | Beats VecRAG (`p = 0.042`) & BM25 (`p = 2.2e-5`); **5.2× cheaper** than Pi on `conv-26` |

### Miombo Private Evals (`7` Suites · `53` Deterministic Tasks · `15` Models · `6` Labs)

Contamination-proof, 100% programmatically verified private evaluations (6 Core suites = 45 tasks + Suite #7 **Miombo Titan** = 8 ultra-hard frontier tasks) run uniformly under Cook ([interactive rankings &amp; Cook private evals →](https://miombo.com/benchmarks/)):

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

**Cook vs Pi `1.10.0` Paired Showdowns on Private Evals (`28` interleaved pairs = `56` trials):**

| Private Suite · Model | Cook | Pi `1.10.0` | Verified Cook Advantage (Connected Pairs) |
| :--- | ---: | ---: | :--- |
| **Crucible-12** · `gpt-6-luna` | **12/12 (99.4% · `$0.111`)** | 11/12 (98.6% · `$0.177`) | **+8.3 pp** pass · **−58.1%** input · **−42.0%** unc · **−37.2%** cost · **−35.1%** wall |
| **Titan-8** · `gpt-6.2-sol` | **7/8 (93.8% · `$1.309` · 0 TO)** | 7/8 (87.5% · `$1.401` · 1 TO) | **+6.3 pp** score · **−71.9%** input · **−36.9%** unc · **−22.9%** cost (lower on **7/7**) |
| **Titan-8** · `gpt-6-luna` | 4/8 (77.8% · `$0.070`) | **5/8 (92.7% · `$0.124`)** | **−64.4%** input · **−42.6%** unc · **−43.6%** cost · **−31.2%** wall |

<sub>\*`gpt-6.3-astra` reflects verified **Cook `v0.4.2` `StreamWatchdog`** recoveries (**5/5** stalled `/v1/responses` streams recovered, lifting Astra from `39/45` / `10/12` Crucible on `v0.4.0` to **`44/45` / `12/12` Crucible**). **Cook `v0.4.1`** also added native Google Gemini 3/4 `tool_calls[].extra_content` (`thought_signature`) preservation (`0% → 100%` multi-turn reliability) and fixed `ureq 2.12` per-read idle-timeout precedence. On **Miombo Titan** (zero models at 8/8), records split across four labs: `claude-sonnet-5-5` #1 overall (`97.9%`, `$1.08`), `gpt-6.2-sol` #1 x86-64 JIT (`8.44×`) & 16M sort (`1,000.5 MKeys/s`), `gpt-6.3-astra` #1 SSA drop (`84.6%`), `claude-opus-5-5` #1 CDCL SAT (`30.1 ms`), and `deepseek-flash` #1 500-node TSP (`16,075.3`, `$0.017`).</sub>

### Memory & Runtime Performance (All 6 Harnesses)

Measured inside clean `ubuntu:22.04` containers against an in-container `0 ms` localhost OpenAI SSE mock, with native warm runtime paths (no `nvm.sh` wrapper tax; Hermes in its warm native `/root/.hermes` home):

| Harness | Disk (Total / Pkg) | Cold Boot | 1-Turn Ping (1st Req) | 5-Step Loop (Per-Step) | Peak Proc RSS | Tree Peak RSS | Turn-1 Wire (Tools) | TCP Sockets | Aux Calls |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | :---: |
| **Cook v0.3.0** | **3.0 MiB** (3.0) | **3.98 ms** | **16.8 ms** (9.6 ms) | **93.9 ms** (15.4 ms/st) | **3.3 MiB** | **7.6 MiB**\* | **1,747 B** (2) | **1** | **0** |
| Freehand 0.1.3 | 23.0 MiB (1.0) | 61.4 ms | 84.5 ms (70.8 ms) | 141.6 ms (11.4 ms/st) | 25.3 MiB | 30.2 MiB | 3,018 B (1) | 6 | 0 |
| Pi 0.73.1 | 440 MiB (204) | 665 ms | 726 ms (697 ms) | 840 ms (15.3 ms/st) | 175 MiB | 179 MiB | 5,624 B (4) | 1 | 0 |
| OpenCode 1.19.6 | 648 MiB (412) | 398 ms | 1.72 s (1.61 s) | 1.89 s (39.9 ms/st) | 638 MiB | 645 MiB | 30,702 B (10) | 1 | 1 |
| Hermes v1.0.6 | 3,328 MiB (1,219) | 749 ms | 10.72 s (9.87 s) | 9.74 s (153.8 ms/st) | 138 MiB | 501 MiB | 42,204 B (18) | 6 | 4 |
| OpenClaw 2026.12 | 973 MiB (730) | 69.8 ms | 9.22 s (8.78 s) | 10.72 s (295.4 ms/st) | 1,465 MiB | 1,705 MiB | 34,130 B (16) | 1 | 0 |

<sub>*Process-tree Peak RSS samples all container processes every 15 ms (including the outer ~4.3 MiB bench shell for Cook) and captures concurrent daemons spawned by Hermes (`default_plugins` + `gateway` + `pm/worker`: 501 MiB loop / 573 MiB ping) and OpenClaw (1,705 MiB). Sockets = distinct TCP ports across 5 sequential shell steps (1 = persistent keep-alive; 6 = fresh connection every step).</sub>

<details>
<summary><strong>Full Benchmark Tables &amp; Methodology</strong></summary>

All 204 head-to-head container trials ran on identical Docker images requesting `deepseek-reasoner` through DeepSeek Direct. **Passed** is the honest verifier pass rate (whether the benchmark grader accepted the artifacts on disk). Process timeouts, container SSL crashes, and upstream exit-code quirks are tracked separately so passing solutions are never hidden. Output token counts include hidden reasoning.

#### Terminal-Bench 2.0 + CRUST-bench (34 tasks · 6 harnesses)

Cook v0.3.0 (`ba5bfce`), Pi 1.10.0, Hermes v1.0.6, Freehand 0.1.3, OpenClaw 2026.12.14, and OpenCode 1.19.6 ran the exact same 16 Terminal-Bench 2.0 tasks and 18 immutable CRUST-bench tasks. OpenCode 1.19.6 hit an upstream headless Bun `EPIPE` exit-1 bug on 28/34 runs after finishing; those are *not* penalized in Passed (only real timeouts and SIGKILL are listed). Freehand hit 2 Turn-1 container SSL certificate crashes on TB2 (passing 27/32 connected).

| Harness | Passed | Timeouts / Crashes | Med wall | Total wall | Med setup | Total setup | Med unc. in |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **29/34 (85.3%)** | **0** | **69.0 s** | **3,366.5 s** | **0.28 s** | **9.6 s** | **11,974** |
| Pi 1.10.0 | 29/34 (85.3%) | 1 timeout | 81.4 s | 3,619.7 s | 20.93 s | 811.9 s (85×) | 15,929 |
| Hermes v1.0.6 | 29/34 (85.3%) | 3 timeouts | 162.0 s | 6,560.1 s | 274.70 s | 9,669.2 s (1,007×) | 16,586 |
| Freehand 0.1.3 | 27/34 (79.4%) | 1 timeout · 2 SSL | 70.1 s | 4,102.5 s | 0.46 s | 109.5 s (11×) | 13,378 |
| OpenClaw 2026.12 | 27/34 (79.4%) | 1 timeout | 116.3 s | 4,278.9 s | 51.97 s | 1,780.9 s (186×) | 14,199 |
| OpenCode 1.19.6 | 25/34 (73.5%) | 4 TO · 1 SIGKILL | 119.2 s | 5,228.1 s | 110.20 s | 4,409.1 s (459×) | 12,705 |

**23 all-6 shared passes** (every harness solved the exact same 23 tasks). Input totals exclude cached prefix hits; output includes reasoning.

| Harness | Med wall | Total wall | Med unc. in | Total unc. in | Med output | Total output |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **45.8 s** | **1,672.9 s** | **8,689** | **269.4k** | **9,703** | **364.8k** |
| Pi 1.10.0 | 42.0 s | 1,641.3 s | 7,416 | 330.3k | 11,601 | 371.1k |
| Freehand 0.1.3 | 67.0 s | 2,176.8 s | 9,468 | 296.4k | 8,436 | 412.1k |
| OpenClaw 2026.12 | 65.0 s | 2,063.0 s | 10,737 | 310.3k | 9,245 | 322.1k |
| OpenCode 1.19.6 | 116.6 s | 3,094.7 s | 12,238 | 309.9k | 10,650 | 305.6k |
| Hermes v1.0.6 | 157.9 s | 3,897.0 s | 17,169 | 476.2k | 13,625 | 375.5k |

**Pairwise shared passes vs Cook** (all 5 competitors beaten on median wall time and total uncached input): Pi (`n=28`: 60.4 s vs 67.2 s, 444k vs 481k unc.), Hermes (`n=28`: 49.9 s vs 158.2 s, 433k vs 675k), Freehand (`n=26`: 49.9 s vs 67.4 s, 430k vs 442k), OpenClaw (`n=26`: 49.9 s vs 80.1 s, 327k vs 359k), OpenCode (`n=25`: 45.8 s vs 116.6 s, 375k vs 417k).

#### Terminal-Bench 2.0 · Harbor (16 tasks · 7 harnesses)

8 hard and 8 medium tasks, 450 s outer budget per task. Includes Mini-SWE-Agent as a seventh comparator.

| Harness | Passed | Timeouts | Med wall | Med setup | Med unc. in | Med output |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **14/16 (87.5%)** | **0** | **41.3 s** | **0.30 s** | **2,917** | **6,815** |
| Pi 1.10.0 | 14/16 (87.5%) | 1 | 55.7 s | 22.68 s | 4,992 | 9,824 |
| Hermes v1.0.6 | 14/16 (87.5%) | 1 | 154.0 s | 275.84 s | 5,336 | 5,441 (n=15) |
| OpenClaw 2026.12 | 13/16 (81.2%) | 0 | 92.4 s | 56.36 s | 8,397 | 9,574 |
| Freehand 0.1.3 | 12/16 (75.0%) | 0 *(2 SSL)* | 29.4 s\* | 0.51 s | 5,975 (n=14) | 5,687 (n=14) |
| OpenCode 1.19.6 | 11/16 (68.8%) | 2 | 103.2 s | 149.30 s | 5,949 (n=15) | 5,558 (n=15) |
| Mini-SWE-Agent | 11/16 (68.8%) | 3 | 72.3 s | 51.34 s | 9,248 (n=15) | 14,480 (n=15) |

*Freehand’s raw TB2 median includes its two instant Turn-1 SSL crashes; on the 11 shared TB2 passes with Cook, Cook took **15.8 s** vs Freehand’s 28.9 s (1.83× faster), 2,837 vs 5,914 median uncached input (−52.0%), and 1,883 vs 4,158 median output (−54.7%).

#### Immutable CRUST-bench (18 tasks · 6 harnesses)

Frozen grader (`grade.py` v2), 360 s budget per task. Broken upstream fixtures in `utf8` and `holdem-odds` cap the deterministic ceiling at 16/18; all 18 remain in the denominator.

| Harness | Passed | Timeouts / Crashes | Med wall | Med setup | Med unc. in | Med output |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **15/18 (83.3%)** | **0** | **77.9 s** | **0.26 s** | **16,738** | **20,830** |
| Pi 1.10.0 | 15/18 (83.3%) | 0 | 90.4 s | 20.12 s | 18,176 | 23,860 |
| Hermes v1.0.6 | 15/18 (83.3%) | 2 timeouts | 197.0 s | 256.39 s | 23,184 (n=16) | 27,722 (n=16) |
| Freehand 0.1.3 | 15/18 (83.3%) | 1 timeout | 115.7 s | 0.42 s | 19,174 | 28,881 |
| OpenClaw 2026.12 | 14/18 (77.8%) | 1 timeout | 119.6 s | 47.99 s | 18,347 (n=17) | 22,676 (n=17) |
| OpenCode 1.19.6 | 14/18 (77.8%) | 2 TO · 1 SIGKILL | 131.4 s | 98.12 s | 16,902 | 17,374 |

#### Terminal-Bench 2.0 · BYOC

Four harnesses ran 15 tasks each for 60 trials. Medians cover the nine shared passes.

| Harness | Clean | Median wall | Median input |
| :--- | ---: | ---: | ---: |
| **Cook** | **14/15 (93.3%)** | **51.6** | **78.9k** |
| Goose | 12/15 (80.0%) | 73.8 | 163.8k |
| Hermes | 12/15 (80.0%) | 121.0 | 181.8k |
| OpenClaw | 12/15 (80.0%) | 122.0 | 273.1k |

Goose 1.62.0 had 13/15 raw passes. Passing code was on disk when Harbor timed out at 900 s on one task. Hermes (Nous) failed two headless installs because `libXi.so.6` was missing.

#### Freehand, OpenClaw and additional suites

| TB2 | Cook | Freehand |
| :--- | ---: | ---: |
| Full | **61/71 (85.9%)** | 42/71 (59.2%) |
| Connected | **49/56 (87.5%)** | 42/56 (75.0%) |

Freehand hit 15 container SSL errors on the full Terminal-Bench 2.0 run. No task passed only on Freehand.

| Test | Cook | Freehand | OpenClaw |
| :--- | ---: | ---: | ---: |
| Sealed | **13/14 (16.6 s)** | 12/14 (18.5 s) | 9/14 (57.9 s) |
| Live | **12/12 (16.98 s)** | 12/12 (18.09 s) | 5/6 (33.60 s) |
| Cancel | **32 ms** | — | 393 ms |

Sealed holdouts used 70.2k input tokens with Cook and 182.6k with OpenClaw (2.6×). The live production frustration set had six cases, run twice for Cook and Freehand. Cancel measures turn cancellation latency.

Cook passed **14/15 (93.3%)** on the full CompileBench suite and **18/22 (81.8%)** on a stratified SWE-bench Pro sample.

#### Bare metal · Cook vs Freehand

[Local benchmark](eval/bench_local.py) using the bare Rust `cook kernel` and Freehand (Python) against a local HTTP/1.1 SSE mock on x86_64 glibc. Results vary by build and host. The chart compares ratios of elapsed time or peak RAM. Turn cancellation comes from the separate OpenClaw test.

| Task | Cook | Freehand | Gain |
| :--- | ---: | ---: | ---: |
| Cold boot | **2.6 ms** | 82.3 ms | 32× |
| Warm ping | **1.18 ms** | 8.29 ms | 7.0× |
| 10 shell steps | **35.7 ms** | 140.3 ms | 3.9× |
| Per step | **3.57 ms** | 14.03 ms | 3.9× |
| 4 parallel 200 ms calls | **414.2 ms** | 1,075.5 ms | 2.6× |
| 1.5 MB stdout tail | **30.8 ms** | 49.7 ms | 1.6× |
| 10 ctl calls | **12.3 ms** | 146.6 ms | 11.9× |
| Per ctl call | **1.23 ms** | 14.66 ms | 11.9× |

| Peak RAM | Cook | Freehand | Ratio |
| :--- | ---: | ---: | ---: |
| Warm ping | **4.16 MiB** | 29.40 MiB | 7.1× |
| 10 shell steps | **4.43 MiB** | 35.76 MiB | 8.1× |
| 150-turn history | **6.72 MiB** | 34.00 MiB | 5.1× |
| Stdout tail | **4.33 MiB** | 33.50 MiB | 7.7× |

- Cook sampled **0.00% idle CPU** over 3 s with OS file watchers. A lock-free, 16-address fan-out took **26.8 ms** and peaked at **4.95 MiB**.
- The base prompt used **2.51 KB** versus Freehand’s 3.11 KB (19% smaller).
- Cook reused **one connection** for five chunked SSE turns. Freehand opened a new TLS connection each step (+12.6 ms).

</details>

## Install

Paste this into your coding agent.

```text
Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md
and set up Cook for me on this machine.
```

[Install guide](INSTALL.md) · [Prebuilt binaries (v0.4.2)](https://github.com/MiomboAI/cook/releases/tag/v0.4.2) · [Launch deck (PDF)](https://miombo.com/cook/media/cook-v0.3.0-launch-slides.pdf)

### Quick start from source

```sh
cargo build --release && ./target/release/cook selftest
COOK_ROOT=/tmp/my-cook ./target/release/cook boot --mock  # terminal 1
COOK_ROOT=/tmp/my-cook ./target/release/cook plugin cli   # terminal 2
```

## Design

- **Two tools.** The model runs `bash` and `view_image` with full trust. Use Cook in an environment where it can run commands without approval.
- **No specialized memory system.** No vector database, no embeddings, no RAG pipeline, no ingest-time LLM summarization, and no background memory daemon. Cook writes verbatim files (`events.jsonl`, optional plain-text `memory.md`) and lets the model search them directly on demand (including via a rebuildable SQLite FTS5 index) — zero MemoryTax, zero ingest token overhead, built to scale directly as frontier models get smarter.
- **Detached workers.** Cook handles chat and coordination while workers run long jobs, survive restarts and report back.
- **Automatic rollback.** `cook boot` verifies a replacement kernel and rolls back if it crashes during verification.

<details>
<summary>Runtime, integrations and design references</summary>

**Native core.** Five direct Rust crates, no Tokio or interpreter in the hot loop. Approximate sizes are 2.2 MiB on macOS arm64, 2.9 MiB on Linux x86_64 glibc and 3.0 MiB on static musl. Sampled boots span 2–6 ms and warm peaks span 2.4–4.6 MiB. Cook uses `inotify` or `kqueue`, POSIX process groups, parallel tool batches and persistent TLS.

**Models.** Mix Claude Code, Codex, Antigravity (`agy`), Pi, Kimi, Grok, Muse or direct OpenAI and Anthropic APIs across the orchestrator and workers. Use `cook ctl workers` to inspect jobs. Workers can use coding subscriptions. The orchestrator shares context across threads and surfaces blockers and results.

**Messaging.** Atomic `0600` files in `state/inbox/` and `state/outbox/` survive kernel reloads up to each adapter’s acknowledgement boundary. Slack, Board, Vercel Board and the CLI use the same [plugin protocol](PLUGINS.md), with no local IPC sockets.

**Plain files, no memory subsystem.** Verbatim append-only `events.jsonl` (L2), an optional rebuildable SQLite FTS5/SQL index (L1), and optional agent-edited `memory.md` (L0) — no vector store, no embeddings, no LLM calls at ingest. Python 3 plugins use the standard library for indexing, workers, capabilities, heartbeat and cloning. The supervisor manages kernel and daemons, checks builds with `cook ctl check` and supports live reloads.

[The Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html) · [Unhobbling Agent Harnesses](https://claude.dev/blog/unhobbling-agent-harnesses/) · [MemoryTax](https://arxiv.org/abs/2610.29823) · [The Bitter Lesson for Agent Memory](https://hatchery.build/blog/the-bitter-lesson-for-agent-memory)

</details>

## Docs

[Install](INSTALL.md) · [Architecture](ARCHITECTURE.md) · [Plugins](PLUGINS.md) · [MIT License](LICENSE) © 2026 Miombo Inc.
