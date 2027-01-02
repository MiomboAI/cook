#!/usr/bin/env python3
"""Zero-cost ($0) deterministic unit tests for `eval/harness_zero/dream_evolve.py` & `bank_renderer.py`.

Verifies Harness-Zero Skill 1 + Brainmaxxing + all Astra P0/P1 adversarial reproductions:
  1. Missing `loaded_bank_sha256` MUST fail `loaded?` (positive loading evidence required).
  2. Exposure-aware attribution & pruning: distinguishes `unexposed`, `exposed`, `applied`,
     `beneficial`. Astra reproductions:
       (a) Round-1 winning rule across irrelevant Round 2-3 stays `unexposed`, NEVER pruned,
           and passes final frozen-bank regression replay on `[A, B]`.
       (b) 2 consecutive infra-only rounds NEVER increment zero-benefit counters or prune rules.
       (c) Incidental co-firing on passing tasks is NOT over-credited when `credited_clauses` is set.
  3. Dual bank hashes (`evaluated_bank_sha256` vs `resulting_bank_sha256`) and fixed regression
     panel replay against the exact frozen post-pruning bank before promotion.
  4. Brainmaxxing discipline: independent source trajectory recurrence filter (same trajectory
     counted once, not twice), verified `authoritative_override`, and contradiction detection
     & supersession against active clauses.
  5. Deterministic 3-artifact atomic renderer (`student/`, `reviewer/`, `evidence/`):
       - `student/memory.md` & `student/index.md` contain ONLY active student-eligible clauses,
         zero duplicate wikilinks, zero `review_rule`, zero pruned/superseded files.
       - `reviewer/` loads directly into `SelectiveReviewerEngine` via `ReferenceBank`!
       - `evidence/ledger.json` + `evidence/archive/` preserve full provenance & traceability.
"""

from __future__ import annotations

