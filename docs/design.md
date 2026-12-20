[← Back to README](../README.md) · Next: [Official Benchmarks →](benchmarks.md)

# Design & Ethos

Cook is built around a single conviction: **the harness should get out of the model's way**. Every extra tool schema, background daemon, lossy summarization layer, or framework abstraction adds latency, burns prompt tokens, breaks in minimal containers, and ages poorly as frontier models improve.

## Core Principles

### 1. Two tools, full trust
Cook exposes only `bash` and `view_image`. Modern coding models already know Unix, Python, git, compilers, and text search better than any bespoke JSON wrapper. Run Cook in an environment where the model can execute shell commands without approval gates.

### 2. No specialized memory system
Cook deliberately omits vector databases, embedding models, RAG chunkers, ingest-time LLM summarization, and background memory daemons.

Instead, memory is three plain, inspectable tiers on disk:
- **L2 — Verbatim log (`state/memory/events.jsonl`):** Append-only, lossless record of every turn (`$0.00` LLM ingest cost).
- **L1 — Rebuildable SQLite FTS5 / SQL index (`plugins/memory/ctl`):** Deterministic keyword and SQL queries run on demand by the model—zero background token burn, fully rebuildable from L2 at any time.
- **L0 — Optional plain-text `memory.md`:** Agent-edited notes loaded at bootstrap alongside `identity.md` and `system.md`.

Because nothing is lossily pre-compressed at ingest, recall scales directly as models get smarter. See [Memory Without a Memory System](memory.md) for all 13,760 evaluation trials.

### 3. Native Rust core, zero framework bloat
Five direct Rust crates (`serde`, `serde_json`, `signal-hook`, `ureq` sync TLS, `libc`) with no Tokio runtime and no interpreter in the hot loop:
- **Static & portable:** ~2.2 MiB on macOS arm64, ~2.9 MiB on Linux x86_64 glibc, and ~3.1 MiB on static Linux `musl` with embedded `webpki-roots` (zero dependency on host CA bundles or glibc—runs cleanly on bare Alpine and minimal Docker images).
- **Zero idle tax:** OS file watchers (`inotify` / `kqueue`) sample **0.00% idle CPU**, warm boots run in 2–6 ms, and warm peaks sit at 2.4–4.6 MiB.
- **Resilient streaming:** Persistent HTTP/1.1 keep-alive TLS pool, bounded parallel tool batches, POSIX process-group cleanup, KV-cache-safe carry-forward spooling, and an application-level SSE `StreamWatchdog` (v0.4.2) that catches silent keepalive stalls and pre-action runaway streams.

### 4. Self-modifying with automatic rollback
Cook can inspect, edit, and rebuild its own source code. `cook boot` supervises `bin/current` ↔ `bin/previous`: when a new kernel binary is promoted, `cook boot` gates it on a live `run/ready` verification handshake and automatically rolls back—posting the stderr crash report back into `state/inbox/`—if the new binary fails.

### 5. Detached workers & multi-model orchestration
Cook separates lightweight chat/coordination from long-running execution:
- **Detached workers** survive kernel reloads and report completion back asynchronously (`cook ctl workers`).
- **Mix models and flat-rate subscriptions** freely across the orchestrator, threads, and workers: Claude Code, Codex, Antigravity (`agy`), Pi, Kimi, Grok, Muse, or native direct APIs (OpenAI Responses & Chat, Anthropic, Google Gemini with native `thought_signature` preservation, or any custom OpenAI/Anthropic-compatible endpoint via `api_url` + `api_key_env`).
- **Per-thread overrides & point-in-time branching:** A single Cook agent (sharing `identity.md`, `memory.md`, `events.jsonl`, skills, and cross-thread messaging) can run different engines, models, efforts, service tiers, workdirs, limits, and instructions per thread via `cook ctl session config <addr>` (configurable both conversationally by the agent in Slack/CLI and programmatically by custom frontends), and branch any native session at an exact prior turn via `cook ctl session fork <src> <dst> [--at <event_id|turn>]`.

### 6. Atomic file-spool messaging
All communication between the kernel and adapters flows through atomic `0600` JSON files in `state/inbox/` and `state/outbox/`—no local IPC sockets, surviving kernel reloads up to each adapter's acknowledgement boundary. Slack, Board, Vercel Board, and the CLI all use the exact same [plugin protocol](../PLUGINS.md). Python 3 stdlib plugins handle indexing, workers, capabilities, heartbeat, and instance cloning without `pip` or `node_modules`.

## Influences & Reading

- [The Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html) — Rich Sutton
- [Unhobbling Agent Harnesses](https://claude.dev/blog/unhobbling-agent-harnesses/)
- [MemoryTax](https://arxiv.org/abs/2610.29823)
- [The Bitter Lesson for Agent Memory](https://hatchery.build/blog/the-bitter-lesson-for-agent-memory)
- [The Cost of Letting the Model Cook (Preprint v4 PDF)](../paper/cook_paper.pdf)

---

[← Back to README](../README.md) · Next: [Official Benchmarks →](benchmarks.md) · [Architecture](../ARCHITECTURE.md) · [Plugins](../PLUGINS.md)
