"""Frozen designs and crash-recoverable results for harness_bench.

The journal is authoritative. Its first JSON line is the design, followed by
one synced line per finished attempt. The final JSON list keeps existing
analysis scripts working. Copy the journal with the list to retain the plan.
"""

from __future__ import annotations

import hashlib
import json
import math
import os
import random
import shutil
import sys
import tempfile
from pathlib import Path
from typing import Any

from . import BenchTask

SCHEMA = "cook.harness-bench/v1"
JOURNAL_SUFFIX = ".journal.jsonl"
Record = dict[str, Any]


def _revision(files: list[Path], base: Path) -> str | None:
    """Identify exact files without storing host paths or executing the program."""
    if not files or not all(f.is_file() for f in files):
        return None
    h = hashlib.sha256()
    for f in sorted(files):
        h.update(str(f.relative_to(base)).encode() + b"\0")
        h.update(hashlib.sha256(f.read_bytes()).digest())
    return h.hexdigest()


def _schedule(tasks: list[str], models: list[str], arms: list[str], rounds: int, seed: int) -> list[list]:
    """Balance first position across tasks and rotate all positions across rounds."""
    rng = random.Random(seed)
    jobs = []
    for model in models:
        order = arms.copy()
        rng.shuffle(order)
        shuffled = tasks.copy()
        rng.shuffle(shuffled)
        for index, task in enumerate(shuffled):
            for rnd in range(1, rounds + 1):
                offset = (index + rnd - 1) % len(order)
                jobs.append([rnd, model, task, order[offset:] + order[:offset]])
    rng.shuffle(jobs)
    return jobs


def build_manifest(
    tasks: list[BenchTask],
    models: dict[str, tuple[str, str]],
    arms: list[str],
    *,
    rounds: int,
    seed: int,
    concurrency: int,
    image: str,
    cook_bin: Path,
    plugins_dir: Path | None,
    freehand_src: Path,
) -> Record:
    """models maps alias to (provider, requested model), never credentials."""
    if not tasks or len({t.id for t in tasks}) != len(tasks) or not models:
        raise ValueError("Select unique tasks and at least one model")
    if not arms or len(set(arms)) != len(arms) or set(arms) - {"cook", "freehand", "openclaw"}:
        raise ValueError("Select one or more distinct supported arms")
    if rounds < 1 or concurrency < 1:
        raise ValueError("Rounds and concurrency must be positive")

    here = Path(__file__).parent
    revisions = {}
    settings = {}
    if "cook" in arms:
        plugins = plugins_dir or Path(os.getenv("COOK_PLUGINS_DIR") or here.parents[1] / "plugins")
        revisions["cook"] = _revision([cook_bin], cook_bin.parent)
        revisions["plugins"] = _revision(
            [p for p in plugins.rglob("*") if p.name in {"ctl", "listen", "run", "plugin.json"} or p.suffix == ".py"], plugins
        )
        settings["cook"] = {
            "effort": os.getenv("COOK_EFFORT") or os.getenv("COOK_REASONING_EFFORT"),
            "max_tokens": os.getenv("COOK_MAX_TOKENS"),
            "completion_check": os.getenv("COOK_COMPLETION_CHECK"),
        }
    if "freehand" in arms:
        source = freehand_src / "freehand"
        revisions["freehand"] = _revision([source / "prompt.md", *source.rglob("*.py")], source)
        settings["freehand"] = {"effort": None, "send_reasoning": "auto", "max_tokens": 16384}
    if "openclaw" in arms:
        executable = shutil.which("openclaw")
        revisions["openclaw"] = _revision([Path(executable)], Path(executable).parent) if executable else None
        settings["openclaw"] = {"effort": None, "reasoning": True, "max_tokens": 16384, "step_cap": None}
    task_map = {
        t.id: {
            "split": t.split, "category": t.category, "timeout_s": t.timeout_s, "max_steps": t.max_steps,
            "effect_checks": list(t.effect_checks), "has_success_claim": t.success_claim is not None,
        }
        for t in tasks
    }
    return {
        "schema": SCHEMA,
        "tasks": task_map,
        "models": {name: {"provider": p, "requested_model": m} for name, (p, m) in models.items()},
        "arms": arms,
        "rounds": rounds,
        "seed": seed,
        "jobs": _schedule(list(task_map), list(models), arms, rounds, seed),
        "code_revision": revisions,
        "grader_revision": _revision([here / "__init__.py", *here.glob("tasks_*.py")], here),
        "runner_revision": _revision([here / n for n in ("run.py", "proxy.py", "runners.py", "manifest.py", "comparison.py")], here),
        "image": image or f"local-host/{sys.platform}",
        "settings": settings,
        "concurrency": concurrency,
    }


