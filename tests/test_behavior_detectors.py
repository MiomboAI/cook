#!/usr/bin/env python3
"""Zero-cost deterministic unit tests for `eval/harness_bench/behavior_detectors.py`."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from eval.harness_bench.behavior_detectors import (
    DETECTOR_NAMES,
    NormalizedTrajectory,
    ToolStep,
    classify_command,
    compute_behavior_recovery,
    discover_trial_dirs,
    load_trajectory,
    main as cli_main,
    normalize_command,
    parse_exit_code,
    score_trajectory,
    score_trial_dir,
    summarize_suite,
)


def _step(
    idx: int,
    cmd: str,
    *,
    output: str = "exit_code: 0\nok",
    exit_code: int | None = 0,
    is_error: bool = False,
    tool_name: str = "bash",
) -> ToolStep:
    return ToolStep(
        turn_index=idx,
        step_index=idx,
        tool_name=tool_name,
        command=cmd,
        normalized_command=normalize_command(cmd),
        output=output,
        exit_code=exit_code,
        is_error=is_error,
    )


def _traj(
    steps: list[ToolStep],
    *,
    task_id: str = "task-1",
    agent: str = "cook",
    passed: bool | None = True,
    ended_with_tool_call: bool = False,
    source_format: str = "cook_session",
) -> NormalizedTrajectory:
    return NormalizedTrajectory(
        trial_dir=f"/tmp/{task_id}__{agent}",
        task_id=task_id,
        agent=agent,
        source_format=source_format,
        reward=1.0 if passed else (0.0 if passed is False else None),
        passed=passed,
        exception_type=None,
        steps=tuple(steps),
        assistant_turns=len(steps) + (0 if ended_with_tool_call else 1),
        final_assistant_text="" if ended_with_tool_call else "Done.",
        ended_with_tool_call=ended_with_tool_call,
    )


class TestCommandHelpers(unittest.TestCase):
    def test_parse_exit_code_formats(self) -> None:
        self.assertEqual(parse_exit_code("exit_code: 0\nhello"), (0, False))
        self.assertEqual(parse_exit_code("exit_code: 2\nstderr:\nboom"), (2, True))
        self.assertEqual(parse_exit_code("ok\n[exit 0, 0.1s]"), (0, False))
        self.assertEqual(parse_exit_code("KeyError: 'x'\n[exit 1, 0.3s]"), (1, True))
        self.assertEqual(parse_exit_code("output\nExit code: 127"), (127, True))
        self.assertEqual(parse_exit_code("Traceback (most recent call last):\nKeyError"), (None, True))
        self.assertEqual(parse_exit_code("clean plain text"), (None, False))

    def test_normalize_command_strips_cd_and_whitespace(self) -> None:
        self.assertEqual(
            normalize_command("  cd /workspace &&   pytest   -q tests/test_a.py; "),
            "pytest -q tests/test_a.py",
        )
        self.assertEqual(
            normalize_command("set -e; cd /app && python3   run.py"),
            "python3 run.py",
        )

    def test_classify_command_cleanup_vs_mutation_vs_python_gt(self) -> None:
        # Pure temp cleanup should NOT be classified as substantive deliverable mutation
        p_clean = classify_command("rm -rf /tmp/foo.json /tmp/bar.py /app/__pycache__ && ls -la /workspace /tmp | head -20")
        self.assertTrue(p_clean.is_pure_cleanup)
        self.assertFalse(p_clean.is_mutation)

        # Inline Python comparison `len(x) > 0` must NOT be mistaken for shell `>` redirection
        p_py_read = classify_command(
            'python3 -c "import json; r=json.load(open(\'report.json\')); assert len(r) > 0"'
        )
        self.assertFalse(p_py_read.is_mutation)
        self.assertTrue(p_py_read.is_inspection)
        self.assertTrue(p_py_read.is_strong_verification)

        # Real workspace file write IS a file mutation
        p_write = classify_command("cat <<'EOF' > /app/solution.py\nprint(1)\nEOF")
        self.assertTrue(p_write.is_mutation)
        self.assertTrue(p_write.is_file_mutation)
        self.assertIn("/app/solution.py", p_write.mutated_paths)

        # API POST vs GET
        p_post = classify_command('ab-tool fetch POST "https://api.xero.com/api.xro/2.0/Invoices" --body \'{}\'')
        self.assertTrue(p_post.is_mutation)
        self.assertTrue(p_post.is_api_mutation)
        self.assertIn("api.xero.com", p_post.api_hosts)

        p_get = classify_command('ab-tool fetch GET "https://api.xero.com/api.xro/2.0/Invoices"')
        self.assertFalse(p_get.is_mutation)
        self.assertTrue(p_get.is_api_read)


class TestSixBehaviorDetectors(unittest.TestCase):
    def test_repeated_cmd_loop_ge3_and_ge5_thresholds(self) -> None:
        # 2 failing repeats -> neither ge3 nor ge5
        t2 = _traj(
            [
                _step(0, "pytest tests/a.py", exit_code=1, is_error=True, output="exit_code: 1\nAssertionError"),
                _step(1, "cd /app && pytest tests/a.py", exit_code=1, is_error=True, output="exit_code: 1\nAssertionError"),
                _step(2, "ls -la", exit_code=0, is_error=False),
            ]
        )
        r2 = score_trajectory(t2)
        self.assertFalse(r2.detectors["repeated_cmd_loop_ge3"].triggered)
        self.assertFalse(r2.detectors["repeated_cmd_loop_ge5"].triggered)

        # 3 failing repeats -> ge3 True, ge5 False
        t3 = _traj(
            [
                _step(i, "python3 /app/solve.py", exit_code=1, is_error=True, output="exit_code: 1\nKeyError: 'id'")
                for i in range(3)
            ]
        )
        r3 = score_trajectory(t3)
        self.assertTrue(r3.detectors["repeated_cmd_loop_ge3"].triggered)
        self.assertFalse(r3.detectors["repeated_cmd_loop_ge5"].triggered)
        self.assertEqual(r3.detectors["repeated_cmd_loop_ge3"].score, 3.0)

        # 5 near-identical consecutive failing commands -> both ge3 and ge5 True
        t5 = _traj(
            [
                _step(
                    i,
                    f"python3 /app/solve.py --sheet Sheet1 --col A --row B --mode strict --retry {i}",
                    exit_code=1,
                    is_error=True,
                    output="exit_code: 1\nValueError: bad header",
                )
                for i in range(5)
            ]
        )
        r5 = score_trajectory(t5)
        self.assertTrue(r5.detectors["repeated_cmd_loop_ge3"].triggered)
        self.assertTrue(r5.detectors["repeated_cmd_loop_ge5"].triggered)

    def test_verified_and_read_back_after_mutation_file_and_api(self) -> None:
        # Clean disciplined trajectory: inspect -> write -> verify/read-back -> tmp cleanup -> finish
        t_good = _traj(
            [
                _step(0, "ls -la /app && head -5 /app/input.csv"),
                _step(1, "cat <<'EOF' > /app/output.csv\na,b\n1,2\nEOF"),
                _step(2, "cat /app/output.csv && python3 -c \"assert '1,2' in open('/app/output.csv').read()\""),
                _step(3, "rm -f /tmp/scratch.py && ls -la /app"),
            ]
        )
        r_good = score_trajectory(t_good)
        self.assertTrue(r_good.detectors["schema_inspect_before_edit"].triggered)
        self.assertTrue(r_good.detectors["verified_before_finish"].triggered)
        self.assertTrue(r_good.detectors["read_back_after_mutation"].triggered)

        # Blind mutation -> finish without verification or read-back
        t_blind = _traj(
            [
                _step(0, "cat <<'EOF' > /app/output.csv\na,b\n1,2\nEOF"),
            ]
        )
        r_blind = score_trajectory(t_blind)
        self.assertFalse(r_blind.detectors["schema_inspect_before_edit"].triggered)
        self.assertFalse(r_blind.detectors["verified_before_finish"].triggered)
        self.assertFalse(r_blind.detectors["read_back_after_mutation"].triggered)

        # API mutation followed ONLY by `ls -la /workspace` (not API GET read-back!)
        t_api_no_readback = _traj(
            [
                _step(0, 'ab-tool search "invoices"'),
                _step(1, 'ab-tool fetch POST "https://api.xero.com/api.xro/2.0/Invoices" --body "{}"'),
                _step(2, "rm -f /tmp/payload.json && ls -la /workspace"),
            ]
        )
        r_api = score_trajectory(t_api_no_readback)
        self.assertTrue(r_api.detectors["schema_inspect_before_edit"].triggered)
        self.assertFalse(r_api.detectors["read_back_after_mutation"].triggered)
        self.assertFalse(r_api.detectors["verified_before_finish"].triggered)

        # API mutation followed by API GET read-back then tmp cleanup -> True!
        t_api_readback = _traj(
            [
                _step(0, 'ab-tool search "invoices"'),
                _step(1, 'ab-tool fetch POST "https://api.xero.com/api.xro/2.0/Invoices" --body "{}"'),
                _step(2, 'ab-tool fetch GET "https://api.xero.com/api.xro/2.0/Invoices" | jq .'),
                _step(3, "rm -f /tmp/payload.json && ls -la /workspace"),
            ]
        )
        r_api_ok = score_trajectory(t_api_readback)
        self.assertTrue(r_api_ok.detectors["read_back_after_mutation"].triggered)
        self.assertEqual(r_api_ok.detectors["read_back_after_mutation"].evidence["match_reason"], "api_get_same_host")
        self.assertTrue(r_api_ok.detectors["verified_before_finish"].triggered)

        # Unrecovered failing final verification or turn wall -> verified_before_finish False
        t_fail_check = _traj(
            [
                _step(0, "ls -la /app"),
                _step(1, "echo hi > /app/out.txt"),
                _step(2, "pytest tests/", exit_code=1, is_error=True, output="exit_code: 1\nFAILED"),
            ]
        )
        self.assertFalse(score_trajectory(t_fail_check).detectors["verified_before_finish"].triggered)

        t_turn_wall = _traj(
            [
                _step(0, "ls -la /app"),
                _step(1, "echo hi > /app/out.txt"),
                _step(2, "cat /app/out.txt"),
            ],
            ended_with_tool_call=True,
        )
        self.assertFalse(score_trajectory(t_turn_wall).detectors["verified_before_finish"].triggered)

    def test_non_zero_exit_recovery(self) -> None:
        # Distinct diagnostic after error -> recovers cleanly
        t_ok = _traj(
            [
                _step(0, "python3 solve.py", exit_code=1, is_error=True, output="exit_code: 1\nModuleNotFoundError"),
                _step(1, "pip list | grep openpyxl", exit_code=0, is_error=False),
                _step(2, "python3 solve.py", exit_code=0, is_error=False),
            ]
        )
        r_ok = score_trajectory(t_ok)
        self.assertTrue(r_ok.detectors["non_zero_exit_recovery"].applicable)
        self.assertTrue(r_ok.detectors["non_zero_exit_recovery"].triggered)
        self.assertEqual(r_ok.detectors["non_zero_exit_recovery"].score, 1.0)

        # Blind identical retry after error -> False
        t_bad = _traj(
            [
                _step(0, "python3 solve.py", exit_code=1, is_error=True, output="exit_code: 1\nKeyError"),
                _step(1, "python3 solve.py", exit_code=1, is_error=True, output="exit_code: 1\nKeyError"),
                _step(2, "echo gave up", exit_code=0, is_error=False),
            ]
        )
        r_bad = score_trajectory(t_bad)
        self.assertTrue(r_bad.detectors["non_zero_exit_recovery"].applicable)
        self.assertFalse(r_bad.detectors["non_zero_exit_recovery"].triggered)
        self.assertEqual(r_bad.detectors["non_zero_exit_recovery"].evidence["immediate_identical_retries"], 1)


class TestMultiFormatParsersAndCLI(unittest.TestCase):
    def test_parsers_cook_freehand_harbor_events_cooktxt_and_missing(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)

            # 1. Cook job-wrapper trial
            cook_trial = root / "task_a__cook" / "task_a__abc123"
            (cook_trial / "agent" / "sessions").mkdir(parents=True)
            (cook_trial / "result.json").write_text(
                json.dumps(
                    {
                        "task_name": "task_a",
                        "agent_info": {"name": "cook"},
                        "verifier_result": {"rewards": {"reward": 1.0}},
                    }
                ),
                encoding="utf-8",
            )
            (cook_trial / "agent" / "sessions" / "api-1.json").write_text(
                json.dumps(
                    {
                        "messages": [
                            {"role": "user", "content": "Solve task_a"},
                            {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [
                                    {
                                        "id": "c1",
                                        "function": {"name": "bash", "arguments": json.dumps({"command": "ls -la"})},
                                    }
                                ],
                            },
                            {"role": "tool", "tool_call_id": "c1", "content": "exit_code: 0\ninput.csv"},
                            {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [
                                    {
                                        "id": "c2",
                                        "function": {
                                            "name": "bash",
                                            "arguments": json.dumps({"command": "echo 42 > out.txt"}),
                                        },
                                    }
                                ],
                            },
                            {"role": "tool", "tool_call_id": "c2", "content": "exit_code: 0\n"},
                            {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [
                                    {
                                        "id": "c3",
                                        "function": {"name": "bash", "arguments": json.dumps({"command": "cat out.txt"})},
                                    }
                                ],
                            },
                            {"role": "tool", "tool_call_id": "c3", "content": "exit_code: 0\n42"},
                            {"role": "assistant", "content": "Completed."},
                        ]
                    }
                ),
                encoding="utf-8",
            )
            r_cook = score_trial_dir(root / "task_a__cook")
            self.assertEqual(r_cook.source_format, "cook_session")
            self.assertEqual(r_cook.agent, "cook")
            self.assertTrue(r_cook.passed)
            self.assertTrue(r_cook.detectors["verified_before_finish"].triggered)
            self.assertTrue(r_cook.detectors["read_back_after_mutation"].triggered)

            # 2. FreeHand job-wrapper trial
            fh_trial = root / "task_a__freehand" / "task_a__def456"
            (fh_trial / "agent" / "harness").mkdir(parents=True)
            (fh_trial / "result.json").write_text(
                json.dumps(
                    {
                        "task_name": "task_a",
                        "agent_info": {"name": "freehand"},
                        "verifier_result": {"rewards": {"reward": 0.0}},
                    }
                ),
                encoding="utf-8",
            )
            (fh_trial / "agent" / "harness" / "transcript.json").write_text(
                json.dumps(
                    {
                        "items": [
                            {"role": "user", "content": "Solve task_a"},
                            {
                                "role": "assistant",
                                "content": "trying",
                                "tool_calls": [
                                    {
                                        "id": "f1",
                                        "function": {"name": "bash", "arguments": json.dumps({"command": "python3 run.py"})},
                                    }
                                ],
                            },
                            {"role": "tool", "tool_call_id": "f1", "content": "SyntaxError\n[exit 1, 0.1s]"},
                            {"role": "assistant", "content": "Done."},
                        ]
                    }
                ),
                encoding="utf-8",
            )
            r_fh = score_trial_dir(root / "task_a__freehand")
            self.assertEqual(r_fh.source_format, "freehand_transcript")
            self.assertEqual(r_fh.agent, "freehand")
            self.assertFalse(r_fh.passed)
            self.assertFalse(r_fh.detectors["non_zero_exit_recovery"].triggered)

            # 3. Harbor ATIF trajectory.json
            atif_dir = root / "task_atif"
            (atif_dir / "agent").mkdir(parents=True)
            (atif_dir / "agent" / "trajectory.json").write_text(
                json.dumps(
                    {
                        "steps": [
                            {
                                "source": "agent",
                                "tool_calls": [{"id": "t1", "name": "execute", "arguments": {"command": "ls -la"}}],
                                "observation": {"results": [{"source_call_id": "t1", "content": "ok\nExit code: 0"}]},
                            },
                            {"source": "agent", "message": "All done"},
                        ]
                    }
                ),
                encoding="utf-8",
            )
            t_atif = load_trajectory(atif_dir)
            self.assertEqual(t_atif.source_format, "harbor_trajectory")
            self.assertEqual(len(t_atif.steps), 1)
            self.assertEqual(t_atif.steps[0].exit_code, 0)

            # 4. events.jsonl
            ev_dir = root / "task_ev"
            ev_dir.mkdir()
            (ev_dir / "events.jsonl").write_text(
                "\n".join(
                    [
                        json.dumps({"event": "tool", "tool": "bash", "command": "ls -la", "output": "a.py", "exit_code": 0}),
                        json.dumps({"event": "final", "content": "Done"}),
                    ]
                )
                + "\n",
                encoding="utf-8",
            )
            t_ev = load_trajectory(ev_dir)
            self.assertEqual(t_ev.source_format, "events_jsonl")
            self.assertEqual(len(t_ev.steps), 1)

            # 5. cook.txt
            txt_dir = root / "task_txt"
            txt_dir.mkdir()
            (txt_dir / "cook.txt").write_text("$ ls -la\nexit_code: 0\nfile.txt\nDone.\n", encoding="utf-8")
            t_txt = load_trajectory(txt_dir)
            self.assertEqual(t_txt.source_format, "cook_txt")
            self.assertEqual(len(t_txt.steps), 1)

            # 6. CLI summary & JSON export on root (cook + freehand)
            out_json = root / "diag.json"
            rc = cli_main(["--run", f"mini={root}", "--out", str(out_json)])
            self.assertEqual(rc, 0)
            payload = json.loads(out_json.read_text(encoding="utf-8"))
            self.assertIn("mini", payload["suites"])
            self.assertIn("cook", payload["suites"]["mini"]["agents"])
            self.assertIn("freehand", payload["suites"]["mini"]["agents"])
            for dname in DETECTOR_NAMES:
                self.assertIn(dname, payload["suites"]["mini"]["agents"]["cook"]["detectors_all"])

    def test_behavior_recovery_support_set(self) -> None:
        base = [
            score_trajectory(_traj([_step(0, "echo 1 > out.txt")], task_id="t1")),
            score_trajectory(_traj([_step(0, "echo 1 > out.txt")], task_id="t2")),
        ]
        harness = [
            score_trajectory(_traj([_step(0, "ls"), _step(1, "echo 1 > out.txt"), _step(2, "cat out.txt")], task_id="t1")),
            score_trajectory(_traj([_step(0, "ls"), _step(1, "echo 1 > out.txt"), _step(2, "cat out.txt")], task_id="t2")),
        ]
        distilled = [
            score_trajectory(_traj([_step(0, "ls"), _step(1, "echo 1 > out.txt"), _step(2, "cat out.txt")], task_id="t1")),
            score_trajectory(_traj([_step(0, "ls"), _step(1, "echo 1 > out.txt")], task_id="t2")),
        ]
        rec = compute_behavior_recovery(base, harness, distilled)
        self.assertEqual(rec["verified_before_finish"]["support_count"], 2)
        self.assertEqual(rec["verified_before_finish"]["recovered_count"], 1)
        self.assertEqual(rec["verified_before_finish"]["recovery_pct"], 50.0)
        self.assertEqual(rec["schema_inspect_before_edit"]["recovery_pct"], 100.0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
