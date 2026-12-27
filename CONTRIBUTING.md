# Contributing to Cook

Thank you for your interest in Cook. Cook stays small on purpose—changes are held to two strict bars:

1. **Minimalism first.** Keep the Rust microkernel (`src/`) small, synchronous, and dependency-light (`5` direct crates, zero Tokio). Prefer implementing integrations, chat frontends, and workflows as standalone Python 3 stdlib plugins (`plugins/`) rather than expanding the Rust core.
2. **No benchmark regressions.** Changes to the prompt, tool schemas, or engine loop must maintain or improve evaluation scores without inflating wire overhead or runtime footprint.

## Development Setup

Requirements: Rust `1.91+` (`cargo`) and Python `3.11+` (standard library only).

```sh
git clone https://github.com/MiomboAI/cook.git
cd cook
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
./target/release/cook selftest
```

For `$0` local performance regression checks against the localhost streaming SSE mock:

```sh
python3 eval/bench_local.py
```

## Plugin Contributions

Bundled plugins live under `plugins/` (`comms/`, `engines/`, `memory/`, `workers/`, `capabilities/`, `clone/`, `heartbeat/`). Follow [PLUGINS.md](PLUGINS.md):
- Use Python 3 standard library only for bundled plugins (zero `pip` or `node_modules` dependencies).
- Communicate with the kernel through atomic `0600` JSON spool files or `cook ctl`.
- Declare `plugin.json` metadata (`name`, `kind`, `runtime`, `entrypoints`, optional `config_files` and `prompt_hint`).

## Pull Requests

- Keep PRs focused and well-scoped.
- Update relevant documentation (`ARCHITECTURE.md`, `PLUGINS.md`, `docs/`) and `CHANGELOG.md` for user-visible changes.
- Include test coverage for new kernel behavior and report `cargo test` + `cook selftest` results.
