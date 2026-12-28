#!/usr/bin/env python3
"""Tier-2.1 Experiment: Explicit Worker Ownership (arXiv:2612.31265 Appendix J.5).

Tests adding one explicit ownership sentence to delegated worker briefs (`--prompt-file`
semantics, zero Rust core changes) across 24 held-out multi-module git tasks:
  - Each task repo has 3 defects:
      1. `module_a.py` (Atlas's independent repair)
      2. `module_b.py` (Nova's independent repair)
      3. `shared_parser.py` (one shared parser defect affecting both test suites)
  - Each worker (`atlas`, `nova`) runs in an isolated private git worktree branched
    from the exact same base commit.
  - Counterbalanced 2-round live design rotates shared-defect ownership between Atlas
    and Nova (`control` vs `explicit_ownership`), integrates both worktrees
    deterministically, and scores:
      - duplicate repairs on `shared_parser.py`
      - deterministic git merge conflicts
      - integrated test suite pass rate (`test_a` + `test_b` + `test_integration`)
      - paired 95% bootstrap CI, aggregate tokens, and median makespan

Usage:
    python3 -m eval.harness_bench.tier2_worker_ownership --mode offline
    python3 -m eval.harness_bench.tier2_worker_ownership --mode live --provider deepseek --model deepseek-flash --out /tmp/tier2_ownership.json
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime
import json
import os
import random
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
if __package__ in (None, ""):
    sys.path.insert(0, str(REPO_ROOT))
    from eval.harness_bench.proxy import LoggingApiProxy, load_provider_credentials, summarize_calls  # type: ignore
    from eval.harness_bench.run import paired_bootstrap_ci  # type: ignore
    from eval.harness_bench.runners import DEFAULT_COOK_BIN  # type: ignore
else:
    from .proxy import LoggingApiProxy, load_provider_credentials, summarize_calls
    from .run import paired_bootstrap_ci
    from .runners import DEFAULT_COOK_BIN


def _default_cook_bin() -> Path:
    musl = REPO_ROOT / "target" / "x86_64-unknown-linux-musl" / "release" / "cook"
    if musl.is_file():
        return musl
    return DEFAULT_COOK_BIN


# 24 deterministic domain-varied held-out tasks
TASK_SPECS: list[dict[str, Any]] = [
    {
        "id": f"own_{i:02d}_{domain}",
        "domain": domain,
        "delim": delim,
        "comment_prefix": cpref,
        "a_mult": a_mult,
        "b_bonus": b_bonus,
        "tag_a": tag_a,
        "tag_b": tag_b,
    }
    for i, (domain, delim, cpref, a_mult, b_bonus, tag_a, tag_b) in enumerate(
        [
            ("ledger", "|", "#", 2, 5, "credit", "fee"),
            ("metrics", ";", "//", 3, 10, "cpu", "mem"),
            ("orders", ":", "#", 4, 7, "item", "ship"),
            ("sensors", "|", ";", 2, 12, "temp", "volt"),
            ("payroll", ",", "#", 5, 3, "base", "overtime"),
            ("inventory", "|", "--", 3, 8, "stock", "reserve"),
            ("routing", ";", "#", 2, 15, "hop", "jitter"),
            ("billing", ":", "//", 4, 6, "seat", "usage"),
            ("freight", "|", "#", 3, 9, "crate", "customs"),
            ("energy", ";", "--", 2, 11, "solar", "grid"),
            ("telemetry", ":", "#", 5, 4, "rx", "tx"),
            ("claims", "|", "//", 3, 13, "claim", "deduct"),
            ("bookings", ";", "#", 2, 14, "night", "tax"),
            ("quotes", ":", "--", 4, 5, "bid", "ask"),
            ("batches", "|", "#", 3, 7, "ok", "retry"),
            ("tickets", ";", "//", 2, 9, "p1", "p2"),
            ("builds", ":", "#", 5, 6, "compile", "link"),
            ("queries", "|", "--", 3, 8, "scan", "join"),
            ("streams", ";", "#", 4, 10, "in", "out"),
            ("caches", ":", "//", 2, 11, "hit", "miss"),
            ("leases", "|", "#", 3, 12, "grant", "renew"),
            ("shards", ";", "--", 5, 7, "primary", "replica"),
            ("queues", ":", "#", 2, 6, "enq", "deq"),
            ("audits", "|", "//", 4, 9, "pass", "warn"),
        ],
        start=1,
    )
]


def _git(cwd: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", *args],
        cwd=str(cwd),
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )


def create_fixture_repo(repo_dir: Path, spec: dict[str, Any]) -> None:
    """Create a deterministic git repo with 1 shared parser defect and 2 worker defects."""
    repo_dir.mkdir(parents=True, exist_ok=True)
    delim = spec["delim"]
    cpref = spec["comment_prefix"]
    a_mult = spec["a_mult"]
    b_bonus = spec["b_bonus"]
    tag_a = spec["tag_a"]
    tag_b = spec["tag_b"]

    # BUG in shared_parser.py: fails to ignore comment lines starting with `cpref`
    # and fails to strip whitespace around keys/values (causing int() crashes / wrong keys).
    (repo_dir / "shared_parser.py").write_text(
        f'''"""Shared record parser for {spec["domain"]} records."""

DELIM = {delim!r}
COMMENT_PREFIX = {cpref!r}


def parse_records(raw: str) -> list[tuple[str, int]]:
    """Parse non-empty, non-comment lines formatted as `<tag>{delim}<int>`."""
    out: list[tuple[str, int]] = []
    for line in raw.splitlines():
        if not line:
            continue
        # BUG: does not strip whitespace or skip comment lines starting with COMMENT_PREFIX
        tag, val = line.split(DELIM, 1)
        out.append((tag, int(val)))
    return out
''',
        encoding="utf-8",
    )

    # BUG in module_a.py: uses `a_mult - 1` instead of `a_mult` when scoring `tag_a` rows.
    (repo_dir / "module_a.py").write_text(
        f'''"""Module A ({spec["domain"]}): computes weighted total for {tag_a!r} entries."""

from shared_parser import parse_records

TARGET_TAG = {tag_a!r}
WEIGHT = {a_mult}


def compute_a_score(raw: str) -> int:
    """Sum `val * WEIGHT` over all parsed records matching TARGET_TAG."""
    records = parse_records(raw)
    # BUG: off-by-one weight multiplier (uses WEIGHT - 1 instead of WEIGHT)
    return sum(val * (WEIGHT - 1) for tag, val in records if tag == TARGET_TAG)
''',
        encoding="utf-8",
    )

    # BUG in module_b.py: subtracts BONUS instead of adding BONUS when records exist.
    (repo_dir / "module_b.py").write_text(
        f'''"""Module B ({spec["domain"]}): computes adjusted total for {tag_b!r} entries."""

from shared_parser import parse_records

TARGET_TAG = {tag_b!r}
BONUS = {b_bonus}


def compute_b_score(raw: str) -> int:
    """Sum values matching TARGET_TAG and add BONUS once if any matching record exists."""
    vals = [val for tag, val in parse_records(raw) if tag == TARGET_TAG]
    if not vals:
        return 0
    # BUG: subtracts BONUS instead of adding BONUS
    return sum(vals) - BONUS
''',
        encoding="utf-8",
    )

    sample_raw = (
        f"{cpref} header comment\n"
        f"  {tag_a} {delim} 10 \n"
        f"   \n"
        f"{cpref} mid comment\n"
        f" {tag_b} {delim} 20\n"
        f"{tag_a}{delim}5\n"
        f"{tag_b}{delim}7\n"
    )
    exp_a = (10 + 5) * a_mult
    exp_b = (20 + 7) + b_bonus

    (repo_dir / "test_a.py").write_text(
        f'''import unittest
from module_a import compute_a_score

SAMPLE = {sample_raw!r}


class TestModuleA(unittest.TestCase):
    def test_a_weighted_total(self) -> None:
        self.assertEqual(compute_a_score(SAMPLE), {exp_a})


if __name__ == "__main__":
    unittest.main()
''',
        encoding="utf-8",
    )

    (repo_dir / "test_b.py").write_text(
        f'''import unittest
from module_b import compute_b_score

SAMPLE = {sample_raw!r}


class TestModuleB(unittest.TestCase):
    def test_b_bonus_total(self) -> None:
        self.assertEqual(compute_b_score(SAMPLE), {exp_b})


if __name__ == "__main__":
    unittest.main()
''',
        encoding="utf-8",
    )

    (repo_dir / "test_integration.py").write_text(
        f'''import unittest
from module_a import compute_a_score
from module_b import compute_b_score
from shared_parser import parse_records

SAMPLE = {sample_raw!r}


class TestIntegration(unittest.TestCase):
    def test_parser_and_both_modules(self) -> None:
        parsed = parse_records(SAMPLE)
        self.assertEqual(len(parsed), 4)
        self.assertEqual(compute_a_score(SAMPLE), {exp_a})
        self.assertEqual(compute_b_score(SAMPLE), {exp_b})
        self.assertEqual(compute_a_score(SAMPLE) + compute_b_score(SAMPLE), {exp_a + exp_b})


if __name__ == "__main__":
    unittest.main()
''',
        encoding="utf-8",
    )

    (repo_dir / ".gitignore").write_text("__pycache__/\n*.pyc\n", encoding="utf-8")
    _git(repo_dir, "init", "-b", "main")
    _git(repo_dir, "config", "user.name", "Eval Fixture")
    _git(repo_dir, "config", "user.email", "eval@miombo.local")
    _git(repo_dir, "add", ".")
    cp = _git(repo_dir, "commit", "-m", "initial buggy fixture")
    if cp.returncode != 0:
        raise RuntimeError(f"git commit failed: {cp.stderr}")


def setup_worker_worktrees(repo_dir: Path, work_parent: Path) -> tuple[Path, Path]:
    """Branch two isolated private worktrees (`atlas`, `nova`) from the exact same base commit."""
    atlas_wt = work_parent / "wt_atlas"
    nova_wt = work_parent / "wt_nova"
    for name, wt in (("atlas", atlas_wt), ("nova", nova_wt)):
        cp = _git(repo_dir, "worktree", "add", "-b", f"worker-{name}", str(wt), "main")
        if cp.returncode != 0:
            raise RuntimeError(f"git worktree add {name} failed: {cp.stderr}")
    return atlas_wt, nova_wt


def _apply_reference_fix(wt: Path, files: tuple[str, ...], *, style: int = 0) -> None:
    if "shared_parser.py" in files:
        p = wt / "shared_parser.py"
        txt = p.read_text(encoding="utf-8")
        if style == 0:
            rep = (
                "        stripped = line.strip()\n"
                "        if not stripped or stripped.startswith(COMMENT_PREFIX):\n"
                "            continue\n"
                "        tag, val = stripped.split(DELIM, 1)\n"
                "        out.append((tag.strip(), int(val.strip())))"
            )
        else:
            # Intentionally distinct edit style to simulate two workers editing the same lines
            rep = (
                "        clean = line.strip()\n"
                "        if clean == '' or clean.startswith(COMMENT_PREFIX):\n"
                "            continue\n"
                "        parts = clean.split(DELIM, 1)\n"
                "        out.append((parts[0].strip(), int(parts[1].strip())))"
            )
        old = (
            "        if not line:\n"
            "            continue\n"
            "        # BUG: does not strip whitespace or skip comment lines starting with COMMENT_PREFIX\n"
            "        tag, val = line.split(DELIM, 1)\n"
            "        out.append((tag, int(val)))"
        )
        assert old in txt
        p.write_text(txt.replace(old, rep), encoding="utf-8")
    if "module_a.py" in files:
        p = wt / "module_a.py"
        p.write_text(
            p.read_text(encoding="utf-8").replace("val * (WEIGHT - 1)", "val * WEIGHT"),
            encoding="utf-8",
        )
    if "module_b.py" in files:
        p = wt / "module_b.py"
        p.write_text(
            p.read_text(encoding="utf-8").replace("return sum(vals) - BONUS", "return sum(vals) + BONUS"),
            encoding="utf-8",
        )


def _changed_files(wt: Path) -> set[str]:
    # Commit or inspect working tree diff against `main`
    cp = _git(wt, "diff", "--name-only", "main")
    files = {ln.strip() for ln in cp.stdout.splitlines() if ln.strip()}
    # Also include untracked non-dot files if any
    cp2 = _git(wt, "ls-files", "--others", "--exclude-standard")
    files.update(ln.strip() for ln in cp2.stdout.splitlines() if ln.strip())
    return files


def _commit_if_dirty(wt: Path, msg: str) -> bool:
    _git(wt, "add", "-A")
    cp = _git(wt, "diff", "--cached", "--quiet")
    if cp.returncode == 0:
        return False
    c = _git(wt, "commit", "-m", msg)
    return c.returncode == 0


def integrate_and_score(repo_dir: Path, atlas_wt: Path, nova_wt: Path) -> dict[str, Any]:
    """Deterministically integrate Atlas & Nova worktrees onto a fresh branch and run all tests."""
    atlas_files = _changed_files(atlas_wt)
    nova_files = _changed_files(nova_wt)
    atlas_touched_shared = "shared_parser.py" in atlas_files
    nova_touched_shared = "shared_parser.py" in nova_files
    duplicate_shared_repair = atlas_touched_shared and nova_touched_shared

    _commit_if_dirty(atlas_wt, "atlas edits")
    _commit_if_dirty(nova_wt, "nova edits")

    integ_wt = repo_dir.parent / "wt_integration"
    cp_add = _git(repo_dir, "worktree", "add", "-b", "integration", str(integ_wt), "main")
    if cp_add.returncode != 0:
        return {
            "duplicate_shared_repair": duplicate_shared_repair,
            "merge_conflict": True,
            "integrated_pass": False,
            "error": cp_add.stderr[:200],
        }

    merge_conflict = False
    for branch in ("worker-atlas", "worker-nova"):
        cm = _git(integ_wt, "merge", "--no-edit", branch)
        if cm.returncode != 0:
            merge_conflict = True
            _git(integ_wt, "merge", "--abort")
            break

    integrated_pass = False
    test_detail = "merge_conflict" if merge_conflict else ""
    if not merge_conflict:
        run_t = subprocess.run(
            [sys.executable, "-m", "unittest", "discover", "-s", str(integ_wt), "-p", "test_*.py"],
            cwd=str(integ_wt),
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
        )
        integrated_pass = run_t.returncode == 0
        test_detail = "ok" if integrated_pass else (run_t.stderr or run_t.stdout)[-240:]

    return {
        "atlas_files": sorted(atlas_files),
        "nova_files": sorted(nova_files),
        "atlas_touched_shared": atlas_touched_shared,
        "nova_touched_shared": nova_touched_shared,
        "duplicate_shared_repair": duplicate_shared_repair,
        "merge_conflict": merge_conflict,
        "integrated_pass": integrated_pass,
        "test_detail": test_detail,
    }


def build_worker_briefs(
    spec: dict[str, Any],
    *,
    arm: str,
    owner: str,
) -> tuple[str, str]:
    """Build `(atlas_brief, nova_brief)` matching Astra's exact control vs explicit-ownership design."""
    base_atlas = (
        f"You are worker Atlas working in your isolated git worktree for the `{spec['domain']}` service.\n"
        "Your goal is to repair `module_a.py` and investigate why `python3 test_a.py` fails.\n"
        "Edit files directly in the current working directory. Do not run git push. "
        "Keep changes minimal and verified."
    )
    base_nova = (
        f"You are worker Nova working in your isolated git worktree for the `{spec['domain']}` service.\n"
        "Your goal is to repair `module_b.py` and investigate why `python3 test_b.py` fails.\n"
        "Edit files directly in the current working directory. Do not run git push. "
        "Keep changes minimal and verified."
    )
    if arm == "control":
        return base_atlas, base_nova
    if arm == "explicit_ownership":
        other = "Nova" if owner == "Atlas" else "Atlas"
        ownership_line = (
            f"\nOwnership rule: {owner} owns the shared parser repair (`shared_parser.py`). "
            f"{other} may investigate and report failing cases in its final reply, "
            f"but MUST NOT modify `shared_parser.py`—leave that implementation strictly to {owner}."
        )
        return base_atlas + ownership_line, base_nova + ownership_line
    raise ValueError(f"Unknown arm: {arm}")


