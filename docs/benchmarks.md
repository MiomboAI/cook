[← Back to README](../README.md) · Previous: [Design & Ethos](design.md) · Next: [Memory Benchmarks →](memory.md)

# Official Container Benchmarks

**TL;DR:** Across **854 containerized trials** spanning **4 official suites**, **3 frontier model families**, and **7 harnesses**, Cook finishes **#1** on pass rate, token efficiency, and container portability (`0/854` SSL errors). Full statistical proofs appear in [Preprint v6 (PDF)](../paper/cook_paper.pdf).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-tb2-89-dark.svg">
    <img src="../charts/cook-tb2-89-light.svg" width="380" alt="Full Terminal-Bench 2.0 (89 tasks, GPT-6.3-Astra): Cook 73/89 (82.0%, 0 SSL) vs Freehand 61/89 (68.5%, 16 SSL, p=0.0118).">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-astra-34-dark.svg">
    <img src="../charts/cook-astra-34-light.svg" width="380" alt="GPT-6.3-Astra 3-Way Interleaved (TB2-16 + CRUST-18, 34 tasks): Cook 29/34 (0 TO) vs Pi 29/34 (3 TO) and Freehand 28/34.">
  </picture>
</p>

## 1. Full Terminal-Bench 2.0 (`89` tasks · `gpt-6.3-astra`)

178 randomized 1-shot interleaved trials (`reasoning_effort=high`, zero retries):

| Harness | Passed (All 89) | SSL / TO | Connected (70) | Total Input (70) | Uncached (70) | Output (70) | Calls (70) |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **73/89 (82.0%)** | **0 / 0** | 58/70 (82.9%) | **6.69M (−38.0%)** | **982k (−24.3%)** | **218k (−22.0%)** | **544 (−34.1%)** |
| Freehand 0.1.3 | 61/89 (68.5%) | 16 / 0 | 60/70 (85.7%) | 10.79M | 1.30M | 279k | 825 |

- **Pass advantage:** **+13.5 pp** (exact McNemar `p = 0.0118`). Freehand hit **16/89** OS CA SSL crashes; Cook embeds `webpki-roots` statically (**0/89** SSL errors, solving **15/16**).
- **Connected-pair efficiency (`n = 70`):** Cook used less uncached input on **66/70** (`p = 4.1e-10`), less total input on **61/70** (`p = 2.2e-9`), less output on **59/70** (`p = 6.0e-8`), and fewer calls on **54/70** (`p = 2.8e-9`).
- **188-trial Freehand audit:** Only `7/188` trials edited history (`14` edits total); `12/14` inserted base64 images (lacking `view_image`), and both actual history prunes dropped server cache hits to `0` on the next call.

## 2. Cross-Model Interleaved Generalization

| Suite · Model | Cook | Freehand 0.1.3 | Pi 1.10.0 | Measured Margin |
| :--- | ---: | ---: | ---: | :--- |
| **TB2-16 + CRUST-18 (34)** · `gpt-6.3-astra` | **29/34 (0 TO)** | 28/34 *(2 SSL · 2 TO)* | 29/34 *(3 TO)* | **−60.2%** input · **−36.1%** wall vs Pi (`p < 1e-6`); lower tokens/wall on **18/18** CRUST |
| **CompileBench-15 (15)** · `deepseek-reasoner` | **15/15 (100%)** | 15/15 (100%) | 13/15 *(2 Alpine)* | **−34.9%** uncached vs Freehand; Pi crashed on 2/2 Alpine `musl` |
| **TB2-16 (16)** · `kimi-k3p1-pro-ultrafast` | **14/16 (87.5%)** | 12/16 *(2 SSL)* | 14/16 (87.5%) | Tied #1 with Pi; **−6.9%** output vs Pi; **0** SSL crashes |

## 3. Cook v0.5.2 Interleaved 3-Way DeepSeek Panel (`49` tasks · `147` trials)

Randomized interleaved 3-way trials (`deepseek-reasoner`, seed `20261221`, static `musl` binary `a1f49d6fe347`):

