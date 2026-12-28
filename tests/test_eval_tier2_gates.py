#!/usr/bin/env python3
"""Zero-dependency unittest suite for Tier-2 offline eval harnesses (0 Rust core bytes).

Covers:
  - Tier-2.1 Worker Ownership (`tier2_worker_ownership.run_offline_verification`):
    24/24 unsolved fail, 24/24 clean-ownership merge pass, 24/24 duplicate/conflict detection.
  - Tier-2.2 Counterfactual Skill Audit (`tier2_skill_counterfactual.run_offline_verification`):
    40/40 fixtures (30 applicable + 10 adjacent controls), 30/30 planted-harm divergence,
    and strict `COOK_CAPABILITIES_LOCAL_ONLY=1` inventory isolation.
  - Tier-2.3 Memory Supersession Twins (`tier2_memory_supersession.run_offline_verification`):
    400 SQLite FTS5 twin histories (`plugins/memory/ctl`), 200/200 correction-aware recall,
    strict positive recall lift over baseline, and 200/200 clean negative twins.
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from eval.harness_bench.tier2_memory_supersession import run_offline_verification as run_mem_offline
from eval.harness_bench.tier2_skill_counterfactual import run_offline_verification as run_skill_offline
from eval.harness_bench.tier2_worker_ownership import run_offline_verification as run_own_offline


class TestTier2OfflineHarnesses(unittest.TestCase):
    def test_tier2_1_worker_ownership_offline_gate(self) -> None:
        res = run_own_offline()
        self.assertTrue(res["passed_gate"], f"worker ownership gate failed: {res}")
        self.assertEqual(res["unsolved_fail"], 24)
        self.assertEqual(res["clean_ownership_pass"], 24)
        self.assertEqual(res["duplicate_repair_detected"], 24)
        self.assertEqual(res["duplicate_merge_conflicts_detected"], 24)

    def test_tier2_2_skill_counterfactual_offline_gate(self) -> None:
        res = run_skill_offline()
        self.assertTrue(res["passed_gate"], f"skill counterfactual gate failed: {res}")
        self.assertEqual(res["unsolved_fail"], 40)
        self.assertEqual(res["reference_pass"], 40)
        self.assertEqual(res["planted_harm_divergence"], 30)
        self.assertEqual(res["adjacent_untouched"], 10)
        self.assertTrue(res["capabilities_local_isolation_ok"])
        self.assertEqual(res["control_inventory"], [])
        self.assertEqual(res["treatment_inventory"], ["billing-rounding"])

    def test_tier2_3_memory_supersession_twins_offline_gate(self) -> None:
        res = run_mem_offline()
        self.assertTrue(res["passed_gate"], f"memory supersession gate failed: {res}")
        self.assertEqual(res["total_comparisons"], 400)
        self.assertEqual(res["default_search_positive_recall"], 200)
        self.assertEqual(res["correction_aware_positive_recall"], 200)
        self.assertEqual(res["negative_twins_clean"], 200)
        self.assertGreater(res["recall_gain"], 0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
