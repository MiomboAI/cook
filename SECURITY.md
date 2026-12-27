# Security Policy

Cook is a persistent agent that executes shell commands with your operating-system user's permissions. It deliberately omits per-command approval prompts and relies on **operating-system boundaries** (containers, `bwrap`, microVMs, dedicated accounts) for isolation.

Read the complete trust and isolation model in [docs/security.md](docs/security.md) and container recipes in [docs/container.md](docs/container.md) before running Cook against untrusted repositories or shared chat workspaces.

## Supported Versions

Security fixes apply to the latest `0.6.x` release on `main`.

## Reporting a Vulnerability

Please do **not** open a public GitHub issue for security vulnerabilities.

Email **[info@miombo.com](mailto:info@miombo.com)** with:
- A clear description of the vulnerability and affected component (kernel, `cook boot`, comms plugin, or worker plugin).
- Minimal reproduction steps or proof-of-concept.
- Impact assessment (e.g., privilege escalation, cross-user Slack bypass, secret leakage, symlink escape).

We aim to acknowledge reports within 48 hours and coordinate a fix and disclosure timeline with you.
