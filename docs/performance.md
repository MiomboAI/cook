[← Back to README](../README.md) · Previous: [Memory Benchmarks](memory.md) · Next: [Running Benchmarks →](running-benchmarks.md)

# Performance & Footprint

**TL;DR:** Built in synchronous Rust (`5` direct crates, zero Tokio, zero interpreter), Cook's direct CLI engine ships as a **3.15 MiB** logical static `musl` binary in `v0.6.3` (`3,306,600` bytes, `dd2a3474ebe7`; `3.16 MiB` measured on `v0.6.1` below). In our 10-trial container probe (`Cook v0.6.1`), Cook peaks at **2.94 MiB single-process / 3.83 MiB tree RAM** (`11.4×` / `9.6×` lighter than FreeHand `0.2.0`, `457×` / `398×` lighter than OpenClaw `2026.12.21`), finishes a 5-step container tool loop in **60.0 ms** (`5.8×` faster than FreeHand `0.2.0`, `136×` faster than Hermes `v1.1.1`), sends **1.4 KB** on turn one (`12.3 KB` cumulative across 6 requests), and keeps `1` persistent TCP socket open.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-runtime-dark.png">
    <img src="../charts/cook-runtime-light.png" width="880" alt="Runtime overhead comparison across 6 current releases inside isolated Ubuntu 22.04 containers (10 nonce-verified trials each, median and IQR).">
  </picture>
</p>

## Nonce-Verified Container Runtime Overhead (`ubuntu:22.04` · `0 ms` Local SSE Mock · `10` Trials)

All six current releases were installed inside isolated `ubuntu:22.04` Docker containers and timed against an identical `0 ms` localhost HTTP/1.1 streaming SSE mock using [`eval/bench_container_6agents.py`](../eval/bench_container_6agents.py) (`1` warm-up + `10` measured runs per workload, `$0` API spend).

