[← Back to README](README.md) · Previous: [Performance](docs/performance.md) · Next: [Plugins →](PLUGINS.md)

# Architecture

**TL;DR:** Cook is a synchronous Rust file-spool microkernel (`5` direct crates, zero Tokio, zero local IPC sockets) supervised by a rollback-capable Layer 0 watchdog (`cook boot`). Comms, memory indexing, and external CLI engines attach as isolated plugins over atomic `0600` files.

```text
          plugins/comms/{slack,board,sim,cli}  ◄── atomic 0600 JSON ──►  state/{inbox,outbox}/
                                                                                   │
           ┌───────────────────────────────────────────────────────────────────────▼───────────────┐
           │                             cook kernel (The Mind)                                    │
           │  • OS DirWatcher (inotify/kqueue, 0.00% idle CPU) · serial/addr, parallel across addrs│
           │  • Native Rust API engine (OpenAI/Anthropic/Gemini) OR plugins/engines/<e>/run        │
           │  • Per-thread EngineRegistry & ThreadConfig · L2 verbatim state/memory/events.jsonl   │
           └───────────────────┬───────────────────────────────────────┬───────────────────────────┘
                               ▼ supervised by                         ▼ queried on demand
             cook boot (Layer 0 rollback gate)             plugins/memory/ctl (SQLite FTS5 / SQL)
```

## Rust Core Modules (`src/`)

| Module | Responsibility |
| :--- | :--- |
| `src/error.rs` | Typed `Error` + `ErrorKind` (`Io`, `Json`, `InvalidInput`, `Cancelled`, `Timeout`, `RateLimited`, `Other`). |
| `src/store/` | Atomic `0600`/`0700` file I/O, POSIX process-group signals, `DirWatcher` (`inotify`/`kqueue`), `InboxSpool`/`OutboxSpool`, `ThreadStore` (with boxed per-thread `ThreadConfig`), lock-free `TimerStore`, and L2 `EventLog`. |
| `src/engine.rs` | `PluginEngine` (stdin/stdout JSON or text, `signal_pgid` cancel), `MockEngine`, `resolve_engine`, and lazy `EngineRegistry` for concurrent multi-engine/multi-provider threads. |
| `src/api_engine/` | Native Rust direct-API engine (`mod.rs` TLS keep-alive pool; `wire.rs` OpenAI Responses/Chat, Anthropic, and Gemini `thought_signature` SSE codecs; `session.rs` LRU checkpoints & 70% low-water-mark archival; `tools.rs` bounded parallel `bash`/`view_image` with 32 MiB true-tail spool; `turn.rs` `TurnGovernor`, progressive-retry `StreamWatchdog`, and HTTP 429 rate-limit reset backoff). |
| `src/kernel/` | `DirWatcher` loop, mtime-fingerprinted `PromptCache` (`identity.md`, `memory.md`, `skills/`, MCP), per-address FIFO workers, live steering, progressive streaming, and L2 logging. |
| `src/boot/` | Layer 0 `bin/current` ↔ `bin/previous` promotion & `run/ready` rollback gate, plus supervised plugin daemon lifecycle (`daemons.json`). |
| `src/ctl/` | Control plane (`wake`, `timers`, `reload`, `promote`, `check`, `status`, `sessions`, `session config`, `session fork --at`) and zero-wrapper `exec` passthrough to plugin `ctl` scripts. |
| `src/main.rs` | Multicall CLI: `boot`, `kernel`, `turn`, `plugin`, `plugins`, `ctl`, `selftest`. |

<details>
<summary><strong>On-disk instance layout (`&lt;COOK_ROOT&gt;/`)</strong></summary>

```text
<COOK_ROOT>/
├── .env                       # Secrets & defaults (mode 0600)
├── identity.md / system.md    # Persona & optional operating manual
├── memory.md                  # Optional L0 hot notes (agent-owned)
├── HEARTBEAT.md / board.json  # Optional heartbeat checklist & board config
├── skills/  mcp.json          # Optional instance-local skills & MCP config
├── bin/
│   ├── current -> releases/…  # Active kernel binary
│   └── previous -> releases/… # Automatic rollback target
├── run/                       # PATH shim, ready handshake, active.json, reload trigger
└── state/
    ├── inbox/  outbox/<p>/    # Atomic 0600 Event & Outbound JSON spools
    ├── threads/  sessions/    # Per-address ThreadRecord & native API session checkpoints
    ├── timers/  workers/      # Lock-free timers & zero-tmux detached worker logs
    └── memory/
        ├── events.jsonl       # L2 verbatim append-only log ($0 ingest)
        └── index.sqlite       # L1 deterministic rebuildable SQLite FTS5 index
```

</details>

---

[← Back to README](README.md) · Previous: [Performance](docs/performance.md) · Next: [Plugins →](PLUGINS.md)
