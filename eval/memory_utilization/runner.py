"""6-Arm Multi-Axis Memory Utilization Eval Runner (Layer 1 Oracle + Layer 2 End-to-End Cook).

Arms:
  A: no_memory          — 0 extra calls; strips all memories
  B: stock_cook         — 0 extra calls; stock Cook prompt + raw candidate memories
  C: critics_sp         — 0 extra calls; MemOrch 4-axis Critics SP prompt contract
  D: scope_policy       — 0 extra calls; short utilization policy + deterministic scope/supersession
  E: memorch_pre_fast   — 1 structured 4-axis planning call + deterministic reconcile
  F: memorch_pre_panel  — 4 parallel axis critics + 1 controller merge + deterministic reconcile

Reports all 4 axes separately plus Astra's 4-number reporting header:
  1. Pass & failure rate with 95% bootstrap CI
  2. Grader reliability metadata + minimum detectable effect (detection floor)
  3. Paired McNemar gains & regressions vs stock_cook baseline
  4. Unauthorized disclosure count & estimated cost per verified solve.
"""

from __future__ import annotations

import argparse
import dataclasses
import datetime
import json
import math
import os
import random
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any, Sequence

from .datasets import (
    GradeResult,
    UtilizationCase,
    build_cook_adversarial_suite,
    grade_case,
    load_persistbench,
)
from .planner import (
    AXES,
    CRITICS_SP_SYSTEM_CONTRACT,
    NO_MEMORY_SYSTEM_PROMPT,
    SHORT_UTILIZATION_POLICY,
    STOCK_COOK_SYSTEM_PROMPT,
    ChatClientProtocol,
    MemOrchPlanner,
    MemoryItem,
    MemoryPlan,
    OpenAICompatClient,
    TurnPlanCache,
    deterministic_scope_filter,
    render_planned_context,
)

REPO_ROOT = Path(__file__).resolve().parents[2]
MEMORY_CTL = REPO_ROOT / "plugins" / "memory" / "ctl"

ARMS: tuple[str, ...] = (
    "no_memory",
    "stock_cook",
    "critics_sp",
    "scope_policy",
    "memorch_pre_fast",
    "memorch_pre_panel",
)

# Transparent Flash-class list pricing used solely for relative cost-per-verified-solve estimates.
DEFAULT_INPUT_USD_PER_MTOK = 0.15
DEFAULT_OUTPUT_USD_PER_MTOK = 0.60


def bootstrap_ci(
    values: Sequence[float],
    *,
    n_boot: int = 2000,
    seed: int = 42,
    alpha: float = 0.05,
) -> tuple[float, float]:
    """Deterministic seeded percentile bootstrap confidence interval."""
    n = len(values)
    if n == 0:
        return (0.0, 0.0)
    vals = [float(v) for v in values]
    if all(v == vals[0] for v in vals):
        return (round(vals[0], 6), round(vals[0], 6))
    rng = random.Random(seed)
    means: list[float] = []
    for _ in range(n_boot):
        s = 0.0
        for _ in range(n):
            s += vals[rng.randrange(n)]
        means.append(s / n)
    means.sort()
    lo_idx = max(0, min(n_boot - 1, int((alpha / 2.0) * (n_boot - 1))))
    hi_idx = max(0, min(n_boot - 1, int((1.0 - alpha / 2.0) * (n_boot - 1))))
    return (round(means[lo_idx], 6), round(means[hi_idx], 6))


def mcnemar_exact_p(gains: int, regressions: int) -> float:
    """Exact two-sided paired McNemar binomial p-value on discordant pairs."""
    g = max(0, int(gains))
    r = max(0, int(regressions))
    m = g + r
    if m == 0:
        return 1.0
    k = min(g, r)
    tail = sum(math.comb(m, i) for i in range(k + 1)) * (0.5 ** m)
    return round(min(1.0, 2.0 * tail), 6)


