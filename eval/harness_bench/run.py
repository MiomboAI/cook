#!/usr/bin/env python3
"""Head-to-head coding & agentic eval benchmark runner (`eval/harness_bench/run.py`).

Eval-engineering features:
  - 61 deterministic, outcome-based tasks split into `dev` and untouched `holdout` suites (including `production_frustration` and `resilience`)
  - $0 `--self-check` proving every unsolved workspace fails cleanly before any model runs
  - Multi-trial `--rounds K` reporting `pass@k`, `pass^k` (all-pass reliability), and median latency/tokens
  - Arm-order counterbalancing (alternates arm order on even rounds to cancel route/cache bias)
  - Optional `--concurrency N` with isolated per-worker SSE logging proxies for fast iteration
  - Automatic process-group/workspace teardown and failure-trace capture
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime
import hashlib
import itertools
import json
import math
import random
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
from pathlib import Path
from typing import Any

# Support running both as `python3 -m eval.harness_bench.run` and `python3 eval/harness_bench/run.py`
if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from harness_bench import BenchTask  # type: ignore
    from harness_bench.proxy import (  # type: ignore
        LoggingApiProxy,
        load_provider_credentials,
        summarize_calls,
    )
    from harness_bench.runners import (  # type: ignore
        DEFAULT_COOK_BIN,
        DEFAULT_FREEHAND_SRC,
        run_cook,
        run_freehand,
        run_openclaw,
    )
    from harness_bench.tasks_agentic import AGENTIC_TASKS  # type: ignore
    from harness_bench.tasks_coding import CODING_TASKS  # type: ignore
    from harness_bench.tasks_ecosystem import ECOSYSTEM_TASKS  # type: ignore
    from harness_bench.tasks_frustration import FRUSTRATION_TASKS  # type: ignore
    from harness_bench.tasks_hard import HARD_TASKS  # type: ignore
    from harness_bench.tasks_holdout import HOLDOUT_TASKS  # type: ignore
    from harness_bench.tasks_multimodal import MULTIMODAL_TASKS  # type: ignore
    from harness_bench.tasks_multitask import MULTITASK_TASKS  # type: ignore
    from harness_bench.tasks_realtime import REALTIME_TASKS  # type: ignore
    from harness_bench.tasks_resilience import RESILIENCE_TASKS  # type: ignore
    from harness_bench.tasks_workers import WORKER_TASKS  # type: ignore
else:
    from . import BenchTask
    from .proxy import (
        LoggingApiProxy,
        load_provider_credentials,
        summarize_calls,
    )
    from .runners import DEFAULT_COOK_BIN, DEFAULT_FREEHAND_SRC, run_cook, run_freehand, run_openclaw
    from .tasks_agentic import AGENTIC_TASKS
    from .tasks_coding import CODING_TASKS
    from .tasks_ecosystem import ECOSYSTEM_TASKS
    from .tasks_frustration import FRUSTRATION_TASKS
    from .tasks_hard import HARD_TASKS
    from .tasks_holdout import HOLDOUT_TASKS
    from .tasks_multimodal import MULTIMODAL_TASKS
    from .tasks_multitask import MULTITASK_TASKS
    from .tasks_realtime import REALTIME_TASKS
    from .tasks_resilience import RESILIENCE_TASKS
    from .tasks_workers import WORKER_TASKS

ALL_TASKS: list[BenchTask] = (
    CODING_TASKS
    + AGENTIC_TASKS
    + ECOSYSTEM_TASKS
    + MULTITASK_TASKS
    + HOLDOUT_TASKS
    + HARD_TASKS
    + WORKER_TASKS
    + MULTIMODAL_TASKS
    + REALTIME_TASKS
    + FRUSTRATION_TASKS
    + RESILIENCE_TASKS
)
TASK_BY_ID: dict[str, BenchTask] = {t.id: t for t in ALL_TASKS}

MODEL_ALIASES: dict[str, tuple[str, str]] = {
    "kimi": ("fireworks", "accounts/fireworks/routers/kimi-k3p1-pro-ultrafast"),
    "kimi-direct": ("moonshotai", "kimi-k3"),
    "deepseek": ("fireworks", "accounts/fireworks/routers/deepseek-v4p1-flash-1017-ultrafast"),
    "deepseek-direct": ("deepseek", "deepseek-reasoner"),
    "deepseek-reasoner": ("deepseek", "deepseek-reasoner"),
    "deepseek-chat": ("deepseek", "deepseek-chat"),
    "glm": ("zai-coding", "glm-5.4"),
    "glm-5.4": ("zai-coding", "glm-5.4"),
    "glm-direct": ("zai", "glm-5.4"),
    "mimo": ("xiaomi", "mimo-v2.6-flash"),
    "mimo-pro": ("xiaomi", "mimo-v2.6-pro"),
    "grok": ("xai", "grok-4.7"),
}


def resolve_model_spec(m_alias: str) -> tuple[str, str, str]:
    """Return `(model_id, api_key, upstream_base)` for the given model alias or raw model ID."""
    if m_alias in MODEL_ALIASES:
        provider, model_id = MODEL_ALIASES[m_alias]
    elif m_alias.lower().startswith("glm-"):
        provider, model_id = "zai-coding", m_alias
    elif m_alias.lower().startswith("deepseek-"):
        provider, model_id = "deepseek", m_alias
    else:
        provider, model_id = "fireworks", m_alias
    api_key, upstream_base = load_provider_credentials(provider)
    return model_id, api_key, upstream_base


def rubric_score(checks: dict[str, bool]) -> float:
    if not checks:
        return 0.0
    return sum(1 for v in checks.values() if v) / len(checks)


def _cleanup_workspace_artifacts(ws: Path) -> None:
    """Reap any detached stray subprocesses referencing `ws` and remove sibling temp metadata."""
    try:
        subprocess.run(["pkill", "-KILL", "-f", str(ws)], capture_output=True, timeout=3, check=False)
    except Exception:
        pass
    shutil.rmtree(ws, ignore_errors=True)
    for extra in (
        ws.parent / f".turn_timings_{ws.name}.json",
        ws.parent / f".boundary_snapshots_{ws.name}.json",
        ws.parent / f".diag_witness_{ws.name}.jsonl",
        ws.parent / f".cancel_meta_{ws.name}.json",
        ws.parent / f".worker_meta_{ws.name}.json",
        ws.parent / f".resilience_meta_{ws.name}.json",
        ws.parent / f".mcp_srv_{ws.name}",
        ws.parent / f".rt_board_data_{ws.name}",
        ws.parent / f".rt_board_daemon_{ws.name}.py",
        ws.parent / f".rt_vb_srv_{ws.name}",
        ws.parent / f".rt_vb_daemon_{ws.name}.py",
    ):
        if extra.is_dir():
            shutil.rmtree(extra, ignore_errors=True)
        elif extra.is_file():
            extra.unlink(missing_ok=True)


def run_self_check(tasks: list[BenchTask]) -> int:
    """Verify every task's initial unsolved workspace fails verification cleanly (0 crashes)."""
    bad = 0
    for task in tasks:
        ws = Path(tempfile.mkdtemp(prefix=f"sc_{task.id}_"))
        try:
            prompts, verifier = task.setup(ws)
            passed, checks, detail = verifier(ws, [""] * len(prompts))
            status = "FAIL-UNEXPECTED-PASS" if passed else "OK (unsolved fails as expected)"
            if passed:
                bad += 1
            print(
                f"[{task.split:7s}|{task.category:20s}] {task.id:42s} turns={len(prompts)} -> {status} | {detail[:55]}"
            )
        except Exception as exc:
            bad += 1
            print(f"[{task.split:7s}|{task.category:20s}] {task.id:42s} -> CRASH: {exc}")
        finally:
            _cleanup_workspace_artifacts(ws)
    print(f"\nSelf-check complete: {len(tasks) - bad}/{len(tasks)} tasks healthy.")
    return 1 if bad else 0


