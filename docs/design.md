[← Back to README](../README.md) · Next: [Official Benchmarks →](benchmarks.md)

# Design & Ethos

**TL;DR:** Strip the harness down to general primitives—two tools, verbatim on-disk logs, and a 3.1 MiB static Rust binary—so agent performance scales directly with frontier model intelligence instead of framework complexity.

## Core Principles

1. **Two tools, full trust (`bash`, `view_image`).** Frontier models already know Unix, compilers, git, and search better than bespoke JSON tool wrappers.
2. **No specialized memory system.** Append every turn verbatim to `state/memory/events.jsonl` (`$0.00` ingest), index on demand with deterministic SQLite FTS5 (`plugins/memory/ctl`), and keep an optional plain-text `memory.md`. See [Memory Without a Memory System](memory.md) for all 13,760 trials.
3. **One static Rust binary (5 direct crates, zero Tokio).** Embedded `webpki-roots` (0/707 container SSL errors, runs on bare Alpine `musl`), `0.00%` idle CPU via `inotify`/`kqueue`, persistent HTTP/1.1 keep-alive TLS pool, bounded parallel tool batches, and an application-level SSE `StreamWatchdog` (with progressive retry idle windows and HTTP 429 rate-limit reset backoff in `v0.5.1`).
4. **Per-thread routing & point-in-time branching.** One Cook agent shares `identity.md`, `memory.md`, `events.jsonl`, and skills across threads while overriding engine, model, effort, tier, workdir, or instructions per thread (`cook ctl session config <addr>`), and forks native sessions at any prior turn (`session fork --at <event_id|turn>`).
5. **Self-modifying with automatic rollback.** `cook boot` supervises `bin/current` ↔ `bin/previous`, gates promotions on a live `run/ready` handshake, and rolls back automatically on crash while detached workers survive reloads.
6. **Atomic file-spool IPC.** Kernel and plugins communicate through `0600` JSON files in `state/inbox/` and `state/outbox/`—no local sockets, zero `pip` or `node_modules` dependencies for bundled Python 3 stdlib plugins.

### Thread history and destinations

A same-protocol route change can send the existing transcript to a new provider. Operators can restrict explicit `--api-url` overrides by setting `COOK_THREAD_API_URLS` to a space-separated list of exact URLs in the kernel environment. Set it to `none` to reject every explicit URL. Empty or unset keeps the existing behavior. Restart the kernel after editing this setting. The check runs before the engine is constructed. It covers explicit thread URLs only. Configure the instance defaults, fallback providers and executable plugins separately.

A historical fork copies a prefix of the native transcript. Event IDs select retained bookmarks even when older turn numbers are unknown. A trimmed bookmark returns an error. The new thread starts with a fresh system prompt and drops later fallback notes. Files, shared memory, external actions and running jobs remain current. A fork cannot undo them.

## Further Reading

- [The Cost of Letting the Model Cook — Preprint v6 (PDF)](../paper/cook_paper.pdf)
- [The Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html) — Rich Sutton
- [He et al., Memory Tax (LongMemEval-S, Table 19)](https://arxiv.org/pdf/2610.34073#page=33) · [Peng, MemoryTax (LoCoMo)](https://arxiv.org/abs/2610.29823) · [The Bitter Lesson for Agent Memory](https://hatchery.build/blog/the-bitter-lesson-for-agent-memory)

---

[← Back to README](../README.md) · Next: [Official Benchmarks →](benchmarks.md) · [Architecture](../ARCHITECTURE.md) · [Plugins](../PLUGINS.md)