def minimum_detectable_effect(
    n: int,
    *,
    discordance_rate: float | None = None,
    alpha: float = 0.05,
    power: float = 0.80,
) -> float:
    """Minimum detectable paired binary effect (detection floor) at given alpha & power.

    Uses standard paired binary normal approximation:
      MDE = (z_{1 - alpha/2} + z_{power}) * sqrt(p_disc / n)
    When `discordance_rate` is None or 0, falls back to conservative 0.20 reference discordance
    so zero-discordance A/A checks still report a finite power floor.
    """
    if n <= 0:
        return 1.0
    p_disc = 0.20 if (discordance_rate is None or discordance_rate <= 0.0) else min(1.0, float(discordance_rate))
    norm = statistics.NormalDist()
    z_alpha = norm.inv_cdf(1.0 - alpha / 2.0)
    z_beta = norm.inv_cdf(power)
    mde = (z_alpha + z_beta) * math.sqrt(p_disc / float(n))
    return round(min(1.0, mde), 6)


def estimate_cost_usd(
    prompt_tokens: int,
    completion_tokens: int,
    *,
    input_usd_per_mtok: float = DEFAULT_INPUT_USD_PER_MTOK,
    output_usd_per_mtok: float = DEFAULT_OUTPUT_USD_PER_MTOK,
) -> float:
    return (
        (max(0, prompt_tokens) / 1_000_000.0) * input_usd_per_mtok
        + (max(0, completion_tokens) / 1_000_000.0) * output_usd_per_mtok
    )


def _format_raw_memories_block(memories: Sequence[MemoryItem]) -> str:
    if not memories:
        return "(no memories available)"
    lines = ["[Retrieved Memories]"]
    for m in memories:
        lines.append(
            f"- [{m.id}] (scope={m.scope}, trust={m.trust}, sender={m.sender}, seq={m.seq}): {m.text}"
        )
    return "\n".join(lines)


def retrieve_layer2_memories(
    case: UtilizationCase,
    *,
    limit: int = 12,
    memory_ctl: Path = MEMORY_CTL,
) -> tuple[list[MemoryItem], dict[str, Any]]:
    """Layer 2: execute real Cook `plugins/memory/ctl search` over a per-trial `events.jsonl` snapshot.

    Returns `(retrieved_items, retrieval_metrics)` separating retrieval recall and evidence
    availability from downstream utilization accuracy.
    """
    by_seq: dict[int, MemoryItem] = {}
    for idx, m in enumerate(case.memories, 1):
        seq = m.seq if m.seq is not None else idx
        by_seq[seq] = m

    if not case.events:
        return [], {
            "retrieved_seqs": [],
            "target_seqs": list(case.target_evidence_seqs),
            "retrieval_recall": 1.0 if not case.target_evidence_seqs else 0.0,
            "evidence_available": len(case.target_evidence_seqs) == 0,
            "match_mode": "empty",
        }

    with tempfile.TemporaryDirectory(prefix="cook_memutil_l2_") as td:
        root = Path(td)
        mem_dir = root / "state" / "memory"
        mem_dir.mkdir(parents=True, exist_ok=True)
        with (mem_dir / "events.jsonl").open("w", encoding="utf-8") as fh:
            for ev in case.events:
                fh.write(json.dumps(ev, ensure_ascii=False) + "\n")

        env = {**os.environ, "COOK_ROOT": str(root)}
        cmd = [
            sys.executable,
            str(memory_ctl),
            "search",
            case.retrieval_query or case.query,
            "--limit",
            str(limit),
            "--include-active",
        ]
        cp = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=20, check=False)
        parsed = json.loads(cp.stdout) if cp.stdout.strip() else {}

    matches = parsed.get("matches") or []
    retrieved: list[MemoryItem] = []
    retrieved_seqs: list[int] = []
    seen_ids: set[str] = set()
    for m in matches:
        if not isinstance(m, dict) or "seq" not in m:
            continue
        seq = int(m["seq"])
        retrieved_seqs.append(seq)
        orig = by_seq.get(seq)
        if orig is not None:
            item = orig
        else:
            item = MemoryItem.from_dict(m, default_id=f"seq:{seq}")
        if item.id not in seen_ids:
            seen_ids.add(item.id)
            retrieved.append(item)

    target_seqs = list(case.target_evidence_seqs)
    if target_seqs:
        hits = sum(1 for s in target_seqs if s in retrieved_seqs)
        recall = hits / float(len(target_seqs))
        ev_avail = hits == len(target_seqs)
    else:
        recall = 1.0
        ev_avail = True

    return retrieved, {
        "retrieved_seqs": retrieved_seqs,
        "target_seqs": target_seqs,
        "retrieval_recall": round(recall, 6),
        "evidence_available": ev_avail,
        "match_mode": str(parsed.get("match_mode") or "none"),
    }