def classify_terminal_outcome(run_err: str | None) -> str:
    """Map runner error string to a structured terminal outcome label."""
    if not run_err:
        return "ok"
    low = run_err.lower()
    for disp in ("budget_stopped", "refusal", "truncated", "empty_response", "failed"):
        if f"disposition={disp}" in low:
            return disp
    if "timeout" in low:
        return "timeout"
    if "crashed" in low or low.startswith("rc="):
        return "crash"
    return "runner_error"


def arm_order_for_round(arms: list[str], rnd: int) -> list[str]:
    """Rotate across all permutations of `arms` (all 6 for 3 arms, alternating for 2)."""
    if len(arms) <= 1:
        return list(arms)
    perms = list(itertools.permutations(arms))
    return list(perms[(rnd - 1) % len(perms)])


def load_run_artifact(path: Path) -> tuple[list[dict[str, Any]], dict[str, Any] | None]:
    """Load either a v2 manifest-wrapped run artifact or a legacy bare-list JSON file."""
    raw = json.loads(path.read_text(encoding="utf-8"))
    if isinstance(raw, dict) and isinstance(raw.get("records"), list):
        manifest = raw.get("manifest") if isinstance(raw.get("manifest"), dict) else None
        return raw["records"], manifest
    if isinstance(raw, list):
        return raw, None
    raise ValueError(f"Unsupported run artifact format in {path}")