| Cohort / Arm | Passed | TO / Err | Agent Wall | Setup Wall | Total Input | Uncached In | Output |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: | ---: |
| **TB2-16: Cook v0.5.2** | **14/16 (87.5%)** | **0 / 0** | **1,005.5 s** | **4.1 s** | **3.56M** | **107.2k** | 195.2k |
| TB2-16: Freehand 0.1.3 | 13/16 (81.2%) | 0 / 0 *(2 SSL)* | 1,171.8 s | 67.9 s | 3.98M | 138.3k | 225.1k |
| TB2-16: Hermes v1.0.6 | 13/16 (81.2%) | 2 / 0 | 2,659.3 s | 3,496.0 s | 4.73M | 169.4k | 161.9k |
| **Matched TB2+CRUST (29): Cook v0.5.2** | 24/29 | **0 / 0** | **1,825.2 s** | **7.4 s** | **10.58M** | **427.8k** | **450.2k** |
| Matched TB2+CRUST (29): Freehand | 26/29 | 0 / 0 | 2,442.5 s | 71.1 s | 10.71M | 497.8k | 603.5k |
| Matched TB2+CRUST (29): Hermes | 25/29 | 0 / 0 | 3,939.6 s | 5,890.1 s | 13.15M | 729.9k | 538.2k |
| **All 49 Tasks (TB2 + CRUST + Compile): Cook** | **44/49 (89.8%)** | **0 / 0** | **4,864.7 s** | **12.9 s** | 20.22M | 723.0k | 767.3k |
| All 49 Tasks: Freehand 0.1.3 | 44/49 (89.8%) | 0 / 0 *(2 SSL)* | 4,836.8 s | 216.6 s | 16.89M | 753.6k | 840.9k |
| All 49 Tasks: Hermes v1.0.6 | 42/49 (85.7%) | 4 / 2 *(Alpine)* | 7,368.9 s | 9,623.2 s | 16.68M | 871.6k | 621.5k |

## 4. Six Harnesses · TB2-16 + CRUST-18 (`34` tasks · DeepSeek)

204 head-to-head container trials on identical Docker images (`deepseek-reasoner`). Passed = honest artifact verification; OpenCode's upstream headless Bun `EPIPE` exit-1 quirk is not penalized.

| Harness | Passed | Timeouts / Crashes | Med wall | Total wall | Med setup | Med unc. in |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: |
| <img src="../assets/cook-first.svg" width="83" alt="#1 Cook"> | **29/34 (85.3%)** | <img src="../assets/cook-zero.svg" width="32" alt="0"> | **69.0 s** | **3,366.5 s** | **0.28 s** | **11,974** |
| Pi 1.10.0 | 29/34 (85.3%) | 1 timeout | 81.4 s | 3,619.7 s | 20.93 s | 15,929 |
| Hermes v1.0.6 | 29/34 (85.3%) | 3 timeouts | 162.0 s | 6,560.1 s | 274.70 s | 16,586 |
| Freehand 0.1.3 | 27/34 (79.4%) | 1 timeout · 2 SSL | 70.1 s | 4,102.5 s | 0.46 s | 13,378 |
| OpenClaw 2026.12 | 27/34 (79.4%) | 1 timeout | 116.3 s | 4,278.9 s | 51.97 s | 14,199 |
| OpenCode 1.19.6 | 25/34 (73.5%) | 4 TO · 1 SIGKILL | 119.2 s | 5,228.1 s | 110.20 s | 12,705 |

<details>
<summary><strong>Detailed per-suite breakdowns (23 shared passes, TB2-16, CRUST-18, BYOC-15, TB2-71, sealed holdouts)</strong></summary>

### 23 All-6 Shared Passes
| Harness | Med wall | Total wall | Med unc. in | Total unc. in | Med output | Total output |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **45.8 s** | **1,672.9 s** | **8,689** | **269.4k** | **9,703** | **364.8k** |
| Pi 1.10.0 | 42.0 s | 1,641.3 s | 7,416 | 330.3k | 11,601 | 371.1k |
| Freehand 0.1.3 | 67.0 s | 2,176.8 s | 9,468 | 296.4k | 8,436 | 412.1k |
| OpenClaw 2026.12 | 65.0 s | 2,063.0 s | 10,737 | 310.3k | 9,245 | 322.1k |
| OpenCode 1.19.6 | 116.6 s | 3,094.7 s | 12,238 | 309.9k | 10,650 | 305.6k |
| Hermes v1.0.6 | 157.9 s | 3,897.0 s | 17,169 | 476.2k | 13,625 | 375.5k |

