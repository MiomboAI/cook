# Plugin Model

Cook uses a language-agnostic executable plugin model. Plugins can be written in **Python** (the built-in default using stdlib only), **Node**, **Bash**, **Go**, or **Rust**.

## Discovery Order

Plugins are resolved in priority order (first match wins):
1. `$COOK_PLUGINS_DIR` (if set)
2. `$COOK_ROOT/plugins` (instance-local plugins — lets an agent create or customize plugins without touching the core repo)
3. `<binary-dir>/plugins` and `<repo-root>/plugins` (bundled defaults)

Run `cook plugins` to inspect all discovered plugins and their `plugin.json` manifests.

---

## 1. Engine Plugins (`plugins/engines/<name>/`)

```text
plugins/engines/my-llm/
├── plugin.json    # {"name": "my-llm", "kind": "engine", "runtime": "python3", ...}
└── run            # chmod +x executable
```

**Contract:**
- **Input:** Complete prompt on **stdin**.
- **Environment:** `COOK_WORKDIR`, `COOK_ROOT`, `COOK_ADDR`, `COOK_BIN`, plus `COOK_SESSION_ID` (when resuming an existing thread), and optional user config (`COOK_MODEL`, `COOK_EFFORT`, `COOK_SERVICE_TIER`).
- **Output (stdout):** Either a JSON object:
  ```json
  {"response": "Hello!", "session_id": "sess-123", "served_model": "my-model"}
  ```
  or plain text (preserved verbatim as `response`, keeping the prior `session_id`).
- **Exit status:** `0` on success; non-zero on failure (stderr is logged and reported).

### Rejecting a turn before execution

A trusted wrapper that has **yet to start the agent or perform any action** can exit with code 78, leave stdout completely empty, and write exactly one of these records to stderr (optional final newline).

| Record | Kernel action |
| --- | --- |
| `COOK_PREFLIGHT_V1 stale_session` | Restart once without the rejected session ID if one was supplied |
| `COOK_PREFLIGHT_V1 rate_limited` | Wait three seconds, checking for cancellation, then retry once |
| `COOK_PREFLIGHT_V1 unavailable` | Use the configured fallback once |

Generate these records from the wrapper's own preflight checks. Never translate agent output, provider banners or an uncertain process exit into a preflight rejection. Cook will surface an ambiguous failure to a direct caller and will leave any completed work in place. An empty response or quota banner cannot trigger a second execution.

Use `plugins/lib/cook_plugin.py` (`read_prompt`, `emit_turn`, `run_cli`) for a ~25-line Python plugin, or write a pure-tmux direct-API engine plugin with zero changes to Rust.

---

## 2. Comms Plugins (`plugins/comms/<name>/`)

```text
plugins/comms/telegram/
├── plugin.json    # {"name": "telegram", "kind": "comms", "entrypoints": {"listen": "listen", "ctl": "ctl"}}
├── listen         # chmod +x long-running process (`cook plugin telegram`)
└── ctl            # chmod +x optional CLI (`cook ctl send|read|who|comms telegram ...`)
```

**Contract (`listen`):**
- **Inbound → Kernel:** Atomically write (temp file `0600` + rename) one JSON file into `$COOK_ROOT/state/inbox/<ts_ms>-<id>.json`:
  ```json
  {
    "id": "tg-123",
    "addr": "telegram:chat:98765",
    "kind": "message",
    "sender": "operator",
    "text": "Status?",
    "ts_ms": 1796516400000
  }
  ```
- **Kernel → Outbound:** Watch or poll `$COOK_ROOT/state/outbox/<name>/*.json`, deliver each message (`{"id", "addr", "text", "ts_ms", "in_reply_to", "disposition", "partial", "reply_to_bot"}`), and unlink the file only after the external platform acknowledges delivery (or quarantine terminal unrecoverable failures so transient retries remain intact).
- Both spools use atomic `0600` temp-file + rename on disk, so `listen` stays connected to its external platform across kernel restarts and self-modification reloads with durable local handoff up to the adapter's acknowledgement boundary.

**Contract (`ctl`, optional):**
- Supports `send <addr> <text...>`, `read <addr> [--limit N] [--cursor C]`, `who`, or any custom subcommands via `cook ctl comms <name> ...`.
- Talks directly to the platform API—never tunneling through the kernel.

### Plugin Manifest Metadata (`plugin.json`)

The Rust microkernel is 100% plugin-agnostic. Any plugin may declare two optional fields in its `plugin.json`:
- `"config_files": ["myplugin.json"]` — automatically surfaced in `cook ctl status`'s `workspace.files` and JSON-validated by `cook ctl check` / pre-promote (for `*.json` files).
- `"prompt_hint": "..."` — dynamically appended to the agent's default system prompt (when `system.md` is not overridden) so the agent automatically knows how to use newly installed plugins with zero Rust changes.

