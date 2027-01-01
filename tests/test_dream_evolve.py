#!/usr/bin/env python3
"""Zero-cost ($0) deterministic unit tests for `eval/harness_zero/dream_evolve.py`.

Verifies Harness-Zero Appendix A (`Skill 1`):
  1. Failed-only round selection: solved tasks leave the campaign and are never re-evaluated.
  2. Infra deaths are classified and excluded from real-failure attribution.
  3. 5-point Attribution Checklist (`loaded?`, `fired?`, `actionable?`, `mechanics?`, `real_failure?`)
     routes loader issues, discoverability issues, vague-to-verbatim rewrites, mechanics loops,
     and verifier subtypes in exact checklist order.
  4. Evolution discipline rejects task-specific overfitting, requires trajectory evidence,
     deduplicates near-duplicate proposals, and rewrites vague clauses in place.
  5. 2-round anti-bloat pruning auto-evicts clauses with zero positive attribution across
     2 consecutive rounds from `manifest.json` & `memory.md` while keeping their files on disk
     under `components/<id>.md` for traceability!
  6. Early stop when residual failed-task set empties before `max_rounds`.
"""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from eval.harness_bench.behavior_detectors import (
    NormalizedTrajectory,
    ToolStep,
    normalize_command,
    score_trajectory,
)
from eval.harness_zero.dream_evolve import (
    BankClause,
    ClauseProposal,
    EvolvingHarnessBank,
    TrialOutcome,
    is_actionable_clause_text,
    reconcile_manifest,
    run_attribution_checklist,
    run_dream_evolution,
)


def _loop_behavior_report() -> Any:
    steps = tuple(
        ToolStep(
            turn_index=i,
            step_index=i,
            tool_name="bash",
            command="python3 broken.py",
            normalized_command=normalize_command("python3 broken.py"),
            output="exit_code: 1\nKeyError: 'x'",
            exit_code=1,
            is_error=True,
        )
        for i in range(4)
    )
    traj = NormalizedTrajectory(
        trial_dir="/tmp/t",
        task_id="t_mech",
        agent="cook",
        source_format="cook_session",
        reward=0.0,
        passed=False,
        exception_type=None,
        steps=steps,
        assistant_turns=4,
        final_assistant_text="",
        ended_with_tool_call=True,
    )
    return score_trajectory(traj)


