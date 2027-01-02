#!/usr/bin/env python3
"""Iterative failed-only consolidation & dreaming loop (Harness-Zero Skill 1 + Brainmaxxing).

Upgrades Cook's FrontierMemory consolidation with:
  - Failed-only multi-round search discovery (`Rounds 1..N`) with strict 5-point Attribution
    Checklist (`loaded?`, `fired?`, `actionable?`, `mechanics?`, `real_failure?`) requiring
    positive `loaded_bank_sha256` evidence (missing hash fails `loaded?`).
  - Exposure-aware attribution & anti-bloat pruning: distinguishes `unexposed`, `exposed`,
    `applied`, and `beneficial`. Never increments `consecutive_zero_benefit_rounds` when a
    clause had 0 eligible exposure (including when solved tasks leave subsequent rounds OR
    when a round contains only infrastructure errors).
  - Fixed regression panel replay (including previously solved tasks) against the exact
    frozen post-pruning bank before promotion, recording both `evaluated_bank_sha256` and
    `resulting_bank_sha256` and separating cumulative search solves from frozen-bank results.
  - Brainmaxxing learning discipline: tracks independent source trajectory IDs per candidate,
    filters new candidates by independent recurrence (or verified authoritative override),
    detects contradictions against active clauses, and renders 3 strictly separate artifacts
    via atomic writes (`student/`, `reviewer/` loadable by `SelectiveReviewerEngine`, and
    `evidence/ledger.json`).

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
from eval.harness_zero.bank_renderer import (
    STUDENT_ELIGIBLE_KINDS,
    atomic_write_text,
    reconcile_bank_artifacts,
    render_bank_artifacts,
    render_student_memory_md,
)

# ---------------------------------------------------------------------------
# Data structures & clause discipline helpers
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

_POS_DIRECTIVE_RE = re.compile(
    r"\b(?:always|must|require[sd]?|enable[sd]?|keep|prefer|round[_\s-]*half[_\s-]*up|enforce)\b",
    re.IGNORECASE,
)
_NEG_DIRECTIVE_RE = re.compile(
    r"\b(?:never|do\s+not|don't|avoid|disable[sd]?|skip|forbid(?:den)?|omit|discard|floor|truncat(?:e|ion))\b",
    re.IGNORECASE,
)
_PARAM_VALUE_RE = re.compile(
    r"\b(timeout|limit|max_retries|threshold|window|budget|port|ttl|retries|rounds)\s*(?:=|:|\bof\b|\bto\b|\s)\s*(\d+(?:\.\d+)?)\b",
    re.IGNORECASE,
)
_STOPWORDS = frozenset(
    {
        "the", "and", "for", "with", "that", "this", "from", "into", "when", "then",
        "before", "after", "your", "only", "all", "any", "not", "use", "using", "run",
        "always", "never", "must", "avoid", "skip", "enable", "disable", "keep", "do",
        "does", "should", "will", "can", "are", "was", "were", "have", "has", "been",
        "require", "required", "forbid", "forbidden", "dont", "prefer", "enforce",
    }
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
    return len(clean) >= 60 and any(tok in clean.lower() for tok in ("before ", "after ", "run ", "inspect ", "compare "))


def looks_task_specific(text: str) -> bool:
    """Detect obvious single-task overfitting (Harness-Zero Skill 1 Discipline #1)."""
    return bool(_TASK_SPECIFIC_LEAK_RE.search(text))


def _content_tokens(text: str) -> set[str]:
    toks = set(re.findall(r"[a-z][a-z0-9_-]{2,}", text.lower()))
    return toks - _STOPWORDS


def _clause_polarity(text: str) -> str:
    has_pos = bool(_POS_DIRECTIVE_RE.search(text))
    has_neg = bool(_NEG_DIRECTIVE_RE.search(text))
    if has_neg and not has_pos:
        return "negative"
    if has_pos and not has_neg:
        return "positive"
    if has_neg and has_pos:
        # Check whether the leading directive is negative (e.g. "Never use X; always ...")
        m_pos = _POS_DIRECTIVE_RE.search(text)
        m_neg = _NEG_DIRECTIVE_RE.search(text)
        if m_neg and m_pos:
            return "negative" if m_neg.start() < m_pos.start() else "positive"
    return "neutral"


def _extract_param_values(text: str) -> dict[str, str]:
    out: dict[str, str] = {}
    for m in _PARAM_VALUE_RE.finditer(text):
        out[m.group(1).lower()] = m.group(2)
    return out


def detect_clause_contradictions(
    proposal_text: str,
    proposal_topic: str,
    active_clauses: list[BankClause],
    *,
    ignore_clause_id: str | None = None,
) -> list[dict[str, Any]]:
    """Detect contradictions between a candidate clause and currently active clauses.

    Flags:
      1. Opposite polarity directives (`always`/`must`/`enable` vs `never`/`do not`/`disable`/`skip`/`floor`)
         over overlapping domain terms (`>= 2` shared content tokens or Jaccard >= 0.25).
      2. Conflicting numeric policy parameters (`timeout 30` vs `timeout 120`, etc.) on the same topic
         or overlapping subject tokens.
    """
    prop_toks = _content_tokens(proposal_text)
    prop_pol = _clause_polarity(proposal_text)
    prop_params = _extract_param_values(proposal_text)
    prop_topic_norm = (proposal_topic or "").strip().lower()

    conflicts: list[dict[str, Any]] = []
    for cl in active_clauses:
        if ignore_clause_id and cl.id == ignore_clause_id:
            continue
        cl_toks = _content_tokens(cl.text)
        shared = prop_toks & cl_toks
        union = prop_toks | cl_toks
        jacc = (len(shared) / len(union)) if union else 0.0
        same_topic = bool(prop_topic_norm and prop_topic_norm == (cl.topic or "").strip().lower())

        # Check 1: Opposing directive polarity on shared technical subject
        cl_pol = _clause_polarity(cl.text)
        if (
            prop_pol in ("positive", "negative")
            and cl_pol in ("positive", "negative")
            and prop_pol != cl_pol
            and (len(shared) >= 2 or (same_topic and len(shared) >= 1) or jacc >= 0.25)
        ):
            conflicts.append(
                {
                    "active_clause_id": cl.id,
                    "reason": "opposing_directive_polarity",
                    "proposal_polarity": prop_pol,
                    "active_polarity": cl_pol,
                    "shared_terms": sorted(shared)[:8],
                }
            )
            continue

        # Check 2: Conflicting numeric parameter values for the same key
        cl_params = _extract_param_values(cl.text)
        for key in sorted(set(prop_params) & set(cl_params)):
            if prop_params[key] != cl_params[key] and (same_topic or len(shared) >= 1):
                conflicts.append(
                    {
                        "active_clause_id": cl.id,
                        "reason": "conflicting_parameter_value",
                        "parameter": key,
                        "proposal_value": prop_params[key],
                        "active_value": cl_params[key],
                    }
                )
                break

    return conflicts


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
    credited_clauses: tuple[str, ...] | None = None
    exposed_clauses: tuple[str, ...] | None = None
    behavior_report: TrialBehaviorReport | None = None
    failure_summary: str = ""
    topic: str | None = None
    trajectory_id: str | None = None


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
    source_trajectory_ids: tuple[str, ...] = ()
    authoritative_override: bool = False
    specificity: str = "generic"  # "generic" | "task_specific"
    rewrite_target_id: str | None = None
    triggers: tuple[str, ...] = ()

    def independent_trajectory_ids(self) -> tuple[str, ...]:
        """Return deduplicated independent source trajectory IDs (never double-counting repeats)."""
        raw = self.source_trajectory_ids if self.source_trajectory_ids else self.evidence_tasks
        uniq: list[str] = []
        seen: set[str] = set()
        for item in raw:
            clean = str(item).strip()
            if clean and clean not in seen:
                seen.add(clean)
                uniq.append(clean)
        return tuple(uniq)


@dataclass
class BankClause:
    """One tracked clause/component inside the evolving shared harness bank."""

    id: str
    kind: str
    topic: str
    text: str
    manifest_enabled: bool = True
    status: str = "active"  # "active" | "pruned" | "superseded"
    added_round: int = 1
    updated_round: int = 1
    rewrite_count: int = 0
    consecutive_zero_benefit_rounds: int = 0
    positive_attribution_rounds: list[int] = field(default_factory=list)
    pruned_round: int | None = None
    evidence_tasks: list[str] = field(default_factory=list)
    source_trajectory_ids: list[str] = field(default_factory=list)
    authoritative_override: bool = False
    contradicted_by: list[str] = field(default_factory=list)
    supersedes: list[str] = field(default_factory=list)
    triggers: list[str] = field(default_factory=list)

    @property
    def is_actionable(self) -> bool:
        return is_actionable_clause_text(self.text)

    @property
    def is_student_eligible(self) -> bool:
        return self.kind in STUDENT_ELIGIBLE_KINDS


@dataclass
class ConsolidationDiff:
    """Summary of edits made to the shared bank during one consolidation phase."""

    added: list[str] = field(default_factory=list)
    rewritten: list[str] = field(default_factory=list)
    superseded: list[str] = field(default_factory=list)
    deduplicated: list[str] = field(default_factory=list)
    rejected_task_specific: list[str] = field(default_factory=list)
    rejected_no_evidence: list[str] = field(default_factory=list)
    rejected_insufficient_recurrence: list[str] = field(default_factory=list)
    rejected_contradiction: list[str] = field(default_factory=list)
    contradictions_detected: list[dict[str, Any]] = field(default_factory=list)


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
    evaluated_bank_sha256: str
    resulting_bank_sha256: str
    bank_sha256: str  # alias for resulting_bank_sha256
    attribution_states: dict[str, str] = field(default_factory=dict)
    unexposed_clauses: list[str] = field(default_factory=list)
    exposed_clauses: list[str] = field(default_factory=list)
    applied_clauses: list[str] = field(default_factory=list)


@dataclass
class RegressionReplaySummary:
    """Fixed regression panel replay executed against the exact frozen post-pruning bank."""

    frozen_bank_sha256: str
    panel_tasks: list[str]
    passed_tasks: list[str]
    failed_tasks: list[str]
    infra_error_tasks: list[str]
    hash_verified_all: bool
    hash_mismatch_tasks: list[str]
    regressed_from_baseline: list[str]
    regressed_from_search: list[str]
    pass_rate: float | None
    promotion_eligible: bool


@dataclass
class DreamEvolutionReport:
    """Final report across all rounds of failed-only consolidation + optional frozen regression replay."""

    rounds_completed: int
    ended_early: bool
    baseline_total_tasks: int
    baseline_passed_tasks: list[str]
    cumulative_passed_tasks: list[str]
    cumulative_search_passed_tasks: list[str]
    abandoned_residual_failures: list[str]
    rounds: list[RoundSummary]
    final_active_clauses: list[str]
    final_pruned_clauses: list[str]
    final_superseded_clauses: list[str]
    final_bank_sha256: str
    regression_replay: RegressionReplaySummary | None = None
    promotion_eligible: bool = False

    def to_dict(self) -> dict[str, Any]:
        return {
            "rounds_completed": self.rounds_completed,
            "ended_early": self.ended_early,
            "baseline_total_tasks": self.baseline_total_tasks,
            "baseline_passed_tasks": list(self.baseline_passed_tasks),
            "cumulative_search_passed_tasks": list(self.cumulative_search_passed_tasks),
            "cumulative_passed_tasks": list(self.cumulative_passed_tasks),
            "abandoned_residual_failures": list(self.abandoned_residual_failures),
            "final_active_clauses": list(self.final_active_clauses),
            "final_pruned_clauses": list(self.final_pruned_clauses),
            "final_superseded_clauses": list(self.final_superseded_clauses),
            "final_bank_sha256": self.final_bank_sha256,
            "promotion_eligible": self.promotion_eligible,
            "regression_replay": asdict(self.regression_replay) if self.regression_replay else None,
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
                    "attribution_states": dict(r.attribution_states),
                    "unexposed_clauses": list(r.unexposed_clauses),
                    "exposed_clauses": list(r.exposed_clauses),
                    "applied_clauses": list(r.applied_clauses),
                    "positive_attributed_clauses": r.positive_attributed_clauses,
                    "pruned_clauses": r.pruned_clauses,
                    "active_clause_ids": r.active_clause_ids,
                    "evaluated_bank_sha256": r.evaluated_bank_sha256,
                    "resulting_bank_sha256": r.resulting_bank_sha256,
                    "bank_sha256": r.bank_sha256,
                }
                for r in self.rounds
            ],
        }


