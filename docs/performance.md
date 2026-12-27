[← Back to README](../README.md) · Previous: [Miombo Private Evals](private-evals.md) · Next: [Architecture →](../ARCHITECTURE.md)

# Performance & Footprint

**TL;DR:** Built in synchronous Rust (`5` direct crates, zero Tokio, zero interpreter), Cook `v0.6.1` ships as a **3.16 MiB** static `musl` binary, peaks at **3.04 MiB RAM** (`11.1×` lighter than FreeHand `0.2.0`, `447×` lighter than OpenClaw `2026.12.21`), finishes a 5-step container tool loop in **57.1 ms** (`4.8×` faster than FreeHand `0.2.0`, `131×` faster than Hermes `v1.1.1`), sends **1.4 KB** on turn one, and idles at **0.00% CPU**.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../charts/cook-performance-overhead-dark.png">
    <img src="../charts/cook-performance-overhead-light.png" width="880" alt="Runtime overhead comparison across 6 current releases inside isolated Ubuntu 22.04 containers against a 0 ms localhost SSE mock.">
  </picture>
</p>

## Container Memory & Latency (`ubuntu:22.04` · `0 ms` Local SSE Mock · Dec 2026)

All six current releases were installed cleanly inside isolated `ubuntu:22.04` Docker containers and timed against the identical `0 ms` localhost HTTP/1.1 streaming SSE mock using [`eval/bench_container_6agents.py`](../eval/bench_container_6agents.py) (median of `3` warm runs after warmup; `$0` API spend).

- **Proc RSS (`VmHWM`)** = peak resident memory of the largest single process in the agent subtree during the 5-step tool loop.
- **Tree RSS** = peak sum of resident memory across all live processes in the subtree sampled every `10 ms` (captures helper daemons such as OpenCode workers, Hermes's gateway/pm worker, and OpenClaw subprocesses).
- **TCP Sockets** = distinct client TCP ports opened across the 5-step loop (`1` = persistent HTTP/1.1 keep-alive; `6` = brand-new connection per turn).

| Agent (Current Version) | Disk | 1-Turn Ping | 5-Step Loop | Proc RSS | Tree RSS | Wire (Tools) | TCP Sockets |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **Cook `v0.6.1`** (static musl Rust) | **3.16 MiB** | **26.0 ms** | **57.1 ms** | **3.04 MiB** | **3.79 MiB** | **1.4 KB** (`2`) | **1** |
| FreeHand `0.2.0` (Python 3.10) | 4.35 MiB\* | 183 ms (`7.0×`) | 272 ms (`4.8×`) | 33.7 MiB (`11.1×`) | 35.9 MiB (`9.5×`) | 2.0 KB (`1`) | 6 |
| Pi `1.12.0` (Node 22) | 289 MiB | 449 ms (`17×`) | 605 ms (`10.6×`) | 132 MiB (`43×`) | 132 MiB (`35×`) | 5.4 KB (`4`) | 1 |
| OpenCode `1.19.6` (Node 22) | 531 MiB | 3.15 s (`121×`) | 3.90 s (`68×`) | 652 MiB (`214×`) | 1,147 MiB (`303×`) | 30.7 KB (`10`) | 1 |
| Hermes `v1.1.1` (Python 3.14 + `uv`) | 3,394 MiB | 7.09 s (`273×`) | 7.50 s (`131×`) | 205 MiB (`67×`) | 309 MiB (`82×`) | 37.2 KB (`17`) | 2 |
| OpenClaw `2026.12.21` (Node 24) | 755 MiB | 13.36 s (`515×`) | 15.63 s (`274×`) | 1,360 MiB (`447×`) | 1,538 MiB (`406×`) | 38.1 KB (`18`) | 1 |

<sub>\*FreeHand `0.2.0` disk (`4.35 MiB`) counts `/opt/freehand/src` only and excludes the container's system Python 3.10 runtime (`~23 MiB`); Cook's `3.16 MiB` static `musl` binary includes its entire runtime and embedded `webpki-roots` TLS store. OpenCode's `loop5` executes `7` total mock requests (`1` auxiliary session-title call + `5` bash tool turns + `1` final turn); wire bytes reflect the first tool-bearing turn (`30.7 KB`, `10` tools). When Cook delegates to external plugins or CLI workers (e.g., Slack Socket Mode Python plugin or a Claude Code worker), those processes carry their own separate RSS outside the core `3.04 MiB` kernel.</sub>

### Reproduce Locally (`$0`)

```sh
python3 eval/bench_container_6agents.py --trials 3 --out /tmp/bench_6agents.json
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

- **Idle CPU:** `0.00%` sampled over 3 s (`inotify` / `kqueue`).
- **Concurrency:** 16-address lock-free fan-out in `26.8 ms` peaking at `4.95 MiB`.
- **Historical Preprint v6 container probe (`v0.5.2` vs earlier peer versions):** Cook `v0.5.2` measured `1.63 ms` `--version` cold boot, `8.74 ms` 1-turn ping, `21.8 ms` 5-step loop, and `3.84 MiB` RSS. In the unified Dec 2026 container harness above (`eval/bench_container_6agents.py`), all six current versions run under the identical `10 ms` `/proc` RSS poller and `TCP_NODELAY` Python SSE mock for strict apples-to-apples comparison.

</details>

---

[← Back to README](../README.md) · Previous: [Miombo Private Evals](private-evals.md) · Next: [Architecture →](../ARCHITECTURE.md)
