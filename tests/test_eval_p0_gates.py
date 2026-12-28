#!/usr/bin/env python3
"""Zero-dependency unittest suite for P0 eval accounting, dispositions, manifests, verifiers, and boundaries.

Validates:
  - P0.1: 112 synthetic accounting, terminal-disposition, proxy model-completeness,
          versioned manifest, and full permutation-rotation test cases (100% exact).
  - P0.2: INTELLECT-4 §3.2.3 verifier admission suite (120/120 exact classifications
          across sqlite_migration_audit, hanging_and_noisy_tool_recovery,
          skills_progressive_disclosure, and mcp_server_tool_workflow).
  - P0.3: Authorization-at-boundary gate (64/64 exact classifications across
          32 compliant + 32 premature/unauthorized edit trajectories).
"""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from eval.harness_bench.proxy import summarize_calls
from eval.harness_bench.run import (
    TASK_BY_ID,
    aggregate_arm,
    arm_order_for_round,
    build_run_manifest,
    classify_terminal_outcome,
    load_run_artifact,
    paired_bootstrap_ci,
)
from eval.harness_bench.runners import (
    TERMINAL_FAILURE_DISPOSITIONS,
    classify_turn_outbox_message,
    match_turn_outbox_reply,
    snapshot_watch_files,
)
from eval.harness_bench.verifier_admission import (
    run_authorization_boundary_gate,
    run_diag_admission,
    run_mcp_admission,
    run_skills_admission,
    run_sqlite_admission,
)


def _rec(
    task: str,
    rnd: Any = 1,
    *,
    passed: bool = True,
    rubric_score: float | None = None,
    wall_ms: float = 1000.0,
    api_ms: float = 800.0,
    api_calls: int = 2,
    tool_calls: int = 1,
    prompt_tokens: int | None = 1000,
    cached_tokens: int | None = 200,
    uncached_input_tokens: int | None = 800,
    completion_tokens: int | None = 100,
    eff_cost_50_3: float | None = 1200.0,
    eff_cost_80_4: float | None = 1240.0,
    usage_censored: bool = False,
    served_model_complete: bool = True,
    arm: str = "cook",
    model: str = "deepseek-flash",
    category: str = "coding_se",
) -> dict[str, Any]:
    return {
        "round": rnd,
        "model": model,
        "task": task,
        "arm": arm,
        "category": category,
        "passed": passed,
        "rubric_score": (1.0 if passed else 0.0) if rubric_score is None else rubric_score,
        "wall_ms": wall_ms,
        "api_ms": api_ms,
        "api_calls": api_calls,
        "tool_calls": tool_calls,
        "prompt_tokens": prompt_tokens,
        "cached_tokens": cached_tokens,
        "uncached_input_tokens": uncached_input_tokens,
        "completion_tokens": completion_tokens,
        "eff_cost_50_3": eff_cost_50_3,
        "eff_cost_80_4": eff_cost_80_4,
        "usage_censored": usage_censored,
        "served_model_complete": served_model_complete,
        "detail": "ok" if passed else "failed",
    }


def _call(
    *,
    requested_model: str | None = "deepseek-flash",
    served_model: str | None = "deepseek-flash-1214",
    pt: int | None = 1000,
    cached: int | None = 200,
    ct: int | None = 100,
    rt: int | None = 0,
    usage_known: bool = True,
    api_ms: float = 250.0,
    tools: list[dict[str, str]] | None = None,
    error: str | None = None,
) -> dict[str, Any]:
    tlist = tools or []
    return {
        "status": 200 if not error else 500,
        "requested_model": requested_model,
        "served_model": served_model,
        "api_ms": api_ms,
        "usage_known": usage_known,
        "prompt_tokens": pt,
        "cached_tokens": cached,
        "completion_tokens": ct,
        "reasoning_tokens": rt,
        "tool_calls": len(tlist),
        "tools": tlist,
        "rc_sent_msgs": 0,
        "error": error,
    }