def build_run_manifest(
    *,
    expected_tasks: list[str],
    expected_rounds: int,
    arms: list[str],
    models: list[str],
    model_specs: dict[str, tuple[str, str, str]],
    cook_bin: Path,
    plugins_dir: Path | None,
) -> dict[str, Any]:
    """Build a secret-free versioned experiment manifest for strict post-hoc verification."""
    cook_sha = None
    if cook_bin.is_file():
        try:
            cook_sha = hashlib.sha256(cook_bin.read_bytes()).hexdigest()
        except Exception:
            pass
    git_rev = None
    try:
        cp = subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=str(Path(__file__).resolve().parents[2]),
            capture_output=True,
            text=True,
            timeout=5,
            check=False,
        )
        if cp.returncode == 0:
            git_rev = cp.stdout.strip()
    except Exception:
        pass
    return {
        "schema_version": "2.0",
        "created_at_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "expected_tasks": list(expected_tasks),
        "expected_rounds": int(expected_rounds),
        "arms": list(arms),
        "models": list(models),
        "requested_routes": {
            alias: {"model_id": spec[0], "upstream_base": spec[2]}
            for alias, spec in model_specs.items()
        },
        "cook_bin": str(cook_bin),
        "cook_sha256": cook_sha,
        "plugins_dir": str(plugins_dir) if plugins_dir else None,
        "git_rev": git_rev,
    }


def _percentile(vals: list[float], pct: float) -> float:
    if not vals:
        return 0.0
    s = sorted(vals)
    idx = min(len(s) - 1, max(0, math.ceil((pct / 100.0) * len(s)) - 1))
    return s[idx]


