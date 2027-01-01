# Changelog

All notable changes to Cook are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.7.0] - 2027-01-01

### Fixed
- **Universal `SILENCE` / `NO_REPLY` suppression (`src/kernel/reply.rs`, `src/kernel/worker.rs`):** Fixed a kernel leak where returning `SILENCE` (or wrapped forms like `` `SILENCE` ``, `[SILENCE]`, `**SILENCE**`, `silence.`, or `NO_REPLY`) on non-ambient channel thread replies posted the literal word `"SILENCE"` instead of posting nothing, while continuing to pass literal `NO_UPDATE`, `HEARTBEAT_OK`, and prose containing `"SILENCE"`. Zero net static binary size growth (`3,306,600` B / `3.15 MiB` musl).

### Added
- **1-arg Slack emoji acknowledgment (`plugins/comms/slack/ctl`, `plugins/comms/slack/slack_lib.py`, `plugins/comms/slack/plugin.json`):** Added `cook ctl comms slack react <emoji>` / `unreact <emoji>` shorthand auto-targeting `$COOK_ADDR` + `$COOK_EVENT_ID`, idempotent handling for `already_reacted` and `no_reaction`, and a prompt hint enabling silent emoji acknowledgments (`react <emoji>` + `SILENCE`).
- **Preprint v7 (`paper/cook_paper.pdf`, 33 pages) & full 2027-01-01 benchmark audit:** Unified canonical PDF across GitHub and `miombo.com`, permanently withdrew pre-blinding v6 LongMemEval-S scores, added true same-config LongMemEval-500 A/A repeats (`461/500`, `465/500`; `4.0%–5.8%` flips), prespecified untouched BEAM 10M holdout (`chats 6–10`: Cook `69.52%` vs FreeHand `47.08%`, combined 10-corpus `p = 0.00195`), `k=3` frozen FrontierMemory v1.2 controls (`6/45 = 13.33%` vs `31/45 = 68.89%` dreaming, exact 15-task perm `p = 0.0029`), hardened AutomationBench 1.5 (`X-Verifier-Token` HTTP 403 `/dump` + stripped client rubric: `0/60` leaks; FreeHand `29/30` vs Cook `25/30`, `p = 0.219`, Cook `1.35×` faster & `6.7%` cheaper), and a 9-model (`2,646`-trial) 100% single-verifier stock-Harbor reconciliation table.

### Changed
- Updated `install.sh` default release tag to `v0.7.0` with subscription-first CLI onboarding hint.

## [0.6.3] - 2026-12-29

### Changed
- **Long-context SSE stream resilience (`src/api_engine/mod.rs`, `src/api_engine/turn.rs`):** Raised `DEFAULT_HTTP_IDLE_TIMEOUT_MS` from `75s` to `120s`, raised `MAX_EOF_RETRIES` from `2` to `4` (progressive up to `600s`), and scaled attempt-0 `content_idle_timeout` to `2×` (`240s`) for large (`≥200k`-char) contexts so heavy prefill/thinking phases never abort prematurely (`0` stream aborts across a 2.5h / `321k`-token / `141`-call `TB-Science` `energy-routing` run where `v0.6.2` crashed with `exit_code=1`).
- **Step-limit wrap-up & short-budget hygiene (`src/api_engine/turn.rs`):** Extended `BudgetStop::MaxSteps` wrap-up grace up to `60s` (bounded by remaining turn time) so reasoning models finish final summaries cleanly, and gated early `1/12` `step_warn` to `max_tool_steps >= 40` with neutral output-finalization wording so short `24`-step memory/Q&A loops do not stop early (`BEAM 10M` `#1` at `67.7%`, `$0.93`, `19.3 s` med).

## [0.6.2] - 2026-12-28

### Added
- Model-aware history compaction defaults (`default_max_history_chars_for_model`: `2.8M` chars for 1M-context models such as DeepSeek Flash, Gemini, Claude 4.6/5, and Qwen; `1.2M` for 256K–400K models; `640K` fallback; explicit `COOK_MAX_HISTORY_CHARS` overrides), cutting long-horizon uncached token re-reads by `7×–10×` while keeping zero net static binary growth (`3.15 MiB` musl).
- Symmetric one-shot `1/12` low-step heads-up warning in `api_engine` (mirroring `time_warned`) so long tool loops write and verify disk outputs before hitting `max_turns`.
- Multi-term overlap BM25-OR supplementation in `plugins/memory/ctl` (ranked by matched distinct terms then BM25, requiring `≥2` term overlap on multi-term queries when exact-AND returns hits) plus zero-formatting-restriction abstention/advice guidance in `src/kernel/prompt.rs`.
- Linux `PR_SET_CHILD_SUBREAPER` post-exit descendant cleanup in `eval/ale/cook_cli/deployer.py` so lingering GUI/helper subprocesses cannot hang external sandbox verifiers.