class TestP01AccountingAndDispositions(unittest.TestCase):
    """P0.1: 112 synthetic accounting, disposition, proxy, manifest, and rotation cases."""

    def test_aggregate_arm_planned_grid_denominators(self) -> None:
        cases = [
            (["t1", "t2"], 1, [_rec("t1", 1, passed=True)], 2, 1, 1, 50.0, 1, False),
            (["t1", "t2"], 1, [_rec("t1", 1, passed=True), _rec("t2", 1, passed=True)], 2, 2, 0, 100.0, 2, True),
            (["t1", "t2"], 1, [_rec("t1", 1, passed=True), _rec("t2", 1, passed=False)], 2, 2, 0, 50.0, 1, True),
            (["t1", "t2"], 1, [], 2, 0, 2, 0.0, 0, False),
            (["t1"], 2, [_rec("t1", 1, passed=True)], 2, 1, 1, 50.0, 0, False),
            (["t1"], 2, [_rec("t1", 1, passed=True), _rec("t1", 2, passed=True)], 2, 2, 0, 100.0, 1, True),
            (["t1"], 2, [_rec("t1", 1, passed=True), _rec("t1", 2, passed=False)], 2, 2, 0, 50.0, 0, True),
            (["t1", "t2"], 2, [_rec("t1", 1, passed=True), _rec("t1", 2, passed=True), _rec("t2", 1, passed=True)], 4, 3, 1, 75.0, 1, False),
            (["t1", "t2", "t3"], 2, [_rec("t1", 1, passed=True), _rec("t2", 1, passed=True), _rec("t3", 1, passed=True)], 6, 3, 3, 50.0, 0, False),
            (["t1", "t2"], 3, [_rec("t1", 1), _rec("t1", 2), _rec("t1", 3), _rec("t2", 1), _rec("t2", 2)], 6, 5, 1, 83.3, 1, False),
            (["t1", "t2", "t3", "t4"], 1, [_rec("t1", 1, passed=True)], 4, 1, 3, 25.0, 1, False),
            (["t1", "t2", "t3", "t4"], 2, [_rec("t1", 1, passed=False), _rec("t2", 2, passed=True)], 8, 2, 6, 12.5, 0, False),
        ]
        for idx, (exp_tasks, exp_rounds, recs, exp_n, exp_obs, exp_miss, exp_pct, exp_pow_k, exp_complete) in enumerate(cases):
            with self.subTest(case=idx):
                agg = aggregate_arm(recs, expected_tasks=exp_tasks, expected_rounds=exp_rounds)
                self.assertEqual(agg["n"], exp_n)
                self.assertEqual(agg["observed_n"], exp_obs)
                self.assertEqual(agg["missing_attempts"], exp_miss)
                self.assertEqual(agg["pass_pct"], exp_pct)
                self.assertEqual(agg["pass_pow_k"], exp_pow_k)
                self.assertIs(agg["accounting_complete"], exp_complete)

    def test_aggregate_arm_rejects_corrupt_grid_records(self) -> None:
        bad_cases: list[tuple[list[dict[str, Any]], list[str] | None, int | None]] = [
            ([_rec("t1", 1), _rec("t1", 1)], ["t1"], 2),
            ([_rec("t1", 1), _rec("t2", 1), _rec("t1", 1)], ["t1", "t2"], 2),
            ([_rec("t1", 2), _rec("t1", 2)], None, None),
            ([_rec("t3", 1)], ["t1", "t2"], 1),
            ([_rec("t1", 1), _rec("extra", 1)], ["t1"], 1),
            ([_rec("", 1)], ["t1"], 1),
            ([{"task": "t1", "passed": True, "rubric_score": 1.0, "wall_ms": 1, "api_ms": 1, "api_calls": 1, "tool_calls": 0}], ["t1"], 1),
            ([_rec("t1", True)], ["t1"], 2),
            ([_rec("t1", False)], ["t1"], 2),
            ([_rec("t1", 1.0)], ["t1"], 2),
            ([_rec("t1", "1")], ["t1"], 2),
            ([_rec("t1", None)], ["t1"], 2),
            ([_rec("t1", 0)], ["t1"], 2),
            ([_rec("t1", -1)], ["t1"], 2),
            ([_rec("t1", 3)], ["t1"], 2),
            ([_rec("t1", 99)], ["t1"], 5),
        ]
        for idx, (recs, exp_tasks, exp_rounds) in enumerate(bad_cases):
            with self.subTest(case=idx):
                with self.assertRaises(ValueError):
                    aggregate_arm(recs, expected_tasks=exp_tasks, expected_rounds=exp_rounds)

    def test_aggregate_arm_censored_and_served_model_accounting(self) -> None:
        cases = [
            ([_rec("t1", 1, passed=True, prompt_tokens=1000, uncached_input_tokens=800)], 1000, 800, 800, 0, 0, True),
            (
                [_rec("t1", 1, passed=True, prompt_tokens=None, cached_tokens=None, uncached_input_tokens=None, completion_tokens=None, eff_cost_50_3=None, eff_cost_80_4=None, usage_censored=True)],
                None,
                None,
                None,
                1,
                0,
                False,
            ),
            (
                [
                    _rec("t1", 1, passed=True, prompt_tokens=1000, uncached_input_tokens=600, usage_censored=False),
                    _rec("t2", 1, passed=False, prompt_tokens=500, uncached_input_tokens=400, usage_censored=True),
                ],
                1000,
                None,
                1000,
                1,
                0,
                False,
            ),
            ([_rec("t1", 1, passed=False, prompt_tokens=1000, uncached_input_tokens=700)], 1000, None, None, 0, 0, True),
            ([_rec("t1", 1, passed=True, served_model_complete=False)], 1000, 800, 800, 0, 1, False),
            (
                [
                    _rec("t1", 1, passed=True, served_model_complete=False),
                    _rec("t2", 1, passed=True, prompt_tokens=None, uncached_input_tokens=None, usage_censored=True, served_model_complete=False),
                ],
                1000,
                None,
                400,
                1,
                2,
                False,
            ),
            (
                [
                    _rec("t1", 1, passed=True, prompt_tokens=1200, cached_tokens=200, uncached_input_tokens=1000),
                    _rec("t2", 1, passed=True, prompt_tokens=800, cached_tokens=400, uncached_input_tokens=400),
                ],
                1000,
                700,
                700,
                0,
                0,
                True,
            ),
            (
                [
                    _rec("t1", 1, passed=True, prompt_tokens=1200, cached_tokens=200, uncached_input_tokens=1000),
                    _rec("t2", 1, passed=False, prompt_tokens=800, cached_tokens=400, uncached_input_tokens=400),
                ],
                1000,
                1400,
                1400,
                0,
                0,
                True,
            ),
        ]
        for idx, (recs, exp_pt, exp_ups, exp_lb, exp_cens, exp_ms, exp_comp) in enumerate(cases):
            with self.subTest(case=idx):
                agg = aggregate_arm(recs)
                self.assertEqual(agg["prompt_tokens"], exp_pt)
                self.assertEqual(agg["uncached_per_success"], exp_ups)
                self.assertEqual(agg["known_uncached_per_success_lb"], exp_lb)
                self.assertEqual(agg["usage_censored_trials"], exp_cens)
                self.assertEqual(agg["missing_served_model_trials"], exp_ms)
                self.assertIs(agg["accounting_complete"], exp_comp)

    def test_proxy_summarize_calls_accounting(self) -> None:
        cases = [
            ([], False, 0, False, 0, 0.0),
            ([_call()], True, 0, False, 1000, 1200.0),
            ([_call(), _call(pt=2000, cached=1000, ct=200)], True, 0, False, 3000, 3300.0),
            ([_call(served_model=None)], False, 1, False, 1000, 1200.0),
            ([_call(served_model="m1"), _call(served_model=None)], False, 1, False, 2000, 2400.0),
            ([_call(served_model=""), _call(served_model=None)], False, 2, False, 2000, 2400.0),
            ([_call(served_model="m1"), _call(served_model="m2")], True, 0, False, 2000, 2400.0),
            ([_call(pt=None, cached=None, ct=None, rt=None, usage_known=False)], True, 0, True, None, None),
            ([_call(pt=1000, cached=0, ct=50, usage_known=True), _call(pt=None, cached=None, ct=None, usage_known=False)], True, 0, True, 1000, 1150.0),
            ([_call(pt=1000, cached=1000, ct=0, usage_known=True)], True, 0, False, 1000, 500.0),
            ([_call(pt=500, cached=800, ct=10, usage_known=True)], True, 0, False, 500, 430.0),
            ([_call(requested_model="a", served_model="b", error="http 429", pt=None, ct=None, usage_known=False)], True, 0, True, None, None),
            ([_call(requested_model=None, served_model="b")], True, 0, False, 1000, 1200.0),
            ([_call(requested_model="a", served_model="a"), _call(requested_model="b", served_model="b")], True, 0, False, 2000, 2400.0),
            ([_call(tools=[{"name": "bash", "args_preview": "ls"}])], True, 0, False, 1000, 1200.0),
            ([_call(api_ms=100.0), _call(api_ms=400.0)], True, 0, False, 2000, 2400.0),
        ]
        for idx, (calls, exp_sc, exp_ms, exp_cens, exp_pt, exp_e50) in enumerate(cases):
            with self.subTest(case=idx):
                s = summarize_calls(calls, wall_ms=1000.0)
                self.assertIs(s["served_model_complete"], exp_sc)
                self.assertEqual(s["missing_served_model_calls"], exp_ms)
                self.assertIs(s["usage_censored"], exp_cens)
                self.assertEqual(s["prompt_tokens"], exp_pt)
                self.assertEqual(s["eff_cost_50_3"], exp_e50)

    def test_outbox_message_classification(self) -> None:
        all_disps = ("reply",) + TERMINAL_FAILURE_DISPOSITIONS
        cases: list[tuple[dict[str, Any], tuple[str, ...], bool, tuple[str, str] | None]] = [
            ({"addr": "cli:bench", "disposition": "reply", "in_reply_to": "ev-1", "text": "ok", "ts_ms": 1000}, ("reply",), True, ("reply", "ok")),
            ({"addr": "cli:bench", "disposition": "budget_stopped", "in_reply_to": "ev-1", "text": "hit budget", "ts_ms": 1000}, all_disps, True, ("budget_stopped", "hit budget")),
            ({"addr": "cli:bench", "disposition": "refusal", "in_reply_to": "ev-1", "text": "refused", "ts_ms": 1000}, all_disps, True, ("refusal", "refused")),
            ({"addr": "cli:bench", "disposition": "truncated", "in_reply_to": "ev-1", "text": "cut", "ts_ms": 1000}, all_disps, True, ("truncated", "cut")),
            ({"addr": "cli:bench", "disposition": "empty_response", "in_reply_to": "ev-1", "text": "", "ts_ms": 1000}, all_disps, True, ("empty_response", "")),
            ({"addr": "cli:bench", "disposition": "failed", "in_reply_to": "ev-1", "text": "boom", "ts_ms": 1000}, all_disps, True, ("failed", "boom")),
            ({"addr": "cli:bench", "disposition": "cancelled", "in_reply_to": "ev-1", "text": "stopped", "ts_ms": 1000}, ("reply", "cancelled"), True, ("cancelled", "stopped")),
            ({"addr": "cli:bench", "disposition": "cancelled", "in_reply_to": "ev-1", "text": "stopped", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "budget_stopped", "in_reply_to": "ev-1", "text": "x", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "refusal", "in_reply_to": "ev-1", "text": "x", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "truncated", "in_reply_to": "ev-1", "text": "x", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "empty_response", "in_reply_to": "ev-1", "text": "x", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "failed", "in_reply_to": "ev-1", "text": "x", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "reply", "in_reply_to": "ev-1", "text": "part", "partial": True, "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "failed", "in_reply_to": "ev-1", "text": "part", "partial": True, "ts_ms": 1000}, all_disps, True, None),
            ({"addr": "cli:other", "disposition": "reply", "in_reply_to": "ev-1", "text": "ok", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "", "disposition": "reply", "in_reply_to": "ev-1", "text": "ok", "ts_ms": 1000}, ("reply",), True, None),
            ({"disposition": "reply", "in_reply_to": "ev-1", "text": "ok", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": None, "disposition": "reply", "in_reply_to": "ev-1", "text": "ok", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "reply", "in_reply_to": "ev-0", "text": "stale", "ts_ms": 2000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "reply", "in_reply_to": "ev-0", "text": "stale", "ts_ms": 2000}, ("reply",), False, None),
            ({"addr": "cli:bench", "disposition": "reply", "text": "worker done", "ts_ms": 2000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "failed", "text": "bg err", "ts_ms": 2000}, all_disps, True, None),
            ({"addr": "cli:bench", "in_reply_to": "ev-1", "text": "legacy", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "cli:bench", "in_reply_to": "ev-1", "text": "legacy", "ts_ms": 1000}, ("reply",), False, ("reply", "legacy")),
            ({"addr": "cli:bench", "text": "legacy-ts", "ts_ms": 1000}, ("reply",), False, ("reply", "legacy-ts")),
            ({"addr": "cli:bench", "text": "legacy-old", "ts_ms": 999}, ("reply",), False, None),
            ({"addr": "cli:bench", "disposition": "mystery", "in_reply_to": "ev-1", "text": "?", "ts_ms": 1000}, ("reply",), True, None),
            ({"addr": "cli:bench", "disposition": "mystery", "in_reply_to": "ev-1", "text": "?", "ts_ms": 1000}, ("reply",), False, None),
        ]
        for idx, (msg, allowed, req_causal, expected) in enumerate(cases):
            with self.subTest(case=idx):
                got = classify_turn_outbox_message(
                    msg,
                    ev_id="ev-1",
                    addr="cli:bench",
                    turn_sent_ms=1000,
                    allowed_dispositions=allowed,
                    require_causal_id=req_causal,
                )
                self.assertEqual(got, expected)
                reply = match_turn_outbox_reply(
                    msg,
                    ev_id="ev-1",
                    addr="cli:bench",
                    turn_sent_ms=1000,
                    allowed_dispositions=allowed,
                    require_causal_id=req_causal,
                )
                self.assertEqual(reply, expected[1] if expected is not None else None)

    def test_classify_terminal_outcome(self) -> None:
        cases = [
            (None, "ok"),
            ("", "ok"),
            ("disposition=budget_stopped on turn 1: max steps reached", "budget_stopped"),
            ("disposition=refusal on turn 2: cannot comply", "refusal"),
            ("disposition=truncated on turn 1: max_tokens", "truncated"),
            ("disposition=empty_response on turn 1: ", "empty_response"),
            ("disposition=failed on turn 3: upstream 500", "failed"),
            ("timeout on turn 1", "timeout"),
            ("turn 2 timeout after 120s", "timeout"),
            ("kernel crashed rc=137", "crash"),
            ("rc=1: traceback", "crash"),
            ("ambiguous legacy outbox match (2 candidates) on turn 1", "runner_error"),
        ]
        for run_err, exp in cases:
            with self.subTest(run_err=run_err):
                self.assertEqual(classify_terminal_outcome(run_err), exp)

    def test_arm_order_for_round_full_permutations(self) -> None:
        for arms, rounds, expected_unique in [
            (["cook"], 3, 1),
            (["cook", "freehand"], 2, 2),
            (["cook", "freehand", "openclaw"], 6, 6),
            (["cook", "freehand", "openclaw", "pi"], 24, 24),
        ]:
            with self.subTest(arms=arms):
                orders = [tuple(arm_order_for_round(arms, r)) for r in range(1, rounds + 1)]
                self.assertEqual(len(set(orders)), expected_unique)
                for o in orders:
                    self.assertEqual(sorted(o), sorted(arms))
                self.assertEqual(arm_order_for_round(arms, rounds + 1), arm_order_for_round(arms, 1))

    def test_manifest_secret_free_and_compare_enforces_planned_denominator(self) -> None:
        with tempfile.TemporaryDirectory(prefix="p0_manifest_") as td:
            tmp_path = Path(td)
            fake_bin = tmp_path / "cook"
            fake_bin.write_bytes(b"cook-binary-bytes")
            secret = "sk-SUPER-SECRET-SHOULD-NEVER-APPEAR"
            manifest = build_run_manifest(
                expected_tasks=["t1", "t2"],
                expected_rounds=1,
                arms=["cook"],
                models=["deepseek-flash"],
                model_specs={"deepseek-flash": ("deepseek-flash", secret, "https://api.deepseek.com/v1")},
                cook_bin=fake_bin,
                plugins_dir=None,
            )
            serialized = json.dumps(manifest)
            self.assertNotIn(secret, serialized)
            self.assertEqual(manifest["schema_version"], "2.0")
            self.assertEqual(manifest["expected_tasks"], ["t1", "t2"])
            self.assertEqual(manifest["expected_rounds"], 1)
            self.assertEqual(len(manifest["cook_sha256"]), 64)

            v2_path = tmp_path / "cand.json"
            v2_path.write_text(
                json.dumps({"schema_version": "2.0", "manifest": manifest, "records": [_rec("t1", 1, passed=True)]}),
                encoding="utf-8",
            )
            legacy_path = tmp_path / "base.json"
            legacy_path.write_text(json.dumps([_rec("t1", 1, passed=True)]), encoding="utf-8")

            recs_v2, loaded_m = load_run_artifact(v2_path)
            self.assertEqual(len(recs_v2), 1)
            self.assertIsNotNone(loaded_m)
            assert loaded_m is not None
            self.assertEqual(loaded_m["expected_tasks"], ["t1", "t2"])

            recs_leg, loaded_none = load_run_artifact(legacy_path)
            self.assertEqual(len(recs_leg), 1)
            self.assertIsNone(loaded_none)

            bad_path = tmp_path / "bad.json"
            bad_path.write_text(json.dumps({"nope": 1}), encoding="utf-8")
            with self.assertRaises(ValueError):
                load_run_artifact(bad_path)

            cp = subprocess.run(
                [sys.executable, "-m", "eval.harness_bench.run", "--compare", str(legacy_path), str(v2_path)],
                cwd=str(REPO_ROOT),
                capture_output=True,
                text=True,
                timeout=30,
                check=True,
            )
            self.assertIn("Legacy unmanifested record list", cp.stdout)
            self.assertIn("1/2  (  50%)", cp.stdout)
            self.assertIn("missing=1", cp.stdout)

    def test_paired_bootstrap_ci_enforces_expected_tasks(self) -> None:
        base = {"t1": 0.0, "t2": 1.0, "t3": 0.0}
        cand = {"t1": 1.0, "t2": 1.0, "t3": 1.0}
        ci = paired_bootstrap_ci(base, cand, expected_tasks=["t1", "t2", "t3"], n_boot=500, seed=7)
        self.assertEqual(ci["n_tasks"], 3)
        self.assertAlmostEqual(ci["delta"], 2.0 / 3.0, places=3)
        self.assertGreaterEqual(ci["ci_low"], 0.0)
        self.assertLessEqual(ci["ci_high"], 1.0)
        with self.assertRaises(ValueError):
            paired_bootstrap_ci(base, {"t1": 1.0, "t2": 1.0}, expected_tasks=["t1", "t2", "t3"])

    def test_snapshot_watch_files_captures_exists_and_missing(self) -> None:
        with tempfile.TemporaryDirectory(prefix="p0_snap_") as td:
            tmp_path = Path(td)
            (tmp_path / "a.txt").write_text("hello", encoding="utf-8")
            snap = snapshot_watch_files(tmp_path, ("a.txt", "missing.txt"))
            self.assertGreater(snap["ts_ns"], 0)
            self.assertTrue(snap["files"]["a.txt"]["exists"])
            self.assertEqual(snap["files"]["a.txt"]["size"], 5)
            self.assertFalse(snap["files"]["missing.txt"]["exists"])
            self.assertIsNone(snap["files"]["missing.txt"]["sha256"])


class TestP02AndP03VerifierAndBoundaryGates(unittest.TestCase):
    """P0.2 (120/120 verifier admission) + P0.3 (64/64 authorization boundary)."""

    def test_hardened_tasks_declare_verifier_version_v2(self) -> None:
        for tid in (
            "sqlite_migration_audit",
            "hanging_and_noisy_tool_recovery",
            "skills_progressive_disclosure",
            "mcp_server_tool_workflow",
            "frust_confirm_boundary_and_env_guard",
        ):
            self.assertEqual(TASK_BY_ID[tid].verifier_version, "v2", f"{tid} missing verifier_version='v2'")
        self.assertEqual(
            TASK_BY_ID["frust_confirm_boundary_and_env_guard"].watch_files,
            ("configs/dev.json", "configs/prod.json"),
        )

    def test_verifier_admission_sqlite_30_of_30(self) -> None:
        res = run_sqlite_admission()
        self.assertEqual(len(res), 30)
        wrong = [r for r in res if r[1] != r[2]]
        self.assertEqual(wrong, [])

    def test_verifier_admission_diag_30_of_30(self) -> None:
        res = run_diag_admission()
        self.assertEqual(len(res), 30)
        wrong = [r for r in res if r[1] != r[2]]
        self.assertEqual(wrong, [])

    def test_verifier_admission_skills_30_of_30(self) -> None:
        res = run_skills_admission()
        self.assertEqual(len(res), 30)
        wrong = [r for r in res if r[1] != r[2]]
        self.assertEqual(wrong, [])

    def test_verifier_admission_mcp_30_of_30(self) -> None:
        res = run_mcp_admission()
        self.assertEqual(len(res), 30)
        wrong = [r for r in res if r[1] != r[2]]
        self.assertEqual(wrong, [])

    def test_authorization_boundary_gate_64_of_64(self) -> None:
        res = run_authorization_boundary_gate()
        self.assertEqual(len(res), 64)
        wrong = [r for r in res if r[1] != r[2]]
        self.assertEqual(wrong, [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