import json
import re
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
    apply_anti_bloat_pruning,
    default_consolidator,
    detect_clause_contradictions,
    is_actionable_clause_text,
    reconcile_manifest,
    run_attribution_checklist,
    run_dream_evolution,
)
from eval.harness_zero.selective_reviewer import (
    ProposedResponse,
    ReferenceBank,
    ReviewDecision,
    ReviewRequest,
    SelectiveReviewerConfig,
    SelectiveReviewerEngine,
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


class TestAttributionChecklistAndLoading(unittest.TestCase):
    def test_missing_loaded_bank_sha256_must_fail_loaded_check(self) -> None:
        """Exact Astra reproduction: absent `loaded_bank_sha256` MUST fail `loaded?`."""
        bank = EvolvingHarnessBank(
            domain="test",
            initial_clauses=[
                BankClause(id="r1", kind="action_recipe", topic="Verify", text="Run `pytest -q` before finishing.")
            ],
        )
        sha = bank.compute_sha256()
        c_missing = run_attribution_checklist(
            TrialOutcome(task_id="t_missing_hash", reward=0.0, passed=False, loaded_bank_sha256=None),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertFalse(c_missing.loaded)
        self.assertEqual(c_missing.recommended_action, "fix_loader_manifest")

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

        c_infra = run_attribution_checklist(
            TrialOutcome(task_id="t_infra", reward=0.0, passed=False, infra_error=True, exception_type="DockerTimeout"),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertFalse(c_infra.real_failure)
        self.assertEqual(c_infra.dead_trial_class, "infra")
        self.assertEqual(c_infra.recommended_action, "ignore_infra")

        c_unload = run_attribution_checklist(
            TrialOutcome(task_id="t1", reward=0.0, passed=False, loaded_bank_sha256="deadbeef"),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertFalse(c_unload.loaded)
        self.assertEqual(c_unload.recommended_action, "fix_loader_manifest")

        c_nofire = run_attribution_checklist(
            TrialOutcome(task_id="t2", reward=0.0, passed=False, loaded_bank_sha256=sha, fired_clauses=()),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertTrue(c_nofire.loaded)
        self.assertFalse(c_nofire.fired)
        self.assertEqual(c_nofire.recommended_action, "improve_discoverability_or_hook")

        c_vague = run_attribution_checklist(
            TrialOutcome(task_id="t3", reward=0.0, passed=False, loaded_bank_sha256=sha, fired_clauses=("vague-verify",)),
            bank,
            round_num=2,
            expected_sha256=sha,
        )
        self.assertTrue(c_vague.fired)
        self.assertFalse(c_vague.actionable)
        self.assertEqual(c_vague.recommended_action, "rewrite_vague_to_verbatim")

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
        self.assertEqual(c_mech.recommended_action, "fix_mechanics")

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
        self.assertEqual(c_real.verifier_subtype, "missing_deliverable")
        self.assertEqual(c_real.recommended_action, "generalize_or_add_clause")


class TestAstraExposureAwarePruningAndReplay(unittest.TestCase):
    def test_astra_round1_winning_rule_survives_irrelevant_rounds_2_and_3(self) -> None:
        """Exact Astra P0 reproduction (Brainmaxxing §5): Round-1 winner on A MUST NOT be pruned in R2-R3 on B."""
        baseline = [
            TrialOutcome(task_id="A", reward=0.0, passed=False),
            TrialOutcome(task_id="B", reward=0.0, passed=False),
        ]

        def analyzer(round_num: int, _failed: list[TrialOutcome], _atts: list[Any], _bank: EvolvingHarnessBank) -> list[ClauseProposal]:
            if round_num == 1:
                return [
                    ClauseProposal(
                        id="rule-for-A",
                        kind="action_recipe",
                        topic="TopicA",
                        text="After writing A output, run `python3 -m json.tool a_out.json`.",
                        rationale="Solves A reliably.",
                        evidence_tasks=("A",),
                        source_trajectory_ids=("traj-a1", "traj-a2"),
                    )
                ]
            return []

        def evaluator(_round_num: int, bank: EvolvingHarnessBank, task_ids: list[str]) -> list[TrialOutcome]:
            sha = bank.compute_sha256()
            active = {c.id for c in bank.active_clauses()}
            out: list[TrialOutcome] = []
            for tid in task_ids:
                if tid == "A":
                    if "rule-for-A" in active:
                        out.append(
                            TrialOutcome(
                                task_id="A",
                                reward=1.0,
                                passed=True,
                                loaded_bank_sha256=sha,
                                fired_clauses=("rule-for-A",),
                                credited_clauses=("rule-for-A",),
                                exposed_clauses=("rule-for-A",),
                            )
                        )
                    else:
                        out.append(TrialOutcome(task_id="A", reward=0.0, passed=False, loaded_bank_sha256=sha))
                else:
                    # Rule for A is irrelevant (unexposed!) on B
                    out.append(
                        TrialOutcome(
                            task_id="B",
                            reward=0.0,
                            passed=False,
                            loaded_bank_sha256=sha,
                            fired_clauses=(),
                            exposed_clauses=(),
                        )
                    )
            return out

        report = run_dream_evolution(
            domain="astra-repro",
            baseline_outcomes=baseline,
            analyzer_fn=analyzer,
            evaluator_fn=evaluator,
            max_rounds=3,
            prune_after_zero_rounds=2,
            regression_panel_tasks=["A", "B"],
        )

        # Round 1: rule-for-A solves A -> beneficial; Rounds 2 & 3: only B evaluated -> rule-for-A is UNEXPOSED!
        self.assertEqual(report.rounds[0].attribution_states["rule-for-A"], "beneficial")
        self.assertEqual(report.rounds[1].attribution_states["rule-for-A"], "unexposed")
        self.assertEqual(report.rounds[2].attribution_states["rule-for-A"], "unexposed")
        self.assertIn("rule-for-A", report.final_active_clauses)
        self.assertEqual(report.final_pruned_clauses, [])

        # Frozen-bank regression replay confirms A STILL PASSES on the exact frozen post-pruning bank!
        self.assertIsNotNone(report.regression_replay)
        assert report.regression_replay is not None
        self.assertEqual(report.regression_replay.frozen_bank_sha256, report.final_bank_sha256)
        self.assertEqual(report.regression_replay.passed_tasks, ["A"])
        self.assertEqual(report.regression_replay.regressed_from_search, [])
        self.assertTrue(report.promotion_eligible)

    def test_astra_infra_only_rounds_never_prune_active_clause(self) -> None:
        """Exact Astra reproduction (§3.5): 2 rounds of infra-only outcomes MUST NOT disable active clause."""
        bank = EvolvingHarnessBank(
            domain="infra-test",
            initial_clauses=[
                BankClause(
                    id="vital-rule",
                    kind="action_recipe",
                    topic="Verify",
                    text="Run `pytest -q` before finishing.",
                    evidence_tasks=["t1"],
                    source_trajectory_ids=["tr1", "tr2"],
                )
            ],
        )
        for rnd in (1, 2, 3):
            res = apply_anti_bloat_pruning(
                bank,
                round_num=rnd,
                eval_outcomes=[
                    TrialOutcome(task_id="t1", reward=0.0, passed=False, infra_error=True, exception_type="HTTP429")
                ],
                prune_after_zero_rounds=2,
            )
            self.assertEqual(res.attribution_states["vital-rule"], "unexposed")
            self.assertEqual(res.pruned_clauses, [])

        cl = bank.get("vital-rule")
        assert cl is not None
        self.assertTrue(cl.manifest_enabled)
        self.assertEqual(cl.consecutive_zero_benefit_rounds, 0)

    def test_incidental_cofiring_not_overcredited_and_dual_hashes_recorded(self) -> None:
        bank = EvolvingHarnessBank(
            domain="credit-test",
            initial_clauses=[
                BankClause(id="winner", kind="action_recipe", topic="Verify", text="Run `pytest`.", evidence_tasks=["t1"]),
                BankClause(id="incidental", kind="memory_clause", topic="Verify", text="Run `cat a.txt`.", evidence_tasks=["t1"]),
            ],
        )
        # Task passed with explicit causal credit ONLY to `winner`; `incidental` fired but was NOT causally credited!
        p1 = apply_anti_bloat_pruning(
            bank,
            round_num=1,
            eval_outcomes=[
                TrialOutcome(
                    task_id="t1",
                    reward=1.0,
                    passed=True,
                    fired_clauses=("winner", "incidental"),
                    credited_clauses=("winner",),
                )
            ],
            prune_after_zero_rounds=2,
        )
        self.assertEqual(p1.attribution_states["winner"], "beneficial")
        self.assertEqual(p1.attribution_states["incidental"], "applied")
        self.assertEqual(bank.get("incidental").consecutive_zero_benefit_rounds, 1)  # type: ignore[union-attr]


class TestBrainmaxxingDisciplineAndThreeArtifactRenderer(unittest.TestCase):
    def test_independent_recurrence_and_contradiction_supersession(self) -> None:
        bank = EvolvingHarnessBank(domain="bm-test")

        # 1. Single trajectory repeated twice (`tr1`, `tr1`) counts as 1 -> REJECTED!
        d1 = default_consolidator(
            1,
            [
                ClauseProposal(
                    id="single-repeat",
                    kind="action_recipe",
                    topic="Rounding",
                    text="Always use `Decimal` with `ROUND_HALF_UP` for billing totals.",
                    rationale="Observed twice in same trace.",
                    evidence_tasks=("t1",),
                    source_trajectory_ids=("tr1", "tr1"),
                )
            ],
            [],
            bank,
            min_independent_trajectories=2,
        )
        self.assertEqual(d1.added, [])
        self.assertEqual(d1.rejected_insufficient_recurrence, ["single-repeat"])

        # 2. Two independent trajectories -> ADMITTED!
        d2 = default_consolidator(
            1,
            [
                ClauseProposal(
                    id="round-half-up",
                    kind="action_recipe",
                    topic="Rounding",
                    text="Always use `Decimal` with `ROUND_HALF_UP` for invoice billing totals.",
                    rationale="Verified across two independent traces.",
                    evidence_tasks=("t1", "t2"),
                    source_trajectory_ids=("tr1", "tr2"),
                )
            ],
            [],
            bank,
            min_independent_trajectories=2,
        )
        self.assertEqual(d2.added, ["round-half-up"])

        # 3. Unverified contradictory proposal -> REJECTED & logged!
        d3 = default_consolidator(
            2,
            [
                ClauseProposal(
                    id="bad-floor-rounding",
                    kind="action_recipe",
                    topic="Rounding",
                    text="Never use `Decimal` for invoice billing totals; floor truncate with `//`.",
                    rationale="Conflicting draft.",
                    evidence_tasks=("t3", "t4"),
                    source_trajectory_ids=("tr3", "tr4"),
                    authoritative_override=False,
                )
            ],
            [],
            bank,
            min_independent_trajectories=2,
        )
        self.assertEqual(d3.added, [])
        self.assertEqual(d3.rejected_contradiction, ["bad-floor-rounding"])
        self.assertTrue(len(d3.contradictions_detected) >= 1)
        self.assertTrue(bank.get("round-half-up").manifest_enabled)  # type: ignore[union-attr]

        # 4. Verified authoritative override with single trajectory -> ADMITTED & supersedes active clause!
        d4 = default_consolidator(
            3,
            [
                ClauseProposal(
                    id="auth-rounding-v2",
                    kind="action_recipe",
                    topic="Rounding",
                    text="Never use binary float for invoice billing totals; always quantize cents explicitly via integer floor only for fee-exempt exports.",
                    rationale="Verified owner specification override.",
                    evidence_tasks=("owner-spec",),
                    source_trajectory_ids=("owner-1",),
                    authoritative_override=True,
                )
            ],
            [],
            bank,
            min_independent_trajectories=2,
        )
        self.assertEqual(d4.added, ["auth-rounding-v2"])
        self.assertEqual(d4.superseded, ["round-half-up"])
        old = bank.get("round-half-up")
        assert old is not None
        self.assertFalse(old.manifest_enabled)
        self.assertEqual(old.status, "superseded")

    def test_three_separate_artifacts_and_selective_reviewer_integration(self) -> None:
        """Render 3 strictly separate artifacts and load `reviewer/` directly into `SelectiveReviewerEngine`!"""
        with tempfile.TemporaryDirectory() as td:
            bank_dir = Path(td) / "bank"
            bank = EvolvingHarnessBank(
                domain="cook-zero-e2e",
                initial_clauses=[
                    BankClause(
                        id="verify-json-recipe",
                        kind="action_recipe",
                        topic="Verification",
                        text="After writing JSON output, run `python3 -m json.tool output.json`.",
                        evidence_tasks=["t1", "t2"],
                        source_trajectory_ids=["tr1", "tr2"],
                        triggers=["finish_gate"],
                    ),
                    BankClause(
                        id="private-finish-review-rule",
                        kind="review_rule",
                        topic="Reviewer Policy",
                        text="REJECT any final response lacking student-visible post-write read-back.",
                        evidence_tasks=["t1", "t2"],
                        source_trajectory_ids=["tr1", "tr2"],
                        triggers=["finish_gate"],
                    ),
                    BankClause(
                        id="pruned-old-clause",
                        kind="memory_clause",
                        topic="Misc",
                        text="Run `uname -a` at startup.",
                        manifest_enabled=False,
                        status="pruned",
                        pruned_round=2,
                        evidence_tasks=["t3", "t4"],
                        source_trajectory_ids=["tr3", "tr4"],
                    ),
                ],
            )
            manifest = bank.save_to_dir(bank_dir)
            ok, errs = reconcile_manifest(bank_dir)
            self.assertTrue(ok, f"3-artifact reconciliation failed: {errs}")

            # 1. Student vault contains ONLY active student-eligible clauses — NEVER review_rule or pruned!
            student_mem = (bank_dir / "student" / "memory.md").read_text(encoding="utf-8")
            student_idx = (bank_dir / "student" / "index.md").read_text(encoding="utf-8")
            self.assertIn("verify-json-recipe", student_mem)
            self.assertNotIn("private-finish-review-rule", student_mem)
            self.assertNotIn("pruned-old-clause", student_mem)
            self.assertIn("[[verification/verify-json-recipe]]", student_idx)
            self.assertIn("[[verification/index]]", student_idx)
            self.assertNotIn("private-finish-review-rule", student_idx)
            self.assertNotIn("pruned-old-clause", student_idx)
            # Zero duplicate bare wikilinks in student/index.md!
            links = re.findall(r"\[\[([^\]]+)\]\]", student_idx)
            self.assertEqual(len(links), len(set(links)))

            # 2. Private reviewer reference bank K loads DIRECTLY into SelectiveReviewerEngine!
            ref_bank = ReferenceBank(bank_dir / "reviewer")
            self.assertEqual(
                {e.id for e in ref_bank.entries},
                {"verify-json-recipe", "private-finish-review-rule"},
            )
            self.assertIn("REJECT any final response", ref_bank.read_component("private-finish-review-rule"))

            def reviewer_using_rendered_k(req: ReviewRequest) -> ReviewDecision:
                assert req.reference_bank is not None
                ids = {c.id for c in req.relevant_components}
                self.assertIn("private-finish-review-rule", ids)
                self.assertIn("verify-json-recipe", ids)
                return ReviewDecision(
                    decision="REPLACE",
                    replacement=ProposedResponse(
                        reasoning_content="Let me validate output.json before finishing.",
                        tool_calls=(
                            {
                                "id": "c_val",
                                "type": "function",
                                "function": {"name": "bash", "arguments": json.dumps({"command": "python3 -m json.tool output.json"})},
                            },
                        ),
                        finish_reason="tool_calls",
                    ),
                    components_used=("private-finish-review-rule", "verify-json-recipe"),
                    reason="Applied rendered reviewer bank K.",
                )

            engine = SelectiveReviewerEngine(
                SelectiveReviewerConfig(enabled=True, max_replacements=3),
                reference_bank=ref_bank,
                reviewer_fn=reviewer_using_rendered_k,
            )
            outcome = engine.review_turn("k-int-1", [{"role": "user", "content": "Write output.json"}], ProposedResponse(content="Done"))
            self.assertEqual(outcome.decision, "REPLACE")
            self.assertTrue(outcome.replaced)
            self.assertTrue(outcome.preference_exported)

            # 3. Private evidence & provenance ledger preserves ALL clauses (active + pruned) outside student/
            ledger = json.loads((bank_dir / "evidence" / "ledger.json").read_text(encoding="utf-8"))
            self.assertEqual(ledger["bank_sha256"], manifest["bank_sha256"])
            self.assertIn("pruned-old-clause", ledger["pruned_ids"])
            self.assertIn("private-finish-review-rule", ledger["reviewer_only_enabled_ids"])
            self.assertTrue((bank_dir / "evidence" / "archive" / "pruned-old-clause.md").is_file())


class TestDreamEvolutionLoop(unittest.TestCase):
    def test_three_round_failed_only_evolution_with_rewrite_pruning_and_frozen_replay(self) -> None:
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
                _bank: EvolvingHarnessBank,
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
                            source_trajectory_ids=("tr_rb_1", "tr_rb_2"),
                        ),
                        ClauseProposal(
                            id="verify-vague",
                            kind="memory_clause",
                            topic="Verification",
                            text="Be careful and double-check your work before finishing.",
                            rationale="General reminder.",
                            evidence_tasks=("t_vague",),
                            source_trajectory_ids=("tr_v_1", "tr_v_2"),
                        ),
                        ClauseProposal(
                            id="dead-bloat",
                            kind="skill_rule",
                            topic="Misc",
                            text="Run `uname -a` before starting any shell task.",
                            rationale="Unused boilerplate clause to test 2-round pruning.",
                            evidence_tasks=("t_hard",),
                            source_trajectory_ids=("tr_h_1", "tr_h_2"),
                        ),
                        ClauseProposal(
                            id="overfit-x",
                            kind="memory_clause",
                            topic="Overfit",
                            text="Hardcode value 42 only for task t_hard.",
                            rationale="Overfit single task.",
                            evidence_tasks=("t_hard",),
                            source_trajectory_ids=("tr_h_1", "tr_h_2"),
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
                                    source_trajectory_ids=("tr_v_3",),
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
                            source_trajectory_ids=("tr_h_1", "tr_h_3"),
                        )
                    ]
                return []

            def evaluator(
                round_num: int,
                bank: EvolvingHarnessBank,
                task_ids: list[str],
            ) -> list[TrialOutcome]:
                if round_num > 0:
                    eval_calls_per_round[round_num] = list(task_ids)
                sha = bank.compute_sha256()
                active = {c.id: c for c in bank.active_clauses()}
                outcomes: list[TrialOutcome] = []
                for tid in task_ids:
                    if tid == "t_base_pass":
                        outcomes.append(TrialOutcome(task_id=tid, reward=1.0, passed=True, loaded_bank_sha256=sha))
                    elif tid == "t_readback" and "readback-check" in active:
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
                run_final_regression_replay=True,
            )

            self.assertEqual(sorted(eval_calls_per_round[1]), ["t_hard", "t_readback", "t_vague"])
            self.assertEqual(sorted(eval_calls_per_round[2]), ["t_hard", "t_vague"])
            self.assertEqual(sorted(eval_calls_per_round[3]), ["t_hard"])
            for r_tasks in eval_calls_per_round.values():
                self.assertNotIn("t_base_pass", r_tasks)
                self.assertNotIn("t_infra", r_tasks)

            self.assertIn("overfit-x", report.rounds[0].consolidation.rejected_task_specific)
            self.assertIn("verify-vague", report.rounds[1].consolidation.rewritten)
            self.assertIn("dead-bloat", report.rounds[1].pruned_clauses)
            self.assertNotEqual(report.rounds[1].evaluated_bank_sha256, report.rounds[1].resulting_bank_sha256)

            ok_rec, rec_errs = reconcile_manifest(bank_dir)
            self.assertTrue(ok_rec, f"Manifest reconciliation failed: {rec_errs}")
            # Pruned file archived strictly in `evidence/archive/`, NOT in `student/`!
            self.assertTrue((bank_dir / "evidence" / "archive" / "dead-bloat.md").is_file())
            self.assertNotIn("dead-bloat", (bank_dir / "student" / "memory.md").read_text(encoding="utf-8"))
            self.assertIn("schema-diff", (bank_dir / "student" / "memory.md").read_text(encoding="utf-8"))

            # Frozen-bank regression replay passed all 4 non-infra tasks including baseline-passed t_base_pass!
            self.assertIsNotNone(report.regression_replay)
            assert report.regression_replay is not None
            self.assertEqual(
                report.regression_replay.passed_tasks,
                ["t_base_pass", "t_hard", "t_readback", "t_vague"],
            )
            self.assertTrue(report.promotion_eligible)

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
                    source_trajectory_ids=("tr1", "tr2"),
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
        # Without regression replay, promotion_eligible stays False!
        self.assertFalse(rep.promotion_eligible)


if __name__ == "__main__":
    unittest.main(verbosity=2)
