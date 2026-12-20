[← Back to README](../README.md) · Previous: [Miombo Private Evals](private-evals.md) · Next: [Architecture →](../ARCHITECTURE.md)

# Performance & Footprint

Cook is written in pure synchronous Rust (`5` direct crates, zero Tokio, zero interpreter or VM) so container setup, cold boot, tool dispatch, and process-tree memory stay near bare-metal limits.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-baremetal-dark.svg">
    <img src="../charts/cook-baremetal-light.svg" width="520" alt="Memory and runtime performance across all 6 harnesses in isolated ubuntu:22.04 containers: Cook uses 3.3 MiB peak RAM (441x less than OpenClaw), 16.8 ms 1-turn ping (637x faster than Hermes), and 3.0 MiB disk (1,102x smaller than Hermes).">
  </picture>
</p>

---

## 1. All 6 Harnesses · Container Memory & Runtime (`ubuntu:22.04`)

Measured inside clean `ubuntu:22.04` containers against an in-container `0 ms` localhost OpenAI SSE mock, using native warm runtime paths (no `nvm.sh` wrapper tax; Hermes in its warm native `/root/.hermes` home):

| Harness | Disk (Total / Pkg) | Cold Boot | 1-Turn Ping (1st Req) | 5-Step Loop (Per-Step) | Peak Proc RSS | Tree Peak RSS | Turn-1 Wire (Tools) | TCP Sockets | Aux Calls |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | :---: |
| **Cook v0.3.0** | **3.0 MiB** (3.0) | **3.98 ms** | **16.8 ms** (9.6 ms) | **93.9 ms** (15.4 ms/st) | **3.3 MiB** | **7.6 MiB**\* | **1,747 B** (2) | **1** | **0** |
| Freehand 0.1.3 | 23.0 MiB (1.0) | 61.4 ms | 84.5 ms (70.8 ms) | 141.6 ms (11.4 ms/st) | 25.3 MiB | 30.2 MiB | 3,018 B (1) | 6 | 0 |
| Pi 0.73.1 | 440 MiB (204) | 665 ms | 726 ms (697 ms) | 840 ms (15.3 ms/st) | 175 MiB | 179 MiB | 5,624 B (4) | 1 | 0 |
| OpenCode 1.19.6 | 648 MiB (412) | 398 ms | 1.72 s (1.61 s) | 1.89 s (39.9 ms/st) | 638 MiB | 645 MiB | 30,702 B (10) | 1 | 1 |
| Hermes v1.0.6 | 3,328 MiB (1,219) | 749 ms | 10.72 s (9.87 s) | 9.74 s (153.8 ms/st) | 138 MiB | 501 MiB | 42,204 B (18) | 6 | 4 |
| OpenClaw 2026.12 | 973 MiB (730) | 69.8 ms | 9.22 s (8.78 s) | 10.72 s (295.4 ms/st) | 1,465 MiB | 1,705 MiB | 34,130 B (16) | 1 | 0 |

<sub>\*Process-tree Peak RSS samples all container processes every 15 ms (including the outer ~4.3 MiB bench shell for Cook) and captures concurrent daemons spawned by Hermes (`default_plugins` + `gateway` + `pm/worker`: `501 MiB` loop / `573 MiB` ping) and OpenClaw (`1,705 MiB`). **Sockets** = distinct TCP ports across 5 sequential shell steps (`1` = persistent keep-alive; `6` = fresh connection every step).</sub>

---

## 2. Bare-Metal Microbenchmarks · Cook vs Freehand

Reproducible [local benchmark](../eval/bench_local.py) comparing the bare Rust `cook kernel` against Freehand (Python) over a localhost HTTP/1.1 SSE mock on `x86_64` glibc (results vary by build and host):

### Latency

| Task | Cook | Freehand | Gain |
| :--- | ---: | ---: | ---: |
| Cold boot | **2.6 ms** | 82.3 ms | 32× |
| Warm ping | **1.18 ms** | 8.29 ms | 7.0× |
| 10 shell steps | **35.7 ms** | 140.3 ms | 3.9× |
| Per step | **3.57 ms** | 14.03 ms | 3.9× |
| 4 parallel 200 ms calls | **414.2 ms** | 1,075.5 ms | 2.6× |
| 1.5 MB stdout tail | **30.8 ms** | 49.7 ms | 1.6× |
| 10 `ctl` calls | **12.3 ms** | 146.6 ms | 11.9× |
| Per `ctl` call | **1.23 ms** | 14.66 ms | 11.9× |

### Peak RAM

| Workload | Cook | Freehand | Ratio |
| :--- | ---: | ---: | ---: |
| Warm ping | **4.16 MiB** | 29.40 MiB | 7.1× |
| 10 shell steps | **4.43 MiB** | 35.76 MiB | 8.1× |
| 150-turn history | **6.72 MiB** | 34.00 MiB | 5.1× |
| Stdout tail | **4.33 MiB** | 33.50 MiB | 7.7× |

### Additional Runtime Measurements
- **Idle CPU:** **0.00%** sampled over 3 s with OS file watchers (`inotify` / `kqueue`).
- **Concurrency:** Lock-free 16-address fan-out completed in **26.8 ms** peaking at **4.95 MiB**.
- **Base prompt wire size:** **2.51 KB** vs Freehand's `3.11 KB` (19% smaller).
- **Connection reuse:** Cook reused **1 persistent TLS connection** across 5 chunked SSE turns; Freehand opened a new TLS connection on every step (`+12.6 ms` per step).

---

[← Back to README](../README.md) · Previous: [Miombo Private Evals](private-evals.md) · Next: [Architecture →](../ARCHITECTURE.md)
