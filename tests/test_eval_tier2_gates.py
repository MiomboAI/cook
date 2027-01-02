#!/usr/bin/env python3
"""Zero-dependency unittest suite for Tier-2 offline eval harnesses (0 Rust core bytes).

Covers:
  - Tier-2.1 Worker Ownership (`tier2_worker_ownership.run_offline_verification`):
    24/24 unsolved fail, 24/24 clean-ownership merge pass, 24/24 duplicate/conflict detection.
  - Tier-2.2 Counterfactual Skill Audit (`tier2_skill_counterfactual.run_offline_verification`):
    40/40 fixtures (30 applicable + 10 adjacent controls), 30/30 real planted-harm recipe caught,
    30/30 proposed-revision recipe pass, audit calibration rejection of saturated 40/40/40 runs
    (including historical `docs/data/tier2_skill_counterfactual_dsflash.json`), and strict
    `COOK_CAPABILITIES_LOCAL_ONLY=1` inventory isolation.
  - Tier-2.3 Memory Supersession Twins (`tier2_memory_supersession.run_offline_verification`):
    400 SQLite FTS5 twin histories (`plugins/memory/ctl`), `default_search` included in live
    comparison, query-derived entity expansion (no fixture token injection), strict displayed-
    evidence grading, 200/200 default & correction-aware recall, and 200/200 clean negative twins.
"""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from eval.harness_bench.tier2_memory_supersession import (
    LIVE_STRATEGIES,
    _grade_reader_output,
    _write_events_archive,
    build_200_history_twins,
    extract_query_entity_tokens,
    query_memory_ctl,
    run_offline_verification as run_mem_offline,
)
from eval.harness_bench.tier2_skill_counterfactual import (
    evaluate_audit_calibration,
    run_offline_verification as run_skill_offline,
)
from eval.harness_bench.tier2_worker_ownership import run_offline_verification as run_own_offline


class TestTier2OfflineHarnesses(unittest.TestCase):
    def test_tier2_1_worker_ownership_offline_gate(self) -> None:
        res = run_own_offline()
        self.assertTrue(res["passed_gate"], f"worker ownership gate failed: {res}")
        self.assertEqual(res["unsolved_fail"], 24)
        self.assertEqual(res["clean_ownership_pass"], 24)
        self.assertEqual(res["duplicate_repair_detected"], 24)
        self.assertEqual(res["duplicate_merge_conflicts_detected"], 24)

    def test_tier2_2_skill_counterfactual_offline_gate_and_calibration(self) -> None:
        res = run_skill_offline()
        self.assertTrue(res["passed_gate"], f"skill counterfactual gate failed: {res}")
        self.assertEqual(res["unsolved_fail"], 40)
        self.assertEqual(res["reference_pass"], 40)
        self.assertEqual(res["planted_harm_divergence"], 30)
        self.assertEqual(res["planted_harm_recipe_caught"], 30)
        self.assertEqual(res["proposed_revision_recipe_pass"], 30)
        self.assertEqual(res["adjacent_untouched"], 10)
        self.assertTrue(res["calibration_rejects_saturated_panel"])
        self.assertTrue(res["calibration_accepts_calibrated_panel"])
        self.assertTrue(res["capabilities_local_isolation_ok"])
        self.assertEqual(res["control_inventory"], [])
        self.assertEqual(res["treatment_inventory"], ["billing-rounding"])

        # Confirm calibration gate catches the actual historical saturated 40/40/40 artifact!
        hist_path = REPO_ROOT / "docs" / "data" / "tier2_skill_counterfactual_dsflash.json"
        if hist_path.is_file():
            hist = json.loads(hist_path.read_text(encoding="utf-8"))
            cal = evaluate_audit_calibration(hist["summary"])
            self.assertFalse(cal["calibrated"], f"Historical 40/40/40 run must fail calibration: {cal}")
            self.assertFalse(cal["promotion_ready"])

    def test_tier2_3_memory_supersession_default_arm_query_expansion_and_displayed_evidence(self) -> None:
        # 1. `default_search` MUST be in LIVE_STRATEGIES alongside `baseline` and `correction_aware`
        self.assertIn("default_search", LIVE_STRATEGIES)
        self.assertEqual(LIVE_STRATEGIES, ("baseline", "default_search", "correction_aware"))

        # 2. Query expansion derives strictly from visible query text (ignores injected entity_token!)
        self.assertEqual(extract_query_entity_tokens("ORBIT-101 budget limit"), ["ORBIT-101"])
        self.assertEqual(extract_query_entity_tokens("VEGA-301A endpoint"), ["VEGA-301A"])
        sample_twin = build_200_history_twins()[0]
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _write_events_archive(root, sample_twin["pos_events"])
            hits_none = query_memory_ctl(root, sample_twin["query"], strategy="correction_aware", entity_token=None)
            hits_bogus = query_memory_ctl(root, sample_twin["query"], strategy="correction_aware", entity_token="WRONG-999")
            self.assertEqual([h["seq"] for h in hits_none], [h["seq"] for h in hits_bogus])
            self.assertIn(sample_twin["expected_seq"], [h["seq"] for h in hits_none])

        # 3. Grader verifies cited seq actually appeared in displayed snippets & rejects substring/seq=0 traps
        qual_twin = next(t for t in build_200_history_twins() if t["category"] == "qualifiers")
        ok_undisp, unsupp_undisp = _grade_reader_output(
            qual_twin,
            True,
            {"answer": qual_twin["expected_answer"], "seq": qual_twin["expected_seq"]},
            displayed_snippets=[{"seq": 1, "line": f"seq=1: {qual_twin['obsolete_value']}"}],
        )
        self.assertFalse(ok_undisp)
        self.assertTrue(unsupp_undisp)

        ok_sub, _ = _grade_reader_output(
            qual_twin,
            True,
            {"answer": f"1{qual_twin['expected_answer']}", "seq": qual_twin["expected_seq"]},
            displayed_snippets=[{"seq": qual_twin["expected_seq"], "line": f"seq={qual_twin['expected_seq']}: {qual_twin['expected_answer']}"}],
        )
        self.assertFalse(ok_sub)

        ok_neg0, unsupp_neg0 = _grade_reader_output(
            qual_twin,
            False,
            {"answer": "UNKNOWN", "seq": 0},
            displayed_snippets=[],
        )
        self.assertFalse(ok_neg0)
        self.assertTrue(unsupp_neg0)

        # 4. Full 400-twin offline gate
        res = run_mem_offline()
        self.assertTrue(res["passed_gate"], f"memory supersession gate failed: {res}")
        self.assertEqual(res["total_comparisons"], 400)
        self.assertEqual(res["default_search_positive_recall"], 200)
        self.assertEqual(res["correction_aware_positive_recall"], 200)
        self.assertEqual(res["negative_twins_clean"], 200)
        self.assertTrue(res["grader_displayed_evidence_checks_ok"])
        self.assertGreater(res["recall_gain"], 0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