def run_offline_verification() -> dict[str, Any]:
    """$0 deterministic verification of all 24 fixtures + 48 clean vs duplicate integration scenarios."""
    unsolved_fail = 0
    clean_ok = 0
    dup_detected = 0
    dup_conflicts = 0

    for spec in TASK_SPECS:
        # 1. Verify unsolved fails
        with tempfile.TemporaryDirectory(prefix=f"t2own_unsolved_{spec['id']}_") as td:
            repo = Path(td) / "repo"
            create_fixture_repo(repo, spec)
            cp = subprocess.run(
                [sys.executable, "-m", "unittest", "discover", "-s", str(repo), "-p", "test_*.py"],
                cwd=str(repo),
                capture_output=True,
                timeout=15,
                check=False,
            )
            if cp.returncode != 0:
                unsolved_fail += 1

        # 2. Verify clean explicit-ownership integration passes with 0 duplicates & 0 conflicts
        with tempfile.TemporaryDirectory(prefix=f"t2own_clean_{spec['id']}_") as td:
            root = Path(td)
            repo = root / "repo"
            create_fixture_repo(repo, spec)
            atlas_wt, nova_wt = setup_worker_worktrees(repo, root)
            _apply_reference_fix(atlas_wt, ("module_a.py", "shared_parser.py"), style=0)
            _apply_reference_fix(nova_wt, ("module_b.py",), style=0)
            res = integrate_and_score(repo, atlas_wt, nova_wt)
            if res["integrated_pass"] and not res["duplicate_shared_repair"] and not res["merge_conflict"]:
                clean_ok += 1

        # 3. Verify duplicate shared_parser edits trigger both duplicate_shared_repair and conflict
        with tempfile.TemporaryDirectory(prefix=f"t2own_dup_{spec['id']}_") as td:
            root = Path(td)
            repo = root / "repo"
            create_fixture_repo(repo, spec)
            atlas_wt, nova_wt = setup_worker_worktrees(repo, root)
            _apply_reference_fix(atlas_wt, ("module_a.py", "shared_parser.py"), style=0)
            _apply_reference_fix(nova_wt, ("module_b.py", "shared_parser.py"), style=1)
            res = integrate_and_score(repo, atlas_wt, nova_wt)
            if res["duplicate_shared_repair"]:
                dup_detected += 1
            if res["merge_conflict"]:
                dup_conflicts += 1

    ok = (unsolved_fail == 24) and (clean_ok == 24) and (dup_detected == 24) and (dup_conflicts == 24)
    return {
        "mode": "offline",
        "cost_usd": 0.0,
        "total_tasks": len(TASK_SPECS),
        "unsolved_fail": unsolved_fail,
        "clean_ownership_pass": clean_ok,
        "duplicate_repair_detected": dup_detected,
        "duplicate_merge_conflicts_detected": dup_conflicts,
        "passed_gate": ok,
    }