### Changed
- Raised inline image eviction from `4` (per-step cache thrash) to `16 → 8` low-water-mark batching in `src/api_engine/turn.rs`, sustaining `95%–99%` KV cache hit rates across multi-screenshot workflows.
- Updated `eval/harness_bench/harbor_adapter.py` so `max_history_chars` defers to Cook's model-aware default unless explicitly overridden.
- Verified zero-regression hill-climbing across all blinded `deepseek-flash` memory benchmarks (`BEAM 10M 67.4% → 70.0%` [#1], `MemoryAgentBench Core 361 91.4% → 93.4%` [#1], `LongMemEval Sub100 90.0% → 96.0%` [#1], `LoCoMo conv-26 82.9% → 83.4%`, `4-suite macro mean 82.9% → 85.7%` [#1 outright & #1 fastest on all 4 suites], and `Tier-2.3` supersession twins `200/200` default single-call recall).

## [0.6.1] - 2026-12-27

### Added
- Official Miombo brand assets (`assets/cook-lockup-{light,dark}.svg`, `assets/cook-logo*.svg`) and consistent **persistent agent** positioning across README and docs.
- Publicly reproducible 6-agent container runtime-overhead benchmark (`eval/bench_container_6agents.py`) against a `$0` localhost streaming SSE mock.
- Repository standards: `install.sh` (SHA-256 verified installer), `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `docs/security.md`, and `docs/container.md`.
- Slack multimodal attachment retention (verbatim local ingest via bash) and `--timeout` support for `cook ctl capabilities mcp-call`.

### Changed
- Aligned `Cargo.toml`, `README.md`, and GitHub release artifacts cleanly on `v0.6.1`.
- Tightened benchmark documentation with task-clustered paired confidence intervals, matched connected-pair sensitivity bounds, and accurate citations (`arXiv:2612.02442`, `arXiv:2610.29823`, `arXiv:2610.34073`).

## [0.6.0] - 2026-12-23

### Added
- Native zero-dependency `capabilities` MCP plugin (`cook ctl capabilities verify|mcp-tools|mcp-call`) with automatic turn-0 tool discovery.
- Self-extension evaluation suite (`eval/self_extension_eval.py`) verifying cold-boot rollback safety and plugin authoring.
- Live reply streaming across CLI engine plugins (`claude`, `codex`, `kimi`, `muse`, `grok`, `pi`).

### Changed
- Verified across 12 frontier and open model families (`1,152` uniform Terminal-Bench 2.0 trials, `112` paired 1st-party CLI trials, `432` Miombo Apex-12 trials, and `5`-suite memory sweeps on Claude Opus 5.6 and GPT-6.3 Astra).

## [0.5.2] - 2026-12-21

### Changed
- Linux child-process waiting switched from 10 ms polling to `SYS_pidfd_open` + `poll`.
- Scoped durable `fsync` to terminal turn boundaries with ephemeral mid-turn checkpoints, cutting 5-step container loop latency from `93.9 ms` to `21.8 ms`.
- Published Preprint v6 (*The Cost of Letting the Model Cook*, 25 pages).

## [0.5.1] - 2026-12-20

### Added
- Progressive retry `content_idle_timeout` (`90s → 180s → 270s`) in `StreamWatchdog` to recover from long upstream SSE pauses without delaying attempt-0 stall recovery.
- HTTP `429` rate-limit reset header parser (`x-ratelimit-reset-tokens*`) with 7-attempt TPM backoff.
- Prebuilt binaries for macOS Apple Silicon (`aarch64-apple-darwin`), Linux glibc (`x86_64-unknown-linux-gnu`), and Linux static musl (`x86_64-unknown-linux-musl`) with `SHA256SUMS.txt`.

## [0.5.0] - 2026-12-19

### Added
- Per-thread engine, model, effort, tier, workdir, and instruction overrides (`cook ctl session config <addr>`).
- Point-in-time session branching (`cook ctl session fork --at <event_id|turn>`).
- Zero-tmux detached POSIX and interactive PTY worker orchestrator (`plugins/workers/ctl`).

## [0.4.2] - 2026-12-17

### Added
- Causal spool delivery, prepared-reply recovery, OS `flock` ownership, and Board draft finality.
- Expanded 6-agent benchmark suite comparing Cook against OpenClaw, Hermes, FreeHand, OpenCode, and Pi.

## [0.3.0] - 2026-12-13

### Added
- Initial public open-source release: synchronous 5-crate Rust microkernel (`bash` + `view_image`), atomic `0600` file-spool IPC, `cook boot` rollback supervisor, verbatim `events.jsonl` + SQLite FTS5 memory plugin, Slack Socket Mode + Board comms plugins, and agent-first `INSTALL.md`.
