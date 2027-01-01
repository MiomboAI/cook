#!/usr/bin/env python3
"""Iterative failed-only consolidation & dreaming loop (Harness-Zero Appendix A Skill 1).

Upgrades Cook's FrontierMemory consolidation with Harness-Zero's 3-round failed-only
evolution discipline:
  - Round 1: analyze baseline failed trajectories (excluding infra deaths), consolidate
    generic shared clauses/recipes into a versioned bank (`manifest.json`, `memory.md`,
    `components/<id>.md`), and evaluate ONLY on the failed-task set. Solved tasks leave!
  - Rounds 2..N: inspect ONLY residual failed trajectories, execute the 5-point Attribution
    Checklist (`loaded?`, `fired?`, `actionable?`, `mechanics?`, `real_failure?`) in order,
    rewrite abstract principles into verbatim executable recipes instead of adding duplicates,
    reject task-specific overfitting, and auto-evict any clause with zero positive attribution
    across 2 consecutive rounds from the active manifest while keeping files on disk for
    traceability.

Completely decoupled from any LLM client via pluggable callables (`analyzer_fn`,
`consolidator_fn`, `evaluator_fn`) so the entire evolution engine tests deterministically
at $0.
"""

from __future__ import annotations

import hashlib
import json
import re
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Callable

from eval.harness_bench.behavior_detectors import TrialBehaviorReport

# ---------------------------------------------------------------------------
# Data structures
# ---------------------------------------------------------------------------

VALID_KINDS = frozenset({"memory_clause", "skill_rule", "action_recipe", "review_rule"})

# Heuristic markers for vague/abstract advice vs verbatim executable recipes
_VAGUE_PRINCIPLE_RE = re.compile(
    r"\b(?:be careful|double[- ]check|make sure|try harder|remember to check|"
    r"always verify carefully|think step by step|pay close attention|avoid mistakes)\b",
    re.IGNORECASE,
)
_EXECUTABLE_SIGNAL_RE = re.compile(
    r"(?:`[^`]+`|\b(?:pytest|unittest|python3?|bash|cat|head|tail|jq|grep|diff|assert\s|"
    r"ab-tool|curl|sqlite3|load_workbook|read_csv|json\.load|exit_code|timeout\s+\d+|"
    r"if\s+.+\bthen\b|for\s+.+\bin\b)\b)",
    re.IGNORECASE,
)
_TASK_SPECIFIC_LEAK_RE = re.compile(
    r"\b(?:sheet\s+['\"][^'\"]+['\"]\s+cell\s+[A-Z]{1,3}\d{1,5}|"
    r"answer\s+is\s+[0-9.]+|"
    r"hardcode\s+value|"
    r"only\s+for\s+task\s+[A-Za-z0-9_-]+)\b",
    re.IGNORECASE,
)


def is_actionable_clause_text(text: str) -> bool:
    """Distinguish concrete executable recipes from abstract vague principles."""
    clean = text.strip()
    if not clean:
        return False
    has_exec = bool(_EXECUTABLE_SIGNAL_RE.search(clean))
    is_vague = bool(_VAGUE_PRINCIPLE_RE.search(clean))
    if has_exec:
        return True
    if is_vague:
        return False
    # Concrete multi-clause conditional rule without concrete command still needs executable grounding
    return len(clean) >= 60 and any(tok in clean.lower() for tok in ("before ", "after ", "run ", "inspect ", "compare "))


def looks_task_specific(text: str) -> bool:
    """Detect obvious single-task overfitting (Harness-Zero Skill 1 Discipline #1)."""
    return bool(_TASK_SPECIFIC_LEAK_RE.search(text))


@dataclass(frozen=True)
class TrialOutcome:
    """Evaluation outcome + observability fields for one task in an evolution round."""

    task_id: str
    reward: float
    passed: bool
    infra_error: bool = False
    exception_type: str | None = None
    turn_wall: bool = False
    verifier_detail: str = ""
    loaded_bank_sha256: str | None = None
    skills_index_in_prompt: bool = True
    fired_clauses: tuple[str, ...] = ()
    credited_clauses: tuple[str, ...] = ()
    behavior_report: TrialBehaviorReport | None = None
    failure_summary: str = ""