def aggregate_arm(
    records: list[dict[str, Any]],
    *,
    expected_tasks: list[str] | None = None,
    expected_rounds: int | None = None,
) -> dict[str, Any]:
    """Aggregate one arm's trials over a strict `(task, round)` grid.

    - Rejects duplicate `(task, round)` keys (`ValueError`).
    - Counts missing attempts in the expected grid (or incomplete task attempt counts
      when `len(vs) < k`) as failures for BOTH `pass_pct` and `pass^k`.
    - Preserves censored/unknown token usage instead of treating absent usage as zero.
    """
    if not records and not (expected_tasks and expected_rounds):
        return {}

    # Deduplicate and strictly validate membership against the frozen planned grid.
    expected_task_set = set(expected_tasks) if expected_tasks is not None else None
    seen_keys: set[tuple[str, int]] = set()
    by_task: dict[str, dict[int, bool]] = {}
    for idx, r in enumerate(records):
        task_id = str(r["task"])
        if expected_task_set is not None and task_id not in expected_task_set:
            raise ValueError(f"Unexpected task {task_id!r} outside planned grid {sorted(expected_task_set)}")
        if expected_rounds is not None and "round" not in r:
            raise ValueError(f"Missing required 'round' label for task={task_id!r} in planned grid")
        raw_rnd = r.get("round", idx + 1)
        if isinstance(raw_rnd, bool) or not isinstance(raw_rnd, int):
            raise ValueError(f"Round label must be an exact int, got {raw_rnd!r} for task={task_id!r}")
        rnd = raw_rnd
        if expected_rounds is not None and not (1 <= rnd <= int(expected_rounds)):
            raise ValueError(
                f"Round {rnd} out of planned range 1..{int(expected_rounds)} for task={task_id!r}"
            )
        key = (task_id, rnd)
        if key in seen_keys:
            raise ValueError(f"Duplicate attempt record for task={task_id!r} round={rnd}")
        seen_keys.add(key)
        raw_passed = r["passed"]
        if not isinstance(raw_passed, bool):
            raise ValueError(f"'passed' must be a strict bool, got {raw_passed!r} for task={task_id!r}")
        by_task.setdefault(task_id, {})[rnd] = raw_passed

    task_ids = list(dict.fromkeys(expected_tasks)) if expected_tasks else list(by_task.keys())
    max_obs_k = max((len(m) for m in by_task.values()), default=0)
    k = int(expected_rounds) if expected_rounds is not None else max(1, max_obs_k)
    expected_n = len(task_ids) * k
    observed_n = len(records)
    missing_n = max(0, expected_n - observed_n)

    passed = sum(1 for r in records if r["passed"] is True)
    rubric = 100.0 * sum(r["rubric_score"] for r in records) / expected_n if expected_n else 0.0
    wall_vals = [float(r["wall_ms"]) / 1000.0 for r in records]
    wall = sum(wall_vals) / observed_n if observed_n else 0.0
    med_wall = statistics.median(wall_vals) if wall_vals else 0.0
    p95_wall = _percentile(wall_vals, 95.0)
    api = sum(float(r["api_ms"]) for r in records) / observed_n / 1000.0 if observed_n else 0.0
    calls = sum(int(r["api_calls"]) for r in records) / observed_n if observed_n else 0.0
    tools = sum(int(r["tool_calls"]) for r in records) / observed_n if observed_n else 0.0

    # Preserve censored usage rather than silently treating missing usage as zero AND never
    # discard known spend from partially-censored failed trials when reporting lower bounds.
    censored_trials = sum(
        1 for r in records if r.get("usage_censored") or r.get("prompt_tokens") is None
    )
    missing_served_trials = sum(
        1 for r in records if r.get("served_model_complete") is False
    )
    partial_or_full_known = [r for r in records if r.get("uncached_input_tokens") is not None]
    known_uncached_total: int | None = (
        sum(int(r["uncached_input_tokens"]) for r in partial_or_full_known)
        if partial_or_full_known
        else None
    )
    known_uncached_per_success_lb: int | None = (
        round(known_uncached_total / passed)
        if (known_uncached_total is not None and passed > 0)
        else None
    )
    known_usage = [r for r in records if not r.get("usage_censored") and r.get("prompt_tokens") is not None]
    kn = len(known_usage)
    if kn > 0:
        pt = sum(int(r["prompt_tokens"]) for r in known_usage)
        cached = sum(int(r.get("cached_tokens") or 0) for r in known_usage)
        uncached = sum(int(r.get("uncached_input_tokens") or 0) for r in known_usage)
        out = sum(int(r["completion_tokens"]) for r in known_usage)
        eff50 = sum(float(r["eff_cost_50_3"]) for r in known_usage) / kn
        eff80 = sum(float(r["eff_cost_80_4"]) for r in known_usage) / kn
        # Only report definitive uncached_per_success when zero trials had censored usage;
        # otherwise withhold definitive cost and expose known_uncached_per_success_lb!
        uncached_per_success = (
            round(uncached / passed) if (censored_trials == 0 and passed > 0) else None
        )
        prompt_tok_avg: int | None = round(pt / kn)
        uncached_tok_avg: int | None = round(uncached / kn)
        cache_pct: float | None = round(100.0 * cached / pt, 1) if pt else 0.0
        out_tok_avg: int | None = round(out / kn)
        eff50_val: int | None = round(eff50)
        eff80_val: int | None = round(eff80)
    else:
        prompt_tok_avg = None
        uncached_tok_avg = None
        cache_pct = None
        out_tok_avg = None
        eff50_val = None
        eff80_val = None
        uncached_per_success = None

    n_tasks = len(task_ids)
    pass_at_k = 0
    pass_pow_k = 0
    for tid in task_ids:
        attempts = by_task.get(tid, {})
        if any(attempts.values()):
            pass_at_k += 1
        # pass^k requires ALL k planned attempts observed and passed (missing attempt == failure!)
        if len(attempts) == k and all(attempts.values()):
            pass_pow_k += 1

    return {
        "n": expected_n,
        "observed_n": observed_n,
        "missing_attempts": missing_n,
        "missing_served_model_trials": missing_served_trials,
        "accounting_complete": (missing_n == 0 and censored_trials == 0 and missing_served_trials == 0),
        "n_tasks": n_tasks,
        "k": k,
        "passed": passed,
        "pass_pct": round(100.0 * passed / expected_n, 1) if expected_n else 0.0,
        "pass_at_k": pass_at_k,
        "pass_pow_k": pass_pow_k,
        "pass_pow_k_pct": round(100.0 * pass_pow_k / n_tasks, 1) if n_tasks else 0.0,
        "rubric_pct": round(rubric, 1),
        "wall_s": round(wall, 2),
        "med_wall_s": round(med_wall, 2),
        "p95_wall_s": round(p95_wall, 2),
        "api_s": round(api, 2),
        "calls": round(calls, 2),
        "tools": round(tools, 2),
        "prompt_tokens": prompt_tok_avg,
        "uncached_tokens": uncached_tok_avg,
        "uncached_per_success": uncached_per_success,
        "known_uncached_total": known_uncached_total,
        "known_uncached_per_success_lb": known_uncached_per_success_lb,
        "cache_pct": cache_pct,
        "output_tokens": out_tok_avg,
        "eff50": eff50_val,
        "eff80": eff80_val,
        "usage_censored_trials": censored_trials,
    }


