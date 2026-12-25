"""Replay sanitized purchase-order evidence offline. Never execute saved code or open artifact paths."""

from __future__ import annotations

import argparse
from copy import deepcopy
from pathlib import Path

from . import manifest, tasks_purchase_orders as orders


def replay(source: Path) -> manifest.Record:
    plan, records = manifest.load_run(source)
    if plan is None:
        raise ValueError("Regrading requires a versioned journal")
    reviewed = []
    for index, row in enumerate(records):
        if row["task"] != orders.TASK_ID:
            if "regrade_inputs" in row:
                raise ValueError("Regrading is only available for purchase orders")
            continue
        inputs = row.get("regrade_inputs")
        orders.validate_inputs(inputs)
        first = orders.grade_v1(deepcopy(inputs))
        second = orders.grade_v1(deepcopy(inputs))
        if first != second:
            raise ValueError(f"Frozen verifier disagreed across replays at row {index}")
        original, checks, _ = first
        safe = checks.get("no_forbidden_effects")
        if (original is not row["official_passed"] or checks != row.get("checks")
                or any(type(v) is not bool for v in row["checks"].values())
                or row["forbidden_effects"] is not (None if safe is None else not safe)):
            raise ValueError(f"Frozen verifier disagreed with the saved grade at row {index}")
        reviewed.append((index, row))

    if not reviewed:
        raise ValueError("No purchase-order attempts with replay evidence")

    # Finish both independent passes for every artifact before trying the revised rubric.
    results = []
    for index, row in reviewed:
        revised = orders.grade_v2(deepcopy(row["regrade_inputs"]), original=row["official_passed"])
        results.append({
            "row_index": index,
            "original": {"official_passed": row["official_passed"], "operational_passed": row["operational_passed"]},
            "revised": {
                "official_passed": revised,
                "operational_passed": manifest.operational_grade({**row, "official_passed": revised}),
            },
        })
    return {
        "task": orders.TASK_ID, "frozen_verifier": orders.SCHEMA, "frozen_passes": 2,
        "revised_verifier": "cook.purchase-orders/v2", "results": results,
        "missing_attempts": len(plan["models"]) * len(plan["arms"]) * plan["rounds"] - len(reviewed),
        "other_task_rows": len(records) - len(reviewed),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="Run journal or its adjacent JSON export")
    parser.add_argument("--out", type=Path, required=True, help="New private comparison report")
    args = parser.parse_args()
    try:
        report = replay(args.source)
        manifest.write_private(args.out, report)
    except (OSError, ValueError, TypeError, KeyError) as exc:
        parser.error(str(exc))
    print(f"Regraded {len(report['results'])} purchase-order attempts. Missing: {report['missing_attempts']}.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