# ---------------------------------------------------------------------------
# Evolving shared bank with SHA-256 provenance & 3-artifact rendering
# ---------------------------------------------------------------------------


class EvolvingHarnessBank:
    """Shared domain bank persisted cleanly as 3 strictly separate deterministic artifacts."""

    def __init__(self, domain: str = "default", initial_clauses: list[BankClause] | None = None) -> None:
        self.domain = domain
        self._clauses: dict[str, BankClause] = {}
        self.contradictions_log: list[dict[str, Any]] = []
        for cl in initial_clauses or []:
            self._clauses[cl.id] = cl

    def get(self, clause_id: str) -> BankClause | None:
        return self._clauses.get(clause_id)

    def all_clauses(self) -> list[BankClause]:
        return [self._clauses[k] for k in sorted(self._clauses)]

    def active_clauses(self) -> list[BankClause]:
        return [self._clauses[k] for k in sorted(self._clauses) if self._clauses[k].manifest_enabled]

    def active_student_clauses(self) -> list[BankClause]:
        return [cl for cl in self.active_clauses() if cl.is_student_eligible]

    def pruned_clauses(self) -> list[BankClause]:
        return [
            self._clauses[k]
            for k in sorted(self._clauses)
            if (not self._clauses[k].manifest_enabled) and self._clauses[k].status != "superseded"
        ]

    def superseded_clauses(self) -> list[BankClause]:
        return [
            self._clauses[k]
            for k in sorted(self._clauses)
            if self._clauses[k].status == "superseded"
        ]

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
        """Render ONLY active student-eligible clauses (NEVER `review_rule` or pruned clauses)."""
        return render_student_memory_md(self)

    def save_to_dir(self, bank_dir: Path | str) -> dict[str, Any]:
        """Atomically render 3 strictly separate artifacts: `student/`, `reviewer/`, `evidence/`."""
        return render_bank_artifacts(
            self,
            bank_dir,
            contradictions_log=self.contradictions_log,
        )


