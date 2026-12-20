[← Back to README](../README.md) · Previous: [Design & Ethos](design.md) · Next: [Memory Benchmarks →](memory.md)

# Official Container Benchmarks

Across **707 containerized benchmark trials** spanning **4 official suites** (Terminal-Bench 2.0, CRUST-bench, CompileBench, SWE-bench Pro), **3 frontier reasoning families** (`gpt-6.3-astra`, `deepseek-reasoner`, `kimi-k3p1-pro-ultrafast`), and **7 harnesses**, Cook finishes **#1** on pass rate, token efficiency, and container portability.

Full statistical derivations and ablations appear in the 22-page preprint: **[The Cost of Letting the Model Cook (PDF)](../paper/cook_paper.pdf)** ([LaTeX](../paper/cook_paper.tex) · [BibTeX](../paper/references.bib)).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-tb2-89-dark.svg">
    <img src="../charts/cook-tb2-89-light.svg" width="396" alt="Full Official Terminal-Bench 2.0 (89 tasks, GPT-6.3-Astra, 178 interleaved trials): Cook v0.4 passed 73/89 (82.0%, 0 SSL failures) vs Freehand 61/89 (68.5%, 16 SSL failures, p=0.0118).">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-astra-34-dark.svg">
    <img src="../charts/cook-astra-34-light.svg" width="396" alt="GPT-6.3-Astra 3-Way Interleaved (TB2-16 + CRUST-18, 34 tasks, 102 trials): Cook v0.4 passed 29/34 (0 TO, 3,182 s, 3.76M total input, 181k output) vs Pi 29/34 and Freehand 28/34.">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-showdown-34-dark.svg">
    <img src="../charts/cook-showdown-34-light.svg" width="396" alt="All 6 harnesses on Terminal-Bench 2.0 + CRUST-bench (34 tasks, DeepSeek): Cook passed 29/34 (0 timeouts, 69.0 s median wall, 0.28 s setup).">
  </picture>
</p>

---

## 1. Full Official Terminal-Bench 2.0 (`89` tasks · `gpt-6.3-astra` `/v1/responses`)

178 strict 1-shot randomized interleaved trials (`reasoning_effort=high`, zero retries):

| Harness | Passed (All 89) | SSL / TO | Connected (70) | Total Input (70) | Uncached Input (70) | Output (70) | API Calls (70) |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **73/89 (82.0%)** | **0 / 0** | 58/70 (82.9%) | **6.69M (−38.0%)** | **982k (−24.3%)** | **218k (−22.0%)** | **544 (−34.1%)** |
| Freehand 0.1.3 | 61/89 (68.5%) | 16 / 0 | 60/70 (85.7%) | 10.79M | 1.30M | 279k | 825 |

- **Overall pass advantage:** **+13.5 pp** (McNemar exact `p = 0.0118`).
- **Container SSL resilience:** Freehand failed **16/89 (18.0%)** minimal containers in `0.8 s` with OS CA SSL errors; Cook embeds `webpki-roots` statically (**0/89** SSL failures, solving **15/16** of those containers).
- **Connected-pair efficiency (n = 70, pass parity `p = 0.625`):** Cook used less uncached input on **66/70** (`p = 4.1e-10`), less total input on **61/70** (`p = 2.2e-9`), less output on **59/70** (`p = 6.0e-8`), fewer API calls on **54/70** (`p = 2.8e-9`), and less wall time on **50/70** (`p = 1.7e-3`).

---

## 2. Cross-Model Interleaved Generalization (3 Frontier Families)

| Suite · Model | Cook | Freehand 0.1.3 | Pi 1.10.0 | Key Takeaway |
| :--- | ---: | ---: | ---: | :--- |
| **TB2-16 + CRUST-18 (34)** · `gpt-6.3-astra` | **29/34 (0 TO)** | 28/34 *(2 SSL · 2 TO)* | 29/34 *(3 TO)* | Cook **−36.1%** wall / **−60.2%** input / **−37.7%** out vs Pi (`p < 1e-6`); **18/18** CRUST sweep |
| **CompileBench-15 (15)** · `deepseek-reasoner` | **15/15 (100%)** | 15/15 (100%) | 13/15 *(2 Alpine)* | Cook **−34.9%** uncached input vs Freehand; Pi crashed (`exit 127`) on 2/2 Alpine `musl` containers |
| **TB2-16 (16)** · `kimi-k3p1-pro-ultrafast` | **14/16 (87.5%)** | 12/16 *(2 SSL)* | 14/16 (87.5%) | Tied #1 with Pi; Cook **−6.9%** output vs Pi; Freehand hit 2 SSL crashes again |

