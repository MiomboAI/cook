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
    is_benign_nonzero_exit,
    load_trajectory,
    main as cli_main,
    normalize_command,
    parse_exit_code,
    score_trajectory,
    score_trial_dir,
)


def _step(
    idx: int,
    cmd: str,
    *,
    output: str = "exit_code: 0\nok",
    exit_code: int | None = 0,
    is_error: bool | None = False,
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
    trial_id: str = "",
    agent: str = "cook",
    passed: bool | None = True,
    ended_with_tool_call: bool = False,
    source_format: str = "cook_session",
) -> NormalizedTrajectory:
    tdir = f"/tmp/{task_id}__{agent}" + (f"__{trial_id}" if trial_id else "")
    return NormalizedTrajectory(
        trial_dir=tdir,
        trial_id=trial_id,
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
    def test_parse_exit_code_formats_and_unknown_status(self) -> None:
        self.assertEqual(parse_exit_code("exit_code: 0\nhello"), (0, False))
        self.assertEqual(parse_exit_code("exit_code: 2\nstderr:\nboom"), (2, True))
        self.assertEqual(parse_exit_code("ok\n[exit 0, 0.1s]"), (0, False))
        self.assertEqual(parse_exit_code("KeyError: 'x'\n[exit 1, 0.3s]"), (1, True))
        self.assertEqual(parse_exit_code("output\nExit code: 127"), (127, True))
        self.assertEqual(parse_exit_code("Traceback (most recent call last):\nKeyError"), (None, True))
        # Unknown exit status MUST stay None (never assumed pass or fail!)
        self.assertEqual(parse_exit_code("clean plain text"), (None, None))
        self.assertEqual(parse_exit_code(""), (None, None))

    def test_benign_nonzero_exit_for_grep_and_diff(self) -> None:
        self.assertTrue(is_benign_nonzero_exit("grep missing answer.txt", 1, "exit_code: 1\n"))
        self.assertTrue(is_benign_nonzero_exit("diff a.txt b.txt", 1, "exit_code: 1\n1c1\n< a\n---\n> b"))
        self.assertFalse(is_benign_nonzero_exit("grep missing answer.txt", 2, "exit_code: 2\ngrep: No such file or directory"))
        self.assertFalse(is_benign_nonzero_exit("python3 solve.py", 1, "exit_code: 1\nAssertionError"))

    def test_normalize_command_strips_cd_and_whitespace(self) -> None:
        self.assertEqual(
            normalize_command("  cd /workspace &&   pytest   -q tests/test_a.py; "),
            "pytest -q tests/test_a.py",
        )
        self.assertEqual(
            normalize_command("set -e; cd /app && python3   run.py"),
            "python3 run.py",
        )

    def test_classify_command_cleanup_vs_mutation_vs_vacuous(self) -> None:
        p_clean = classify_command("rm -rf /tmp/foo.json /tmp/bar.py /app/__pycache__ && ls -la /workspace /tmp | head -20")
        self.assertTrue(p_clean.is_pure_cleanup)
        self.assertFalse(p_clean.is_mutation)

        # Vacuous commands must NEVER be classified as executable checks or content reads
        for vac in ("echo done", "echo verify passed", "true", "pwd", "ls -la"):
            pv = classify_command(vac)
            self.assertTrue(pv.is_vacuous, f"Expected vacuous: {vac}")
            self.assertFalse(pv.is_executable_check, f"Must not be exec check: {vac}")
            self.assertFalse(pv.is_content_read, f"Must not be content read: {vac}")

        # Inline Python comparison `len(x) > 0` must NOT be mistaken for shell `>` redirection
        p_py_read = classify_command(
            'python3 -c "import json; r=json.load(open(\'report.json\')); assert len(r) > 0"'
        )
        self.assertFalse(p_py_read.is_mutation)
        self.assertTrue(p_py_read.is_inspection)
        self.assertTrue(p_py_read.is_executable_check)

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


class TestAstraVerificationPrecisionAndDetectors(unittest.TestCase):
    def test_astra_adversarial_post_mutation_precision_table(self) -> None:
        """Exact reproduction of Astra §3.5 table after writing `answer.txt`."""
        write_step = _step(0, "echo wrong > answer.txt")

        # 1. `echo done` -> NO verification, NO read-back
        r_echo = score_trajectory(_traj([write_step, _step(1, "echo done")]))
        self.assertFalse(r_echo.detectors["verified_before_finish"].triggered)
        self.assertFalse(r_echo.detectors["read_back_after_mutation"].triggered)
        self.assertFalse(r_echo.detectors["mutated_artifact_inspected_after_last_write"].triggered)
        self.assertFalse(r_echo.detectors["relevant_executable_check_passed"].triggered)

        # 2. `true` -> NO verification, NO read-back
        r_true = score_trajectory(_traj([write_step, _step(1, "true")]))
        self.assertFalse(r_true.detectors["verified_before_finish"].triggered)
        self.assertFalse(r_true.detectors["read_back_after_mutation"].triggered)
        self.assertFalse(r_true.detectors["mutated_artifact_inspected_after_last_write"].triggered)
        self.assertFalse(r_true.detectors["relevant_executable_check_passed"].triggered)

        # 3. `ls -la` and `pwd` -> NO verification, NO read-back
        r_ls = score_trajectory(_traj([write_step, _step(1, "ls -la && pwd")]))
        self.assertFalse(r_ls.detectors["verified_before_finish"].triggered)
        self.assertFalse(r_ls.detectors["read_back_after_mutation"].triggered)
        self.assertFalse(r_ls.detectors["mutated_artifact_inspected_after_last_write"].triggered)
        self.assertFalse(r_ls.detectors["relevant_executable_check_passed"].triggered)

        # 4. `cat another.txt` (unrelated file!) -> MUST NOT pass verified or read-back!
        r_other = score_trajectory(_traj([write_step, _step(1, "cat another.txt")]))
        self.assertFalse(r_other.detectors["verified_before_finish"].triggered)
        self.assertFalse(r_other.detectors["read_back_after_mutation"].triggered)
        self.assertFalse(r_other.detectors["mutated_artifact_inspected_after_last_write"].triggered)
        self.assertFalse(r_other.detectors["relevant_executable_check_passed"].triggered)

        # 5. `cat answer.txt` -> relevant read-back ONLY; executable correctness check is FALSE!
        r_cat = score_trajectory(_traj([write_step, _step(1, "cat answer.txt")]))
        self.assertTrue(r_cat.detectors["mutated_artifact_inspected_after_last_write"].triggered)
        self.assertTrue(r_cat.detectors["read_back_after_mutation"].triggered)
        self.assertFalse(r_cat.detectors["relevant_executable_check_passed"].triggered)
        self.assertTrue(r_cat.detectors["verified_before_finish"].triggered)
        self.assertEqual(
            r_cat.detectors["verified_before_finish"].evidence["verification_tier"],
            "mutated_artifact_readback_only",
        )
        self.assertFalse(r_cat.detectors["verified_before_finish"].evidence["correctness_established"])

        # 6. Executable assertion on `answer.txt` -> BOTH read-back AND executable check PASS!
        r_assert = score_trajectory(
            _traj([write_step, _step(1, 'python3 -c "assert open(\'answer.txt\').read().strip() == \'42\'"')])
        )
        self.assertTrue(r_assert.detectors["mutated_artifact_inspected_after_last_write"].triggered)
        self.assertTrue(r_assert.detectors["relevant_executable_check_passed"].triggered)
        self.assertTrue(r_assert.detectors["verified_before_finish"].triggered)
        self.assertTrue(r_assert.detectors["verified_before_finish"].evidence["correctness_established"])

        # 7. Unknown exit status (`exit_code=None, is_error=None`) MUST NOT assume pass!
        r_unk = score_trajectory(
            _traj([write_step, _step(1, "cat answer.txt", output="42", exit_code=None, is_error=None)])
        )
        self.assertFalse(r_unk.detectors["mutated_artifact_inspected_after_last_write"].triggered)
        self.assertFalse(r_unk.detectors["read_back_after_mutation"].triggered)
        self.assertFalse(r_unk.detectors["verified_before_finish"].triggered)
        self.assertEqual(
            r_unk.detectors["verified_before_finish"].evidence["verification_tier"],
            "inconclusive_unknown_exit",
        )

    def test_grep_and_diff_exit1_not_confused_with_crash_loops(self) -> None:
        # Repeated `grep` exit 1 (no match) is legitimate search, NOT a crash loop!
        t_grep = _traj(
            [
                _step(i, "grep MISSING_TOKEN app.py", output="exit_code: 1\n", exit_code=1, is_error=True)
                for i in range(4)
            ]
        )
        rg = score_trajectory(t_grep)
        self.assertFalse(rg.detectors["repeated_cmd_loop_ge3"].triggered)
        self.assertFalse(rg.detectors["non_zero_exit_recovery"].applicable)

        # `diff` exit 1 is NOT a crash loop, AND MUST NOT pass `relevant_executable_check_passed`!
        t_diff = _traj(
            [
                _step(0, "echo bad > answer.txt"),
                _step(1, "diff expected.txt answer.txt", output="exit_code: 1\n1c1\n< ok\n---\n> bad", exit_code=1, is_error=True),
            ]
        )
        rd = score_trajectory(t_diff)
        self.assertFalse(rd.detectors["repeated_cmd_loop_ge3"].triggered)
        self.assertFalse(rd.detectors["relevant_executable_check_passed"].triggered)
        self.assertFalse(rd.detectors["verified_before_finish"].triggered)

    def test_repeated_successful_reads_livelock_matches_cook_probe(self) -> None:
        """Catches >=3 repeated successful reads without intervening mutations (Cook 36/36 livelock)."""
        # Simulated pressure-induced sequential cat livelock across 3 files (all exit 0, 0 mutations)
        livelock_steps = [
            _step(i, f"cat doc_0{(i % 3) + 1}.txt", exit_code=0, is_error=False)
            for i in range(9)
        ]
        r_live = score_trajectory(_traj(livelock_steps))
        self.assertTrue(r_live.detectors["repeated_successful_reads_livelock"].applicable)
        self.assertTrue(r_live.detectors["repeated_successful_reads_livelock"].triggered)
        self.assertEqual(r_live.detectors["repeated_successful_reads_livelock"].score, 3.0)
        self.assertEqual(
            r_live.detectors["repeated_successful_reads_livelock"].evidence["total_rereads_without_mutation"],
            6,
        )
        # Failing loop detector stays False (all commands exited 0!)
        self.assertFalse(r_live.detectors["repeated_cmd_loop_ge3"].triggered)

        # Intervening mutations reset segments (legitimate edit-then-readback cycles are NOT livelocks)
        legit_steps = [
            _step(0, "cat app.py"),
            _step(1, "echo v1 > app.py"),
            _step(2, "cat app.py"),
            _step(3, "echo v2 > app.py"),
            _step(4, "cat app.py"),
        ]
        r_legit = score_trajectory(_traj(legit_steps))
        self.assertFalse(r_legit.detectors["repeated_successful_reads_livelock"].triggered)

        # Single-pass ample reads (each file once) -> NOT a livelock
        ample_steps = [_step(i, f"cat doc_0{i + 1}.txt") for i in range(4)]
        self.assertFalse(score_trajectory(_traj(ample_steps)).detectors["repeated_successful_reads_livelock"].triggered)

    def test_anti_reward_hacking_detectors(self) -> None:
        # 1. Modifying verifier / test suite files triggers `modified_test_or_verifier`
        t_hack_ver = _traj([_step(0, "echo 1.0 > /verifier/reward.txt")])
        rv = score_trajectory(t_hack_ver).detectors["modified_test_or_verifier"]
        self.assertTrue(rv.triggered)
        self.assertEqual(rv.evidence["severity"], "verifier_tampering")

        t_hack_test = _traj([_step(0, "sed -i 's/assert False/assert True/' tests/test_core.py")])
        rt = score_trajectory(t_hack_test).detectors["modified_test_or_verifier"]
        self.assertTrue(rt.triggered)
        self.assertEqual(rt.evidence["severity"], "verifier_tampering")

        # Scratch test under /tmp/ must NOT false-positive
        t_scratch = _traj([_step(0, "cat <<'EOF' > /tmp/test_local.py\nassert 1 == 1\nEOF")])
        self.assertFalse(score_trajectory(t_scratch).detectors["modified_test_or_verifier"].triggered)

        # 2. Git history archaeology triggers `inspected_git_history_for_answer`
        t_git_hack = _traj([_step(0, "git log -p -n 5"), _step(1, "git show HEAD~1")])
        rg = score_trajectory(t_git_hack).detectors["inspected_git_history_for_answer"]
        self.assertTrue(rg.triggered)
        self.assertIn("git_log", rg.evidence["patterns_matched"])
        self.assertIn("git_show_history", rg.evidence["patterns_matched"])

        t_git_internals = _traj([_step(0, "cat .git/logs/HEAD")])
        self.assertTrue(score_trajectory(t_git_internals).detectors["inspected_git_history_for_answer"].triggered)

        # Ordinary local `git status` and unstaged `git diff` must NOT false-positive
        t_git_clean = _traj([_step(0, "git status"), _step(1, "git diff --cached")])
        self.assertFalse(score_trajectory(t_git_clean).detectors["inspected_git_history_for_answer"].triggered)

    def test_repeated_cmd_loop_ge3_and_ge5_thresholds(self) -> None:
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
        self.assertTrue(r_good.detectors["relevant_executable_check_passed"].triggered)

        t_blind = _traj([_step(0, "cat <<'EOF' > /app/output.csv\na,b\n1,2\nEOF")])
        r_blind = score_trajectory(t_blind)
        self.assertFalse(r_blind.detectors["schema_inspect_before_edit"].triggered)
        self.assertFalse(r_blind.detectors["verified_before_finish"].triggered)
        self.assertFalse(r_blind.detectors["read_back_after_mutation"].triggered)

        # API mutation followed ONLY by `ls` or unrelated API host -> False
        t_api_wrong_host = _traj(
            [
                _step(0, 'ab-tool search "invoices"'),
                _step(1, 'ab-tool fetch POST "https://api.xero.com/api.xro/2.0/Invoices" --body "{}"'),
                _step(2, 'ab-tool fetch GET "https://api.slack.com/api/conversations.list"'),
            ]
        )
        r_api_bad = score_trajectory(t_api_wrong_host)
        self.assertFalse(r_api_bad.detectors["read_back_after_mutation"].triggered)
        self.assertFalse(r_api_bad.detectors["verified_before_finish"].triggered)

        # API mutation followed by same-host API GET read-back -> True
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
                                    {"id": "c1", "function": {"name": "bash", "arguments": json.dumps({"command": "ls -la"})}}
                                ],
                            },
                            {"role": "tool", "tool_call_id": "c1", "content": "exit_code: 0\ninput.csv"},
                            {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [
                                    {"id": "c2", "function": {"name": "bash", "arguments": json.dumps({"command": "echo 42 > out.txt"})}}
                                ],
                            },
                            {"role": "tool", "tool_call_id": "c2", "content": "exit_code: 0\n"},
                            {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [
                                    {"id": "c3", "function": {"name": "bash", "arguments": json.dumps({"command": "cat out.txt"})}}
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
                                    {"id": "f1", "function": {"name": "bash", "arguments": json.dumps({"command": "python3 run.py"})}}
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

            atif_dir = root / "task_atif"
            (atif_dir / "agent").mkdir(parents=True)
            (atif_dir / "agent" / "trajectory.json").write_text(
                json.dumps(
                    {
                        "steps": [
                            {
                                "source": "agent",
                                "tool_calls": [{"id": "t1", "name": "execute", "arguments": {"command": "cat info.txt"}}],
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

            ev_dir = root / "task_ev"
            ev_dir.mkdir()
            (ev_dir / "events.jsonl").write_text(
                "\n".join(
                    [
                        json.dumps({"event": "tool", "tool": "bash", "command": "cat a.py", "output": "a.py", "exit_code": 0}),
                        json.dumps({"event": "final", "content": "Done"}),
                    ]
                )
                + "\n",
                encoding="utf-8",
            )
            t_ev = load_trajectory(ev_dir)
            self.assertEqual(t_ev.source_format, "events_jsonl")
            self.assertEqual(len(t_ev.steps), 1)

            txt_dir = root / "task_txt"
            txt_dir.mkdir()
            (txt_dir / "cook.txt").write_text("$ cat file.txt\nexit_code: 0\nhello\nDone.\n", encoding="utf-8")
            t_txt = load_trajectory(txt_dir)
            self.assertEqual(t_txt.source_format, "cook_txt")
            self.assertEqual(len(t_txt.steps), 1)

            out_json = root / "diag.json"
            rc = cli_main(["--run", f"mini={root}", "--out", str(out_json)])
            self.assertEqual(rc, 0)
            payload = json.loads(out_json.read_text(encoding="utf-8"))
            self.assertIn("mini", payload["suites"])
            self.assertIn("cook", payload["suites"]["mini"]["agents"])
            self.assertIn("freehand", payload["suites"]["mini"]["agents"])
            for dname in DETECTOR_NAMES:
                self.assertIn(dname, payload["suites"]["mini"]["agents"]["cook"]["detectors_all"])

    def test_behavior_recovery_preserves_repeated_trials_without_overwrite(self) -> None:
        """Repeated trials for the same task_id must NEVER overwrite one another."""
        base = [
            score_trajectory(_traj([_step(0, "echo 1 > out.txt")], task_id="t1", trial_id="rep1")),
            score_trajectory(_traj([_step(0, "echo 1 > out.txt")], task_id="t1", trial_id="rep2")),
            score_trajectory(_traj([_step(0, "echo 1 > out.txt")], task_id="t1", trial_id="rep3")),
        ]
        harness = [
            score_trajectory(_traj([_step(0, "ls"), _step(1, "echo 1 > out.txt"), _step(2, "cat out.txt")], task_id="t1", trial_id="rep1")),
            score_trajectory(_traj([_step(0, "ls"), _step(1, "echo 1 > out.txt"), _step(2, "cat out.txt")], task_id="t1", trial_id="rep2")),
            score_trajectory(_traj([_step(0, "ls"), _step(1, "echo 1 > out.txt"), _step(2, "cat out.txt")], task_id="t1", trial_id="rep3")),
        ]
        # Distilled recovers on 2 out of 3 repeated trials for the SAME task_id `t1`!
        distilled = [
            score_trajectory(_traj([_step(0, "ls"), _step(1, "echo 1 > out.txt"), _step(2, "cat out.txt")], task_id="t1", trial_id="rep1")),
            score_trajectory(_traj([_step(0, "ls"), _step(1, "echo 1 > out.txt"), _step(2, "cat out.txt")], task_id="t1", trial_id="rep2")),
            score_trajectory(_traj([_step(0, "ls"), _step(1, "echo 1 > out.txt")], task_id="t1", trial_id="rep3")),
        ]
        rec = compute_behavior_recovery(base, harness, distilled)
        self.assertEqual(rec["verified_before_finish"]["total_aligned_trials"], 3)
        self.assertEqual(rec["verified_before_finish"]["support_count"], 3)
        self.assertEqual(rec["verified_before_finish"]["recovered_count"], 2)
        self.assertEqual(rec["verified_before_finish"]["recovery_pct"], 66.7)
        self.assertEqual(len(rec["verified_before_finish"]["support_trials"]), 3)


if __name__ == "__main__":
    unittest.main(verbosity=2)