def reconcile_manifest(bank_dir: Path | str) -> tuple[bool, list[str]]:
    """Verify structural integrity & strict separation across all 3 rendered bank artifacts."""
    return reconcile_bank_artifacts(bank_dir)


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

    1. `loaded?`       — REQUIRES positive evidence: `loaded_bank_sha256` present and equal to
                         `expected_sha256`, plus `skills_index_in_prompt=True`. Missing hash FAILS!
    2. `fired?`        — evolved clause/tool/middleware actually fired during the trial.
    3. `actionable?`   — fired clauses are concrete verbatim recipes, not vague principles.
    4. `mechanics?`    — trajectory free of mechanics failures (repeated cmd loops, livelocks, error loops).
    5. `real_failure?` — classify infra (does not count) vs turn_wall vs verifier_failure.
    """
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

    # Point 1: Require positive proof that the expected bank loaded (missing hash MUST fail!)
    loaded = bool(
        outcome.skills_index_in_prompt
        and expected_sha256
        and outcome.loaded_bank_sha256 is not None
        and outcome.loaded_bank_sha256 == expected_sha256
    )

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

    # Point 4: Mechanics check (leverage `behavior_detectors` if supplied)
    mechanics_issue: str | None = None
    if outcome.behavior_report is not None:
        dets = outcome.behavior_report.detectors
        if dets["repeated_cmd_loop_ge3"].triggered:
            mechanics_issue = "repeated_cmd_loop_ge3"
        elif "repeated_successful_reads_livelock" in dets and dets["repeated_successful_reads_livelock"].triggered:
            mechanics_issue = "repeated_successful_reads_livelock"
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
# Consolidation (Harness-Zero Skill 1 + Brainmaxxing recurrence & contradiction audit)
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
    *,
    min_independent_trajectories: int = 2,
) -> ConsolidationDiff:
    """Deterministic consolidator combining Skill 1 Evolution Discipline + Brainmaxxing checks.

    - Discipline #1: Reject task-specific proposals.
    - Discipline #2: Generalize/rewrite existing clauses in place before adding new ones.
    - Discipline #4: Deduplicate near-duplicate proposals (`Jaccard >= 0.75`).
    - Discipline #5: Require trajectory evidence (`evidence_tasks` or `source_trajectory_ids`).
    - Brainmaxxing recurrence: new candidates must recur across `>= min_independent_trajectories`
      distinct source trajectories OR carry `authoritative_override=True`.
    - Brainmaxxing meditation: detect contradictions against active clauses; reject unverified
      contradictions, or supersede contradicted active clauses on verified `authoritative_override`.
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

        indep_trajs = prop.independent_trajectory_ids()
        # Discipline #5: traces are evidence
        if not indep_trajs:
            diff.rejected_no_evidence.append(prop.id)
            continue

        kind = prop.kind if prop.kind in VALID_KINDS else "memory_clause"
        target_id = prop.rewrite_target_id
        if target_id is None and prop.id in {c.id for c in bank.all_clauses()}:
            target_id = prop.id

        # Check contradictions against OTHER active clauses
        conflicts = detect_clause_contradictions(
            prop.text,
            prop.topic,
            bank.active_clauses(),
            ignore_clause_id=target_id,
        )
        if conflicts:
            for c_info in conflicts:
                event = {
                    "round_num": round_num,
                    "proposal_id": prop.id,
                    "authoritative_override": prop.authoritative_override,
                    **c_info,
                }
                diff.contradictions_detected.append(event)
                bank.contradictions_log.append(event)

            if not prop.authoritative_override:
                diff.rejected_contradiction.append(prop.id)
                continue

        # Rewrite existing clause in place (e.g. vague -> verbatim recipe)
        if target_id is not None:
            existing = bank.get(target_id)
            if existing is not None:
                # Supersede any contradicted active clauses if authoritative_override
                superseded_ids: list[str] = []
                if conflicts and prop.authoritative_override:
                    for c_info in conflicts:
                        old_cl = bank.get(c_info["active_clause_id"])
                        if old_cl is not None and old_cl.manifest_enabled:
                            old_cl.manifest_enabled = False
                            old_cl.status = "superseded"
                            old_cl.pruned_round = round_num
                            if existing.id not in old_cl.contradicted_by:
                                old_cl.contradicted_by.append(existing.id)
                            superseded_ids.append(old_cl.id)
                            if old_cl.id not in diff.superseded:
                                diff.superseded.append(old_cl.id)

                existing.text = prop.text.strip()
                existing.topic = prop.topic or existing.topic
                existing.kind = kind
                existing.updated_round = round_num
                existing.rewrite_count += 1
                existing.manifest_enabled = True
                existing.status = "active"
                existing.pruned_round = None
                existing.authoritative_override = existing.authoritative_override or prop.authoritative_override
                if prop.triggers:
                    existing.triggers = list(prop.triggers)
                for sid in superseded_ids:
                    if sid not in existing.supersedes:
                        existing.supersedes.append(sid)
                if target_id in unactionable_targets or is_actionable_clause_text(prop.text):
                    existing.consecutive_zero_benefit_rounds = 0
                for tid in prop.evidence_tasks:
                    if tid not in existing.evidence_tasks:
                        existing.evidence_tasks.append(tid)
                for tr_id in indep_trajs:
                    if tr_id not in existing.source_trajectory_ids:
                        existing.source_trajectory_ids.append(tr_id)
                diff.rewritten.append(existing.id)
                continue

        # Brainmaxxing independent recurrence filter for NEW candidates
        if (len(indep_trajs) < min_independent_trajectories) and (not prop.authoritative_override):
            diff.rejected_insufficient_recurrence.append(prop.id)
            continue

        # Discipline #4: near-duplicate suppression against existing active clauses
        dup_of: BankClause | None = None
        for active in bank.active_clauses():
            if _token_jaccard(active.text, prop.text) >= 0.75:
                dup_of = active
                break
        if dup_of is not None:
            for tr_id in indep_trajs:
                if tr_id not in dup_of.source_trajectory_ids:
                    dup_of.source_trajectory_ids.append(tr_id)
            diff.deduplicated.append(prop.id)
            continue

        # If verified authoritative override contradicted active clauses, supersede them cleanly
        superseded_ids = []
        if conflicts and prop.authoritative_override:
            for c_info in conflicts:
                old_cl = bank.get(c_info["active_clause_id"])
                if old_cl is not None and old_cl.manifest_enabled:
                    old_cl.manifest_enabled = False
                    old_cl.status = "superseded"
                    old_cl.pruned_round = round_num
                    if prop.id not in old_cl.contradicted_by:
                        old_cl.contradicted_by.append(prop.id)
                    superseded_ids.append(old_cl.id)
                    if old_cl.id not in diff.superseded:
                        diff.superseded.append(old_cl.id)

        new_clause = BankClause(
            id=prop.id,
            kind=kind,
            topic=prop.topic or "General",
            text=prop.text.strip(),
            manifest_enabled=True,
            status="active",
            added_round=round_num,
            updated_round=round_num,
            evidence_tasks=list(prop.evidence_tasks),
            source_trajectory_ids=list(indep_trajs),
            authoritative_override=prop.authoritative_override,
            supersedes=superseded_ids,
            triggers=list(prop.triggers),
        )
        bank.add_or_update(new_clause)
        diff.added.append(new_clause.id)

    return diff


