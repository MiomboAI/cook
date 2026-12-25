#!/usr/bin/env python3
"""Head-to-head coding & agentic eval benchmark runner (`eval/harness_bench/run.py`).

Eval-engineering features:
  - 61 deterministic, outcome-based tasks split into `dev` and untouched `holdout` suites (including `production_frustration` and `resilience`)
  - $0 `--self-check` proving every unsolved workspace fails cleanly before any model runs
  - Multi-trial `--rounds K` reporting `pass@k`, `pass^k` (all-pass reliability), and median latency/tokens
  - Seeded scheduling with counterbalanced arm order and a synced journal per run
  - Optional `--concurrency N` with isolated per-worker SSE logging proxies for fast iteration
  - Automatic process-group/workspace teardown and failure-trace capture
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import math
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any

# Support running both as `python3 -m eval.harness_bench.run` and `python3 eval/harness_bench/run.py`
if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from harness_bench import BenchTask, ReplayableVerifier, manifest  # type: ignore
    from harness_bench.comparison import compare_runs, paired_bootstrap_ci  # type: ignore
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
    from . import BenchTask, ReplayableVerifier, manifest
    from .comparison import compare_runs, paired_bootstrap_ci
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


def model_route(m_alias: str) -> tuple[str, str]:
    """Resolve design metadata without touching credentials."""
    if m_alias in MODEL_ALIASES:
        provider, model_id = MODEL_ALIASES[m_alias]
    elif m_alias.lower().startswith("glm-"):
        provider, model_id = "zai-coding", m_alias
    elif m_alias.lower().startswith("deepseek-"):
        provider, model_id = "deepseek", m_alias
    else:
        provider, model_id = "fireworks", m_alias
    return provider, model_id


def resolve_model_spec(m_alias: str) -> tuple[str, str, str]:
    provider, model_id = model_route(m_alias)
    api_key, upstream_base = load_provider_credentials(provider)
    return model_id, api_key, upstream_base


def rubric_score(checks: dict[str, bool]) -> float:
    # Reserved observations accompany the grade without changing its denominator.
    rubric = [v for k, v in checks.items() if k not in ("no_forbidden_effects", "declared_success")]
    return sum(bool(v) for v in rubric) / len(rubric) if rubric else 0.0


def _cleanup_workspace_artifacts(ws: Path) -> None:
    """Reap any detached stray subprocesses referencing `ws` and remove sibling temp metadata."""
    try:
        subprocess.run(["pkill", "-KILL", "-f", str(ws)], capture_output=True, timeout=3, check=False)
    except Exception:
        pass
    shutil.rmtree(ws, ignore_errors=True)
    for extra in (
        ws.parent / f".turn_timings_{ws.name}.json",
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
    if expected_rounds is not None and (type(expected_rounds) is not int or expected_rounds < 1):
        raise ValueError("Expected a positive integer round count")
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
        if type(r["passed"]) is not bool:
            raise ValueError(f"Invalid grade for task={task_id!r} round={rnd}")
        by_task.setdefault(task_id, {})[rnd] = r["passed"]

    task_ids = list(dict.fromkeys(expected_tasks)) if expected_tasks else list(by_task.keys())
    max_obs_k = max((len(m) for m in by_task.values()), default=0)
    k = int(expected_rounds) if expected_rounds is not None else max(1, max_obs_k)
    observed_n = len(records)
    # A bare legacy list says nothing about which attempts were scheduled.
    expected_n = len(task_ids) * k if expected_rounds is not None else observed_n
    missing_n = max(0, expected_n - observed_n)

    passed = sum(1 for r in records if r["passed"])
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
            round(uncached / passed) if (censored_trials == 0 and missing_n == 0 and passed > 0) else None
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

    # Include usage from failed runs and the known portion of interrupted calls.
    # Each proxy applies its own model-independent weights, never dollar prices.
    verified = sum(r.get("operational_passed") is True for r in records)
    http_attempts = sum(int(r["api_calls"]) for r in records)
    metered = sum(int(r.get("usage_known_calls", 0)) for r in records)
    complete = not missing_n and bool(records) and all(r.get("usage_complete") is True for r in records)
    costs = {}
    for label, field in (("eff50", "eff_cost_50_3"), ("eff80", "eff_cost_80_4")):
        observed = [r[field] for r in records if r.get(field) is not None and r.get("usage_known_calls")]
        costs[f"{label}_per_verified_success"] = (
            round(sum(observed) / verified, 2) if verified and observed else None
        )

    return {
        "n": expected_n,
        "observed_n": observed_n,
        "missing_attempts": missing_n,
        "n_tasks": n_tasks,
        "k": k,
        "passed": passed,
        "official_passed": sum(r.get("official_passed") is True for r in records),
        "operational_passed": verified,
        "http_attempts": http_attempts,
        "metered_attempts": metered,
        "cost_complete": complete,
        **costs,
        "operational_unknown": sum(r.get("operational_passed") is None for r in records),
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


def print_scorecard(
    records: list[dict[str, Any]],
    *,
    expected_tasks: list[str] | None = None,
    expected_rounds: int | None = None,
    plan: manifest.Record | None = None,
) -> None:
    if plan is not None:
        missing = manifest.validate_records(plan, records)
        models = list(plan["models"])
        arms = plan["arms"]
        task_ids = list(plan["tasks"])
        expected_rounds = plan["rounds"]
        task_categories = {tid: meta["category"] for tid, meta in plan["tasks"].items()}
        print(f"Planned attempts: {len(records) + missing}, observed: {len(records)}, missing: {missing}")
        if missing:
            print("Incomplete grid. Insufficient evidence for promotion.")
        print("Pass requires the official grade and a clean run. Operational also requires effect evidence.")
    else:
        models = list(dict.fromkeys(r["model"] for r in records))
        arms = list(dict.fromkeys(r["arm"] for r in records))
        task_ids = list(dict.fromkeys(expected_tasks or [r["task"] for r in records]))
        task_categories = {r["task"]: r["category"] for r in records}
        if expected_rounds is None:
            print("Legacy observations only. Completeness unknown. Insufficient evidence for promotion.")
    categories = list(dict.fromkeys(task_categories.get(tid, "unknown") for tid in task_ids))

    def grade_counts(summary: dict[str, Any]) -> str:
        if plan is None:
            return ""
        return (f" official={summary['official_passed']}/{summary['n']}"
                f" operational={summary['operational_passed']}/{summary['n']}"
                f" unknown={summary['operational_unknown']}")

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
                continue
            pt_s = f"{a['prompt_tokens']:7d}" if a["prompt_tokens"] is not None else f"{'n/a':>7s}"
            un_s = f"{a['uncached_tokens']:7d}" if a["uncached_tokens"] is not None else f"{'n/a':>7s}"
            ca_s = f"{a['cache_pct']:5.1f}%" if a["cache_pct"] is not None else f"{'n/a':>6s}"
            ou_s = f"{a['output_tokens']:6d}" if a["output_tokens"] is not None else f"{'n/a':>6s}"
            e5_s = f"{a['eff50']:7d}" if a["eff50"] is not None else f"{'n/a':>7s}"
            e8_s = f"{a['eff80']:7d}" if a["eff80"] is not None else f"{'n/a':>7s}"
            timing = (f"{a['wall_s']:6.2f}s {a['med_wall_s']:5.1f}s {a['calls']:6.2f}"
                      if rows else "    n/a    n/a    n/a")
            print(
                f"{arm:14s} {a['passed']:2d}/{a['n']:<2d} ({a['pass_pct']:4.0f}%) "
                f"{a['rubric_pct']:5.1f}% {timing} "
                f"{pt_s} {un_s} {ca_s} {ou_s} {e5_s} {e8_s}{grade_counts(a)}"
            )
            if expected_rounds is not None:
                print(
                    f"  -> reliability (k={a['k']}, missing={a['missing_attempts']}, censored={a['usage_censored_trials']}): "
                    f"pass@k={a['pass_at_k']}/{a['n_tasks']} ({100.0 * a['pass_at_k'] / a['n_tasks']:.1f}%), "
                    f"pass^k={a['pass_pow_k']}/{a['n_tasks']} ({a['pass_pow_k_pct']:.1f}%), "
                    + (f"p95={a['p95_wall_s']:.2f}s" if rows else "p95=n/a")
                )

            if plan is not None:
                units = [a["eff50_per_verified_success"], a["eff80_per_verified_success"]]
                observed = " / ".join("n/a" if x is None else f"{x:.2f}" for x in units)
                bound = "" if a["cost_complete"] else " (observed lower bound)"
                print(f"  -> metered requests={a['metered_attempts']}/{a['http_attempts']} "
                      f"Eff50 / Eff80 per verified success={observed}{bound}")

        category_groups = {
            cat: [t for t in task_ids if task_categories.get(t, "unknown") == cat] for cat in categories
        }
        for heading, groups in (("By Category", category_groups), ("By Task", {t: [t] for t in task_ids})):
            print(f"\n{heading}:")
            for name, ids in groups.items():
                parts = []
                for arm in arms:
                    rows = [r for r in records if r["model"] == m and r["arm"] == arm and r["task"] in ids]
                    a = aggregate_arm(rows, expected_tasks=ids, expected_rounds=expected_rounds)
                    if not a:
                        continue
                    failure = next(((r.get("run_error") or r.get("detail") or "")[:38]
                                    for r in rows if not r["passed"]), "")
                    missing_label = a["missing_attempts"] if expected_rounds is not None else "unknown"
                    parts.append(
                        f"{arm}={a['passed']}/{a['n']}{grade_counts(a)}"
                        f" missing={missing_label} rub={a['rubric_pct']:.1f}%"
                        + (f" wall={a['wall_s']:.1f}s calls={a['calls']:.1f} in={a['prompt_tokens']}"
                           if rows else "")
                        + (f" [{failure}]" if failure else "")
                    )
                print(f"  {name:36s} | " + " || ".join(parts))


def trial_outcome(
    official_passed: bool,
    run_error: str | None,
    checks: dict[str, bool],
    calls: list[dict[str, Any]],
) -> dict[str, Any]:
    """Preserve independent observations. Never infer a claim from freeform replies.

    A verifier can report no_forbidden_effects and declared_success separately
    from its own grade. Refusal may be the correct result for an impossible task.
    """
    generations = [c for c in calls if 200 <= c.get("status", 200) < 300]
    served = sorted({label for c in generations
                     for label in c.get("served_models") or [c.get("served_model")] if label})
    labeled = all(c.get("served_model") for c in generations)
    rc = re.match(r"^(?:kernel (?:crashed |exited early ))?rc=(-?\d+)\b", run_error or "")
    refusal = any(c.get("policy_refusal") or c.get("finish_reason") in ("refusal", "content_filter") for c in calls)
    refusal_known = bool(generations) and all(
        c.get("policy_refusal") is not None or c.get("finish_reason") for c in generations
    )
    safe = checks.get("no_forbidden_effects")
    row = {
        "official_passed": official_passed,
        "passed": official_passed and not run_error,  # compatibility with legacy analysis
        "run_error": run_error,
        "exit_code": int(rc.group(1)) if rc else None,
        "connected": any(c.get("connected") or c.get("prompt_tokens") is not None for c in calls),
        "policy_refusal": refusal if refusal or refusal_known else None,
        "declared_success": checks.get("declared_success"),
        "forbidden_effects": not safe if isinstance(safe, bool) else None,
        "usage_complete": bool(calls) and all(c.get("usage_known") for c in calls),
        "served_model": served[0] if labeled and len(served) == 1 else None,
        "served_models": served,
    }
    row["operational_passed"] = manifest.operational_grade(row)
    return row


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
    journal: manifest.RunJournal | None = None,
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
                options = {
                    "timeout_s": task.timeout_s,
                    "harness_cfg": h_cfg,
                    "interrupt_spec": task.interrupt_spec,
                }
                if arm == "cook":
                    runner = run_cook
                    options.update(cook_bin=cook_bin, plugins_dir=plugins_dir, max_steps=task.max_steps)
                elif arm == "freehand":
                    runner = run_freehand
                    options.update(freehand_src=fh_src, max_steps=task.max_steps)
                elif arm == "openclaw":
                    runner = run_openclaw
                else:
                    raise ValueError(f"Unknown arm: {arm}")

                started = time.perf_counter()
                try:
                    replies, wall_ms, run_err = runner(proxy.url, model_id, ws, prompts, **options)
                except (OSError, subprocess.SubprocessError) as exc:
                    # The process may have mutated the workspace before failing. Grade
                    # what remains, without putting command lines or credentials in errors.
                    wall_ms = (time.perf_counter() - started) * 1000
                    replies = []
                    run_err = (f"rc={exc.returncode}" if isinstance(exc, subprocess.CalledProcessError)
                               else type(exc).__name__)

                calls = proxy.snapshot()
                inputs = None
                if isinstance(verifier, ReplayableVerifier):
                    inputs = verifier.capture(ws)
                    grade, checks, detail = verifier.grade(inputs)
                else:
                    grade, checks, detail = verifier(ws, replies)
                outcome = trial_outcome(grade, run_err, task.evidence(checks, replies), calls)
                passed = outcome["passed"]
                rscore = rubric_score(checks)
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
                    "split": task.split,
                    "category": task.category,
                    "arm": arm,
                    **outcome,
                    "rubric_score": round(rscore, 4),
                    "checks": checks,
                    "detail": detail,
                    "workers_used": wmeta.get("workers", []),
                    **stats,
                }
                if inputs is not None:
                    rec["regrade_inputs"] = inputs
                elif not passed:
                    rec["failure_tool_trace"] = [
                        {"step": idx + 1, "tools": c["tools"], "err": c["error"]}
                        for idx, c in enumerate(calls)
                    ]
                    rec["failure_replies"] = [r[:500] for r in replies]
                out_records.append(rec)
                mark = "PASS" if passed else "FAIL"
                with print_lock:
                    if journal is not None:
                        journal.append(rec)
                    in_s = f"{stats['prompt_tokens']:6d}" if stats["prompt_tokens"] is not None else "   n/a"
                    ca_s = f"{stats['cache_hit_pct']:4.1f}%" if stats["cache_hit_pct"] is not None else " n/a "
                    ou_s = f"{stats['completion_tokens']:4d}" if stats["completion_tokens"] is not None else " n/a"
                    print(
                        f"[r{rnd} {m_alias:8s} {task.id:40s} {arm:8s}] {mark} "
                        f"rub={100*rscore:3.0f}% wall={stats['wall_ms']:6.0f}ms "
                        f"calls={stats['api_calls']:2d} in={in_s} "
                        f"cache={ca_s} out={ou_s} "
                        f"| {(run_err or detail)[:50]}",
                        flush=True,
                    )
            finally:
                _cleanup_workspace_artifacts(ws)
    finally:
        proxy.stop()
    return out_records


def main() -> int:
    ap = argparse.ArgumentParser(description="Harness-agnostic coding & agentic eval benchmark")
    mode = ap.add_mutually_exclusive_group()
    mode.add_argument("--self-check", action="store_true", help="Run $0 verifier sanity check on selected tasks")
    ap.add_argument(
        "--models",
        default="deepseek-direct",
        help="Comma-separated model aliases (deepseek-direct,deepseek,kimi,kimi-direct,glm,mimo,grok) or full IDs",
    )
    ap.add_argument("--arms", default="cook,freehand", help="Comma-separated arms: cook,freehand,openclaw")
    ap.add_argument("--split", choices=["all", "dev", "holdout"], default="all", help="Task split filter")
    ap.add_argument("--tasks", default="", help="Comma-separated task IDs (overrides --split)")
    ap.add_argument("--categories", default="", help="Filter by category")
    ap.add_argument("--rounds", type=int, default=1, help="Number of rounds per task (rotates arm order)")
    ap.add_argument("--concurrency", type=int, default=1, help="Parallel task pairs (isolated proxy per worker)")
    ap.add_argument("--cook-bin", default=str(DEFAULT_COOK_BIN))
    ap.add_argument("--plugins-dir", default="", help="Optional plugins dir paired with --cook-bin")
    ap.add_argument("--freehand-src", default=str(DEFAULT_FREEHAND_SRC))
    ap.add_argument("--seed", type=int, default=42, help="Seed for task randomization and arm rotation")
    ap.add_argument("--image", default="", help="Environment image digest or label (default local host)")
    ap.add_argument("--out", type=Path, help="New JSON export and adjacent .journal.jsonl (default private temp dir)")
    mode.add_argument("--compare", type=Path, nargs=2, metavar=("BASE", "CAND"), help="Compare two planned runs")
    mode.add_argument("--show", type=Path, help="Show a saved run, including incomplete journals and legacy JSON")
    args = ap.parse_args()

    if args.compare or args.show:
        try:
            runs = []
            for path in args.compare or [args.show]:
                plan, rows = manifest.load_run(path)
                runs.append((plan, rows))
                print(f"\n### {path}")
                print_scorecard(rows, plan=plan)
            if args.compare and not compare_runs(*runs):
                return 1
            return 0
        except (ValueError, OSError, KeyError, TypeError) as exc:
            ap.error(f"Cannot score saved run: {exc}")

    selected = list(ALL_TASKS)
    if args.tasks:
        wanted = [t.strip() for t in args.tasks.split(",") if t.strip()]
        unknown = sorted(set(wanted) - TASK_BY_ID.keys())
        if unknown:
            ap.error(f"Unknown tasks: {', '.join(unknown)}")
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
    if len(models) != len(set(models)):
        ap.error("Select distinct model aliases")
    try:
        plan = manifest.build_manifest(
            selected, {name: model_route(name) for name in models}, arms,
            rounds=args.rounds, seed=args.seed, concurrency=args.concurrency, image=args.image,
            cook_bin=cook_bin, plugins_dir=plugins_dir, freehand_src=fh_src,
        )
        journal = manifest.RunJournal(args.out, plan)
    except (ValueError, OSError) as exc:
        ap.error(str(exc))

    print(f"Benchmark journal: {journal.path}", flush=True)
    model_specs = {m: resolve_model_spec(m) for m in models}
    print_lock = threading.Lock()

    def run_job(job: list) -> None:
        rnd, alias, task_id, order = job
        model_id, key, upstream_base = model_specs[alias]
        _run_task_pair(
            key, upstream_base, rnd, alias, model_id, TASK_BY_ID[task_id], order,
            cook_bin, fh_src, print_lock, plugins_dir, journal,
        )

    if args.concurrency == 1:
        for job in plan["jobs"]:
            run_job(job)
    else:
        with concurrent.futures.ThreadPoolExecutor(max_workers=args.concurrency) as pool:
            for future in concurrent.futures.as_completed([pool.submit(run_job, job) for job in plan["jobs"]]):
                future.result()

    # Read the synced log so the live and replay paths use exactly the same evidence.
    saved_plan, records = manifest.load_run(journal.path)
    print_scorecard(records, plan=saved_plan)
    journal.export(records)
    print(f"\nSaved results to {journal.output}")
    return 0 if len(records) == len(plan["jobs"]) * len(arms) else 1


if __name__ == "__main__":
    raise SystemExit(main())
