"""Harbor adapter for Cook native Rust engine (Terminal-Bench 2.0 / Harbor benchmarks).

Uploads a single static musl `cook` binary into the task container (zero Python or glibc
dependencies inside the container) and runs `cook turn openai` directly in the container's
workdir with symmetric parameters matching Microsoft Freehand's Harbor adapter.

Usage:
    PYTHONPATH=/root/projects/agent/eval harbor run \
        -p /root/.cache/harbor-tb2/terminal-bench \
        -a harness_bench.harbor_adapter:CookHarborAgent \
        -m fireworks/accounts/fireworks/routers/deepseek-v4p1-flash-1017-ultrafast \
        --ak api_base=https://api.fireworks.ai/inference/v1 \
        --ak max_turns=100 \
        --ae OPENAI_API_KEY="$FIREWORKS_API_KEY"
"""

from __future__ import annotations

import hashlib
import json
import logging
import os
import re
import shlex
import shutil
import tempfile
import time
import tomllib
from pathlib import Path
from typing import Any

try:
    from harbor.agents.base import BaseAgent
    from harbor.environments.base import BaseEnvironment
    from harbor.models.agent.context import AgentContext
except ImportError as exc:  # optional: only needed when running Harbor benchmarks
    raise ImportError(
        "the Harbor adapter requires `harbor` (install in an isolated venv, e.g. `uv pip install harbor`)"
    ) from exc

log = logging.getLogger("cook.harbor")

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_MUSL_BIN = Path(
    os.environ.get(
        "BENCH_COOK_MUSL_BIN",
        str(REPO_ROOT / "target" / "x86_64-unknown-linux-musl" / "release" / "cook"),
    )
)

CONTAINER_SYSTEM_PROMPT = """\
You are a focused worker subagent executing one delegated task in the provided Linux container (cwd: {workdir}, user: {user}).
- Tools (`bash`, `view_image`): chain inspect/edit/verify steps into compound commands; batch independent commands in parallel calls; use `view_image` to inspect local images.
- Stay strictly scoped to the delegated brief; do not spawn nested LLM workers unless explicitly requested.
- Reply concisely with exact outcomes, verified test/command results, and modified file paths."""