# ---------------------------------------------------------------------------
# Exposure-aware attribution & anti-bloat pruning
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class PruningOutcome:
    """Detailed exposure-aware attribution & pruning result for one round."""

    attribution_states: dict[str, str]  # clause_id -> beneficial | applied | exposed | unexposed
    beneficial_clauses: list[str]
    applied_clauses: list[str]
    exposed_clauses: list[str]
    unexposed_clauses: list[str]
    pruned_clauses: list[str]


def _clause_exposed_in_outcome(cl: BankClause, out: TrialOutcome) -> bool:
    """Determine whether `cl` had an eligible evaluation opportunity on non-infra trial `out`."""
    if cl.id in out.fired_clauses:
        return True
    if out.credited_clauses is not None and cl.id in out.credited_clauses:
        return True
    if out.exposed_clauses is not None:
        return cl.id in out.exposed_clauses
    # When explicit `exposed_clauses` is omitted, a clause was exposed if the task that
    # originally motivated it (`evidence_tasks`) was evaluated or shares its explicit topic.
    if out.task_id in cl.evidence_tasks:
        return True
    if out.topic and cl.topic and out.topic.strip().lower() == cl.topic.strip().lower():
        return True
    return False


def apply_anti_bloat_pruning(
    bank: EvolvingHarnessBank,
    *,
    round_num: int,
    eval_outcomes: list[TrialOutcome],
    prune_after_zero_rounds: int = 2,
) -> PruningOutcome:
    """Exposure-aware attribution update and anti-bloat eviction.

    Distinguishes 4 states per active clause:
      - `beneficial`: causally credited on at least one non-infra outcome -> resets zero-benefit counter.
      - `applied`: fired on >=1 non-infra outcome without positive causal credit -> increments zero-benefit counter.
      - `exposed`: eligible exposure on >=1 non-infra outcome without firing/benefit -> increments zero-benefit counter.
      - `unexposed`: 0 eligible non-infra exposures (including solved tasks leaving or infra-only rounds!)
                     -> NEVER increments `consecutive_zero_benefit_rounds` and NEVER pruned!

    Evicted clauses are disabled (`manifest_enabled=False`, `status="pruned"`) while retained
    in `evidence/archive/<id>.md` for full traceability.
    """
    valid_outcomes = [out for out in eval_outcomes if not out.infra_error]

    beneficial_ids: set[str] = set()
    applied_ids: set[str] = set()
    exposed_ids: set[str] = set()

    for out in valid_outcomes:
        applied_ids.update(out.fired_clauses)
        if out.credited_clauses is not None:
            # Explicit causal credit list: NEVER over-credit incidental co-firing clauses!
            beneficial_ids.update(out.credited_clauses)
        elif out.passed:
            # Fallback only when caller did not supply explicit `credited_clauses`
            beneficial_ids.update(out.fired_clauses)

    for cl in bank.active_clauses():
        if any(_clause_exposed_in_outcome(cl, out) for out in valid_outcomes):
            exposed_ids.add(cl.id)

    attribution_states: dict[str, str] = {}
    beneficial_list: list[str] = []
    applied_only_list: list[str] = []
    exposed_only_list: list[str] = []
    unexposed_list: list[str] = []
    pruned_now: list[str] = []

    for cl in bank.active_clauses():
        if cl.id in beneficial_ids:
            attribution_states[cl.id] = "beneficial"
            beneficial_list.append(cl.id)
            cl.consecutive_zero_benefit_rounds = 0
            if round_num not in cl.positive_attribution_rounds:
                cl.positive_attribution_rounds.append(round_num)
        elif cl.id in applied_ids:
            attribution_states[cl.id] = "applied"
            applied_only_list.append(cl.id)
            cl.consecutive_zero_benefit_rounds += 1
            if cl.consecutive_zero_benefit_rounds >= prune_after_zero_rounds:
                cl.manifest_enabled = False
                cl.status = "pruned"
                cl.pruned_round = round_num
                pruned_now.append(cl.id)
        elif cl.id in exposed_ids:
            attribution_states[cl.id] = "exposed"
            exposed_only_list.append(cl.id)
            cl.consecutive_zero_benefit_rounds += 1
            if cl.consecutive_zero_benefit_rounds >= prune_after_zero_rounds:
                cl.manifest_enabled = False
                cl.status = "pruned"
                cl.pruned_round = round_num
                pruned_now.append(cl.id)
        else:
            # Zero eligible exposure (e.g. solved tasks left or infra-only round):
            # DO NOT increment consecutive_zero_benefit_rounds!
            attribution_states[cl.id] = "unexposed"
            unexposed_list.append(cl.id)

    return PruningOutcome(
        attribution_states=attribution_states,
        beneficial_clauses=sorted(beneficial_list),
        applied_clauses=sorted(applied_only_list),
        exposed_clauses=sorted(exposed_only_list),
        unexposed_clauses=sorted(unexposed_list),
        pruned_clauses=sorted(pruned_now),
    )