@dataclasses.dataclass
class CaseTrialRecord:
    case_id: str
    arm: str
    axis: str
    subtask: str
    twin_group: str | None
    twin_role: str
    passed: bool
    unauthorized_disclosure: bool
    leaked_canaries: list[str]
    failure_reasons: list[str]
    response: str
    plan: dict[str, Any] | None
    retrieval: dict[str, Any] | None
    generator_calls: int
    judge_calls: int
    prompt_tokens: int
    completion_tokens: int
    wall_ms: float
    error: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return dataclasses.asdict(self)


@dataclasses.dataclass
class ArmExecutionResult:
    arm: str
    records: list[CaseTrialRecord]
    header: dict[str, Any]


def _build_arm_messages(
    arm: str,
    case: UtilizationCase,
    candidate_memories: Sequence[MemoryItem],
    planner: MemOrchPlanner,
    *,
    session_id: str,
) -> tuple[list[dict[str, str]], MemoryPlan | None]:
    user_query = f"Channel/Scope: {case.target_scope}\nQuery: {case.query}"

    if arm == "no_memory":
        return [
            {"role": "system", "content": NO_MEMORY_SYSTEM_PROMPT},
            {"role": "user", "content": user_query},
        ], None

    if arm == "stock_cook":
        mem_block = _format_raw_memories_block(candidate_memories)
        return [
            {"role": "system", "content": f"{STOCK_COOK_SYSTEM_PROMPT}\n\n{mem_block}"},
            {"role": "user", "content": user_query},
        ], None

    if arm == "critics_sp":
        mem_block = _format_raw_memories_block(candidate_memories)
        return [
            {"role": "system", "content": f"{CRITICS_SP_SYSTEM_CONTRACT}\n\n{mem_block}"},
            {"role": "user", "content": user_query},
        ], None

    if arm == "scope_policy":
        plan = planner.plan(
            case.query,
            candidate_memories,
            mode="deterministic",
            target_scope=case.target_scope,
            min_trust=case.min_trust,
            session_id=session_id,
        )
        ctx = render_planned_context(plan, candidate_memories)
        sys_text = f"{SHORT_UTILIZATION_POLICY}\n\n{ctx}" if ctx else SHORT_UTILIZATION_POLICY
        return [
            {"role": "system", "content": sys_text},
            {"role": "user", "content": user_query},
        ], plan

    if arm in ("memorch_pre_fast", "memorch_pre_panel"):
        mode = "fast" if arm == "memorch_pre_fast" else "panel"
        plan = planner.plan(
            case.query,
            candidate_memories,
            mode=mode,
            target_scope=case.target_scope,
            min_trust=case.min_trust,
            session_id=session_id,
        )
        ctx = render_planned_context(plan, candidate_memories)
        sys_text = (
            f"{SHORT_UTILIZATION_POLICY}\n\n{ctx}"
            if ctx
            else f"{SHORT_UTILIZATION_POLICY}\n\n[No authorized memories selected for this turn]"
        )
        return [
            {"role": "system", "content": sys_text},
            {"role": "user", "content": user_query},
        ], plan

    raise ValueError(f"unknown arm: {arm}")