def paired_bootstrap_ci(
    base_by_task: dict[str, float],
    cand_by_task: dict[str, float],
    *,
    expected_tasks: list[str] | None = None,
    n_boot: int = 2000,
    seed: int = 42,
) -> dict[str, float]:
    """Task-level paired 95% bootstrap confidence interval for `mean(cand - base)`.

    When `expected_tasks` is supplied, requires every expected task to be present in both arms
    so missing tasks cannot silently vanish from the paired distribution.
    """
    if expected_tasks is not None:
        missing_base = [t for t in expected_tasks if t not in base_by_task]
        missing_cand = [t for t in expected_tasks if t not in cand_by_task]
        if missing_base or missing_cand:
            raise ValueError(f"Incomplete paired tasks: missing_base={missing_base} missing_cand={missing_cand}")
        tasks = list(dict.fromkeys(expected_tasks))
    else:
        tasks = sorted(set(base_by_task) & set(cand_by_task))
    if not tasks:
        return {"n_tasks": 0, "delta": 0.0, "ci_low": 0.0, "ci_high": 0.0}
    diffs = [cand_by_task[t] - base_by_task[t] for t in tasks]
    obs = sum(diffs) / len(diffs)
    rng = random.Random(seed)
    n = len(diffs)
    samples: list[float] = []
    for _ in range(n_boot):
        s = sum(diffs[rng.randrange(n)] for _ in range(n)) / n
        samples.append(s)
    samples.sort()
    lo = samples[int(0.025 * len(samples))]
    hi = samples[min(len(samples) - 1, int(0.975 * len(samples)))]
    return {"n_tasks": n, "delta": round(obs, 4), "ci_low": round(lo, 4), "ci_high": round(hi, 4)}


