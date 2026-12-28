"""CookCliDeployer — runs Cook's static musl Rust binary inside an ALE sandbox."""
from __future__ import annotations

import asyncio
import ctypes
import json
import os
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import ClassVar

from ale_run.base_interface import (
    AgentRunResult,
    BaseAgentDeployer,
    StepMetrics,
    TrajectoryBuilder,
)

from .config import CookCliConfig

_POLL_INTERVAL_S = 2.0
_TERM_GRACE_S = 2.0


def _enable_linux_subreaper() -> bool:
    """Adopt orphaned background grandchildren (e.g. GUI apps) so we can reap them on exit."""
    if sys.platform != "linux":
        return False
    try:
        libc = ctypes.CDLL(None, use_errno=True)
        return libc.prctl(36, 1, 0, 0, 0) == 0
    except OSError:
        return False


def _reap_linux_descendants(grace_s: float = 0.5) -> None:
    """Terminate and wait for any lingering child processes left by the agent after exit."""
    if sys.platform != "linux":
        return
    children_path = Path(f"/proc/self/task/{os.getpid()}/children")

    def _drain() -> bool:
        while True:
            try:
                pid, _ = os.waitpid(-1, os.WNOHANG)
            except ChildProcessError:
                return True
            if pid == 0:
                return False

    def _child_pids() -> list[int]:
        try:
            return [int(tok) for tok in children_path.read_text().split() if tok.isdigit()]
        except OSError:
            return []

    if _drain():
        return
    for pid in _child_pids():
        try:
            os.kill(pid, signal.SIGTERM)
        except OSError:
            pass
    deadline = time.monotonic() + grace_s
    while time.monotonic() < deadline:
        if _drain():
            return
        time.sleep(0.05)
    kill_deadline = time.monotonic() + 3.0
    while time.monotonic() < kill_deadline:
        if _drain():
            return
        for pid in _child_pids():
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
        time.sleep(0.05)
    _drain()


class CookCliDeployer(BaseAgentDeployer):
    default_executor: ClassVar[str] = "sandbox"
    supported_executors: ClassVar[frozenset[str]] = frozenset({"sandbox"})
    hot_artifacts: ClassVar[tuple[str, ...]] = ("result.json", "stderr.log")

    @property
    def version(self) -> str | None:
        return "0.6.2"

    async def install(self) -> None:
        cfg: CookCliConfig = self.config  # type: ignore[assignment]
        home = Path(os.path.expanduser("~"))
        cook_bin = home / ".local/bin/cook"
        cook_bin.parent.mkdir(parents=True, exist_ok=True)
        if cfg.local_binary and os.path.isfile(cfg.local_binary):
            shutil.copy2(cfg.local_binary, cook_bin)
            os.chmod(cook_bin, 0o755)
        elif not cook_bin.is_file() or not os.access(cook_bin, os.X_OK):
            proc = await asyncio.to_thread(
                subprocess.run,
                ["curl", "-fsSL", "--retry", "3", "-o", str(cook_bin), cfg.binary_url],
                capture_output=True,
                text=True,
                timeout=120,
            )
            if proc.returncode != 0:
                raise RuntimeError(f"cook_cli download failed: {(proc.stderr or '')[:400]}")
            os.chmod(cook_bin, 0o755)
        self._cook_bin = str(cook_bin)
        Path(self.executor.work_dir).mkdir(parents=True, exist_ok=True)

    async def launch(self, prompt: str) -> AgentRunResult:
        cfg: CookCliConfig = self.config  # type: ignore[assignment]
        wd = Path(self.executor.work_dir)
        wd.mkdir(parents=True, exist_ok=True)
        cook_root = wd / ".cook"
        (cook_root / "state/sessions").mkdir(parents=True, exist_ok=True)

        prompt_file = wd / "prompt.txt"
        result_file = wd / "result.json"
        stderr_log = wd / "stderr.log"
        prompt_file.write_text(prompt, encoding="utf-8")

        exec_env = dict(self.executor.env or {})
        api_key = cfg.api_key or exec_env.get(cfg.api_key_env) or os.environ.get(cfg.api_key_env, "")
        env = {
            **os.environ,
            **exec_env,
            "COOK_ROOT": str(cook_root),
            "COOK_WORKDIR": str(wd),
            "COOK_API_KEY": api_key,
            "COOK_API_URL": cfg.base_url,
            "OPENAI_BASE_URL": cfg.base_url,
            "COOK_MODEL": cfg.model,
            "COOK_MAX_TOOL_STEPS": str(cfg.max_tool_steps),
            "COOK_TURN_TIMEOUT_SECS": str(cfg.turn_timeout_secs),
            "COOK_WRAP_UP_GRACE_SECS": "20",
            "COOK_HTTP_TIMEOUT_MS": "600000",
            "COOK_CAPABILITIES_LOCAL_ONLY": "1",
            "COOK_SKILLS_DIRS": "",
        }
        if cfg.effort:
            env["COOK_EFFORT"] = cfg.effort
            env["COOK_REASONING_EFFORT"] = cfg.effort

        cook_bin = getattr(self, "_cook_bin", str(Path(os.path.expanduser("~")) / ".local/bin/cook"))
        subreaper = _enable_linux_subreaper()
        t0 = time.monotonic()
        try:
            with open(prompt_file, "rb") as pin, open(result_file, "wb") as pout, open(stderr_log, "wb") as perr:
                proc = await asyncio.to_thread(
                    subprocess.Popen,
                    [cook_bin, "turn", cfg.protocol, "--json"],
                    stdin=pin,
                    stdout=pout,
                    stderr=perr,
                    env=env,
                    cwd=str(wd),
                    start_new_session=hasattr(os, "setsid"),
                )
                try:
                    while proc.poll() is None:
                        await asyncio.sleep(_POLL_INTERVAL_S)
                except asyncio.CancelledError:
                    proc.terminate()
                    try:
                        await asyncio.wait_for(asyncio.to_thread(proc.wait), timeout=_TERM_GRACE_S)
                    except (asyncio.TimeoutError, asyncio.CancelledError):
                        proc.kill()
                    raise
        finally:
            if subreaper:
                await asyncio.to_thread(_reap_linux_descendants)

        duration_s = time.monotonic() - t0
        rc = proc.returncode
        status = "completed" if rc == 0 else "failed"
        err = None if rc == 0 else (stderr_log.read_text(errors="replace")[-400:] if stderr_log.exists() else f"exit={rc}")
        return AgentRunResult(
            status=status,
            pid=proc.pid,
            exit_code=rc,
            transcript_path=str(result_file),
            stderr_path=str(stderr_log),
            duration_s=duration_s,
            error=err,
        )

    @classmethod
    def parse_artifacts(
        cls,
        *,
        work_dir: Path,
        config: CookCliConfig,
        run_result: AgentRunResult,
        builder: TrajectoryBuilder,
    ) -> None:
        result_file = work_dir / "result.json"
        if not result_file.is_file():
            return
        lines = [ln.strip() for ln in result_file.read_text(errors="replace").splitlines() if ln.strip().startswith("{")]
        if not lines:
            return
        try:
            data = json.loads(lines[-1])
        except json.JSONDecodeError:
            return
        resp = str(data.get("response") or "")
        u = data.get("usage") or {}
        builder.add_step(
            source="agent",
            message=resp or None,
            metrics=StepMetrics(
                input_tokens=u.get("input_tokens") or None,
                output_tokens=u.get("output_tokens") or None,
                cache_read_tokens=u.get("cache_read_tokens") or None,
            ),
        )