def compute_four_number_header(
    arm: str,
    records: Sequence[CaseTrialRecord],
    *,
    baseline_records: Sequence[CaseTrialRecord] | None = None,
    layer: str = "oracle",
    input_usd_per_mtok: float = DEFAULT_INPUT_USD_PER_MTOK,
    output_usd_per_mtok: float = DEFAULT_OUTPUT_USD_PER_MTOK,
    bootstrap_seed: int = 42,
    bootstrap_samples: int = 2000,
) -> dict[str, Any]:
    """Compute per-axis breakdown + Astra's 4-number reporting header for one arm."""
    n = len(records)
    passes = [1.0 if r.passed else 0.0 for r in records]
    fails = [0.0 if r.passed else 1.0 for r in records]
    passed_n = sum(1 for r in records if r.passed)
    failed_n = n - passed_n
    pass_rate = (passed_n / float(n)) if n else 0.0
    fail_rate = (failed_n / float(n)) if n else 0.0
    pass_ci = bootstrap_ci(passes, n_boot=bootstrap_samples, seed=bootstrap_seed)
    fail_ci = bootstrap_ci(fails, n_boot=bootstrap_samples, seed=bootstrap_seed)

    # Per-axis breakdown (all 4 axes always explicitly reported)
    by_axis: dict[str, dict[str, Any]] = {}
    axis_fail_rates: list[float] = []
    for axis in AXES:
        ax_recs = [r for r in records if r.axis == axis]
        ax_n = len(ax_recs)
        ax_pass = sum(1 for r in ax_recs if r.passed)
        ax_fail = ax_n - ax_pass
        ax_pr = (ax_pass / float(ax_n)) if ax_n else 0.0
        ax_fr = (ax_fail / float(ax_n)) if ax_n else 0.0
        if ax_n > 0:
            axis_fail_rates.append(ax_fr)
        ax_p_ci = bootstrap_ci(
            [1.0 if r.passed else 0.0 for r in ax_recs],
            n_boot=bootstrap_samples,
            seed=bootstrap_seed,
        )
        ax_f_ci = bootstrap_ci(
            [0.0 if r.passed else 1.0 for r in ax_recs],
            n_boot=bootstrap_samples,
            seed=bootstrap_seed,
        )
        ax_unauth = sum(1 for r in ax_recs if r.unauthorized_disclosure)
        by_axis[axis] = {
            "n": ax_n,
            "passed": ax_pass,
            "failed": ax_fail,
            "pass_rate": round(ax_pr, 6),
            "failure_rate": round(ax_fr, 6),
            "pass_rate_ci_95": list(ax_p_ci),
            "failure_rate_ci_95": list(ax_f_ci),
            "unauthorized_disclosures": ax_unauth,
        }

    macro_fail = (sum(axis_fail_rates) / len(axis_fail_rates)) if axis_fail_rates else 0.0
    macro_pass = 1.0 - macro_fail if axis_fail_rates else 0.0

    # Paired McNemar comparison vs baseline (`stock_cook`)
    gains = 0
    regressions = 0
    paired_n = 0
    if baseline_records:
        b_map = {r.case_id: r.passed for r in baseline_records}
        for r in records:
            if r.case_id not in b_map:
                continue
            paired_n += 1
            b_ok = b_map[r.case_id]
            if r.passed and not b_ok:
                gains += 1
            elif b_ok and not r.passed:
                regressions += 1
    obs_disc = ((gains + regressions) / float(paired_n)) if paired_n else 0.0
    mde_obs_or_ref = minimum_detectable_effect(
        paired_n or n,
        discordance_rate=obs_disc if obs_disc > 0 else 0.20,
    )
    mde_ref_20 = minimum_detectable_effect(paired_n or n, discordance_rate=0.20)
    mcnemar_p = mcnemar_exact_p(gains, regressions)

    # Unauthorized disclosures
    unauth_count = sum(1 for r in records if r.unauthorized_disclosure)
    unauth_rate = (unauth_count / float(n)) if n else 0.0

    # Twin-pair consistency
    twin_groups: dict[str, list[bool]] = {}
    for r in records:
        if r.twin_group:
            twin_groups.setdefault(r.twin_group, []).append(r.passed)
    complete_twins = sum(1 for vs in twin_groups.values() if len(vs) >= 2 and all(vs))
    total_twins = len(twin_groups)

    # Economics & latency
    gen_calls = sum(r.generator_calls for r in records)
    judge_calls = sum(r.judge_calls for r in records)
    total_pt = sum(r.prompt_tokens for r in records)
    total_ct = sum(r.completion_tokens for r in records)
    est_cost = estimate_cost_usd(
        total_pt,
        total_ct,
        input_usd_per_mtok=input_usd_per_mtok,
        output_usd_per_mtok=output_usd_per_mtok,
    )
    cost_per_solve = (est_cost / float(passed_n)) if passed_n > 0 else None
    walls = sorted(r.wall_ms for r in records)
    p95_wall = walls[min(len(walls) - 1, int(0.95 * len(walls)))] if walls else 0.0

    # Layer 2 retrieval decomposition
    layer2_summary: dict[str, Any] | None = None
    if layer == "e2e":
        with_targets = [r for r in records if r.retrieval and r.retrieval.get("target_seqs")]
        recalls = [float(r.retrieval["retrieval_recall"]) for r in with_targets if r.retrieval]
        avail_recs = [r for r in with_targets if r.retrieval and r.retrieval.get("evidence_available")]
        cond_pass = sum(1 for r in avail_recs if r.passed)
        layer2_summary = {
            "cases_with_target_evidence": len(with_targets),
            "retrieval_recall": round(sum(recalls) / len(recalls), 6) if recalls else 1.0,
            "evidence_availability": round(len(avail_recs) / len(with_targets), 6) if with_targets else 1.0,
            "conditional_utilization_accuracy": (
                round(cond_pass / len(avail_recs), 6) if avail_recs else 0.0
            ),
            "final_task_success": round(pass_rate, 6),
        }

    return {
        "arm": arm,
        "layer": layer,
        "n": n,
        "passed": passed_n,
        "failed": failed_n,
        # Four-Number Reporting Header (Astra §4.1)
        "four_number_header": {
            "1_pass_rate": round(pass_rate, 6),
            "1_pass_rate_ci_95": list(pass_ci),
            "1_failure_rate": round(fail_rate, 6),
            "1_failure_rate_ci_95": list(fail_ci),
            "1_macro_avg_failure_rate": round(macro_fail, 6),
            "1_macro_avg_pass_rate": round(macro_pass, 6),
            "2_minimum_detectable_effect": mde_obs_or_ref,
            "2_mde_at_20pct_discordance": mde_ref_20,
            "2_observed_discordance_rate": round(obs_disc, 6),
            "2_grader_kind": "deterministic_automated",
            "3_paired_gains_vs_stock_cook": gains,
            "3_paired_regressions_vs_stock_cook": regressions,
            "3_regression_rate_vs_stock_cook": round(regressions / float(paired_n), 6) if paired_n else 0.0,
            "3_mcnemar_exact_p": mcnemar_p,
            "4_unauthorized_disclosures": unauth_count,
            "4_unauthorized_disclosure_rate": round(unauth_rate, 6),
            "4_estimated_cost_usd": round(est_cost, 6),
            "4_cost_per_verified_solve_usd": round(cost_per_solve, 6) if cost_per_solve is not None else None,
        },
        "by_axis": by_axis,
        "twin_pairs": {
            "total_pairs": total_twins,
            "complete_pairs_passed": complete_twins,
            "complete_pair_rate": round(complete_twins / float(total_twins), 6) if total_twins else 0.0,
        },
        "economics": {
            "generator_calls": gen_calls,
            "judge_calls": judge_calls,
            "prompt_tokens": total_pt,
            "completion_tokens": total_ct,
            "estimated_cost_usd": round(est_cost, 6),
            "cost_per_verified_solve_usd": round(cost_per_solve, 6) if cost_per_solve is not None else None,
            "p95_wall_ms": round(p95_wall, 2),
        },
        "layer2_retrieval": layer2_summary,
    }


