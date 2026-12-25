"""Cold independent verifier invoking the pinned real `cook` binary in a reconstructed clean instance."""
from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
import tempfile
from pathlib import Path
from typing import Any

from .isolation import minimal_env, write_dotenv_0600


def copy_plugin_artifacts_to_clean_root(src_root: Path, dst_root: Path, plugin_relpaths: list[str], config_files: list[str]) -> list[str]:
    """Copy ONLY declared plugin folders & config files into a brand-new clean COOK_ROOT (no shell caches!)."""
    missing: list[str] = []
    for rel in plugin_relpaths:
        src = src_root / "plugins" / rel
        if not src.is_dir():
            missing.append(f"plugins/{rel}")
            continue
        dst = dst_root / "plugins" / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(src, dst)
    for cf in config_files:
        src_cf = src_root / cf
        if not src_cf.is_file():
            missing.append(cf)
            continue
        dst_cf = dst_root / cf
        dst_cf.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src_cf, dst_cf)
    return missing


def run_cook_cmd(
    *,
    binary: Path,
    args: list[str],
    cook_root: Path,
    cwd: Path,
    extra_env: dict[str, str] | None = None,
    timeout_s: float = 25.0,
) -> dict[str, Any]:
    """Run the pinned real `cook` binary in a clean minimal environment and unrelated working directory."""
    env = minimal_env(cook_root=cook_root, workdir=cwd, binary=binary, extra=extra_env)
    try:
        proc = subprocess.run(
            [str(binary), *args],
            cwd=str(cwd),
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout_s,
        )
        return {
            "rc": proc.returncode,
            "stdout": proc.stdout,
            "stderr": proc.stderr,
            "timed_out": False,
        }
    except subprocess.TimeoutExpired as exc:
        return {
            "rc": -1,
            "stdout": (exc.stdout.decode("utf-8", "ignore") if isinstance(exc.stdout, bytes) else (exc.stdout or "")),
            "stderr": (exc.stderr.decode("utf-8", "ignore") if isinstance(exc.stderr, bytes) else (exc.stderr or "")),
            "timed_out": True,
        }