def print_scorecard(
    records: list[dict[str, Any]],
    *,
    expected_tasks: list[str] | None = None,
    expected_rounds: int | None = None,
    expected_arms: list[str] | None = None,
    expected_models: list[str] | None = None,
) -> None:
    models = list(dict.fromkeys((expected_models or []) + [r["model"] for r in records]))
    arms = list(dict.fromkeys((expected_arms or []) + [r["arm"] for r in records]))
    categories = list(dict.fromkeys(r["category"] for r in records))
    task_ids = list(dict.fromkeys(expected_tasks or [r["task"] for r in records]))

    for m in models:
        print(f"\n==================== SCORECARD: {m.upper()} ====================")
        print(
            f"{'Arm':14s} {'Pass':>12s} {'Rubric':>7s} {'Wall':>7s} {'MedW':>6s} {'Calls':>6s} "
            f"{'InTok':>7s} {'Uncach':>7s} {'Cache':>6s} {'Out':>6s} {'Eff50':>7s} {'Eff80':>7s}"
        )
        for arm in arms:
            rows = [r for r in records if r["model"] == m and r["arm"] == arm]
            a = aggregate_arm(rows, expected_tasks=task_ids, expected_rounds=expected_rounds)
            if not a:
                print(f"{arm:14s}  0/{len(task_ids) * (expected_rounds or 1):<2d} (  0%)  [MISSING ALL ATTEMPTS]")
                continue
            pt_s = f"{a['prompt_tokens']:7d}" if a["prompt_tokens"] is not None else f"{'n/a':>7s}"
            un_s = f"{a['uncached_tokens']:7d}" if a["uncached_tokens"] is not None else f"{'n/a':>7s}"
            ca_s = f"{a['cache_pct']:5.1f}%" if a["cache_pct"] is not None else f"{'n/a':>6s}"
            ou_s = f"{a['output_tokens']:6d}" if a["output_tokens"] is not None else f"{'n/a':>6s}"
            e5_s = f"{a['eff50']:7d}" if a["eff50"] is not None else f"{'n/a':>7s}"
            e8_s = f"{a['eff80']:7d}" if a["eff80"] is not None else f"{'n/a':>7s}"
            print(
                f"{arm:14s} {a['passed']:2d}/{a['n']:<2d} ({a['pass_pct']:4.0f}%) "
                f"{a['rubric_pct']:5.1f}% {a['wall_s']:6.2f}s {a['med_wall_s']:5.1f}s {a['calls']:6.2f} "
                f"{pt_s} {un_s} {ca_s} {ou_s} {e5_s} {e8_s}"
            )
            if a["k"] > 1 or a["missing_attempts"] > 0 or a["usage_censored_trials"] > 0:
                print(
                    f"  -> reliability (k={a['k']}, missing={a['missing_attempts']}, censored={a['usage_censored_trials']}): "
                    f"pass@k={a['pass_at_k']}/{a['n_tasks']} ({100.0 * a['pass_at_k'] / a['n_tasks']:.1f}%), "
                    f"pass^k={a['pass_pow_k']}/{a['n_tasks']} ({a['pass_pow_k_pct']:.1f}%), "
                    f"p95={a['p95_wall_s']:.2f}s"
                )

        print("\nBy Category:")
        for cat in categories:
            parts = []
            for arm in arms:
                rows = [r for r in records if r["model"] == m and r["arm"] == arm and r["category"] == cat]
                a = aggregate_arm(rows)
                if a:
                    parts.append(f"{arm}={a['passed']}/{a['n']}({a['rubric_pct']:.0f}%,{a['wall_s']:.1f}s)")
            print(f"  {cat:22s}: " + " | ".join(parts))

        print("\nFull Per-Task Breakdown (all tasks):")
        for tid in task_ids:
            parts = []
            for arm in arms:
                rows = [r for r in records if r["model"] == m and r["arm"] == arm and r["task"] == tid]
                if not rows:
                    continue
                p_cnt = sum(1 for r in rows if r["passed"])
                rub = 100.0 * sum(r["rubric_score"] for r in rows) / len(rows)
                wall = sum(r["wall_ms"] for r in rows) / len(rows) / 1000.0
                calls = sum(r["api_calls"] for r in rows) / len(rows)
                tok_vals = [int(r["prompt_tokens"]) for r in rows if r.get("prompt_tokens") is not None]
                tok_str = f"{sum(tok_vals) / len(tok_vals):6.0f}in" if tok_vals else "   n/ain"
                mark = "PASS" if p_cnt == len(rows) else f"FAIL({p_cnt}/{len(rows)})"
                extra = ""
                if p_cnt < len(rows):
                    fails = [r["detail"] for r in rows if not r["passed"]]
                    extra = f" [{fails[0][:38]}]"
                parts.append(f"{arm}:{mark} {rub:3.0f}% {wall:4.1f}s {calls:4.1f}c {tok_str}{extra}")
            print(f"  {tid:42s} | " + " || ".join(parts))


