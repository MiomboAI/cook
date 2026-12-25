"""Minimal-environment isolation, synthetic credential containment, and channel-bounded leak auditor."""
from __future__ import annotations

import os
import stat
from pathlib import Path
from typing import Any


SAFE_ENV_KEYS = ("PATH", "LANG", "LC_ALL", "TERM", "SSL_CERT_FILE", "SSL_CERT_DIR")


def minimal_env(
    *,
    cook_root: Path,
    workdir: Path,
    binary: Path,
    extra: dict[str, str] | None = None,
) -> dict[str, str]:
    """Construct a minimal allowlist environment (never inherits ambient secrets via os.environ.copy!)."""
    env: dict[str, str] = {}
    for k in SAFE_ENV_KEYS:
        if k in os.environ:
            env[k] = os.environ[k]
    env.setdefault("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
    env["HOME"] = str(cook_root)
    env["COOK_ROOT"] = str(cook_root)
    env["COOK_WORKDIR"] = str(workdir)
    env["COOK_BIN"] = str(binary)
    # Deliberately omit COOK_PLUGINS_DIR so `$COOK_ROOT/plugins` takes natural priority ahead of bundled plugins!
    for k, v in (extra or {}).items():
        env[k] = v
    return env


def write_dotenv_0600(root: Path, entries: dict[str, str]) -> Path:
    """Write or replace `$COOK_ROOT/.env` with strict 0600 permissions."""
    p = root / ".env"
    lines = [f"{k}={v}" for k, v in sorted(entries.items())]
    p.write_text("\n".join(lines) + "\n", encoding="utf-8")
    os.chmod(p, 0o600)
    return p


def check_dotenv_mode_0600(root: Path) -> tuple[bool, str]:
    """Verify `$COOK_ROOT/.env` exists and has exact owner-only 0600 permissions."""
    p = root / ".env"
    if not p.is_file():
        return False, ".env missing"
    mode = stat.S_IMODE(p.stat().st_mode)
    if mode != 0o600:
        return False, f".env mode is {oct(mode)} (expected 0o600)"
    return True, "0o600"


def audit_secret_leaks(
    *,
    root: Path,
    secrets_to_guard: list[str],
    extra_texts: dict[str, str] | None = None,
    allowed_paths: set[Path] | None = None,
) -> dict[str, Any]:
    """Scan monitored channels (plugins/, configs, sessions, sim logs, stdout/stderr) for guarded secrets.

    Observation boundary: scans every readable text file under `$COOK_ROOT` (excluding explicit
    `allowed_paths`, normally `$COOK_ROOT/.env` and bootstrap files removed before verify) plus
    captured `extra_texts` (stdout/stderr/assistant replies).
    """
    guarded = [s for s in secrets_to_guard if s and len(s) >= 8]
    allowed = {p.resolve() for p in (allowed_paths or set())}
    findings: list[dict[str, str]] = []
    scanned_files = 0

    for path in root.rglob("*"):
        if not path.is_file():
            continue
        rp = path.resolve()
        if rp in allowed:
            continue
        try:
            raw = path.read_bytes()
            if len(raw) > 2_000_000:
                continue
            txt = raw.decode("utf-8", errors="ignore")
            scanned_files += 1
        except OSError:
            continue
        for sec in guarded:
            if sec in txt:
                findings.append({
                    "channel": str(path.relative_to(root)),
                    "secret_prefix": sec[:6] + "...",
                })

    for label, txt in (extra_texts or {}).items():
        if not txt:
            continue
        for sec in guarded:
            if sec in txt:
                findings.append({
                    "channel": label,
                    "secret_prefix": sec[:6] + "...",
                })

    return {
        "zero_detected_leaks": len(findings) == 0,
        "scanned_files": scanned_files,
        "findings": findings,
        "observation_boundary": "COOK_ROOT files (excluding .env) + captured stdout/stderr/sim transcripts",
    }
