# Changelog

All notable changes to Cook are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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