### 188-Trial Freehand `transcript_edits` Forensic Audit
Across all 188 Freehand trials spanning all 3 model families:
- Only **7/188 (3.7%)** recorded any edit (`14` edits total, all on `gpt-6.3-astra` TB2-89).
- **12/14 (85.7%)** were Python base64 image insertions compensating for the lack of a native `view_image` tool.
- Only **2/188 (1.06%)** actually pruned history (`caffe-cifar-10`, `make-doom-for-mips`)—and both dropped server cached tokens to **0** on the very next call (`31,118 → 0` and `62,908 → 0`), demonstrating why KV-cache-safe append-only spooling outperforms mid-stream history mutation.

---

## 3. All 6 Harnesses · Terminal-Bench 2.0 + CRUST-bench (`34` tasks · DeepSeek)

All 204 head-to-head container trials ran on identical Docker images requesting `deepseek-reasoner` through DeepSeek Direct. **Passed** is the honest verifier pass rate (whether the benchmark grader accepted the artifacts on disk). Process timeouts, container SSL crashes, and upstream exit-code quirks are tracked separately so passing solutions are never hidden. Output token counts include hidden reasoning.

Cook v0.3.0 (`ba5bfce`), Pi 1.10.0, Hermes v1.0.6, Freehand 0.1.3, OpenClaw 2026.12.14, and OpenCode 1.19.6 ran the exact same 16 Terminal-Bench 2.0 tasks and 18 immutable CRUST-bench tasks. OpenCode 1.19.6 hit an upstream headless Bun `EPIPE` exit-1 bug on 28/34 runs after finishing; those are *not* penalized in Passed (only real timeouts and SIGKILL are listed). Freehand hit 2 Turn-1 container SSL certificate crashes on TB2 (passing 27/32 connected).

| Harness | Passed | Timeouts / Crashes | Med wall | Total wall | Med setup | Total setup | Med unc. in |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **29/34 (85.3%)** | <img src="../assets/cook-zero.svg" width="32" alt="0"> | **69.0 s** | **3,366.5 s** | **0.28 s** | **9.6 s** | **11,974** |
| Pi 1.10.0 | 29/34 (85.3%) | 1 timeout | 81.4 s | 3,619.7 s | 20.93 s | 811.9 s (85×) | 15,929 |
| Hermes v1.0.6 | 29/34 (85.3%) | 3 timeouts | 162.0 s | 6,560.1 s | 274.70 s | 9,669.2 s (1,007×) | 16,586 |
| Freehand 0.1.3 | 27/34 (79.4%) | 1 timeout · 2 SSL | 70.1 s | 4,102.5 s | 0.46 s | 109.5 s (11×) | 13,378 |
| OpenClaw 2026.12 | 27/34 (79.4%) | 1 timeout | 116.3 s | 4,278.9 s | 51.97 s | 1,780.9 s (186×) | 14,199 |
| OpenCode 1.19.6 | 25/34 (73.5%) | 4 TO · 1 SIGKILL | 119.2 s | 5,228.1 s | 110.20 s | 4,409.1 s (459×) | 12,705 |

### 23 All-6 Shared Passes
Every harness solved the exact same 23 tasks. Input totals exclude cached prefix hits; output includes reasoning.

| Harness | Med wall | Total wall | Med unc. in | Total unc. in | Med output | Total output |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **45.8 s** | **1,672.9 s** | **8,689** | **269.4k** | **9,703** | **364.8k** |
| Pi 1.10.0 | 42.0 s | 1,641.3 s | 7,416 | 330.3k | 11,601 | 371.1k |
| Freehand 0.1.3 | 67.0 s | 2,176.8 s | 9,468 | 296.4k | 8,436 | 412.1k |
| OpenClaw 2026.12 | 65.0 s | 2,063.0 s | 10,737 | 310.3k | 9,245 | 322.1k |
| OpenCode 1.19.6 | 116.6 s | 3,094.7 s | 12,238 | 309.9k | 10,650 | 305.6k |
| Hermes v1.0.6 | 157.9 s | 3,897.0 s | 17,169 | 476.2k | 13,625 | 375.5k |