**Verification contract & measurement caveats (all 6/6 agents passed `10/10` trials on both `ping` and `loop5`):**
- Every `loop5` step executes a shell command printing a unique per-run random nonce (`step_{k}_{nonce}`), and the mock verifies all 5 nonces appeared in request bodies before sending the final response (`DONE_5`). *(Note: `eval/bench_container_6agents.py` was hardened after the Dec 27 run to also assert `PONG` / `DONE_5` on agent stdout and require all `N` trials to pass for `ok: true`.)*
- Wall-clock timing ends immediately when the agent process exits (`rc == 0`), *before* joining the `10 ms` `/proc` RSS sampler thread.
- **Proc RSS (`VmHWM`)** = peak resident memory of the largest single process in the subtree during the 5-step loop (kernel-tracked `VmHWM` is exact even for short processes).
- **Tree RSS** = peak simultaneous sum of resident memory across all live processes in the subtree sampled every `10 ms` (captures helper daemons such as OpenCode workers, Hermes's gateway/pm worker, and OpenClaw subprocesses; note that summing per-process RSS double-counts shared pages across forked workers, and `10 ms` polling can undersample sub-60 ms lifespans).
- **Direct-engine & dependency scope:** This measures the headless CLI engine (`cook turn`) against a `0 ms` local mock under the same single-shot interface as the other five agents. It excludes remote LLM network latency (which dominates live end-to-end wall time) and optional Python daemons (Slack Socket Mode, web board, heartbeat) or external coding CLI workers (`agy`, `claude`, `codex`). Disk footprints count each agent's install directory (excluding container-base Python/Node runtimes where noted).

| Agent (Current Release) | Disk | 1-Turn Ping (IQR) | 5-Step Loop (IQR) | Single RAM (IQR) | Tree RAM (IQR) | Wire 1 / Total (`Tools`) | Sockets (`Calls`) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **Cook `v0.6.1`** (static musl Rust) | **3.16 MiB** | **23.8 ms** `[22.1, 26.9]` | **60.0 ms** `[51.2, 64.1]` | **2.94 MiB** `[2.87, 3.25]` | **3.83 MiB** `[2.94, 6.18]` | **1.4 / 12.3 KB** (`2`) | **1** (`6`) |
| FreeHand `0.2.0` (Python 3.10) | 4.35 MiB\* | 196 ms `[183, 218]` | 346 ms `[321, 605]` | 33.5 MiB `[33.4, 33.6]` | 36.7 MiB `[35.8, 63.5]` | 2.0 / 18.1 KB (`1`) | 6 (`6`) |
| Pi `1.12.0` (Node 22) | 289 MiB | 516 ms `[506, 538]` | 705 ms `[668, 736]` | 131 MiB `[130, 131]` | 131 MiB `[130, 131]` | 5.4 / 36.4 KB (`4`) | 1 (`6`) |
| Hermes `v1.1.1` (Python 3.14 + `uv`) | 3,394 MiB | 7.03 s `[6.66, 7.28]` | 8.17 s `[7.93, 8.41]` | 203 MiB `[203, 203]` | 316 MiB `[310, 348]` | 37.2 / 227 KB (`17`) | 2 (`7`, 1 aux) |
| OpenCode `1.19.6` (Node 22) | 531 MiB | 3.20 s `[3.02, 3.61]` | 4.36 s `[3.98, 5.08]` | 648 MiB `[641, 667]` | 657 MiB `[641, 839]` | 30.7 / 190 KB (`10`) | 1 (`7`, 1 aux) |
| OpenClaw `2026.12.21` (Node 24) | 755 MiB | 16.19 s `[15.13, 17.13]` | 16.52 s `[15.53, 17.51]` | 1,343 MiB `[1,338, 1,351]` | 1,526 MiB `[1,494, 1,548]` | 38.1 / 232 KB (`18`) | 1 (`6`) |

<sub>\*FreeHand `0.2.0` disk (`4.35 MiB`) counts `/opt/freehand/src` only and excludes the container's system Python 3.10 runtime (`~23 MiB`); Cook's `3.16 MiB` static `musl` binary includes its entire runtime and embedded `webpki-roots` TLS store. OpenCode and Hermes each send `1` auxiliary non-tool request during `loop5` (`7` total calls); `Wire 1` reflects the first tool-bearing JSON request body, and `Total` sums all request bodies across the 5-step loop (excluding HTTP headers). Raw per-trial arrays: [`docs/data/container_perf_6agents_verified_2026-12-27.json`](data/container_perf_6agents_verified_2026-12-27.json).</sub>

### Reproduce Locally (`$0`)

```sh
python3 eval/bench_container_6agents.py --trials 10 --out /tmp/bench_6agents_verified.json
```

<details>
<summary><strong>Bare-metal microbenchmarks &amp; Preprint v6 historical probe (`eval/bench_local.py`)</strong></summary>

Localhost HTTP/1.1 SSE mock on `x86_64` glibc (`eval/bench_local.py`, Cook vs FreeHand `0.1.3`):

| Workload | Cook | FreeHand | Gain |
| :--- | ---: | ---: | ---: |
| Cold boot | **2.6 ms** | 82.3 ms | 32× |
| Warm ping | **1.18 ms** | 8.29 ms | 7.0× |
| 10 shell steps | **35.7 ms** | 140.3 ms | 3.9× |
| 4 parallel 200 ms calls | **414.2 ms** | 1,075.5 ms | 2.6× |
| 1.5 MB stdout tail | **30.8 ms** | 49.7 ms | 1.6× |
| 10 `ctl` calls | **12.3 ms** | 146.6 ms | 11.9× |
| Peak RAM (warm ping / 10 steps / 150-turn) | **4.16 / 4.43 / 6.72 MiB** | 29.4 / 35.8 / 34.0 MiB | 5.1–8.1× |

- **Idle CPU (Rust kernel alone):** `0.00%` sampled over 3 s (`inotify` / `kqueue`).
- **Concurrency:** 16-address lock-free fan-out in `26.8 ms` peaking at `4.95 MiB`.

</details>

---

[← Back to README](../README.md) · Previous: [Memory Benchmarks](memory.md) · Next: [Running Benchmarks →](running-benchmarks.md)
