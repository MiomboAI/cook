[← Back to README](../README.md) · Previous: [Miombo Private Evals](private-evals.md) · Next: [Architecture →](../ARCHITECTURE.md)

# Performance & Footprint

**TL;DR:** Built in synchronous Rust (`5` direct crates, zero Tokio, zero interpreter), Cook `v0.5.2` boots in **1.63 ms**, runs a 5-step container tool loop in **21.8 ms** (`6.5×` faster than Freehand, `447×` faster than Hermes), peaks at **3.84 MiB RAM**, ships as a **3.15 MiB** static `musl` binary, and idles at **0.00% CPU**.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-baremetal-dark.svg">
    <img src="../charts/cook-baremetal-light.svg" width="500" alt="Container memory and latency across all 6 harnesses: Cook 3.3 MiB peak RAM, 16.8 ms 1-turn ping, 3.0 MiB disk.">
  </picture>
</p>

## Container Memory & Latency (`ubuntu:22.04` · `0 ms` Local SSE Mock)

Native warm runtime paths (no `nvm.sh` wrapper). **Sockets** = distinct TCP ports across 5 sequential shell steps (`1` = persistent keep-alive).

| Harness | Disk | Cold Boot | 1-Turn Ping | 5-Step Loop | Proc RSS | Tree RSS | Wire (Tools) | TCP / Aux |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **Cook v0.5.2** | **3.15 MiB** | **1.63 ms** | **8.74 ms** | **21.8 ms** | **3.84 MiB** | **7.6 MiB**\* | **1.7 KB** (2) | **1 / 0** |
| Cook v0.3.0 (baseline) | 3.0 MiB | 3.98 ms | 16.8 ms | 93.9 ms | 3.3 MiB | 7.6 MiB\* | 1.7 KB (2) | 1 / 0 |
| Freehand 0.1.3 | 23.0 MiB | 61.4 ms | 84.5 ms | 141.6 ms | 25.3 MiB | 30.2 MiB | 3.0 KB (1) | 6 / 0 |
| Pi 0.73.1 | 440 MiB | 665 ms | 726 ms | 840 ms | 175 MiB | 179 MiB | 5.6 KB (4) | 1 / 0 |
| OpenCode 1.19.6 | 648 MiB | 398 ms | 1.72 s | 1.89 s | 638 MiB | 645 MiB | 30.7 KB (10) | 1 / 1 |
| Hermes v1.0.6 | 3,328 MiB | 749 ms | 10.72 s | 9.74 s | 138 MiB | 501 MiB | 42.2 KB (18) | 6 / 4 |
| OpenClaw 2026.12 | 973 MiB | 69.8 ms | 9.22 s | 10.72 s | 1,465 MiB | 1,705 MiB | 34.1 KB (16) | 1 / 0 |

<sub>\*Process-tree peak RSS samples all container processes every 15 ms (including the ~4.3 MiB bench shell for Cook) and captures concurrent daemons on Hermes (`501 MiB` loop / `573 MiB` ping) and OpenClaw (`1,705 MiB`). Paired `v0.5.0`/`v0.5.1` microbenchmarks confirm zero hot-path regression (`2.48 ms` local boot, `2.24 ms` warm ping, `0.00%` idle CPU).</sub>

<details>
<summary><strong>Bare-metal microbenchmarks: Cook vs Freehand (`eval/bench_local.py`)</strong></summary>

Localhost HTTP/1.1 SSE mock on `x86_64` glibc (`eval/bench_local.py`):

| Workload | Cook | Freehand | Gain |
| :--- | ---: | ---: | ---: |
| Cold boot | **2.6 ms** | 82.3 ms | 32× |
| Warm ping | **1.18 ms** | 8.29 ms | 7.0× |
| 10 shell steps | **35.7 ms** | 140.3 ms | 3.9× |
| 4 parallel 200 ms calls | **414.2 ms** | 1,075.5 ms | 2.6× |
| 1.5 MB stdout tail | **30.8 ms** | 49.7 ms | 1.6× |
| 10 `ctl` calls | **12.3 ms** | 146.6 ms | 11.9× |
| Peak RAM (warm ping / 10 steps / 150-turn) | **4.16 / 4.43 / 6.72 MiB** | 29.4 / 35.8 / 34.0 MiB | 5.1–8.1× |

- **Idle CPU:** `0.00%` sampled over 3 s (`inotify` / `kqueue`).
- **Concurrency:** 16-address lock-free fan-out in `26.8 ms` peaking at `4.95 MiB`.
- **Base prompt wire size:** `2.51 KB` vs Freehand `3.11 KB` (`−19%`), reusing `1` TLS socket across 5 turns vs Freehand's `5` new sockets.

</details>

---

[← Back to README](../README.md) · Previous: [Miombo Private Evals](private-evals.md) · Next: [Architecture →](../ARCHITECTURE.md)