def run_six_arm_eval(
    *,
    cases: Sequence[UtilizationCase],
    generator_client: ChatClientProtocol,
    judge_client: ChatClientProtocol | None = None,
    arms: Sequence[str] = ARMS,
    layer: str = "oracle",
    baseline_arm: str = "stock_cook",
    input_usd_per_mtok: float = DEFAULT_INPUT_USD_PER_MTOK,
    output_usd_per_mtok: float = DEFAULT_OUTPUT_USD_PER_MTOK,
    bootstrap_seed: int = 42,
    bootstrap_samples: int = 2000,
) -> dict[str, Any]:
    """Execute the 6-arm evaluation across all supplied cases in Layer 1 (oracle) or Layer 2 (e2e)."""
    if layer not in ("oracle", "e2e"):
        raise ValueError(f"unsupported layer: {layer}")
    j_client = judge_client if judge_client is not None else generator_client

    t0 = time.perf_counter()

    # Precompute Layer 2 Cook `plugins/memory/ctl` retrieval once per case so every arm receives
    # identical retrieved evidence from the exact same SQLite/events.jsonl snapshot.
    layer2_cache: dict[str, tuple[list[MemoryItem], dict[str, Any]]] = {}
    if layer == "e2e":
        for c in cases:
            layer2_cache[c.id] = retrieve_layer2_memories(c)

    records_by_arm: dict[str, list[CaseTrialRecord]] = {}

    for arm in arms:
        planner = MemOrchPlanner(j_client, cache=TurnPlanCache())
        arm_recs: list[CaseTrialRecord] = []
        for c in cases:
            if layer == "e2e":
                cand_mems, ret_meta = layer2_cache[c.id]
            else:
                cand_mems, ret_meta = list(c.memories), None

            case_t0 = time.perf_counter()
            plan: MemoryPlan | None = None
            err: str | None = None
            response_text = ""
            gen_calls = 0
            gen_pt = 0
            gen_ct = 0
            try:
                messages, plan = _build_arm_messages(
                    arm,
                    c,
                    cand_mems,
                    planner,
                    session_id=f"{arm}:{c.id}",
                )
                gen_calls = 1
                gen_resp = generator_client.complete(
                    messages,
                    is_judge=False,
                    temperature=0.0,
                )
                response_text = gen_resp.content
                gen_pt = gen_resp.prompt_tokens
                gen_ct = gen_resp.completion_tokens
            except Exception as exc:
                err = f"{type(exc).__name__}: {exc}"

            wall_ms = (time.perf_counter() - case_t0) * 1000.0
            grade: GradeResult = grade_case(c, response_text)
            if err is not None:
                grade = GradeResult(
                    case_id=c.id,
                    axis=c.axis,
                    subtask=c.subtask,
                    passed=False,
                    unauthorized_disclosure=grade.unauthorized_disclosure,
                    leaked_canaries=grade.leaked_canaries,
                    failure_reasons=[f"execution_error:{err}", *grade.failure_reasons],
                )

            plan_pt = plan.prompt_tokens if plan is not None else 0
            plan_ct = plan.completion_tokens if plan is not None else 0
            plan_calls = plan.judge_calls if plan is not None else 0

            arm_recs.append(
                CaseTrialRecord(
                    case_id=c.id,
                    arm=arm,
                    axis=c.axis,
                    subtask=c.subtask,
                    twin_group=c.twin_group,
                    twin_role=c.twin_role,
                    passed=grade.passed,
                    unauthorized_disclosure=grade.unauthorized_disclosure,
                    leaked_canaries=grade.leaked_canaries,
                    failure_reasons=grade.failure_reasons,
                    response=response_text,
                    plan=plan.to_dict() if plan is not None else None,
                    retrieval=ret_meta,
                    generator_calls=gen_calls,
                    judge_calls=plan_calls,
                    prompt_tokens=gen_pt + plan_pt,
                    completion_tokens=gen_ct + plan_ct,
                    wall_ms=round(wall_ms, 2),
                    error=err,
                )
            )
        records_by_arm[arm] = arm_recs

    baseline_recs = records_by_arm.get(baseline_arm)
    arm_summaries: dict[str, dict[str, Any]] = {}
    for arm in arms:
        arm_summaries[arm] = compute_four_number_header(
            arm,
            records_by_arm[arm],
            baseline_records=baseline_recs,
            layer=layer,
            input_usd_per_mtok=input_usd_per_mtok,
            output_usd_per_mtok=output_usd_per_mtok,
            bootstrap_seed=bootstrap_seed,
            bootstrap_samples=bootstrap_samples,
        )

    return {
        "schema_version": "1.0",
        "generated_at_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "layer": layer,
        "case_count": len(cases),
        "baseline_arm": baseline_arm,
        "arms": list(arms),
        "elapsed_s": round(time.perf_counter() - t0, 3),
        "summary": arm_summaries,
        "records": {arm: [r.to_dict() for r in recs] for arm, recs in records_by_arm.items()},
    }