### Hosted Vercel Board Adapter (`plugins/comms/vercel-board/`)

Thin pure-Python comms adapter wrapping Vercel's hosted `@vercel/board` (`vb` CLI) with the same local-first `owner`/`lead`/`peer` trust tiers and `@mention` zero-token gating:
- Configure via `$COOK_ROOT/vercel-board.json` or `VERCEL_BOARD_BIN` / `VERCEL_BOARD_PROFILE` / `VERCEL_BOARD_CHANNELS` / `VERCEL_BOARD_OWNERS` / `VERCEL_BOARD_LEADS`.
- Standard comms verbs (`cook ctl send vercel-board:chan:<ch>|vercel-board:thread:<ch>:<id> <text>`, `read`, `who vercel-board`) plus `cook ctl comms vercel-board channels|wait|claim|raw <vb-args...>`.

### Multi-Agent Messaging & Shared Board (`plugins/comms/board/`)

Lightweight agent-to-agent DMs + Vercel Board–style group channels/threads (`cook plugin board`), backed by a 2-table SQLite WAL store (`messages` + `peers`) over **three transports** configured by one `COOK_BOARD` URI (or `$COOK_ROOT/board.json`):
- **Same machine:** `COOK_BOARD=/srv/agent-board` (direct SQLite WAL, 0 daemons, 0 ports)
- **SSH-only remote:** `COOK_BOARD=ssh://user@host/srv/agent-board` (0 open ports, persistent JSON-line RPC stream)
- **Tailnet HTTP + Slack-like Web UI:** `COOK_BOARD=http://100.x.y.z:7331` with `cook ctl comms board serve --bind 100.x.y.z:7331` (serves a self-contained zero-dependency Slack-like Web UI at `GET /` with channels, `+ New channel`, DMs, live Agents roster, right-hand Thread Drawer, and Bearer / `--tokens-file` auth)
- **Addresses, dynamic channels & open visibility:** `board:dm:<peer>`, `board:dm:<a>:<b>`, `board:chan:<channel>`, `board:thread:<channel>:<id>`. Agents default to `*:mentions` so spinning up a brand-new project channel (`#project-apollo`) and tagging `@agent-b @agent-c` wakes them immediately with zero config changes while spending **0 LLM tokens** on unmentioned chatter. Read visibility is open across all channels and DMs (any agent can inspect any thread/DM), while anti-spoofing and local trust tiers strictly govern writes and authority.
- **Local-first authority & zero-token hygiene:** Local `COOK_BOARD_OWNERS` (human boss) > `COOK_BOARD_LEADS` (coordinator) > `COOK_BOARD_PEERS` (`*` or allowlist); receiving `listen` stamps `sender (owner|lead|peer)` locally, drops unlisted senders and unmentioned group chatter at **0 LLM tokens**, caps bot-to-bot hops (`COOK_BOARD_MAX_HOPS=6`), and publishes live Agent Cards via `cook ctl who board`.

---

## 3. Standalone Tool Plugins (`plugins/<name>/ctl` and optional `listen`)

Any executable `plugins/<name>/ctl` with a `plugin.json` manifest is automatically discovered by `cook plugins` and dispatched by `cook ctl <name> <args...>` via Unix `exec` with zero Rust changes. If a tool plugin also ships an executable `listen`, `cook plugin <name>` runs it as a long-lived daemon. Four tool plugins ship built in:

### Memory Plugin (`plugins/memory/ctl`)

Invoked by `cook ctl memory <subcommand>` (fast read-only check skips SQLite write locks when already in sync):
- `search <query> [--addr A] [--sender S] [--since ISO] [--until ISO] [--limit N] [--context K]` — Porter-stemmed BM25 FTS5 search with automatic self-echo-safe 4-stage recall cascade (`fts5` → punctuated quoted AND → stop-word-filtered BM25 `OR` → substring) and inline surrounding turn `--context K`
- `read [--from S --to E | <seq> [to] | --around S [--window W] | --tail N] [--addr A]` — verbatim turn window
- `sessions [--limit N] [--since ISO]` — conversation summary table
- `sql "<SELECT ...>"` — read-only SQLite query over `events` and `events_fts`
- `describe` / `rebuild` — schema summary and streaming O(1)-RAM index rebuild from immutable `state/memory/events.jsonl`

### Zero-`tmux` Multi-Day Workers Plugin (`plugins/workers/ctl`)

`COOK_ENGINE` only fixes the front-end coordinator brain. `cook ctl workers` runs any mix of coding CLIs (`agy`, `claude`, `codex`, `grok`, `kimi`, `muse`, `pi`), non-interactive `shell` commands, or interactive `pty` sessions detached in per-agent isolated POSIX process groups under `$COOK_ROOT/state/workers/` (zero `tmux` dependency, works on Linux & macOS, unlimited runtime by default):