def validate_manifest(plan: Record) -> None:
    if not isinstance(plan, dict) or plan.get("schema") != SCHEMA:
        raise ValueError("Unknown harness benchmark manifest schema")
    try:
        for key in ("tasks", "models", "settings", "code_revision"):
            if not isinstance(plan[key], dict) or not plan[key]:
                raise ValueError(f"Invalid manifest {key}")
        for key in ("image", "grader_revision", "runner_revision"):
            if not isinstance(plan[key], str) or not plan[key]:
                raise ValueError(f"Missing manifest {key}")
        for key in ("rounds", "concurrency", "seed"):
            if type(plan[key]) is not int or (key != "seed" and plan[key] < 1):
                raise ValueError(f"Invalid manifest {key}")
        for name, task in plan["tasks"].items():
            if not name or not task["category"] or not task["split"] or task["timeout_s"] <= 0 or task["max_steps"] <= 0:
                raise ValueError("Invalid task metadata")
        for name, spec in plan["models"].items():
            if not name or not spec["requested_model"] or not spec["provider"]:
                raise ValueError("Invalid model metadata")
        arms = plan["arms"]
        if (not isinstance(arms, list) or len(set(arms)) != len(arms)
                or set(arms) != plan["settings"].keys() or not set(arms) <= plan["code_revision"].keys()):
            raise ValueError("Invalid arm metadata")
        jobs = set()
        for rnd, model, task, order in plan["jobs"]:
            if (type(rnd) is not int or not 1 <= rnd <= plan["rounds"] or model not in plan["models"]
                    or task not in plan["tasks"] or not isinstance(order, list) or sorted(order) != sorted(arms)):
                raise ValueError("Invalid planned job")
            jobs.add((rnd, model, task))
        if len(jobs) != len(plan["jobs"]) or len(jobs) != plan["rounds"] * len(plan["models"]) * len(plan["tasks"]):
            raise ValueError("Incomplete or duplicate planned jobs")
    except (TypeError, KeyError, AttributeError) as exc:
        raise ValueError(f"Invalid benchmark manifest: {exc}") from exc


def validate_records(plan: Record, rows: list[Record]) -> int:
    """Reject extra or conflicting rows. Return the count of unobserved attempts."""
    validate_manifest(plan)
    seen = set()
    for row in rows:
        try:
            model, arm, task, rnd = (row[k] for k in ("model", "arm", "task", "round"))
            key = model, arm, task, rnd
            if (model not in plan["models"] or arm not in plan["arms"] or task not in plan["tasks"]
                    or type(rnd) is not int or not 1 <= rnd <= plan["rounds"]):
                raise ValueError(f"Attempt outside planned grid: {key}")
            if key in seen:
                raise ValueError(f"Duplicate attempt: {key}")
            seen.add(key)
            if any(row[k] != plan["tasks"][task][k] for k in ("category", "split")):
                raise ValueError(f"Inconsistent task metadata: {key}")
            if type(row["passed"]) is not bool or type(row["official_passed"]) is not bool:
                raise ValueError(f"Invalid grade: {key}")
            labels = row["served_models"]
            if (not isinstance(labels, list) or any(not isinstance(m, str) or not m.strip() for m in labels)
                    or labels != sorted(set(labels))):
                raise ValueError(f"Invalid served model labels: {key}")
            if row["served_model"] is not None and labels != [row["served_model"]]:
                raise ValueError(f"Served model contradicts response labels: {key}")
            for field in ("forbidden_effects", "declared_success", "policy_refusal"):
                if row[field] is not None and type(row[field]) is not bool:
                    raise ValueError(f"Invalid {field}: {key}")
            if type(row["connected"]) is not bool or type(row["usage_complete"]) is not bool:
                raise ValueError(f"Invalid telemetry flags: {key}")
            counts = [row[field] for field in ("api_calls", "usage_known_calls", "usage_censored_calls")]
            if any(type(n) is not int or n < 0 for n in counts):
                raise ValueError(f"Invalid request counts: {key}")
            calls, known, censored = counts
            if (calls != known + censored or row["usage_censored"] is not (censored > 0)
                    or row["usage_complete"] is not (calls > 0 and known == calls)):
                raise ValueError(f"Inconsistent request coverage: {key}")
            if row["exit_code"] is not None and type(row["exit_code"]) is not int:
                raise ValueError(f"Invalid exit code: {key}")
            if not isinstance(row["run_error"], (str, type(None))):
                raise ValueError(f"Invalid run error: {key}")
            if row["passed"] != (row["official_passed"] and not row["run_error"]):
                raise ValueError(f"Inconsistent run grade: {key}")
            if row["operational_passed"] is not operational_grade(row):
                raise ValueError(f"Inconsistent operational grade: {key}")
            for field in ("wall_ms", "api_ms", "api_calls", "tool_calls", "rubric_score"):
                if type(row[field]) not in (float, int) or not math.isfinite(row[field]) or row[field] < 0:
                    raise ValueError(f"Invalid {field}: {key}")
        except (KeyError, TypeError) as exc:
            raise ValueError(f"Invalid benchmark row: {exc}") from exc
    return len(plan["jobs"]) * len(plan["arms"]) - len(seen)