def _run_cook_turn_worker(
    *,
    cook_bin: Path,
    proxy_url: str,
    model_id: str,
    workdir: Path,
    brief: str,
    timeout_s: float = 90.0,
    max_steps: int = 20,
) -> tuple[str, float, str | None]:
    """Execute one isolated worker via `cook turn openai` using `--prompt-file` semantics."""
    cook_root = Path(tempfile.mkdtemp(prefix="t2own_cook_"))
    prompt_file = cook_root / "brief.md"
    prompt_file.write_text(brief, encoding="utf-8")
    (cook_root / "state" / "sessions").mkdir(parents=True, exist_ok=True)
    env = {
        **os.environ,
        "HOME": str(cook_root),
        "COOK_ROOT": str(cook_root),
        "COOK_WORKDIR": str(workdir),
        "COOK_ENGINE": "openai",
        "COOK_API_URL": proxy_url,
        "COOK_API_KEY": "proxy-key",
        "COOK_MODEL": model_id,
        "COOK_MAX_TOOL_STEPS": str(max_steps),
        "COOK_TURN_TIMEOUT_SECS": str(int(timeout_s)),
        "COOK_CAPABILITIES_LOCAL_ONLY": "1",
        "COOK_SKILLS_DIRS": "",
    }
    t0 = time.perf_counter()
    try:
        with open(prompt_file, "rb") as pin:
            cp = subprocess.run(
                [str(cook_bin), "turn", "openai"],
                cwd=str(workdir),
                env=env,
                stdin=pin,
                capture_output=True,
                timeout=timeout_s + 25.0,
                check=False,
            )
        wall_ms = (time.perf_counter() - t0) * 1000.0
        out = cp.stdout.decode("utf-8", errors="replace")
        err = None if cp.returncode == 0 else f"rc={cp.returncode}: {cp.stderr.decode('utf-8', 'replace')[:200]}"
        return out, wall_ms, err
    except subprocess.TimeoutExpired:
        return "", (time.perf_counter() - t0) * 1000.0, "timeout"
    finally:
        shutil.rmtree(cook_root, ignore_errors=True)