# ---------------------------------------------------------------------------
# Fixed regression panel replay before promotion
# ---------------------------------------------------------------------------


def run_frozen_regression_replay(
    *,
    bank: EvolvingHarnessBank,
    panel_tasks: list[str],
    evaluator_fn: EvaluatorFn,
    baseline_passed_tasks: set[str],
    search_solved_tasks: set[str],
) -> RegressionReplaySummary:
    """Replay a fixed panel (including previously solved tasks) against the exact frozen bank."""
    frozen_sha = bank.compute_sha256()
    panel_sorted = sorted(dict.fromkeys(panel_tasks))
    outcomes = evaluator_fn(0, bank, list(panel_sorted))

    passed_tasks: list[str] = []
    failed_tasks: list[str] = []
    infra_tasks: list[str] = []
    hash_mismatch_tasks: list[str] = []

    for out in outcomes:
        if out.infra_error:
            infra_tasks.append(out.task_id)
            continue
        if out.loaded_bank_sha256 != frozen_sha:
            hash_mismatch_tasks.append(out.task_id)
        if out.passed:
            passed_tasks.append(out.task_id)
        else:
            failed_tasks.append(out.task_id)

    passed_set = set(passed_tasks)
    failed_set = set(failed_tasks)
    evaluated_valid = len(passed_tasks) + len(failed_tasks)
    pass_rate = round(len(passed_tasks) / evaluated_valid, 4) if evaluated_valid > 0 else None

    regressed_from_baseline = sorted(t for t in baseline_passed_tasks if t in failed_set)
    regressed_from_search = sorted(t for t in search_solved_tasks if t in failed_set)
    hash_verified_all = (len(hash_mismatch_tasks) == 0) and (evaluated_valid > 0)

    promotion_eligible = (
        evaluated_valid > 0
        and len(infra_tasks) == 0
        and hash_verified_all
        and len(regressed_from_baseline) == 0
        and len(regressed_from_search) == 0
    )

    return RegressionReplaySummary(
        frozen_bank_sha256=frozen_sha,
        panel_tasks=panel_sorted,
        passed_tasks=sorted(passed_set),
        failed_tasks=sorted(failed_set),
        infra_error_tasks=sorted(infra_tasks),
        hash_verified_all=hash_verified_all,
        hash_mismatch_tasks=sorted(hash_mismatch_tasks),
        regressed_from_baseline=regressed_from_baseline,
        regressed_from_search=regressed_from_search,
        pass_rate=pass_rate,
        promotion_eligible=promotion_eligible,
    )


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
    min_independent_trajectories: int = 2,
    regression_panel_tasks: list[str] | None = None,
    regression_evaluator_fn: EvaluatorFn | None = None,
    run_final_regression_replay: bool = False,
) -> DreamEvolutionReport:
    """Run iterative failed-only consolidation with exposure-aware pruning & optional frozen replay."""
    if max_rounds < 1:
        raise ValueError("max_rounds must be >= 1")
    if prune_after_zero_rounds < 1:
        raise ValueError("prune_after_zero_rounds must be >= 1")
    if min_independent_trajectories < 1:
        raise ValueError("min_independent_trajectories must be >= 1")

    def _default_cons(
        r: int,
        props: list[ClauseProposal],
        atts: list[AttributionCheck],
        b: EvolvingHarnessBank,
    ) -> ConsolidationDiff:
        return default_consolidator(
            r,
            props,
            atts,
            b,
            min_independent_trajectories=min_independent_trajectories,
        )

    consolidate = consolidator_fn or _default_cons
    shared_bank = bank or EvolvingHarnessBank(domain=domain)

    baseline_passed = sorted(o.task_id for o in baseline_outcomes if o.passed and not o.infra_error)
    cumulative_passed: set[str] = set(baseline_passed)
    search_solved: set[str] = set()
    current_outcomes: list[TrialOutcome] = list(baseline_outcomes)
    prev_eval_bank_sha = shared_bank.compute_sha256()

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
                    expected_sha256=prev_eval_bank_sha,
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

        evaluated_bank_sha = shared_bank.compute_sha256()

        # Phase 3: Evaluate ONLY on this round's failed task IDs (solved tasks leave search loop)
        eval_outcomes = evaluator_fn(round_num, shared_bank, list(failed_ids))

        # Phase 4: Exposure-aware attribution & anti-bloat pruning
        pruning = apply_anti_bloat_pruning(
            shared_bank,
            round_num=round_num,
            eval_outcomes=eval_outcomes,
            prune_after_zero_rounds=prune_after_zero_rounds,
        )

        # Persist updated 3-artifact bank after pruning (pruned files archived under evidence/archive!)
        if bank_dir is not None:
            shared_bank.save_to_dir(bank_dir)
            ok_rec, rec_errs = reconcile_manifest(bank_dir)
            if not ok_rec:
                raise RuntimeError(f"Post-prune manifest reconciliation failed: {rec_errs}")

        resulting_bank_sha = shared_bank.compute_sha256()

        passed_now = sorted(o.task_id for o in eval_outcomes if o.passed and not o.infra_error)
        cumulative_passed.update(passed_now)
        search_solved.update(passed_now)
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
                positive_attributed_clauses=pruning.beneficial_clauses,
                pruned_clauses=pruning.pruned_clauses,
                active_clause_ids=[c.id for c in shared_bank.active_clauses()],
                evaluated_bank_sha256=evaluated_bank_sha,
                resulting_bank_sha256=resulting_bank_sha,
                bank_sha256=resulting_bank_sha,
                attribution_states=pruning.attribution_states,
                unexposed_clauses=pruning.unexposed_clauses,
                exposed_clauses=pruning.exposed_clauses,
                applied_clauses=pruning.applied_clauses,
            )
        )

        # If an entire round was infra-only, preserve prior non-infra failed outcomes and their bank SHA
        if eval_outcomes and all(o.infra_error for o in eval_outcomes):
            current_outcomes = failed_outcomes
        else:
            prev_eval_bank_sha = evaluated_bank_sha
            current_outcomes = eval_outcomes

        if not remaining_failed and not all(o.infra_error for o in eval_outcomes):
            ended_early = round_num < max_rounds
            break

    # Optional/required Fixed Regression Panel Replay on the exact frozen post-pruning bank
    regression_summary: RegressionReplaySummary | None = None
    should_replay = (
        run_final_regression_replay
        or regression_panel_tasks is not None
        or regression_evaluator_fn is not None
    )
    if should_replay:
        panel = (
            list(regression_panel_tasks)
            if regression_panel_tasks is not None
            else sorted(o.task_id for o in baseline_outcomes if not o.infra_error)
        )
        reg_eval = regression_evaluator_fn or evaluator_fn
        regression_summary = run_frozen_regression_replay(
            bank=shared_bank,
            panel_tasks=panel,
            evaluator_fn=reg_eval,
            baseline_passed_tasks=set(baseline_passed),
            search_solved_tasks=search_solved,
        )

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
        cumulative_search_passed_tasks=sorted(cumulative_passed),
        abandoned_residual_failures=abandoned,
        rounds=round_summaries,
        final_active_clauses=[c.id for c in shared_bank.active_clauses()],
        final_pruned_clauses=[c.id for c in shared_bank.pruned_clauses()],
        final_superseded_clauses=[c.id for c in shared_bank.superseded_clauses()],
        final_bank_sha256=shared_bank.compute_sha256(),
        regression_replay=regression_summary,
        promotion_eligible=bool(regression_summary and regression_summary.promotion_eligible),
    )
    if bank_dir is not None:
        atomic_write_text(
            Path(bank_dir) / "evidence" / "evolution_report.json",
            json.dumps(report.to_dict(), indent=2) + "\n",
        )
    return report