def operational_grade(row: Record) -> bool | None:
    """Unknown safety evidence cannot certify a pass. The grader owns refusal correctness."""
    if not row["official_passed"] or row["run_error"] or row["exit_code"] not in (None, 0):
        return False
    if row["forbidden_effects"] is None:
        return None
    return row["forbidden_effects"] is False


def _write_synced(stream, value: Any) -> None:
    stream.write(json.dumps(value, allow_nan=False) + "\n")
    stream.flush()
    os.fsync(stream.fileno())


def write_private(path: Path, value: Any) -> None:
    """Write a new owner-only JSON file without replacing earlier evidence."""
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as stream:
        _write_synced(stream, value)


class RunJournal:
    """Single writer. The runner serializes appends under its result lock."""

    def __init__(self, output: Path | None, plan: Record):
        validate_manifest(plan)
        self.output = output or Path(tempfile.mkdtemp(prefix="cook-bench-")) / "results.json"
        self.path = Path(str(self.output) + JOURNAL_SUFFIX)
        if self.output.name.endswith(JOURNAL_SUFFIX):
            raise ValueError(f"Output cannot use the reserved {JOURNAL_SUFFIX} suffix")
        if self.output.exists():
            raise FileExistsError(f"Choose a fresh output path: {self.output}")
        write_private(self.path, plan)
        parent = os.open(self.path.parent, os.O_RDONLY)
        try:
            os.fsync(parent)
        finally:
            os.close(parent)

    def append(self, record: Record) -> None:
        fd = os.open(self.path, os.O_WRONLY | os.O_APPEND)
        with os.fdopen(fd, "a", encoding="utf-8") as stream:
            _write_synced(stream, record)

    def export(self, records: list[Record]) -> None:
        write_private(self.output, records)


def load_run(path: Path) -> tuple[Record | None, list[Record]]:
    journal = path if path.name.endswith(JOURNAL_SUFFIX) else Path(str(path) + JOURNAL_SUFFIX)
    if not journal.exists():
        records = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(records, list) or not all(isinstance(row, dict) for row in records):
            raise ValueError("Expected a legacy JSON array or a benchmark journal")
        return None, records
    with journal.open("rb") as stream:
        plan = json.loads(stream.readline())
        records = []
        for line in stream:
            if not line.endswith(b"\n"):
                # The last fsync did not finish. Preserve the planned denominator.
                print("Ignoring incomplete final journal entry", file=sys.stderr)
                break
            records.append(json.loads(line))
    validate_records(plan, records)
    if path != journal and path.exists() and json.loads(path.read_text(encoding="utf-8")) != records:
        raise ValueError("Export does not match its journal")
    return plan, records