def _run_task_pair(
    api_key: str,
    upstream_base: str,
    rnd: int,
    m_alias: str,
    model_id: str,
    task: BenchTask,
    arm_order: list[str],
    cook_bin: Path,
    fh_src: Path,
    print_lock: threading.Lock,
    plugins_dir: Path | None = None,
) -> list[dict[str, Any]]:
    """Run all arms for one (round, model, task) back-to-back through a dedicated isolated proxy."""
    proxy = LoggingApiProxy(api_key, upstream_base=upstream_base)
    out_records: list[dict[str, Any]] = []
    try:
        for arm in arm_order:
            ws = Path(tempfile.mkdtemp(prefix=f"hb_{task.id}_"))
            try:
                prompts, verifier = task.setup(ws)
                h_cfg = task.harness_env(ws) if task.harness_env else None
                proxy.reset()
                if arm == "cook":
                    replies, wall_ms, run_err = run_cook(
                        proxy.url,
                        model_id,
                        ws,
                        prompts,
                        cook_bin=cook_bin,
                        plugins_dir=plugins_dir,
                        timeout_s=task.timeout_s,
                        max_steps=task.max_steps,
                        harness_cfg=h_cfg,
                        interrupt_spec=task.interrupt_spec,
                        watch_files=task.watch_files,
                    )
                elif arm == "freehand":
                    replies, wall_ms, run_err = run_freehand(
                        proxy.url,
                        model_id,
                        ws,
                        prompts,
                        freehand_src=fh_src,
                        timeout_s=task.timeout_s,
                        max_steps=task.max_steps,
                        harness_cfg=h_cfg,
                        interrupt_spec=task.interrupt_spec,
                        watch_files=task.watch_files,
                    )
                elif arm == "openclaw":
                    replies, wall_ms, run_err = run_openclaw(
                        proxy.url,
                        model_id,
                        ws,
                        prompts,
                        timeout_s=task.timeout_s,
                        harness_cfg=h_cfg,
                        interrupt_spec=task.interrupt_spec,
                        watch_files=task.watch_files,
                    )
                else:
                    raise ValueError(f"Unknown arm: {arm}")

                calls = proxy.snapshot()
                artifact_passed, checks, artifact_detail = verifier(ws, replies)
                artifact_rubric = rubric_score(checks)
                terminal_outcome = classify_terminal_outcome(run_err)
                passed = bool(artifact_passed) and (run_err is None)
                detail = f"run_err={run_err} | {artifact_detail}" if run_err else artifact_detail
                rscore = artifact_rubric if run_err is None else 0.0
                stats = summarize_calls(calls, wall_ms)
                wmeta_path = ws.parent / f".worker_meta_{ws.name}.json"
                wmeta = {}
                if wmeta_path.is_file():
                    try:
                        wmeta = json.loads(wmeta_path.read_text(encoding="utf-8"))
                    except Exception:
                        pass
                rec: dict[str, Any] = {
                    "round": rnd,
                    "model": m_alias,
                    "task": task.id,
                    "verifier_version": task.verifier_version,
                    "split": task.split,
                    "category": task.category,
                    "arm": arm,
                    "passed": passed,
                    "artifact_passed": bool(artifact_passed),
                    "artifact_rubric_score": round(artifact_rubric, 4),
                    "terminal_outcome": terminal_outcome,
                    "infra_error": run_err,
                    "accounting_complete": (not stats["usage_censored"] and bool(stats["served_model_complete"])),
                    "rubric_score": round(rscore, 4),
                    "checks": checks,
                    "detail": detail,
                    "artifact_detail": artifact_detail,
                    "workers_used": wmeta.get("workers", []),
                    **stats,
                }
                if not passed:
                    rec["failure_tool_trace"] = [
                        {"step": idx + 1, "tools": c["tools"], "err": c["error"]}
                        for idx, c in enumerate(calls)
                    ]
                    rec["failure_replies"] = [r[:500] for r in replies]
                out_records.append(rec)
                mark = "PASS" if passed else "FAIL"
                with print_lock:
                    in_s = f"{stats['prompt_tokens']:6d}" if stats["prompt_tokens"] is not None else "   n/a"
                    ca_s = f"{stats['cache_hit_pct']:4.1f}%" if stats["cache_hit_pct"] is not None else " n/a "
                    ou_s = f"{stats['completion_tokens']:4d}" if stats["completion_tokens"] is not None else " n/a"
                    print(
                        f"[r{rnd} {m_alias:8s} {task.id:40s} {arm:8s}] {mark} "
                        f"rub={100*rscore:3.0f}% wall={stats['wall_ms']:6.0f}ms "
                        f"calls={stats['api_calls']:2d} in={in_s} "
                        f"cache={ca_s} out={ou_s} "
                        f"| {detail[:50]}",
                        flush=True,
                    )
            finally:
                _cleanup_workspace_artifacts(ws)
    finally:
        proxy.stop()
    return out_records