class CookHarborAgent(BaseAgent):
    """Run Cook's native Rust direct-API engine (`cook turn`) inside a Harbor container."""

    capabilities = (
        BaseAgent.capabilities.model_copy(
            update={"skills": True, "reasoning_effort": True, "base_url": True}
        )
        if hasattr(BaseAgent, "capabilities")
        and hasattr(BaseAgent.capabilities, "model_copy")
        else None
    )
    _ROOT_CANDIDATES = ("/tmp/.cook", "$HOME/.cook", "/var/tmp/.cook")

    def __init__(
        self,
        logs_dir: Path,
        model_name: str | None = None,
        logger: logging.Logger | None = None,
        mcp_servers: Any = None,
        skills_dir: str | None = None,
        *args: Any,
        extra_env: dict[str, str] | None = None,
        load_trajectory: Any = None,
        environment_logs_dir: Any = None,
        **kwargs: Any,
    ) -> None:
        super().__init__(
            logs_dir,
            model_name,
            logger,
            mcp_servers,
            skills_dir,
            *args,
            extra_env=extra_env,
            load_trajectory=load_trajectory,
            environment_logs_dir=environment_logs_dir,
        )
        self.overrides: dict[str, Any] = dict(kwargs)
        self.root = str(self.overrides.pop("session_root", "/tmp/.cook"))
        self.cook_bin = Path(str(self.overrides.pop("cook_bin", DEFAULT_MUSL_BIN)))
        self.protocol = str(self.overrides.pop("protocol", "openai")).strip().lower()
        self.api_base = str(self.overrides.pop("api_base", "https://api.fireworks.ai/inference/v1"))
        self.max_turns = int(self.overrides.pop("max_turns", 250))
        if "max_output_tokens" in self.overrides:
            raw_max_tok = self.overrides.pop("max_output_tokens")
            self.max_output_tokens: int | None = (
                int(raw_max_tok)
                if raw_max_tok not in (None, "", "auto", "none", 0, "0")
                else None
            )
        else:
            # Leave output tokens uncapped by default (Bitter Lesson): artificial 32K caps
            # truncated reasoning CoT on DeepSeek V4.1 and GPT-6 Luna in A/B Apex-12 tests.
            self.max_output_tokens = None
        raw_timeout = self.overrides.pop("turn_timeout_s", None)
        self.turn_timeout_s: int | None = (
            int(raw_timeout)
            if raw_timeout not in (None, "", "auto", 0, "0")
            else None
        )
        self.http_timeout_ms = int(self.overrides.pop("http_timeout_ms", 600_000))
        raw_max_hist = self.overrides.pop("max_history_chars", None)
        self.max_history_chars: int | None = (
            int(raw_max_hist)
            if raw_max_hist not in (None, "", "auto", "none", 0, "0")
            else None
        )
        self._user = "root"
        self._workdir = "/app"
        self._t0 = 0.0
        self._binary_version: str | None = None
        self._binary_sha256: str | None = None
        self._last_turn_timeout_s: int | None = None

    @staticmethod
    def name() -> str:
        return "cook"

    def version(self) -> str | None:
        return self._binary_version

    def _resolved_model(self) -> str:
        if self.model_name:
            return self.model_name.split("/", 1)[-1]
        return str(self.overrides.get("model") or "")

    async def _pick_root(self, environment: BaseEnvironment) -> None:
        cands = [self.root, *(c for c in self._ROOT_CANDIDATES if c != self.root)]
        probe = "; ".join(
            f'r="{c}"; mkdir -p "$r/state/sessions" 2>/dev/null && '
            'touch "$r/.w" 2>/dev/null && { rm -f "$r/.w"; echo "$r"; exit 0; }'
            for c in cands
        )
        r = await environment.exec(f"sh -c {shlex.quote(probe)}")
        picked = (r.stdout or "").strip().splitlines()[-1].strip() if (r.stdout or "").strip() else ""
        if not picked:
            raise RuntimeError(
                f"cook setup failed: no writable root among {cands} (user={self._user}): {(r.stderr or '')[-400:]}"
            )
        self.root = picked

    def _resolve_turn_timeout_s(self, environment: BaseEnvironment) -> int:
        """Use explicit override or read the task's real `[agent].timeout_sec` from `task.toml`."""
        if self.turn_timeout_s is not None:
            return self.turn_timeout_s
        env_dir = getattr(environment, "environment_dir", None)
        if env_dir is not None:
            task_toml = Path(env_dir).parent / "task.toml"
            if task_toml.is_file():
                try:
                    data = tomllib.loads(task_toml.read_text(encoding="utf-8"))
                    t = (data.get("agent") or {}).get("timeout_sec")
                    if t is not None and float(t) > 0:
                        return max(60, int(float(t)) - 5)
                except Exception:
                    log.warning("cook: failed reading timeout_sec from %s", task_toml, exc_info=True)
        return 895

    async def setup(self, environment: BaseEnvironment) -> None:
        if not self.cook_bin.is_file():
            raise FileNotFoundError(
                f"cook static binary not found at {self.cook_bin}; build target x86_64-unknown-linux-musl first"
            )
        u = await environment.exec("id -un 2>/dev/null || id -u")
        self._user = (u.stdout or "").strip() or "root"
        p = await environment.exec("pwd")
        self._workdir = (p.stdout or "").strip() or "/app"
        await self._pick_root(environment)
        log.info("cook setup: user=%s workdir=%s root=%s", self._user, self._workdir, self.root)

    async def run(
        self,
        instruction: str,
        environment: BaseEnvironment,
        context: AgentContext,
    ) -> None:
        self._t0 = time.time()
        model = self._resolved_model()
        stage = f"{self.root}.stage"
        q_root = shlex.quote(self.root)
        q_stage = shlex.quote(stage)

        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            bin_copy = tmp / "cook"
            shutil.copy2(self.cook_bin, bin_copy)
            bin_copy.chmod(0o755)
            with bin_copy.open("rb") as binary:
                self._binary_sha256 = hashlib.file_digest(binary, "sha256").hexdigest()
            task_md = tmp / "task.md"
            task_md.write_text(instruction.strip() + "\n", encoding="utf-8")
            task_md.chmod(0o644)

            await environment.exec(f"rm -rf {q_stage} && mkdir -p {q_stage}")
            await environment.upload_file(bin_copy, f"{stage}/cook")
            await environment.upload_file(task_md, f"{stage}/task.md")

        install_cmd = (
            f"set -e; mkdir -p {q_root}/state/sessions; "
            f"cp {q_stage}/cook {q_root}/cook; cp {q_stage}/task.md {q_root}/task.md; "
            f"chmod 755 {q_root}/cook; chmod 644 {q_root}/task.md; "
            f"rm -rf {q_stage} 2>/dev/null || true; "
            f"{q_root}/cook --version 2>/dev/null || true"
        )
        r_inst = await environment.exec(f"sh -c {shlex.quote(install_cmd)} 2>&1")
        if r_inst.return_code != 0:
            raise RuntimeError(
                f"cook install failed (rc={r_inst.return_code}): {(r_inst.stdout or '')[-500:]}"
            )
        version = re.fullmatch(r"cook (\d+\.\d+\.\d+(?:[-+][\w.+-]+)?)", (r_inst.stdout or "").strip())
        self._binary_version = version[1] if version else None

        explicit_sys = self.overrides.get("system_prompt")
        sys_prompt: str | None = None
        if explicit_sys is not None and str(explicit_sys).strip():
            sys_prompt = str(explicit_sys).strip()
        elif getattr(self, "skills_dir", None):
            sys_prompt = (
                CONTAINER_SYSTEM_PROMPT.format(workdir=self._workdir, user=self._user)
                + f"\nTask skills are available under `{self.skills_dir}` if relevant."
            )
        extra_env = getattr(self, "_extra_env", None) or {}
        api_key = (
            extra_env.get("OPENAI_API_KEY")
            or extra_env.get("COOK_API_KEY")
            or extra_env.get("FIREWORKS_API_KEY")
            or os.environ.get("OPENAI_API_KEY")
            or os.environ.get("FIREWORKS_API_KEY")
            or ""
        )
        turn_timeout_s = self._resolve_turn_timeout_s(environment)
        self._last_turn_timeout_s = turn_timeout_s
        run_env: dict[str, str] = {str(k): str(v) for k, v in extra_env.items()}
        run_env.update(
            {
                "COOK_ROOT": self.root,
                "COOK_WORKDIR": self._workdir,
                "COOK_ENGINE": self.protocol,
                "COOK_API_URL": self.api_base,
                "COOK_MODEL": model,
                "COOK_MAX_TOOL_STEPS": str(self.max_turns),
                "COOK_TURN_TIMEOUT_SECS": str(turn_timeout_s),
                "COOK_WRAP_UP_GRACE_SECS": "0",
                "COOK_HTTP_TIMEOUT_MS": str(self.http_timeout_ms),
            }
        )
        if sys_prompt is not None:
            run_env["COOK_SYSTEM_PROMPT"] = sys_prompt
        if self.max_history_chars is not None:
            run_env["COOK_MAX_HISTORY_CHARS"] = str(self.max_history_chars)
        if self.max_output_tokens is not None:
            run_env["COOK_MAX_TOKENS"] = str(self.max_output_tokens)
        if api_key and "OPENAI_API_KEY" not in run_env and "COOK_API_KEY" not in run_env:
            run_env["OPENAI_API_KEY"] = api_key
        cmd = f"{q_root}/cook turn {shlex.quote(self.protocol)} < {q_root}/task.md > {q_root}/result.json 2> {q_root}/stderr.log"
        log.info(
            "cook run: model=%s version=%s max_steps=%s max_tok=%s timeout=%ss",
            model,
            self.version(),
            self.max_turns,
            self.max_output_tokens or "auto",
            turn_timeout_s,
        )
        exit_code: int | None = None
        try:
            r = await environment.exec(f"sh -c {shlex.quote(cmd)}", cwd=self._workdir, env=run_env)
            exit_code = r.return_code
            log.info("cook exited rc=%s elapsed=%.1fs", r.return_code, time.time() - self._t0)
        finally:
            await self._collect(environment, context, exit_code=exit_code)
        if exit_code:
            # Harbor grades the resulting workspace but does not retry this exception.
            # Keep provider response bodies and credentials out of the error report.
            from harbor.agents.installed.base import NonZeroAgentExitCodeError

            status = context.metadata.get("api_error_status")
            reason = f" (API HTTP {status})" if status else ""
            raise NonZeroAgentExitCodeError(f"cook exited with status {exit_code}{reason}")

    async def _collect(
        self,
        environment: BaseEnvironment,
        context: AgentContext,
        *,
        exit_code: int | None = None,
    ) -> None:
        q_root = shlex.quote(self.root)
        elapsed_s = round(time.time() - self._t0, 1)
        result_data: dict[str, Any] = {}
        raw_result_ok = False
        try:
            r_res = await environment.exec(f"cat {q_root}/result.json 2>/dev/null")
            raw = (r_res.stdout or "").strip()
            if raw:
                (self.logs_dir / "result.json").write_text(raw + "\n", encoding="utf-8")
                for line in reversed(raw.splitlines()):
                    line = line.strip()
                    if line.startswith("{"):
                        parsed = json.loads(line)
                        if isinstance(parsed, dict) and (
                            isinstance(parsed.get("outcome"), str)
                            or isinstance(parsed.get("response"), str)
                        ):
                            result_data = parsed
                            raw_result_ok = True
                        break
        except Exception:
            log.warning("cook: failed parsing result.json", exc_info=True)

        stderr_collected = False
        api_error_status = None
        try:
            r_err = await environment.exec(f"cat {q_root}/stderr.log 2>/dev/null")
            if getattr(r_err, "return_code", 0) == 0:
                (self.logs_dir / "stderr.log").write_text(r_err.stdout or "", encoding="utf-8")
                stderr_collected = True
                if exit_code == 1 and (failure := re.search(r"^cook: API HTTP ([45]\d\d):", r_err.stdout or "", re.M)):
                    api_error_status = int(failure[1])
        except Exception:
            log.warning("cook: failed collecting stderr.log", exc_info=True)

        try:
            await environment.download_dir(f"{self.root}/state/sessions", self.logs_dir / "sessions")
        except Exception:
            pass

        usage = result_data.get("usage") if isinstance(result_data.get("usage"), dict) else None
        usage_from_session_fallback = False
        if usage is None:
            # Recover partial token telemetry from saved session checkpoints when `cook turn`
            # exits non-zero (e.g. HTTP 401/429 or external kill) without writing result.json.
            sess_dir = self.logs_dir / "sessions"
            if sess_dir.is_dir():
                cands = sorted(
                    sess_dir.glob("api-*.json"),
                    key=lambda p: p.stat().st_mtime,
                    reverse=True,
                )
                for sp in cands:
                    try:
                        sdata = json.loads(sp.read_text(encoding="utf-8"))
                        su_raw = sdata.get("usage")
                        if isinstance(su_raw, dict) and (
                            int(su_raw.get("api_calls") or 0) > 0
                            or int(su_raw.get("input_tokens") or 0) > 0
                        ):
                            usage = {
                                "accounting": su_raw.get("accounting"),
                                "api_calls": su_raw.get("api_calls"),
                                "usage_steps": su_raw.get("usage_steps"),
                                "usage_complete": False,
                                "input_tokens": su_raw.get("input_tokens"),
                                "output_tokens": su_raw.get("output_tokens"),
                                "cache_read_tokens": su_raw.get("cache_read_tokens"),
                                "cache_write_tokens": su_raw.get("cache_write_tokens"),
                                "reasoning_tokens": su_raw.get("reasoning_tokens"),
                                "last_context_tokens": su_raw.get("last_context_tokens"),
                            }
                            usage_from_session_fallback = True
                            if not result_data.get("session_id"):
                                result_data["session_id"] = sp.stem
                            break
                    except Exception:
                        continue

        def _opt_int(val: Any) -> int | None:
            if isinstance(val, bool) or val is None:
                return None
            if isinstance(val, int):
                return val if val >= 0 else None
            if isinstance(val, str):
                s = val.strip()
                if s.isdigit():
                    return int(s)
            return None

        in_tok = _opt_int(usage.get("input_tokens")) if usage is not None else None
        out_tok = _opt_int(usage.get("output_tokens")) if usage is not None else None
        cache_present = usage is not None and usage.get("cache_read_tokens") is not None
        cache_tok = _opt_int(usage.get("cache_read_tokens")) if usage is not None else None
        cache_valid = (not cache_present) or (cache_tok is not None)
        cache_write_present = usage is not None and usage.get("cache_write_tokens") is not None
        cache_write_tok = _opt_int(usage.get("cache_write_tokens")) if usage is not None else None
        cache_write_valid = (not cache_write_present) or (cache_write_tok is not None)
        reasoning_present = usage is not None and usage.get("reasoning_tokens") is not None
        reasoning_tok = _opt_int(usage.get("reasoning_tokens")) if usage is not None else None
        reasoning_valid = (not reasoning_present) or (reasoning_tok is not None)
        last_ctx_present = usage is not None and usage.get("last_context_tokens") is not None
        last_ctx_tok = _opt_int(usage.get("last_context_tokens")) if usage is not None else None
        last_ctx_valid = (not last_ctx_present) or (last_ctx_tok is not None)
        extra_tokens_valid = cache_write_valid and reasoning_valid and last_ctx_valid
        accounting_present = usage is not None and "accounting" in usage
        raw_accounting = usage.get("accounting") if isinstance(usage, dict) else None
        if accounting_present:
            # Explicit `accounting` must strictly be lowercase `"inclusive"` or `"exclusive"`.
            accounting: str | None = (
                raw_accounting
                if isinstance(raw_accounting, str) and raw_accounting in ("inclusive", "exclusive")
                else None
            )
        elif self.protocol in ("openai", "openai-responses", "openai_responses", "responses"):
            accounting = "inclusive"
        elif self.protocol == "anthropic":
            accounting = "exclusive"
        else:
            accounting = None
        accounting_valid = accounting in ("inclusive", "exclusive")
        cache_consistent = True
        if accounting == "inclusive" and in_tok is not None and cache_tok is not None:
            cache_consistent = cache_tok <= in_tok

        api_calls_present = usage is not None and "api_calls" in usage
        usage_steps_present = usage is not None and "usage_steps" in usage
        ac = _opt_int(usage.get("api_calls")) if usage is not None else None
        su = _opt_int(usage.get("usage_steps")) if usage is not None else None
        has_positive_tokens = any(
            t is not None and t > 0
            for t in (in_tok, out_tok, cache_tok, cache_write_tok, reasoning_tok, last_ctx_tok)
        )
        counts_consistent = True
        if api_calls_present or usage_steps_present:
            # Whenever either step counter is supplied, require BOTH to be valid non-negative
            # integers that agree (`api_calls == usage_steps`) and reject zero steps with any
            # positive token category (input, output, cache read/write, reasoning, or context).
            counts_consistent = (
                api_calls_present
                and usage_steps_present
                and ac is not None
                and su is not None
                and ac == su
                and not (has_positive_tokens and (ac == 0 or su == 0))
            )

        usage_complete: bool | None = None
        if usage is not None:
            if "usage_complete" in usage:
                raw_uc = usage.get("usage_complete")
                # Explicit `usage_complete: true` requires BOTH step counters so completeness is
                # verifiable rather than unbacked (R8-07).
                usage_complete = (
                    (raw_uc is True)
                    and api_calls_present
                    and usage_steps_present
                    and counts_consistent
                    if isinstance(raw_uc, bool)
                    else False
                )
            elif api_calls_present and usage_steps_present:
                usage_complete = counts_consistent
            elif api_calls_present or usage_steps_present:
                # Partial modern usage telemetry (e.g. only `api_calls` with no `usage_complete`
                # or `usage_steps`) cannot prove complete step coverage.
                usage_complete = False
            else:
                # True legacy Cook envelope lacking modern step counters (`api_calls`, `usage_steps`, `usage_complete`).
                usage_complete = None

        usage_known = bool(
            usage is not None
            and accounting_valid
            and counts_consistent
            and (usage_complete is True or usage_complete is None)
            and in_tok is not None
            and out_tok is not None
            and cache_valid
            and extra_tokens_valid
            and cache_consistent
        )
        if not usage_known and usage_complete is True:
            usage_complete = False
        if usage_known:
            context.n_input_tokens = in_tok
            context.n_cache_tokens = cache_tok
            context.n_output_tokens = out_tok
        else:
            context.n_input_tokens = None
            context.n_cache_tokens = None
            context.n_output_tokens = None
        context.metadata = {
            "harness": "cook",
            "version": self.version(),
            "binary_sha256": self._binary_sha256,
            "exit_code": exit_code,
            "api_error_status": api_error_status,
            "raw_result_ok": raw_result_ok,
            "stderr_collected": stderr_collected,
            "outcome": result_data.get("outcome"),
            "usage_known": usage_known,
            "usage_complete": usage_complete if usage is not None else None,
            "usage_from_session_fallback": usage_from_session_fallback,
            "stream_aborts": _opt_int(usage.get("stream_aborts")) if usage else None,
            "served_model": result_data.get("served_model"),
            "session_id": result_data.get("session_id"),
            "api_calls": _opt_int(usage.get("api_calls")) if usage else None,
            "reasoning_tokens": _opt_int(usage.get("reasoning_tokens")) if usage else None,
            "last_context_tokens": _opt_int(usage.get("last_context_tokens")) if usage else None,
            "turn_timeout_s": self._last_turn_timeout_s,
            "run_elapsed_s": elapsed_s,
            "response_preview": str(result_data.get("response") or result_data.get("text") or "")[:500],
        }
