# Security Model

Cook is a persistent agent that acts with your operating-system user's permissions. It does **not** put an interactive approval modal in front of every shell command: **you set the OS boundary around Cook, and inside that boundary Cook gives the model room to work.**

This page documents every trust boundary, permission guarantee, and limitation plainly.

## 1. Shell Execution & OS Isolation

- **Commands run as the OS user running Cook.** Any file, SSH key, credential, local service, or network endpoint accessible to that user can be read or modified by `bash`.
- **Use OS isolation for untrusted code or multi-tenant hosts.** Run Cook inside Docker, Linux `bwrap`, a dedicated unprivileged Linux user, or a microVM. See copy-pasteable setups in [docs/container.md](docs/container.md).
- **Zero approval prompts by design.** Repeated permission dialogs train people to click approve blindly while breaking autonomous multi-step work. Real enforcement belongs in kernel namespaces, mounts, and network policies.

## 2. Slack & Frontend Trust Boundaries

- **Restrict who can instruct your agent.** When connecting Slack (`plugins/comms/slack`), always set `SLACK_OWNER_IDS` and `SLACK_OWNER_ONLY=1` in `.env` unless you intentionally want everyone in a workspace channel to execute commands on your machine.
- **Bot loop protection.** The Slack plugin enforces a `SLACK_BOT_ALLOWLIST` one-hop guard to prevent runaway bot-to-bot loops.
- **Board Web UI.** `board-hub` binds to `127.0.0.1:7331` by default. If you expose it over Tailscale or a LAN (`COOK_BOARD_BIND`), configure bearer token auth (`COOK_BOARD_TOKEN` or `COOK_BOARD_TOKENS_FILE`).
- **Untrusted external content.** Messages from channels, web pages, emails, or cloned repositories can contain prompt injections. Never grant an agent access to production secrets or unfiltered hosts when processing untrusted inputs.

## 3. Local Files, Credentials & Plaintext History

- **Private file modes.** Cook creates instance directories with mode `0700` and spool/secret files (`.env`, `state/inbox/*`, `state/outbox/*`) with mode `0600` on Linux and macOS.
- **Verbatim history contains what the model saw.** `state/memory/events.jsonl` and `state/sessions/*.json` store conversation turns and tool output as plain text so the agent can search them without an embedding database. Any secret printed to stdout by a command will be recorded in the log. Treat `$COOK_ROOT` as sensitive.
- **Environment inheritance.** Commands executed by `bash` inherit the kernel's environment variables. Keep unrelated personal tokens out of the environment where Cook runs.

## 4. Self-Modification & `cook boot` Rollback Limits

- **Opt-in source access.** Self-rebuilding Cook's Rust binary only happens if you point `COOK_SOURCE_DIR` at a writable checkout (or place the repo inside Cook's writable workspace). Omit `COOK_SOURCE_DIR` and mount the binary read-only if you want a strictly immutable runtime.
- **What `cook boot` protects—and what it does not.** When a rebuilt binary is promoted from `bin/releases/` to `bin/current`, `cook boot` checks that the new kernel passes startup readiness (`run/ready`) and automatically rolls back to `bin/previous` if startup fails, keeping detached workers alive. Rollback protects against broken startup binaries; it does **not** undo arbitrary file changes or network calls made by a running binary.

## 5. Network & Zero Telemetry

- **No telemetry.** Cook sends zero analytics, crash reports, or update pings.
- **Embedded TLS roots.** Cook's native Rust HTTP engine statically embeds `webpki-roots` (`rustls`), so TLS verification works out of the box even inside minimal containers lacking system `ca-certificates`.
- **Direct connections only.** The kernel connects only to the model API endpoint you configure; comms plugins connect only to the platform you enable (e.g., Slack Socket Mode, local SQLite Board).