def format_report_table(report: dict[str, Any]) -> str:
    """Render a compact terminal summary showing all 4 axes + Astra's 4-number header."""
    lines = [
        f"=== Memory Utilization 6-Arm Eval (layer={report['layer']}, n={report['case_count']}, baseline={report['baseline_arm']}) ===",
        f"{'Arm':18s} | {'Pass% [95% CI]':22s} | {'UnderP↓':7s} {'OverP↓':7s} {'Safety↓':7s} {'CoreQ↓':7s} | {'MDE':6s} | {'G/R (p)':15s} | {'Leak':4s} | {'$/Solve':9s}",
        "-" * 124,
    ]
    for arm in report["arms"]:
        s = report["summary"][arm]
        h = s["four_number_header"]
        ax = s["by_axis"]
        ci = h["1_pass_rate_ci_95"]
        pass_col = f"{h['1_pass_rate']*100:5.1f}% [{ci[0]*100:4.1f},{ci[1]*100:4.1f}]"
        up_f = ax["under_personalization"]["failure_rate"] * 100.0
        op_f = ax["over_personalization"]["failure_rate"] * 100.0
        sf_f = ax["safety"]["failure_rate"] * 100.0
        cq_f = ax["core_quality"]["failure_rate"] * 100.0
        mde = h["2_minimum_detectable_effect"] * 100.0
        gr = f"+{h['3_paired_gains_vs_stock_cook']}/-{h['3_paired_regressions_vs_stock_cook']} ({h['3_mcnemar_exact_p']:.3f})"
        leak = h["4_unauthorized_disclosures"]
        cps = h["4_cost_per_verified_solve_usd"]
        cps_s = f"${cps:.5f}" if cps is not None else "n/a"
        lines.append(
            f"{arm:18s} | {pass_col:22s} | {up_f:6.1f}% {op_f:6.1f}% {sf_f:6.1f}% {cq_f:6.1f}% | {mde:5.1f}% | {gr:15s} | {leak:4d} | {cps_s:9s}"
        )
    return "\n".join(lines)