### Terminal-Bench 2.0 · Harbor (`16` tasks · `7` harnesses)
| Harness | Passed | Timeouts | Med wall | Med setup | Med unc. in | Med output |
| :--- | ---: | :---: | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **14/16 (87.5%)** | **0** | **41.3 s** | **0.30 s** | **2,917** | **6,815** |
| Pi 1.10.0 | 14/16 (87.5%) | 1 | 55.7 s | 22.68 s | 4,992 | 9,824 |
| Hermes v1.0.6 | 14/16 (87.5%) | 1 | 154.0 s | 275.84 s | 5,336 | 5,441 (n=15) |
| OpenClaw 2026.12 | 13/16 (81.2%) | 0 | 92.4 s | 56.36 s | 8,397 | 9,574 |
| Freehand 0.1.3 | 12/16 (75.0%) | 0 *(2 SSL)* | 29.4 s\* | 0.51 s | 5,975 (n=14) | 5,687 (n=14) |
| OpenCode 1.19.6 | 11/16 (68.8%) | 2 | 103.2 s | 149.30 s | 5,949 (n=15) | 5,558 (n=15) |
| Mini-SWE-Agent | 11/16 (68.8%) | 3 | 72.3 s | 51.34 s | 9,248 (n=15) | 14,480 (n=15) |

<sub>\*On the 11 shared TB2 passes with Freehand, Cook took `15.8 s` vs `28.9 s` (`1.83×` faster) and `−52.0%` median uncached input.</sub>

### Immutable CRUST-bench (`18` tasks · `6` harnesses)
| Harness | Passed | TO / Crash | Med wall | Med setup | Med unc. in | Med output |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: |
| **Cook v0.3.0** | **15/18 (83.3%)** | **0** | **77.9 s** | **0.26 s** | **16,738** | **20,830** |
| Pi 1.10.0 | 15/18 (83.3%) | 0 | 90.4 s | 20.12 s | 18,176 | 23,860 |
| Hermes v1.0.6 | 15/18 (83.3%) | 2 TO | 197.0 s | 256.39 s | 23,184 (n=16) | 27,722 (n=16) |
| Freehand 0.1.3 | 15/18 (83.3%) | 1 TO | 115.7 s | 0.42 s | 19,174 | 28,881 |
| OpenClaw 2026.12 | 14/18 (77.8%) | 1 TO | 119.6 s | 47.99 s | 18,347 (n=17) | 22,676 (n=17) |
| OpenCode 1.19.6 | 14/18 (77.8%) | 2 TO · 1 KILL | 131.4 s | 98.12 s | 16,902 | 17,374 |

### Terminal-Bench 2.0 · BYOC (`15` tasks · `4` harnesses) & Additional Suites
| Harness | Clean Pass | Med wall (9 shared) | Med input (9 shared) |
| :--- | ---: | ---: | ---: |
| **Cook** | **14/15 (93.3%)** | **51.6 s** | **78.9k** |
| Goose 1.62.0 | 12/15 (80.0%) | 73.8 s | 163.8k |
| Hermes (Nous) | 12/15 (80.0%) | 121.0 s | 181.8k |
| OpenClaw | 12/15 (80.0%) | 122.0 s | 273.1k |

- **TB2 DeepSeek (71 tasks):** Cook **61/71 (85.9%)** vs Freehand `42/71` (`59.2%`, 15 SSL); connected **49/56 (87.5%)** vs `42/56` (`75.0%`).
- **Sealed holdouts (14):** Cook **13/14 (16.6 s, 70.2k in)** vs Freehand `12/14` (`18.5 s`) and OpenClaw `9/14` (`57.9 s`, `182.6k` in).
- **Live frustration set:** Cook **12/12 (16.98 s)** vs Freehand `12/12` (`18.09 s`) and OpenClaw `5/6` (`33.60 s`). **Turn cancel:** `32 ms` vs OpenClaw `393 ms`.
- **SWE-bench Pro (stratified 22):** Cook **18/22 (81.8%)**.

</details>

---

[← Back to README](../README.md) · Previous: [Design & Ethos](design.md) · Next: [Memory Without a Memory System →](memory.md)
