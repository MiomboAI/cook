"""FreehandCliDeployer — runs upstream microsoft/FreeHand 0.2.0 stdlib runtime in ALE."""
from __future__ import annotations

import asyncio
import importlib.util
import json
import os
import shutil
import subprocess
import time
from pathlib import Path
from typing import ClassVar

from ale_run.base_interface import (
    AgentRunResult,
    BaseAgentDeployer,
    StepMetrics,
    TrajectoryBuilder,
)

from .config import FreehandCliConfig

_POLL_INTERVAL_S = 2.0
_TERM_GRACE_S = 2.0


class FreehandCliDeployer(BaseAgentDeployer):
    default_executor: ClassVar[str] = "sandbox"
    supported_executors: ClassVar[frozenset[str]] = frozenset({"sandbox"})
    hot_artifacts: ClassVar[tuple[str, ...]] = ("transcript.json", "stderr.log")

    @property
    def version(self) -> str | None:
        return "0.2.0"

    async def install(self) -> None:
        cfg: FreehandCliConfig = self.config  # type: ignore[assignment]
        home = Path(os.path.expanduser("~"))
        fh_dir = home / ".ale-freehand"
        if not (fh_dir / "src/freehand/runtime/agent.py").is_file():
            if fh_dir.exists():
                shutil.rmtree(fh_dir, ignore_errors=True)
            proc = await asyncio.to_thread(
                subprocess.run,
                ["git", "clone", "--depth", "1", cfg.repo_url, str(fh_dir)],
                capture_output=True,
                text=True,
                timeout=180,
            )
            if proc.returncode != 0:
                raise RuntimeError(f"freehand_cli git clone failed: {(proc.stderr or '')[:400]}")
        self._fh_pkg = fh_dir / "src/freehand"
        Path(self.executor.work_dir).mkdir(parents=True, exist_ok=True)

    async def launch(self, prompt: str) -> AgentRunResult:
        cfg: FreehandCliConfig = self.config  # type: ignore[assignment]
        wd = Path(self.executor.work_dir)
        sess = wd / ".freehand_session"
        (sess / "src").mkdir(parents=True, exist_ok=True)
        (sess / "log").mkdir(parents=True, exist_ok=True)
        (sess / ".state").mkdir(parents=True, exist_ok=True)
        (sess / "home").mkdir(parents=True, exist_ok=True)

        fh_pkg = getattr(self, "_fh_pkg", Path(os.path.expanduser("~")) / ".ale-freehand/src/freehand")
        shutil.copytree(
            fh_pkg / "runtime",
            sess / "src",
            dirs_exist_ok=True,
            ignore=shutil.ignore_patterns("__pycache__", "*.pyc"),
        )
        shutil.copy2(fh_pkg / "prompt.md", sess / "prompt.md")

        spec = importlib.util.spec_from_file_location("fh_rt_defaults", fh_pkg / "runtime/agent.py")
        assert spec and spec.loader
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        rt_cfg = json.loads(json.dumps(mod.DEFAULT_CONFIG))
        rt_cfg.update(
            provider=cfg.provider,
            api_base=cfg.base_url,
            api_key_env="OPENAI_API_KEY",
            model=cfg.model,
            workdir=str(wd),
            stream=False,
            prompt_cache_key=False,
            auth="api_key",
            send_reasoning="auto",
            reasoning_effort=cfg.effort,
            max_turns=cfg.max_turns,
            max_output_tokens=cfg.max_output_tokens,
        )
        (sess / "config.json").write_text(json.dumps(rt_cfg, indent=1) + "\n", encoding="utf-8")
        (sess / "task.md").write_text(f"<environment>\ncwd: {wd}\n</environment>\n\n{prompt}\n", encoding="utf-8")

        exec_env = dict(self.executor.env or {})
        api_key = cfg.api_key or exec_env.get(cfg.api_key_env) or os.environ.get(cfg.api_key_env, "")
        env = {
            **os.environ,
            **exec_env,
            "FREEHAND_SESSION": str(sess),
            "FREEHAND_HOME": str(sess / "home"),
            "OPENAI_API_KEY": api_key,
        }

        stderr_log = wd / "stderr.log"
        t0 = time.monotonic()
        with open(stderr_log, "wb") as perr:
            proc = await asyncio.to_thread(
                subprocess.Popen,
                ["bash", str(sess / "src/run.sh")],
                stdin=subprocess.DEVNULL,
                stdout=perr,
                stderr=perr,
                env=env,
                cwd=str(sess),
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

        if (sess / "transcript.json").is_file():
            shutil.copy2(sess / "transcript.json", wd / "transcript.json")
        if (sess / ".state/meta.json").is_file():
            shutil.copy2(sess / ".state/meta.json", wd / "meta.json")
        duration_s = time.monotonic() - t0
        rc = proc.returncode
        return AgentRunResult(
            status="completed" if rc == 0 else "failed",
            pid=proc.pid,
            exit_code=rc,
            transcript_path=str(wd / "transcript.json"),
            stderr_path=str(stderr_log),
            duration_s=duration_s,
            error=None if rc == 0 else f"exit={rc}",
        )

    @classmethod
    def parse_artifacts(
        cls,
        *,
        work_dir: Path,
        config: FreehandCliConfig,
        run_result: AgentRunResult,
        builder: TrajectoryBuilder,
    ) -> None:
        meta_p = work_dir / "meta.json"
        if not meta_p.is_file():
            return
        try:
            meta = json.loads(meta_p.read_text(encoding="utf-8"))
        except Exception:
            return
        builder.add_step(
            source="agent",
            message=str(meta.get("finish_summary") or "") or None,
            metrics=StepMetrics(
                input_tokens=meta.get("input_tokens") or None,
                output_tokens=meta.get("output_tokens") or None,
                cache_read_tokens=meta.get("cached_tokens") or None,
            ),
        )