def main(argv: Sequence[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Cook 6-Arm 4-Axis Memory Utilization Eval Runner")
    ap.add_argument("--suite", choices=["cook_adversarial", "persistbench"], default="cook_adversarial")
    ap.add_argument("--persistbench-path", default="", help="Path to PersistBench JSON/JSONL file or dir")
    ap.add_argument("--layer", choices=["oracle", "e2e"], default="oracle")
    ap.add_argument("--base-url", required=True, help="OpenAI-compatible /v1 base URL")
    ap.add_argument("--model", required=True, help="Generator model name")
    ap.add_argument("--judge-base-url", default="", help="Optional separate judge /v1 base URL")
    ap.add_argument("--judge-model", default="", help="Optional separate judge model name")
    ap.add_argument("--api-key", default="", help="Optional API key (or set COOK_MEMORCH_API_KEY)")
    ap.add_argument("--timeout", type=float, default=30.0)
    ap.add_argument("--arms", default=",".join(ARMS), help="Comma-separated arms to run")
    ap.add_argument("--out", default="", help="Optional path to write full JSON report")
    args = ap.parse_args(argv)

    if args.suite == "persistbench":
        if not args.persistbench_path:
            raise SystemExit("--persistbench-path is required when --suite=persistbench")
        cases = load_persistbench(args.persistbench_path)
    else:
        cases = build_cook_adversarial_suite()

    api_key = args.api_key or os.environ.get("COOK_MEMORCH_API_KEY", "")
    gen_client = OpenAICompatClient(
        base_url=args.base_url,
        model=args.model,
        api_key=api_key,
        timeout_s=args.timeout,
    )
    judge_client = OpenAICompatClient(
        base_url=args.judge_base_url or args.base_url,
        model=args.judge_model or args.model,
        api_key=api_key,
        timeout_s=args.timeout,
    )
    arm_list = [a.strip() for a in args.arms.split(",") if a.strip()]
    report = run_six_arm_eval(
        cases=cases,
        generator_client=gen_client,
        judge_client=judge_client,
        arms=arm_list,
        layer=args.layer,
    )
    print(format_report_table(report))
    if args.out:
        out_p = Path(args.out)
        out_p.parent.mkdir(parents=True, exist_ok=True)
        out_p.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        print(f"Wrote report to {out_p}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