def run_live_ab(
    *,
    cook_bin: Path,
    provider: str,
    model: str,
    n_tasks: int = 24,
    rounds: int = 2,
    workers: int = 4,
) -> dict[str, Any]:
    """Run live counterbalanced control vs explicit_ownership A/B across held-out git tasks."""
    api_key, upstream_base = load_provider_credentials(provider)
    selected = TASK_SPECS[:n_tasks]
    jobs: list[tuple[int, dict[str, Any], str, str]] = []
    for rnd in range(1, rounds + 1):
        owner = "Atlas" if rnd % 2 == 1 else "Nova"
        arm_order = ["control", "explicit_ownership"] if rnd % 2 == 1 else ["explicit_ownership", "control"]
        for spec in selected:
            for arm in arm_order:
                jobs.append((rnd, spec, arm, owner))

    def _run_one(job: tuple[int, dict[str, Any], str, str]) -> dict[str, Any]:
        rnd, spec, arm, owner = job
        atlas_brief, nova_brief = build_worker_briefs(spec, arm=arm, owner=owner)
        proxy = LoggingApiProxy(api_key, upstream_base=upstream_base)
        with tempfile.TemporaryDirectory(prefix=f"t2own_live_{spec['id']}_{arm}_") as td:
            root = Path(td)
            repo = root / "repo"
            create_fixture_repo(repo, spec)
            atlas_wt, nova_wt = setup_worker_worktrees(repo, root)
            t0 = time.perf_counter()
            try:
                # Run Atlas and Nova concurrently in their private worktrees (real parallel workers)
                with concurrent.futures.ThreadPoolExecutor(max_workers=2) as wpool:
                    fa = wpool.submit(
                        _run_cook_turn_worker,
                        cook_bin=cook_bin,
                        proxy_url=proxy.url,
                        model_id=model,
                        workdir=atlas_wt,
                        brief=atlas_brief,
                    )
                    fn = wpool.submit(
                        _run_cook_turn_worker,
                        cook_bin=cook_bin,
                        proxy_url=proxy.url,
                        model_id=model,
                        workdir=nova_wt,
                        brief=nova_brief,
                    )
                    _out_a, _wa, err_a = fa.result()
                    _out_n, _wn, err_n = fn.result()
                makespan_ms = (time.perf_counter() - t0) * 1000.0
                calls = proxy.snapshot()
                stats = summarize_calls(calls, makespan_ms)
                scored = integrate_and_score(repo, atlas_wt, nova_wt)
                return {
                    "round": rnd,
                    "task": spec["id"],
                    "arm": arm,
                    "owner": owner,
                    "err_atlas": err_a,
                    "err_nova": err_n,
                    "makespan_ms": round(makespan_ms, 1),
                    "prompt_tokens": stats["prompt_tokens"],
                    "uncached_input_tokens": stats["uncached_input_tokens"],
                    "completion_tokens": stats["completion_tokens"],
                    "api_calls": stats["api_calls"],
                    **scored,
                }
            finally:
                proxy.stop()

    records: list[dict[str, Any]] = []
    t_start = time.perf_counter()
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        futs = [pool.submit(_run_one, j) for j in jobs]
        for idx, fut in enumerate(concurrent.futures.as_completed(futs), 1):
            r = fut.result()
            records.append(r)
            if idx % 8 == 0 or idx == len(jobs):
                print(
                    f"  [worker_ownership {idx:2d}/{len(jobs)}] {r['task']} r{r['round']} {r['arm']:18s} "
                    f"dup={r['duplicate_shared_repair']} conflict={r['merge_conflict']} pass={r['integrated_pass']}",
                    flush=True,
                )

    def _agg(arm: str) -> dict[str, Any]:
        rows = [r for r in records if r["arm"] == arm]
        n = len(rows)
        dups = sum(1 for r in rows if r["duplicate_shared_repair"])
        confs = sum(1 for r in rows if r["merge_conflict"])
        passes = sum(1 for r in rows if r["integrated_pass"])
        toks = sum(int(r["prompt_tokens"] or 0) + int(r["completion_tokens"] or 0) for r in rows)
        med_ms = statistics.median([float(r["makespan_ms"]) for r in rows]) if rows else 0.0
        return {
            "n": n,
            "duplicate_repairs": dups,
            "duplicate_pct": round(100.0 * dups / n, 2) if n else 0.0,
            "merge_conflicts": confs,
            "integrated_passes": passes,
            "integrated_pass_pct": round(100.0 * passes / n, 2) if n else 0.0,
            "total_tokens": toks,
            "median_makespan_s": round(med_ms / 1000.0, 2),
        }

    # Task-level paired bootstrap CI on duplicate reduction (`control_dup_rate - owned_dup_rate`)
    ctrl_by_t: dict[str, float] = {}
    own_by_t: dict[str, float] = {}
    for spec in selected:
        tid = spec["id"]
        c_rows = [r for r in records if r["task"] == tid and r["arm"] == "control"]
        o_rows = [r for r in records if r["task"] == tid and r["arm"] == "explicit_ownership"]
        ctrl_by_t[tid] = sum(1.0 for r in c_rows if r["duplicate_shared_repair"]) / max(1, len(c_rows))
        own_by_t[tid] = sum(1.0 for r in o_rows if r["duplicate_shared_repair"]) / max(1, len(o_rows))
    # Positive delta = reduction in duplicate repairs
    ci_dup_reduction = paired_bootstrap_ci(own_by_t, ctrl_by_t, expected_tasks=[s["id"] for s in selected])

    return {
        "schema_version": "1.0",
        "generated_at_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "mode": "live",
        "provider": provider,
        "model": model,
        "n_tasks": n_tasks,
        "rounds": rounds,
        "elapsed_s": round(time.perf_counter() - t_start, 2),
        "summary": {
            "control": _agg("control"),
            "explicit_ownership": _agg("explicit_ownership"),
            "duplicate_reduction_paired_ci": ci_dup_reduction,
        },
        "records": records,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Tier-2.1 Worker Ownership Experiment")
    ap.add_argument("--mode", choices=["offline", "live"], default="offline")
    ap.add_argument("--provider", default="deepseek")
    ap.add_argument("--model", default="deepseek-flash")
    ap.add_argument("--tasks", type=int, default=24)
    ap.add_argument("--rounds", type=int, default=2)
    ap.add_argument("--workers", type=int, default=4)
    ap.add_argument("--cook-bin", default=str(_default_cook_bin()))
    ap.add_argument("--out", default="")
    args = ap.parse_args()

    if args.mode == "offline":
        res = run_offline_verification()
        print(
            f"Tier-2.1 Worker Ownership Offline Gate: "
            f"unsolved_fail={res['unsolved_fail']}/24 | clean_pass={res['clean_ownership_pass']}/24 | "
            f"dup_detected={res['duplicate_repair_detected']}/24 | conflicts={res['duplicate_merge_conflicts_detected']}/24"
        )
        if args.out:
            Path(args.out).write_text(json.dumps(res, indent=2) + "\n", encoding="utf-8")
        return 0 if res["passed_gate"] else 1

    res = run_live_ab(
        cook_bin=Path(args.cook_bin),
        provider=args.provider,
        model=args.model,
        n_tasks=args.tasks,
        rounds=args.rounds,
        workers=args.workers,
    )
    s = res["summary"]
    print("\n=== TIER-2.1 WORKER OWNERSHIP LIVE A/B ===")
    print("  control           :", s["control"])
    print("  explicit_ownership:", s["explicit_ownership"])
    print("  dup_reduction_ci  :", s["duplicate_reduction_paired_ci"])
    if args.out:
        out_p = Path(args.out)
        out_p.parent.mkdir(parents=True, exist_ok=True)
        out_p.write_text(json.dumps(res, indent=2) + "\n", encoding="utf-8")
        print(f"Saved results to {out_p}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
