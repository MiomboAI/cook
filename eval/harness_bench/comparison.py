"""Paired comparisons over complete, compatible, versioned harness plans."""

from __future__ import annotations

import random

from .manifest import Record, validate_records


def paired_bootstrap_ci(
    base_by_task: dict[str, float],
    cand_by_task: dict[str, float],
    *,
    expected_tasks: list[str] | None = None,
    strata: dict[str, str] | None = None,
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
    groups: dict[str, list[float]] = {}
    for t in tasks:
        groups.setdefault(strata[t] if strata else "", []).append(cand_by_task[t] - base_by_task[t])
    n = len(tasks)
    obs = sum(sum(group) for group in groups.values()) / n
    rng = random.Random(seed)
    samples: list[float] = []
    for _ in range(n_boot):
        s = sum(rng.choice(group) for group in groups.values() for _ in group) / n
        samples.append(s)
    samples.sort()
    lo = samples[int(0.025 * len(samples))]
    hi = samples[min(len(samples) - 1, int(0.975 * len(samples)))]
    return {"n_tasks": n, "delta": round(obs, 4), "ci_low": round(lo, 4), "ci_high": round(hi, 4)}


def compare_runs(
    baseline: tuple[Record | None, list[Record]],
    candidate: tuple[Record | None, list[Record]],
) -> bool:
    """Report paired deltas only for matching complete designs. Never auto-promote."""
    plan, base = baseline
    other, cand = candidate
    if plan is None or other is None:
        print("No paired comparison. Legacy completeness unknown. Insufficient evidence for promotion.")
        return False
    missing = validate_records(plan, base) + validate_records(other, cand)
    # The harness revision is the intended treatment. All evaluation controls must match.
    changed = [k for k in sorted(plan.keys() | other.keys()) if k != "code_revision" and plan.get(k) != other.get(k)]
    if changed:
        raise ValueError(f"Incompatible benchmark designs: {', '.join(changed)}")
    if missing:
        print(f"{missing} missing attempts. Insufficient evidence for promotion. No paired estimate.")
        return False

    def key(row: Record) -> tuple:
        return row["model"], row["arm"], row["task"], row["round"]

    reference = {key(row): row for row in base}
    observed: dict[str, str] = {}
    for row in base + cand:
        model = row["model"]
        for served in row["served_models"]:
            if observed.setdefault(model, served) != served:
                raise ValueError(f"Served model changed for {model!r}")

    tasks = list(plan["tasks"])
    strata = {task: spec["category"] for task, spec in plan["tasks"].items()}
    print("\nPaired change, candidate minus baseline (percentage points, task bootstrap stratified by category)")
    groups = list(plan["models"])
    if len(groups) > 1:
        groups.append(None)
    for arm in plan["arms"]:
        for model in groups:
            rows = [r for r in cand if r["arm"] == arm and (model is None or r["model"] == model)]
            repeats = plan["rounds"] * (1 if model else len(plan["models"]))
            for grade in ("passed", "official_passed", "operational_passed"):
                if any(r[grade] is None or reference[key(r)][grade] is None for r in rows):
                    print(f"{arm} {model or 'all models'} {grade}: unknown evidence")
                    continue
                before = dict.fromkeys(tasks, 0.0)
                after = dict.fromkeys(tasks, 0.0)
                gains = losses = 0
                for r in rows:
                    previous = reference[key(r)][grade]
                    before[r["task"]] += previous / repeats
                    after[r["task"]] += r[grade] / repeats
                    gains += r[grade] and not previous
                    losses += previous and not r[grade]
                ci = paired_bootstrap_ci(before, after, expected_tasks=tasks, strata=strata)
                print(f"{arm} {model or 'all models'} {grade}: {100 * ci['delta']:+.2f} pp "
                      f"95% CI [{100 * ci['ci_low']:+.2f}, {100 * ci['ci_high']:+.2f}] "
                      f"({len(tasks)} tasks, {len(rows)} pairs) gained={gains} lost={losses}")
    unknown_build = any(not revision for p in (plan, other) for revision in p["code_revision"].values())
    if unknown_build or any(
        not r["served_model"] or not r["usage_complete"] or r["operational_passed"] is None
        for r in base + cand
    ):
        print("Incomplete build, model, usage or operational evidence. Descriptive results only. "
              "Insufficient evidence for promotion.")
        return False
    return True