class TestAttributionChecklist(unittest.TestCase):
    def test_five_point_attribution_checklist_order(self) -> None:
        bank = EvolvingHarnessBank(
            domain="test",
            initial_clauses=[
                BankClause(id="vague-verify", kind="memory_clause", topic="Verify", text="Be careful and double-check your work."),
                BankClause(
                    id="concrete-readback",
                    kind="action_recipe",
                    topic="Verify",
                    text="After saving, run `python3 -c 'import json; assert json.load(open(\"out.json\"))'`.",
                ),
            ],
        )
        sha = bank.compute_sha256()
        self.assertFalse(is_actionable_clause_text("Be careful and double-check your work."))
        self.assertTrue(is_actionable_clause_text(bank.get("concrete-readback").text))  # type: ignore[union-attr]

        # 5. Infra failure -> real_failure=False, ignore_infra
        c_infra = run_attribution_checklist(
            TrialOutcome(task_id="t_infra", reward=0.0, passed=False, infra_error=True, exception_type="DockerTimeout"),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertFalse(c_infra.real_failure)
        self.assertEqual(c_infra.dead_trial_class, "infra")
        self.assertEqual(c_infra.recommended_action, "ignore_infra")

        # 1. Bank did not load (SHA mismatch) -> fix_loader_manifest
        c_unload = run_attribution_checklist(
            TrialOutcome(task_id="t1", reward=0.0, passed=False, loaded_bank_sha256="deadbeef"),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertFalse(c_unload.loaded)
        self.assertTrue(c_unload.real_failure)
        self.assertEqual(c_unload.recommended_action, "fix_loader_manifest")

        # 2. Loaded, did not fire -> improve_discoverability_or_hook
        c_nofire = run_attribution_checklist(
            TrialOutcome(task_id="t2", reward=0.0, passed=False, loaded_bank_sha256=sha, fired_clauses=()),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertTrue(c_nofire.loaded)
        self.assertFalse(c_nofire.fired)
        self.assertEqual(c_nofire.recommended_action, "improve_discoverability_or_hook")

        # 3. Fired vague clause -> rewrite_vague_to_verbatim
        c_vague = run_attribution_checklist(
            TrialOutcome(task_id="t3", reward=0.0, passed=False, loaded_bank_sha256=sha, fired_clauses=("vague-verify",)),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertTrue(c_vague.loaded)
        self.assertTrue(c_vague.fired)
        self.assertFalse(c_vague.actionable)
        self.assertEqual(c_vague.unactionable_clause_ids, ("vague-verify",))
        self.assertEqual(c_vague.recommended_action, "rewrite_vague_to_verbatim")

        # 4. Fired actionable clause, died on mechanics (repeated_cmd_loop_ge3 + turn_wall) -> fix_mechanics
        c_mech = run_attribution_checklist(
            TrialOutcome(
                task_id="t4",
                reward=0.0,
                passed=False,
                loaded_bank_sha256=sha,
                fired_clauses=("concrete-readback",),
                behavior_report=_loop_behavior_report(),
            ),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertTrue(c_mech.actionable)
        self.assertFalse(c_mech.mechanics_ok)
        self.assertEqual(c_mech.mechanics_issue, "repeated_cmd_loop_ge3")
        self.assertEqual(c_mech.dead_trial_class, "turn_wall")
        self.assertEqual(c_mech.recommended_action, "fix_mechanics")

        # 5. All 1-4 pass, real verifier failure -> generalize_or_add_clause + verifier subtype
        c_real = run_attribution_checklist(
            TrialOutcome(
                task_id="t5",
                reward=0.0,
                passed=False,
                loaded_bank_sha256=sha,
                fired_clauses=("concrete-readback",),
                verifier_detail="Output workbook missing at /app/output.xlsx",
            ),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertTrue(c_real.real_failure)
        self.assertEqual(c_real.dead_trial_class, "verifier_failure")
        self.assertEqual(c_real.verifier_subtype, "missing_deliverable")
        self.assertEqual(c_real.recommended_action, "generalize_or_add_clause")


class TestDreamEvolutionLoop(unittest.TestCase):
    def test_three_round_failed_only_evolution_with_rewrite_and_two_round_pruning(self) -> None:
        """Simulates a complete 3-round Skill-1 dreaming campaign at $0.

        Tasks:
          - t_base_pass : already passed in baseline -> NEVER evaluated in rounds 1-3!
          - t_infra     : infra timeout in baseline -> excluded from failure analysis & eval!
          - t_readback  : passes in Round 1 once `readback-check` recipe is added.
          - t_vague     : Round 1 adds vague `verify-vague` -> fails R1 -> R2 Attribution #3
                          flags `rewrite_vague_to_verbatim` -> rewritten into verbatim recipe -> passes R2!
          - t_hard      : fails R1 & R2; passes R3 once `schema-diff` is added.
        Clauses:
          - `dead-bloat`: added in Round 1, gets 0 positive attribution in Round 1 and Round 2
                          -> AUTO-EVICTED from manifest after Round 2 while file stays on disk!
          - `overfit-x` : task-specific proposal -> REJECTED by Evolution Discipline #1!
        """
        with tempfile.TemporaryDirectory() as td:
            bank_dir = Path(td) / "bank"
            eval_calls_per_round: dict[int, list[str]] = {}

            baseline = [
                TrialOutcome(task_id="t_base_pass", reward=1.0, passed=True),
                TrialOutcome(task_id="t_infra", reward=0.0, passed=False, infra_error=True, exception_type="Timeout"),
                TrialOutcome(task_id="t_readback", reward=0.0, passed=False, verifier_detail="wrong value in output"),
                TrialOutcome(task_id="t_vague", reward=0.0, passed=False, verifier_detail="missing deliverable"),
                TrialOutcome(task_id="t_hard", reward=0.0, passed=False, verifier_detail="wrong format"),
            ]

            def analyzer(
                round_num: int,
                failed: list[TrialOutcome],
                attributions: list[Any],
                bank: EvolvingHarnessBank,
            ) -> list[ClauseProposal]:
                failed_ids = tuple(o.task_id for o in failed)
                if round_num == 1:
                    return [
                        ClauseProposal(
                            id="readback-check",
                            kind="action_recipe",
                            topic="Verification",
                            text="After writing output, run `cat output.json | jq .` and assert expected keys.",
                            rationale="Prevents silent write bugs across tasks.",
                            evidence_tasks=("t_readback",),
                        ),
                        ClauseProposal(
                            id="verify-vague",
                            kind="memory_clause",
                            topic="Verification",
                            text="Be careful and double-check your work before finishing.",
                            rationale="General reminder.",
                            evidence_tasks=("t_vague",),
                        ),
                        ClauseProposal(
                            id="dead-bloat",
                            kind="skill_rule",
                            topic="Misc",
                            text="Run `uname -a` before starting any shell task.",
                            rationale="Unused boilerplate clause to test 2-round pruning.",
                            evidence_tasks=("t_hard",),
                        ),
                        ClauseProposal(
                            id="overfit-x",
                            kind="memory_clause",
                            topic="Overfit",
                            text="Hardcode value 42 only for task t_hard.",
                            rationale="Overfit single task.",
                            evidence_tasks=("t_hard",),
                            specificity="task_specific",
                        ),
                    ]
                if round_num == 2:
                    props: list[ClauseProposal] = []
                    for att in attributions:
                        if att.recommended_action == "rewrite_vague_to_verbatim":
                            props.append(
                                ClauseProposal(
                                    id="verify-vague",
                                    rewrite_target_id="verify-vague",
                                    kind="action_recipe",
                                    topic="Verification",
                                    text="Before finishing, run `ls -la output.* && python3 -c \"assert open('output.txt').read().strip()\"`.",
                                    rationale="Rewrite vague clause into verbatim executable check.",
                                    evidence_tasks=(att.task_id,),
                                )
                            )
                    return props
                if round_num == 3:
                    return [
                        ClauseProposal(
                            id="schema-diff",
                            kind="action_recipe",
                            topic="Schema",
                            text="Before final submission, run `python3 -m json.tool output.json` to validate schema.",
                            rationale="Prevents format failures.",
                            evidence_tasks=failed_ids,
                        )
                    ]
                return []

            def evaluator(
                round_num: int,
                bank: EvolvingHarnessBank,
                task_ids: list[str],
            ) -> list[TrialOutcome]:
                eval_calls_per_round[round_num] = list(task_ids)
                sha = bank.compute_sha256()
                active = {c.id: c for c in bank.active_clauses()}
                outcomes: list[TrialOutcome] = []
                for tid in task_ids:
                    if tid == "t_readback" and "readback-check" in active:
                        outcomes.append(
                            TrialOutcome(
                                task_id=tid,
                                reward=1.0,
                                passed=True,
                                loaded_bank_sha256=sha,
                                fired_clauses=("readback-check",),
                                credited_clauses=("readback-check",),
                            )
                        )
                    elif tid == "t_vague":
                        cl = active.get("verify-vague")
                        if cl is not None and cl.is_actionable:
                            outcomes.append(
                                TrialOutcome(
                                    task_id=tid,
                                    reward=1.0,
                                    passed=True,
                                    loaded_bank_sha256=sha,
                                    fired_clauses=("verify-vague",),
                                    credited_clauses=("verify-vague",),
                                )
                            )
                        else:
                            outcomes.append(
                                TrialOutcome(
                                    task_id=tid,
                                    reward=0.0,
                                    passed=False,
                                    loaded_bank_sha256=sha,
                                    fired_clauses=("verify-vague",),
                                    verifier_detail="missing deliverable",
                                )
                            )
                    elif tid == "t_hard":
                        if "schema-diff" in active:
                            outcomes.append(
                                TrialOutcome(
                                    task_id=tid,
                                    reward=1.0,
                                    passed=True,
                                    loaded_bank_sha256=sha,
                                    fired_clauses=("schema-diff",),
                                    credited_clauses=("schema-diff",),
                                )
                            )
                        else:
                            outcomes.append(
                                TrialOutcome(
                                    task_id=tid,
                                    reward=0.0,
                                    passed=False,
                                    loaded_bank_sha256=sha,
                                    fired_clauses=("readback-check",),
                                    verifier_detail="wrong format in json",
                                )
                            )
                return outcomes

            report = run_dream_evolution(
                domain="cook-test",
                baseline_outcomes=baseline,
                analyzer_fn=analyzer,
                evaluator_fn=evaluator,
                bank_dir=bank_dir,
                max_rounds=3,
                prune_after_zero_rounds=2,
            )

            # Verify failed-only shrinking eval sets across rounds!
            self.assertEqual(sorted(eval_calls_per_round[1]), ["t_hard", "t_readback", "t_vague"])
            self.assertEqual(sorted(eval_calls_per_round[2]), ["t_hard", "t_vague"])
            self.assertEqual(sorted(eval_calls_per_round[3]), ["t_hard"])
            # Baseline passed & infra never evaluated!
            for r_tasks in eval_calls_per_round.values():
                self.assertNotIn("t_base_pass", r_tasks)
                self.assertNotIn("t_infra", r_tasks)

            # Verify overfit proposal rejected in R1
            self.assertIn("overfit-x", report.rounds[0].consolidation.rejected_task_specific)
            # Verify vague clause rewritten in R2 via Attribution #3
            self.assertIn("verify-vague", report.rounds[1].consolidation.rewritten)
            # Verify 2-round anti-bloat pruning evicted `dead-bloat` at end of Round 2!
            self.assertIn("dead-bloat", report.rounds[1].pruned_clauses)
            self.assertIn("dead-bloat", report.final_pruned_clauses)
            self.assertNotIn("dead-bloat", report.final_active_clauses)

            # Verify file traceability on disk + manifest reconciliation!
            ok_rec, rec_errs = reconcile_manifest(bank_dir)
            self.assertTrue(ok_rec, f"Manifest reconciliation failed: {rec_errs}")
            self.assertTrue((bank_dir / "components" / "dead-bloat.md").is_file())
            manifest = json.loads((bank_dir / "manifest.json").read_text(encoding="utf-8"))
            self.assertNotIn("dead-bloat", manifest["enabled_ids"])
            self.assertIn("dead-bloat", manifest["pruned_ids"])
            memory_md = (bank_dir / "memory.md").read_text(encoding="utf-8")
            self.assertNotIn("dead-bloat", memory_md)
            self.assertIn("schema-diff", memory_md)

            # All 4 non-infra tasks solved by end of Round 3!
            self.assertEqual(
                report.cumulative_passed_tasks,
                ["t_base_pass", "t_hard", "t_readback", "t_vague"],
            )
            self.assertEqual(report.abandoned_residual_failures, [])

    def test_early_exit_when_all_failures_solved_in_round_1(self) -> None:
        baseline = [TrialOutcome(task_id="t1", reward=0.0, passed=False)]

        def analyzer(_r: int, _f: list[TrialOutcome], _a: list[Any], _b: EvolvingHarnessBank) -> list[ClauseProposal]:
            return [
                ClauseProposal(
                    id="fix-all",
                    kind="action_recipe",
                    topic="Verify",
                    text="Run `pytest -q` before finishing.",
                    rationale="Verifies work.",
                    evidence_tasks=("t1",),
                )
            ]

        def evaluator(_r: int, bank: EvolvingHarnessBank, tids: list[str]) -> list[TrialOutcome]:
            return [
                TrialOutcome(
                    task_id=t,
                    reward=1.0,
                    passed=True,
                    loaded_bank_sha256=bank.compute_sha256(),
                    fired_clauses=("fix-all",),
                    credited_clauses=("fix-all",),
                )
                for t in tids
            ]

        rep = run_dream_evolution(
            domain="early",
            baseline_outcomes=baseline,
            analyzer_fn=analyzer,
            evaluator_fn=evaluator,
            max_rounds=3,
        )
        self.assertEqual(rep.rounds_completed, 1)
        self.assertTrue(rep.ended_early)
        self.assertEqual(rep.cumulative_passed_tasks, ["t1"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