@dataclass(frozen=True)
class AttributionCheck:
    """5-point Attribution Checklist record for one failed trial (Harness-Zero Skill 1, Round >= 2)."""

    task_id: str
    round_num: int
    loaded: bool
    fired: bool
    actionable: bool
    mechanics_ok: bool
    real_failure: bool
    dead_trial_class: str  # "infra" | "turn_wall" | "verifier_failure"
    verifier_subtype: str | None  # "wrong_value" | "wrong_location" | "missing_deliverable" | "wrong_format" | "other" | None
    mechanics_issue: str | None
    fired_clause_ids: tuple[str, ...]
    unactionable_clause_ids: tuple[str, ...]
    recommended_action: str


@dataclass(frozen=True)
class ClauseProposal:
    """Proposed addition or rewrite from failure analysis."""

    id: str
    kind: str  # memory_clause | skill_rule | action_recipe | review_rule
    topic: str
    text: str
    rationale: str
    evidence_tasks: tuple[str, ...] = ()
    specificity: str = "generic"  # "generic" | "task_specific"
    rewrite_target_id: str | None = None


@dataclass
class BankClause:
    """One tracked clause/component inside the evolving shared harness bank."""

    id: str
    kind: str
    topic: str
    text: str
    manifest_enabled: bool = True
    added_round: int = 1
    updated_round: int = 1
    rewrite_count: int = 0
    consecutive_zero_benefit_rounds: int = 0
    positive_attribution_rounds: list[int] = field(default_factory=list)
    pruned_round: int | None = None
    evidence_tasks: list[str] = field(default_factory=list)

    @property
    def is_actionable(self) -> bool:
        return is_actionable_clause_text(self.text)


@dataclass
class ConsolidationDiff:
    """Summary of edits made to the shared bank during one consolidation phase."""

    added: list[str] = field(default_factory=list)
    rewritten: list[str] = field(default_factory=list)
    deduplicated: list[str] = field(default_factory=list)
    rejected_task_specific: list[str] = field(default_factory=list)
    rejected_no_evidence: list[str] = field(default_factory=list)


@dataclass
class RoundSummary:
    """Audit summary for one round of failed-only dreaming & consolidation."""

    round_num: int
    input_failed_tasks: list[str]
    infra_excluded_tasks: list[str]
    evaluated_tasks: list[str]
    passed_this_round: list[str]
    remaining_failed_tasks: list[str]
    mean_reward_on_eval_set: float | None
    attribution_checks: list[AttributionCheck]
    consolidation: ConsolidationDiff
    positive_attributed_clauses: list[str]
    pruned_clauses: list[str]
    active_clause_ids: list[str]
    bank_sha256: str


@dataclass
class DreamEvolutionReport:
    """Final report across all rounds of failed-only consolidation."""

    rounds_completed: int
    ended_early: bool
    baseline_total_tasks: int
    baseline_passed_tasks: list[str]
    cumulative_passed_tasks: list[str]
    abandoned_residual_failures: list[str]
    rounds: list[RoundSummary]
    final_active_clauses: list[str]
    final_pruned_clauses: list[str]
    final_bank_sha256: str

    def to_dict(self) -> dict[str, Any]:
        return {
            "rounds_completed": self.rounds_completed,
            "ended_early": self.ended_early,
            "baseline_total_tasks": self.baseline_total_tasks,
            "baseline_passed_tasks": list(self.baseline_passed_tasks),
            "cumulative_passed_tasks": list(self.cumulative_passed_tasks),
            "abandoned_residual_failures": list(self.abandoned_residual_failures),
            "final_active_clauses": list(self.final_active_clauses),
            "final_pruned_clauses": list(self.final_pruned_clauses),
            "final_bank_sha256": self.final_bank_sha256,
            "rounds": [
                {
                    "round_num": r.round_num,
                    "input_failed_tasks": r.input_failed_tasks,
                    "infra_excluded_tasks": r.infra_excluded_tasks,
                    "evaluated_tasks": r.evaluated_tasks,
                    "passed_this_round": r.passed_this_round,
                    "remaining_failed_tasks": r.remaining_failed_tasks,
                    "mean_reward_on_eval_set": r.mean_reward_on_eval_set,
                    "attribution_checks": [asdict(a) for a in r.attribution_checks],
                    "consolidation": asdict(r.consolidation),
                    "positive_attributed_clauses": r.positive_attributed_clauses,
                    "pruned_clauses": r.pruned_clauses,
                    "active_clause_ids": r.active_clause_ids,
                    "bank_sha256": r.bank_sha256,
                }
                for r in self.rounds
            ],
        }