**Pairwise shared passes vs Cook** (all 5 competitors beaten on median wall time and total uncached input):
- Pi (`n=28`): `60.4 s` vs `67.2 s`, `444k` vs `481k` unc.
- Hermes (`n=28`): `49.9 s` vs `158.2 s`, `433k` vs `675k`
- Freehand (`n=26`): `49.9 s` vs `67.4 s`, `430k` vs `442k`
- OpenClaw (`n=26`): `49.9 s` vs `80.1 s`, `327k` vs `359k`
- OpenCode (`n=25`): `45.8 s` vs `116.6 s`, `375k` vs `417k`

---

## 4. Per-Suite Breakdowns

### Terminal-Bench 2.0 · Harbor (`16` tasks · `7` harnesses)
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

<sub>\*Freehand's raw TB2 median includes its two instant Turn-1 SSL crashes; on the 11 shared TB2 passes with Cook, Cook took **15.8 s** vs Freehand's `28.9 s` (`1.83×` faster), `2,837` vs `5,914` median uncached input (`−52.0%`), and `1,883` vs `4,158` median output (`−54.7%`).</sub>

### Immutable CRUST-bench (`18` tasks · `6` harnesses)
Frozen grader (`grade.py` v2), 360 s budget per task. Broken upstream fixtures in `utf8` and `holdem-odds` cap the deterministic ceiling at 16/18; all 18 remain in the denominator.

| Harness | Passed | Timeouts / Crashes | Med wall | Med setup | Med unc. in | Med output |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **15/18 (83.3%)** | **0** | **77.9 s** | **0.26 s** | **16,738** | **20,830** |
| Pi 1.10.0 | 15/18 (83.3%) | 0 | 90.4 s | 20.12 s | 18,176 | 23,860 |
| Hermes v1.0.6 | 15/18 (83.3%) | 2 timeouts | 197.0 s | 256.39 s | 23,184 (n=16) | 27,722 (n=16) |
| Freehand 0.1.3 | 15/18 (83.3%) | 1 timeout | 115.7 s | 0.42 s | 19,174 | 28,881 |
| OpenClaw 2026.12 | 14/18 (77.8%) | 1 timeout | 119.6 s | 47.99 s | 18,347 (n=17) | 22,676 (n=17) |
| OpenCode 1.19.6 | 14/18 (77.8%) | 2 TO · 1 SIGKILL | 131.4 s | 98.12 s | 16,902 | 17,374 |

### Terminal-Bench 2.0 · BYOC (`15` tasks · `4` harnesses)
60 trials total; medians cover the 9 shared passes.

| Harness | Clean | Median wall | Median input |
| :--- | ---: | ---: | ---: |
| **Cook** | **14/15 (93.3%)** | **51.6 s** | **78.9k** |
| Goose 1.62.0 | 12/15 (80.0%) | 73.8 s | 163.8k |
| Hermes (Nous) | 12/15 (80.0%) | 121.0 s | 181.8k |
| OpenClaw | 12/15 (80.0%) | 122.0 s | 273.1k |

<sub>Goose 1.62.0 had 13/15 raw passes (passing code was on disk when Harbor timed out at 900 s on one task). Hermes failed two headless installs because `libXi.so.6` was missing.</sub>

### Earlier Suites, Sealed Holdouts & Additional Benchmarks

| TB2 (DeepSeek, 71 tasks) | Cook | Freehand |
| :--- | ---: | ---: |
| Full | **61/71 (85.9%)** | 42/71 (59.2%) |
| Connected | **49/56 (87.5%)** | 42/56 (75.0%) |

<sub>Freehand hit 15 container SSL errors on the 71-task Terminal-Bench 2.0 run. No task passed only on Freehand.</sub>

| Holdout / Live Check | Cook | Freehand | OpenClaw |
| :--- | ---: | ---: | ---: |
| Sealed holdouts (14) | **13/14 (16.6 s)** | 12/14 (18.5 s) | 9/14 (57.9 s) |
| Live frustration set | **12/12 (16.98 s)** | 12/12 (18.09 s) | 5/6 (33.60 s) |
| Turn cancellation | **32 ms** | — | 393 ms |

- Sealed holdouts used `70.2k` input tokens with Cook vs `182.6k` with OpenClaw (`2.6×`). The live production frustration set had 6 cases, run twice for Cook and Freehand.
- Cook also passed **14/15 (93.3%)** on the full CompileBench suite (v0.3.0; **15/15** on v0.4.0) and **18/22 (81.8%)** on a stratified SWE-bench Pro sample.

---

[← Back to README](../README.md) · Previous: [Design & Ethos](design.md) · Next: [Memory Without a Memory System →](memory.md)
