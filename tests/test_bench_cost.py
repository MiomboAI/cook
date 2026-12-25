"""Cost includes retries, failed attempts and partial usage reports."""

import unittest

from eval.harness_bench.proxy import summarize_calls
from eval.harness_bench.run import aggregate_arm


def attempt(rnd, success, *, dropped=False):
    call = dict(api_ms=1, usage_known=True, prompt_tokens=13, completion_tokens=5, cached_tokens=2,
                tool_calls=0, tools=[], rc_sent_msgs=0, error=None)
    calls = [call]
    if dropped:
        calls.insert(0, dict(call, usage_known=False, prompt_tokens=None, completion_tokens=None, error="EOF"))
    return dict(task="t", round=rnd, passed=success, operational_passed=success, rubric_score=int(success),
                usage_complete=not dropped, **summarize_calls(calls, 10))


class CostTests(unittest.TestCase):
    def test_partial_retry_and_failure_contribute_to_effective_spend(self):
        summary = aggregate_arm([attempt(1, False), attempt(2, True, dropped=True)],
                                expected_tasks=["t"], expected_rounds=2)
        self.assertEqual((summary["metered_attempts"], summary["http_attempts"]), (2, 3))
        self.assertFalse(summary["cost_complete"])
        self.assertEqual(summary["eff50_per_verified_success"], 54)
        self.assertEqual(summary["eff80_per_verified_success"], 62.8)

    def test_cost_undefined_without_verified_success_or_usage(self):
        for row in [attempt(1, False), dict(attempt(1, True), usage_known_calls=0, usage_complete=False)]:
            summary = aggregate_arm([row], expected_tasks=["t"], expected_rounds=2)
            self.assertIsNone(summary["eff50_per_verified_success"])
            self.assertFalse(summary["cost_complete"])