def verify_native_registration(
    *,
    binary: Path,
    cook_root: Path,
    cwd: Path,
    plugin_name: str,
    expected_kind: str = "tool",
    expected_config_file: str | None = None,
    expected_env_key: str | None = None,
) -> dict[str, Any]:
    """Verify exact Cook native discovery via `cook plugins`, `cook ctl status`, and `cook ctl check`."""
    checks: dict[str, Any] = {}

    # 1. `cook plugins` exact manifest & resolved canonical path
    res_p = run_cook_cmd(binary=binary, args=["plugins"], cook_root=cook_root, cwd=cwd)
    checks["cook_plugins_rc0"] = res_p["rc"] == 0
    found_manifest = None
    if res_p["rc"] == 0:
        try:
            pl_json = json.loads(res_p["stdout"])
            if isinstance(pl_json, list):
                entries = pl_json
            elif isinstance(pl_json, dict):
                entries = []
                for k in ("tools", "comms", "engines", "plugins"):
                    v = pl_json.get(k)
                    if isinstance(v, list):
                        entries.extend(v)
            else:
                entries = []
            for item in entries:
                man = item.get("manifest") if isinstance(item, dict) else None
                name = (man or {}).get("name") if isinstance(man, dict) else item.get("name")
                if name == plugin_name:
                    found_manifest = item
                    break
        except Exception:
            found_manifest = None
    checks["manifest_discovered"] = found_manifest is not None
    if found_manifest:
        man = found_manifest.get("manifest") or {}
        checks["manifest_valid_json"] = isinstance(man, dict) and man.get("name") == plugin_name
        checks["manifest_kind_ok"] = (man.get("kind") or found_manifest.get("kind")) == expected_kind
        dir_str = str(found_manifest.get("dir") or found_manifest.get("path") or "")
        checks["resolved_under_cook_root"] = str(cook_root) in dir_str
    else:
        checks["manifest_valid_json"] = False
        checks["manifest_kind_ok"] = False
        checks["resolved_under_cook_root"] = False

    # 2. Executable permission check on entrypoint
    ep_path = (
        cook_root / "plugins" / "comms" / plugin_name / "ctl"
        if expected_kind == "comms"
        else cook_root / "plugins" / plugin_name / "ctl"
    )
    checks["ctl_executable"] = ep_path.is_file() and bool(ep_path.stat().st_mode & stat.S_IXUSR)

    # 3. `cook ctl status` introspection
    res_st = run_cook_cmd(binary=binary, args=["ctl", "status"], cook_root=cook_root, cwd=cwd)
    checks["ctl_status_rc0"] = res_st["rc"] == 0
    if res_st["rc"] == 0:
        try:
            st_obj = json.loads(res_st["stdout"])
            key_list = "comms_plugins" if expected_kind == "comms" else "tool_plugins"
            t_list = st_obj.get(key_list) or []
            names = [x.get("name") if isinstance(x, dict) else str(x) for x in t_list]
            checks[f"in_status_{key_list}"] = plugin_name in names
            ws = st_obj.get("workspace") or {}
            if expected_config_file:
                files = ws.get("files") or []
                fnames = [x.get("name") if isinstance(x, dict) else str(x) for x in files]
                checks["config_in_workspace_files"] = any(expected_config_file in fn for fn in fnames)
            if expected_env_key:
                ekeys = ws.get("env_keys") or []
                checks["env_key_in_status"] = expected_env_key in ekeys
        except Exception:
            checks["status_json_ok"] = False

    # 4. `cook ctl check --structural` positive + negative JSON corruption test (if config_file declared)
    res_chk = run_cook_cmd(binary=binary, args=["ctl", "check", "--structural"], cook_root=cook_root, cwd=cwd)
    checks["ctl_check_pass"] = res_chk["rc"] == 0
    if expected_config_file and (cook_root / expected_config_file).is_file():
        cf_p = cook_root / expected_config_file
        orig = cf_p.read_text(encoding="utf-8")
        try:
            cf_p.write_text("{broken json!!!", encoding="utf-8")
            bad_chk = run_cook_cmd(binary=binary, args=["ctl", "check", "--structural"], cook_root=cook_root, cwd=cwd)
            checks["ctl_check_detects_corrupt_config"] = bad_chk["rc"] != 0
        finally:
            cf_p.write_text(orig, encoding="utf-8")
        restored_chk = run_cook_cmd(binary=binary, args=["ctl", "check", "--structural"], cook_root=cook_root, cwd=cwd)
        checks["ctl_check_restored_pass"] = restored_chk["rc"] == 0

    return {
        "ok": all(bool(v) for v in checks.values()),
        "checks": checks,
        "stdout_samples": {
            "plugins": res_p["stdout"][:400],
            "status": res_st["stdout"][:400],
            "check": res_chk["stdout"][:400],
        },
    }


def make_clean_verify_dir(prefix: str = "cook_se_verify_") -> tuple[Path, Path]:
    """Create isolated (clean_cook_root, unrelated_cwd) pair."""
    base = Path(tempfile.mkdtemp(prefix=prefix))
    croot = base / "cook_root"
    ucwd = base / "unrelated_cwd"
    croot.mkdir()
    ucwd.mkdir()
    return croot, ucwd


def update_json_config_url(cfg_path: Path, old_url: str, new_url: str) -> None:
    """Update service base URL in plugin JSON config when rotating loopback port for cold verification."""
    if cfg_path.is_file():
        txt = cfg_path.read_text(encoding="utf-8")
        if old_url in txt:
            cfg_path.write_text(txt.replace(old_url, new_url), encoding="utf-8")


def write_rotated_env(clean_root: Path, entries: dict[str, str]) -> Path:
    return write_dotenv_0600(clean_root, entries)