# ---------------------------------------------------------------------------
# Evolving shared bank with SHA-256 provenance, manifest & traceability
# ---------------------------------------------------------------------------


class EvolvingHarnessBank:
    """Shared domain bank persisted cleanly with manifest reconciliation and pruning traceability."""

    def __init__(self, domain: str = "default", initial_clauses: list[BankClause] | None = None) -> None:
        self.domain = domain
        self._clauses: dict[str, BankClause] = {}
        for cl in initial_clauses or []:
            self._clauses[cl.id] = cl

    def get(self, clause_id: str) -> BankClause | None:
        return self._clauses.get(clause_id)

    def all_clauses(self) -> list[BankClause]:
        return [self._clauses[k] for k in sorted(self._clauses)]

    def active_clauses(self) -> list[BankClause]:
        return [self._clauses[k] for k in sorted(self._clauses) if self._clauses[k].manifest_enabled]

    def pruned_clauses(self) -> list[BankClause]:
        return [self._clauses[k] for k in sorted(self._clauses) if not self._clauses[k].manifest_enabled]

    def add_or_update(self, clause: BankClause) -> None:
        self._clauses[clause.id] = clause

    def compute_sha256(self) -> str:
        """Deterministic SHA-256 over all manifest-enabled clauses (Skill 1 loading contract #4)."""
        h = hashlib.sha256()
        for cl in self.active_clauses():
            payload = json.dumps(
                {"id": cl.id, "kind": cl.kind, "topic": cl.topic, "text": cl.text},
                sort_keys=True,
                ensure_ascii=False,
            )
            h.update(payload.encode("utf-8"))
            h.update(b"\n")
        return h.hexdigest()

    def render_memory_md(self) -> str:
        """Render active memory/skill clauses grouped by topic (English, no source attribution)."""
        by_topic: dict[str, list[BankClause]] = {}
        for cl in self.active_clauses():
            by_topic.setdefault(cl.topic or "General", []).append(cl)
        lines = [f"# Shared Domain Bank: {self.domain}", ""]
        for topic in sorted(by_topic):
            lines.append(f"## {topic}")
            for cl in by_topic[topic]:
                lines.append(f"- **{cl.id}** ({cl.kind}): {cl.text}")
            lines.append("")
        return "\n".join(lines).rstrip() + "\n"

    def save_to_dir(self, bank_dir: Path | str) -> dict[str, Any]:
        """Persist manifest.json, memory.md, and ALL component files (keeping pruned files on disk)."""
        root = Path(bank_dir)
        comp_dir = root / "components"
        comp_dir.mkdir(parents=True, exist_ok=True)

        # Write EVERY clause (active and pruned) so pruned files remain on disk for traceability!
        for cl in self.all_clauses():
            status = "enabled" if cl.manifest_enabled else f"pruned_round_{cl.pruned_round}"
            body = (
                f"---\n"
                f"id: {cl.id}\n"
                f"kind: {cl.kind}\n"
                f"topic: {cl.topic}\n"
                f"status: {status}\n"
                f"added_round: {cl.added_round}\n"
                f"updated_round: {cl.updated_round}\n"
                f"positive_attribution_rounds: {cl.positive_attribution_rounds}\n"
                f"consecutive_zero_benefit_rounds: {cl.consecutive_zero_benefit_rounds}\n"
                f"---\n\n"
                f"{cl.text}\n"
            )
            (comp_dir / f"{cl.id}.md").write_text(body, encoding="utf-8")

        sha = self.compute_sha256()
        manifest = {
            "domain": self.domain,
            "bank_sha256": sha,
            "enabled": {
                kind: [cl.id for cl in self.active_clauses() if cl.kind == kind]
                for kind in sorted(VALID_KINDS)
            },
            "enabled_ids": [cl.id for cl in self.active_clauses()],
            "pruned_ids": [cl.id for cl in self.pruned_clauses()],
            "files": {cl.id: f"components/{cl.id}.md" for cl in self.all_clauses()},
        }
        (root / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        (root / "memory.md").write_text(self.render_memory_md(), encoding="utf-8")
        return manifest


def reconcile_manifest(bank_dir: Path | str) -> tuple[bool, list[str]]:
    """Verify manifest.json has zero stale references and all referenced component files exist."""
    root = Path(bank_dir)
    manifest_path = root / "manifest.json"
    if not manifest_path.is_file():
        return False, ["manifest.json missing"]
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    errors: list[str] = []
    files_map = manifest.get("files") or {}
    enabled_ids = set(manifest.get("enabled_ids") or [])
    pruned_ids = set(manifest.get("pruned_ids") or [])

    overlap = enabled_ids & pruned_ids
    if overlap:
        errors.append(f"Clauses in both enabled_ids and pruned_ids: {sorted(overlap)}")

    for cid in sorted(enabled_ids | pruned_ids):
        rel = files_map.get(cid)
        if not rel:
            errors.append(f"Stale manifest reference without file entry: {cid}")
            continue
        if not (root / rel).is_file():
            errors.append(f"Component file missing on disk for {cid}: {rel}")
    return len(errors) == 0, errors


# ---------------------------------------------------------------------------
# 5-Point Attribution Checklist (Harness-Zero Appendix A Skill 1, Round >= 2)
# ---------------------------------------------------------------------------


def _classify_verifier_subtype(detail: str) -> str:
    low = detail.lower()
    if any(k in low for k in ("missing", "not found", "does not exist", "no output", "empty file")):
        return "missing_deliverable"
    if any(k in low for k in ("wrong path", "wrong location", "misplaced", "directory")):
        return "wrong_location"
    if any(k in low for k in ("format", "schema", "json", "csv", "smiles", "syntax", "column")):
        return "wrong_format"
    if any(k in low for k in ("wrong value", "mismatch", "expected", "assert", "differs", "incorrect")):
        return "wrong_value"
    return "other"


def run_attribution_checklist(
    outcome: TrialOutcome,
    bank: EvolvingHarnessBank,
    *,
    round_num: int,
    expected_sha256: str,
) -> AttributionCheck:
    """Execute Harness-Zero Skill 1's 5-point Attribution Checklist in exact order.

    1. `loaded?`       — bank_sha256 matches expected bank & skills index present in prompt.
    2. `fired?`        — evolved clause/tool/middleware actually fired during the trial.
    3. `actionable?`   — fired clauses are concrete verbatim recipes, not vague principles.
    4. `mechanics?`    — trajectory free of mechanics failures (repeated cmd loops, error loops).
    5. `real_failure?` — classify infra (does not count) vs turn_wall vs verifier_failure.
    """
    # Point 5 classification up front so infra deaths are tagged cleanly
    if outcome.infra_error:
        return AttributionCheck(
            task_id=outcome.task_id,
            round_num=round_num,
            loaded=False,
            fired=False,
            actionable=False,
            mechanics_ok=False,
            real_failure=False,
            dead_trial_class="infra",
            verifier_subtype=None,
            mechanics_issue=outcome.exception_type or "infra_error",
            fired_clause_ids=(),
            unactionable_clause_ids=(),
            recommended_action="ignore_infra",
        )

    # Point 1: Did the harness/bank load?
    loaded = bool(
        outcome.skills_index_in_prompt
        and (outcome.loaded_bank_sha256 is None or outcome.loaded_bank_sha256 == expected_sha256)
    )
    if outcome.loaded_bank_sha256 is not None and outcome.loaded_bank_sha256 != expected_sha256:
        loaded = False

    # Point 2: Did evolved clauses/tools/middleware fire?
    active_ids = {c.id for c in bank.active_clauses()}
    fired_ids = tuple(cid for cid in outcome.fired_clauses if cid in active_ids)
    fired = len(fired_ids) > 0

    # Point 3: If it fired, was it actionable (verbatim executable recipe vs vague principle)?
    unactionable: list[str] = []
    for cid in fired_ids:
        cl = bank.get(cid)
        if cl is not None and not cl.is_actionable:
            unactionable.append(cid)
    actionable = fired and len(unactionable) == 0

    # Point 4: Mechanics check (leverage `behavior_detectors` if supplied!)
    mechanics_issue: str | None = None
    if outcome.behavior_report is not None:
        dets = outcome.behavior_report.detectors
        if dets["repeated_cmd_loop_ge3"].triggered:
            mechanics_issue = "repeated_cmd_loop_ge3"
        elif dets["non_zero_exit_recovery"].applicable and not dets["non_zero_exit_recovery"].triggered:
            mechanics_issue = "unrecovered_non_zero_exit"
    elif "malformed" in outcome.failure_summary.lower() or "loop" in outcome.failure_summary.lower():
        mechanics_issue = "reported_mechanics_failure"
    mechanics_ok = mechanics_issue is None

    # Point 5: Real failure classification
    is_turn_wall = outcome.turn_wall or bool(
        outcome.behavior_report is not None and outcome.behavior_report.ended_with_tool_call
    )
    dead_class = "turn_wall" if is_turn_wall else "verifier_failure"
    v_subtype = (
        _classify_verifier_subtype(outcome.verifier_detail or outcome.failure_summary)
        if dead_class == "verifier_failure"
        else None
    )

    # Route recommended remediation in strict checklist order (1 -> 2 -> 3 -> 4 -> 5)
    if not loaded:
        rec_action = "fix_loader_manifest"
    elif not fired:
        rec_action = "improve_discoverability_or_hook"
    elif not actionable:
        rec_action = "rewrite_vague_to_verbatim"
    elif not mechanics_ok:
        rec_action = "fix_mechanics"
    else:
        rec_action = "generalize_or_add_clause"

    return AttributionCheck(
        task_id=outcome.task_id,
        round_num=round_num,
        loaded=loaded,
        fired=fired,
        actionable=actionable,
        mechanics_ok=mechanics_ok,
        real_failure=True,
        dead_trial_class=dead_class,
        verifier_subtype=v_subtype,
        mechanics_issue=mechanics_issue,
        fired_clause_ids=fired_ids,
        unactionable_clause_ids=tuple(unactionable),
        recommended_action=rec_action,
    )


# ---------------------------------------------------------------------------
# Consolidation & 2-round anti-bloat pruning
# ---------------------------------------------------------------------------


def _token_jaccard(a: str, b: str) -> float:
    ta = set(re.findall(r"[a-z0-9_]+", a.lower()))
    tb = set(re.findall(r"[a-z0-9_]+", b.lower()))
    if not ta or not tb:
        return 0.0
    return len(ta & tb) / len(ta | tb)


def default_consolidator(
    round_num: int,
    proposals: list[ClauseProposal],
    attributions: list[AttributionCheck],
    bank: EvolvingHarnessBank,
) -> ConsolidationDiff:
    """Deterministic consolidator enforcing Harness-Zero Skill 1 Evolution Discipline.

    - Discipline #1: Reject task-specific proposals.
    - Discipline #2: Generalize/rewrite existing clauses in place before adding new ones.
    - Discipline #4: Deduplicate near-duplicate proposals (`Jaccard >= 0.75`).
    - Discipline #5: Require trajectory evidence (`evidence_tasks` non-empty).
    """
    diff = ConsolidationDiff()
    unactionable_targets = {
        cid for att in attributions for cid in att.unactionable_clause_ids
    }

    for prop in proposals:
        # Discipline #1: reject task-specific overfitting
        if prop.specificity != "generic" or looks_task_specific(prop.text):
            diff.rejected_task_specific.append(prop.id)
            continue
        # Discipline #5: traces are evidence
        if not prop.evidence_tasks:
            diff.rejected_no_evidence.append(prop.id)
            continue

        kind = prop.kind if prop.kind in VALID_KINDS else "memory_clause"
        target_id = prop.rewrite_target_id
        if target_id is None and prop.id in {c.id for c in bank.all_clauses()}:
            target_id = prop.id

        # Rewrite existing clause in place (e.g., vague -> verbatim recipe)
        if target_id is not None:
            existing = bank.get(target_id)
            if existing is not None:
                existing.text = prop.text.strip()
                existing.topic = prop.topic or existing.topic
                existing.kind = kind
                existing.updated_round = round_num
                existing.rewrite_count += 1
                existing.manifest_enabled = True
                existing.pruned_round = None
                # Reset zero-benefit streak when a vague clause is actively rewritten into a verbatim recipe
                if target_id in unactionable_targets or is_actionable_clause_text(prop.text):
                    existing.consecutive_zero_benefit_rounds = 0
                for tid in prop.evidence_tasks:
                    if tid not in existing.evidence_tasks:
                        existing.evidence_tasks.append(tid)
                diff.rewritten.append(existing.id)
                continue

        # Discipline #4: near-duplicate suppression against existing active clauses
        dup_of: BankClause | None = None
        for active in bank.active_clauses():
            if _token_jaccard(active.text, prop.text) >= 0.75:
                dup_of = active
                break
        if dup_of is not None:
            diff.deduplicated.append(prop.id)
            continue

        new_clause = BankClause(
            id=prop.id,
            kind=kind,
            topic=prop.topic or "General",
            text=prop.text.strip(),
            manifest_enabled=True,
            added_round=round_num,
            updated_round=round_num,
            evidence_tasks=list(prop.evidence_tasks),
        )
        bank.add_or_update(new_clause)
        diff.added.append(new_clause.id)

    return diff


def apply_anti_bloat_pruning(
    bank: EvolvingHarnessBank,
    *,
    round_num: int,
    eval_outcomes: list[TrialOutcome],
    prune_after_zero_rounds: int = 2,
) -> tuple[list[str], list[str]]:
    """Update positive attribution counters and evict clauses with >=2 zero-benefit rounds.

    Evicted clauses are removed from the active manifest (`manifest_enabled=False`,
    `pruned_round=round_num`) while kept on disk for traceability (Skill 1 Discipline #4).
    """
    positive_ids: set[str] = set()
    for out in eval_outcomes:
        if out.infra_error:
            continue
        # Explicit positive attribution credit
        positive_ids.update(out.credited_clauses)
        # Newly passing trials also credit clauses that fired on them
        if out.passed:
            positive_ids.update(out.fired_clauses)

    pruned_now: list[str] = []
    for cl in bank.active_clauses():
        if cl.id in positive_ids:
            cl.consecutive_zero_benefit_rounds = 0
            if round_num not in cl.positive_attribution_rounds:
                cl.positive_attribution_rounds.append(round_num)
        else:
            cl.consecutive_zero_benefit_rounds += 1
            if cl.consecutive_zero_benefit_rounds >= prune_after_zero_rounds:
                cl.manifest_enabled = False
                cl.pruned_round = round_num
                pruned_now.append(cl.id)

    return sorted(positive_ids & {c.id for c in bank.all_clauses()}), sorted(pruned_now)


# ---------------------------------------------------------------------------
# Iterative failed-only multi-round dreaming driver
# ---------------------------------------------------------------------------

AnalyzerFn = Callable[
    [int, list[TrialOutcome], list[AttributionCheck], EvolvingHarnessBank],
    list[ClauseProposal],
]
ConsolidatorFn = Callable[
    [int, list[ClauseProposal], list[AttributionCheck], EvolvingHarnessBank],
    ConsolidationDiff,
]
EvaluatorFn = Callable[
    [int, EvolvingHarnessBank, list[str]],
    list[TrialOutcome],
]


def run_dream_evolution(
    *,
    domain: str,
    baseline_outcomes: list[TrialOutcome],
    analyzer_fn: AnalyzerFn,
    evaluator_fn: EvaluatorFn,
    consolidator_fn: ConsolidatorFn | None = None,
    bank: EvolvingHarnessBank | None = None,
    bank_dir: Path | str | None = None,
    max_rounds: int = 3,
    prune_after_zero_rounds: int = 2,
) -> DreamEvolutionReport:
    """Run Harness-Zero's iterative failed-only consolidation loop (default 3 rounds)."""
    if max_rounds < 1:
        raise ValueError("max_rounds must be >= 1")
    if prune_after_zero_rounds < 1:
        raise ValueError("prune_after_zero_rounds must be >= 1")

    consolidate = consolidator_fn or default_consolidator
    shared_bank = bank or EvolvingHarnessBank(domain=domain)

    baseline_passed = sorted(o.task_id for o in baseline_outcomes if o.passed and not o.infra_error)
    cumulative_passed: set[str] = set(baseline_passed)
    current_outcomes: list[TrialOutcome] = list(baseline_outcomes)
    prev_bank_sha = shared_bank.compute_sha256()

    round_summaries: list[RoundSummary] = []
    ended_early = False

    for round_num in range(1, max_rounds + 1):
        infra_excluded = sorted(o.task_id for o in current_outcomes if o.infra_error)
        failed_outcomes = [o for o in current_outcomes if (not o.passed) and (not o.infra_error)]
        failed_ids = [o.task_id for o in failed_outcomes]

        if not failed_ids:
            ended_early = True
            break

        # Round >= 2: execute 5-point Attribution Checklist on every residual failed trial
        attributions: list[AttributionCheck] = []
        if round_num >= 2:
            attributions = [
                run_attribution_checklist(
                    out,
                    shared_bank,
                    round_num=round_num,
                    expected_sha256=prev_bank_sha,
                )
                for out in failed_outcomes
            ]

        # Phase 1: Failure analysis (pluggable — LLM swarm in production, deterministic in tests)
        proposals = analyzer_fn(round_num, failed_outcomes, attributions, shared_bank)

        # Phase 2: Consolidated writing into shared bank
        cons_diff = consolidate(round_num, proposals, attributions, shared_bank)

        if bank_dir is not None:
            shared_bank.save_to_dir(bank_dir)
            ok_rec, rec_errs = reconcile_manifest(bank_dir)
            if not ok_rec:
                raise RuntimeError(f"Manifest reconciliation failed in round {round_num}: {rec_errs}")

        round_sha = shared_bank.compute_sha256()

        # Phase 3: Evaluate ONLY on this round's failed task IDs (solved tasks never re-run!)
        eval_outcomes = evaluator_fn(round_num, shared_bank, list(failed_ids))

        # Phase 4: Positive attribution & 2-round anti-bloat pruning
        pos_ids, pruned_ids = apply_anti_bloat_pruning(
            shared_bank,
            round_num=round_num,
            eval_outcomes=eval_outcomes,
            prune_after_zero_rounds=prune_after_zero_rounds,
        )

        # Persist updated manifest after pruning (keeping pruned files on disk!)
        if bank_dir is not None:
            shared_bank.save_to_dir(bank_dir)
            ok_rec, rec_errs = reconcile_manifest(bank_dir)
            if not ok_rec:
                raise RuntimeError(f"Post-prune manifest reconciliation failed: {rec_errs}")

        final_round_sha = shared_bank.compute_sha256()

        passed_now = sorted(o.task_id for o in eval_outcomes if o.passed and not o.infra_error)
        cumulative_passed.update(passed_now)
        remaining_failed = sorted(o.task_id for o in eval_outcomes if (not o.passed) and (not o.infra_error))
        valid_rewards = [o.reward for o in eval_outcomes if not o.infra_error]
        mean_rew = round(sum(valid_rewards) / len(valid_rewards), 4) if valid_rewards else None

        round_summaries.append(
            RoundSummary(
                round_num=round_num,
                input_failed_tasks=sorted(failed_ids),
                infra_excluded_tasks=infra_excluded,
                evaluated_tasks=sorted(o.task_id for o in eval_outcomes),
                passed_this_round=passed_now,
                remaining_failed_tasks=remaining_failed,
                mean_reward_on_eval_set=mean_rew,
                attribution_checks=attributions,
                consolidation=cons_diff,
                positive_attributed_clauses=pos_ids,
                pruned_clauses=pruned_ids,
                active_clause_ids=[c.id for c in shared_bank.active_clauses()],
                bank_sha256=final_round_sha,
            )
        )

        prev_bank_sha = round_sha
        current_outcomes = eval_outcomes

        if not remaining_failed:
            ended_early = round_num < max_rounds
            break

    abandoned = sorted(
        o.task_id
        for o in current_outcomes
        if (not o.passed) and (not o.infra_error) and o.task_id not in cumulative_passed
    )
    report = DreamEvolutionReport(
        rounds_completed=len(round_summaries),
        ended_early=ended_early,
        baseline_total_tasks=len(baseline_outcomes),
        baseline_passed_tasks=baseline_passed,
        cumulative_passed_tasks=sorted(cumulative_passed),
        abandoned_residual_failures=abandoned,
        rounds=round_summaries,
        final_active_clauses=[c.id for c in shared_bank.active_clauses()],
        final_pruned_clauses=[c.id for c in shared_bank.pruned_clauses()],
        final_bank_sha256=shared_bank.compute_sha256(),
    )
    if bank_dir is not None:
        (Path(bank_dir) / "evolution_report.json").write_text(
            json.dumps(report.to_dict(), indent=2) + "\n",
            encoding="utf-8",
        )
    return report