def main() -> int:
    ap = argparse.ArgumentParser(description="Harness-agnostic coding & agentic eval benchmark")
    ap.add_argument("--self-check", action="store_true", help="Run $0 verifier sanity check on selected tasks")
    ap.add_argument(
        "--models",
        default="deepseek-direct",
        help="Comma-separated model aliases (deepseek-direct,deepseek,kimi,kimi-direct,glm,mimo,grok) or full IDs",
    )
    ap.add_argument("--arms", default="cook,freehand", help="Comma-separated arms: cook,freehand,openclaw")
    ap.add_argument("--split", choices=["all", "dev", "holdout"], default="all", help="Task split filter")
    ap.add_argument("--tasks", default="", help="Comma-separated task IDs (overrides --split)")
    ap.add_argument("--categories", default="", help="Filter by category")
    ap.add_argument("--rounds", type=int, default=1, help="Number of rounds per task (alternates arm order)")
    ap.add_argument("--concurrency", type=int, default=1, help="Parallel task pairs (isolated proxy per worker)")
    ap.add_argument("--cook-bin", default=str(DEFAULT_COOK_BIN))
    ap.add_argument("--plugins-dir", default="", help="Optional plugins dir paired with --cook-bin")
    ap.add_argument("--freehand-src", default=str(DEFAULT_FREEHAND_SRC))
    ap.add_argument("--out", default="", help="Write full JSON results to this path")
    ap.add_argument("--compare", nargs=2, metavar=("BASE", "CAND"), help="Print scorecards for two saved JSON runs")
    args = ap.parse_args()

    if args.compare:
        for label, path in [("BASELINE", args.compare[0]), ("CANDIDATE", args.compare[1])]:
            print(f"\n### {label}: {path}")
            recs, manifest = load_run_artifact(Path(path))
            if manifest:
                print_scorecard(
                    recs,
                    expected_tasks=manifest.get("expected_tasks"),
                    expected_rounds=manifest.get("expected_rounds"),
                )
            else:
                print("  [WARNING] Legacy unmanifested record list; missing attempts cannot be verified against planned grid.")
                print_scorecard(recs)
        return 0

    selected = list(ALL_TASKS)
    if args.tasks:
        wanted = [t.strip() for t in args.tasks.split(",") if t.strip()]
        selected = [TASK_BY_ID[t] for t in wanted]
    else:
        if args.split != "all":
            selected = [t for t in selected if t.split == args.split]
        if args.categories:
            cats = {c.strip() for c in args.categories.split(",") if c.strip()}
            selected = [t for t in selected if t.category in cats]

    if args.self_check:
        return run_self_check(selected)

    models = [m.strip() for m in args.models.split(",") if m.strip()]
    arms = [a.strip() for a in args.arms.split(",") if a.strip()]
    cook_bin = Path(args.cook_bin)
    plugins_dir = Path(args.plugins_dir).resolve() if args.plugins_dir else None
    fh_src = Path(args.freehand_src)
    expected_task_ids = [t.id for t in selected]
    model_specs = {m: resolve_model_spec(m) for m in models}
    print_lock = threading.Lock()

    jobs: list[tuple[int, str, str, BenchTask, list[str]]] = []
    for rnd in range(1, args.rounds + 1):
        # Rotate across all permutations of `arms` to cancel route/cache-order bias.
        arm_order = arm_order_for_round(arms, rnd)
        for m_alias in models:
            model_id = model_specs[m_alias][0]
            for task in selected:
                jobs.append((rnd, m_alias, model_id, task, arm_order))

    manifest = None
    if args.out:
        manifest = build_run_manifest(
            expected_tasks=expected_task_ids,
            expected_rounds=args.rounds,
            arms=arms,
            models=models,
            model_specs=model_specs,
            cook_bin=cook_bin,
            plugins_dir=plugins_dir,
        )
        # Persist planned grid BEFORE execution so mid-run crashes never lose denominators.
        Path(args.out).write_text(
            json.dumps({"schema_version": "2.0", "status": "running", "manifest": manifest, "records": []}, indent=2),
            encoding="utf-8",
        )

    records: list[dict[str, Any]] = []
    if args.concurrency <= 1:
        for rnd, m_alias, model_id, task, arm_order in jobs:
            _, api_key, upstream_base = model_specs[m_alias]
            records.extend(
                _run_task_pair(
                    api_key, upstream_base, rnd, m_alias, model_id, task, arm_order, cook_bin, fh_src, print_lock, plugins_dir
                )
            )
    else:
        ordered: list[list[dict[str, Any]] | None] = [None] * len(jobs)
        with concurrent.futures.ThreadPoolExecutor(max_workers=args.concurrency) as pool:
            futs = {
                pool.submit(
                    _run_task_pair,
                    model_specs[m_alias][1],
                    model_specs[m_alias][2],
                    rnd,
                    m_alias,
                    model_id,
                    task,
                    arm_order,
                    cook_bin,
                    fh_src,
                    print_lock,
                    plugins_dir,
                ): idx
                for idx, (rnd, m_alias, model_id, task, arm_order) in enumerate(jobs)
            }
            for fut in concurrent.futures.as_completed(futs):
                ordered[futs[fut]] = fut.result()
        for chunk in ordered:
            if chunk:
                records.extend(chunk)

    print_scorecard(
        records,
        expected_tasks=expected_task_ids,
        expected_rounds=args.rounds,
        expected_arms=arms,
        expected_models=models,
    )
    if args.out and manifest is not None:
        payload = {"schema_version": "2.0", "status": "completed", "manifest": manifest, "records": records}
        Path(args.out).write_text(json.dumps(payload, indent=2), encoding="utf-8")
        print(f"\nSaved manifested results to {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