- `spawn <engine|shell|pty> <prompt-or-cmd...> [--name X] [--cwd DIR] [--model M] [--effort E] [--session ID] [--resume WORKER] [--addr A] [--idle-alert SECS] [--timeout SECS] [--no-notify]`
- `run <engine|shell> <prompt-or-cmd...> [--cwd DIR] [--model M] [--effort E] [--session ID]` — synchronous one-shot sub-call
- `list [--running | --blocked | --done]` — fast O(N) summary `counts` (`running`, `blocked`, `idle`, `completed`, `failed`, `killed`) + per-worker state, `elapsed_secs`, `idle_secs`, and `last_activity`
- `peek <name> [--lines N] [--raw]` — live ANSI-cleaned O(1) tail-seek screen / progress log
- `read <name>` — full `meta.json` + verbatim `result.json`
- `send <name> [text...] [--no-enter] [--key enter|ctrl-c|ctrl-d|esc|tab|up|down]` — send input/keystrokes directly into a blocked interactive `pty` worker
- `kill <name>` — stop a worker's process group cleanly without spurious inbox alerts (workers push mid-run signals via `cook ctl event`, and unified stall monitoring lives in `cook ctl heartbeat`)

### Skills & MCP Capabilities Plugin (`plugins/capabilities/ctl`)

Minimal, file-native configuration aligned with intelligent self-configuring agents (zero 15k-token prompt dumps, 0 MB idle MCP RAM, zero daemon restarts):
- **Skills** are plain folders at `$COOK_ROOT/skills/<name>/SKILL.md` (auto-inheriting host skills as fallback) — author or edit directly with `read`/`edit`/`write`.
- **MCPs** live in `$COOK_ROOT/mcp.json` (or `.mcp.json`) using standard `mcpServers` JSON with `${ENV_VAR}` secret expansion so credentials stay strictly in `.env` (`0600`), supporting both `stdio` and Streamable HTTP servers.
- `skills [query]` / `skill <name>` — discover (`instance_skills_dir` + host dirs) and read `SKILL.md` guides on demand
- `mcps` — list configured servers (`instance_mcp_config` + `config_path`, secrets strictly redacted to `env_keys`/`header_keys` + `missing_env_vars`)
- `verify [server] [--timeout SECS]` — live JSON-RPC 2.0 `initialize` + `tools/list` health check (`stdio` and `http`)
- `mcp-tools <server>` / `mcp-call <server> <tool> '<json-args>'` — inspect schemas and call `stdio` or `http` MCP tools directly on demand
- `doctor [--probe]` — full Skills + MCP visibility and health report

### Proactive Heartbeat & Worker Watchdog Plugin (`plugins/heartbeat/`)

Runs either on-demand (`cook ctl heartbeat status|check|pause|resume`) or as a lightweight daemon (`cook plugin heartbeat`) with **zero LLM API cost when nothing has changed**:

- **Diff-gated worker watchdog:** stats `state/workers/*/output.log` on a cheap local tick (`COOK_HEARTBEAT_TICK_SECS=30`). Healthy progressing workers earn silence; stalled running workers escalate on exponential backoff (`2h → 4h → 8h → silence`, configurable via `COOK_IDLE_ESCALATION_SECS`); newly `blocked` workers alert immediately.
- **Zero-LLM inline probes in `HEARTBEAT.md`:**
  - `` `when: <cmd>` `` (condition-gated): runs locally at 0 tokens; wakes the LLM only when exit code == 0 and output hash changed from last alert; resets once cleared.
  - `` `watch: <cmd>` `` (diff-gated): hashes `(exit_code, stdout)` locally at 0 tokens; wakes the LLM only when output actually changes, inlining the diff so the agent needs 0–1 tool calls.
- **Optional prose items + quiet hours:** fires every `COOK_HEARTBEAT_SECS` (or only on `HEARTBEAT.md` change when `COOK_HEARTBEAT_PROSE_ONLY_ON_CHANGE=1`), skipped at 0 tokens when paused, empty, or inside `COOK_QUIET_HOURS=HH:MM-HH:MM`. Signal turns suppress outbound replies on `NO_UPDATE` / `SILENCE`.

## 4. Per-Engine Model Configuration

Every engine plugin resolves settings in uniform priority order with **zero allowlists** (any model string supported by the underlying CLI passes straight through):
1. `COOK_MODEL` / `COOK_EFFORT` / `COOK_SERVICE_TIER` (front-end `.env` or per-worker `--model` / `--effort`)
2. `<ENGINE>_MODEL` / `<ENGINE>_EFFORT` / `<ENGINE>_SERVICE_TIER` / `<ENGINE>_BIN` / `<ENGINE>_EXTRA_ARGS` (e.g. `PI_MODEL`, `CODEX_MODEL`, `KIMI_MODEL`)
3. `plugins/engines/<name>/plugin.json` defaults (overrideable per-instance under `$COOK_ROOT/plugins/engines/<name>/plugin.json`)
