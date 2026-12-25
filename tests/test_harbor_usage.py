"""Offline tests of native request telemetry passed to Harbor."""

import asyncio
import json
import runpy
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch


class HarborUsageTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Only _collect is exercised. Avoid importing Harbor or starting a container.
        with patch.dict(sys.modules, {
            "harbor.agents.base": SimpleNamespace(BaseAgent=object),
            "harbor.environments.base": SimpleNamespace(BaseEnvironment=object),
            "harbor.models.agent.context": SimpleNamespace(AgentContext=object),
        }):
            adapter = Path(__file__).resolve().parents[1] / "eval" / "harness_bench" / "harbor_adapter.py"
            cls.agent_class = runpy.run_path(str(adapter))["CookHarborAgent"]

    def collect(self, usage):
        async def execute(command):
            raw = json.dumps({"outcome": "completed", "usage": usage}) if "result.json" in command else ""
            return SimpleNamespace(return_code=0, stdout=raw)

        async def download(*_):
            pass

        with tempfile.TemporaryDirectory() as tmp:
            agent = self.agent_class.__new__(self.agent_class)
            agent.logs_dir = Path(tmp)
            agent.root = "/cook"
            agent._t0 = 0
            agent._last_turn_timeout_s = None
            agent.protocol = "openai"
            context = SimpleNamespace()
            environment = SimpleNamespace(exec=execute, download_dir=download)
            asyncio.run(agent._collect(environment, context, exit_code=0))
            return context

    def test_complete_requests_and_legacy_usage(self):
        tokens = dict(input_tokens=20, output_tokens=7)
        legacy = self.collect(tokens)
        self.assertTrue(legacy.metadata["usage_known"])
        self.assertIsNone(legacy.metadata["http_attempts"])
        self.assertIsNone(legacy.metadata["usage_complete"])
        full = self.collect(dict(tokens, api_calls=2, usage_steps=2, usage_complete=True,
                                 http_attempts=2, http_retries=0, http_retries_by_cause={}))
        self.assertTrue(full.metadata["usage_known"])
        self.assertEqual(full.n_input_tokens, 20)
        self.assertEqual(full.metadata["http_attempts"], 2)
        self.assertEqual(full.metadata["usage_steps"], 2)
        self.assertEqual(full.metadata["http_retries"], 0)

    def test_recovered_stream_keeps_observations_without_claiming_total_spend(self):
        context = self.collect(dict(api_calls=1, usage_steps=1, http_attempts=2, http_retries=1,
                                    http_retries_by_cause={"stream": 1}, usage_complete=False,
                                    input_tokens=42, output_tokens=9))
        self.assertFalse(context.metadata["usage_known"])
        self.assertIsNone(context.n_input_tokens)
        self.assertIsNone(context.n_output_tokens)
        self.assertEqual(context.metadata["observed_input_tokens"], 42)
        self.assertEqual(context.metadata["observed_output_tokens"], 9)
        self.assertEqual(context.metadata["http_retries_by_cause"], {"stream": 1})
        self.assertEqual(context.metadata["http_retries"], 1)
        self.assertEqual(context.metadata["http_attempts"], 2)

    def test_counter_only_turn_has_unknown_token_totals(self):
        context = self.collect(dict(api_calls=0, usage_steps=0, usage_complete=False,
                                    http_attempts=1, http_retries=0))
        self.assertEqual(context.metadata["http_attempts"], 1)
        self.assertIsNone(context.metadata["observed_input_tokens"])
        self.assertIsNone(context.n_input_tokens)
        self.assertFalse(context.metadata["usage_complete"])

    def test_forged_complete_flag_cannot_hide_an_unmetered_attempt(self):
        base = dict(api_calls=2, usage_steps=2, usage_complete=True, input_tokens=7, output_tokens=1)
        for extra in (
            {"http_attempts": 3, "http_retries": 0},
            {"http_attempts": 2, "http_retries": 1},
            {"http_attempts": 2}, {"http_retries": 0},
            {"http_attempts": 2.0, "http_retries": 0},
            {"http_attempts": 2, "http_retries": False},
            {"http_attempts": 2, "http_retries": 0, "http_retries_by_cause": {"stream": 1}},
            {"http_attempts": 2, "http_retries": 0, "http_retries_by_cause": {"stream": False}},
        ):
            with self.subTest(extra=extra):
                context = self.collect({**base, **extra})
                self.assertFalse(context.metadata["usage_complete"])
                self.assertFalse(context.metadata["usage_known"])
                self.assertIsNone(context.n_output_tokens)


if __name__ == "__main__":
    unittest.main()
