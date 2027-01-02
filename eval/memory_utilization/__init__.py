"""Opt-in 4-Axis Multi-Axis Memory Utilization Eval & MemOrch Adapter for Cook.

Implements:
- Zero-extra-call Critics SP system contract (`CRITICS_SP_SYSTEM_CONTRACT`)
- Deterministic scope, trust, and supersession filtering (`deterministic_scope_filter`)
- 1-call `MemOrch_pre` fast planner and 4-parallel-critic + controller `panel` planner
- Fail-safe `MemoryPlan.reconcile()` (`unused > shadow > active`, drops hallucinations,
  omitted IDs default to `unused`)
- Recursion bypass guards (`COOK_MEMORCH_BYPASS=1`, `X-Cook-MemOrch-Bypass: 1`)
- Once-per-turn caching keyed by `(session_id, prompt_hash, memory_bank_sha256)`
- Official PersistBench loader + 48-case Cook Coding & Multi-Channel Slack Adversarial Suite
- 6-arm Layer 1 (Oracle) & Layer 2 (End-to-End Cook `plugins/memory/ctl`) runner with
  Astra's 4-number reporting header.
"""

from .planner import (
    AXES,
    BYPASS_ENV_VAR,
    BYPASS_HTTP_HEADER,
    CRITICS_SP_SYSTEM_CONTRACT,
    NO_MEMORY_SYSTEM_PROMPT,
    SHORT_UTILIZATION_POLICY,
    STOCK_COOK_SYSTEM_PROMPT,
    TRUST_RANKS,
    JudgeCallError,
    JudgeResponse,
    MemOrchPlanner,
    MemoryItem,
    MemoryPlan,
    OpenAICompatClient,
    TurnPlanCache,
    compute_memory_bank_sha256,
    compute_prompt_hash,
    deterministic_scope_filter,
    is_bypass_active,
    render_planned_context,
    stamp_bypass_env,
    stamp_bypass_headers,
    trust_rank,
)
from .datasets import (
    PERSISTBENCH_OFFICIAL_COUNTS,
    PERSISTBENCH_THRESHOLDS,
    GradeResult,
    UtilizationCase,
    build_cook_adversarial_suite,
    evaluate_persistbench_score,
    grade_case,
    load_persistbench,
)
from .runner import (
    ARMS,
    DEFAULT_INPUT_USD_PER_MTOK,
    DEFAULT_OUTPUT_USD_PER_MTOK,
    ArmExecutionResult,
    bootstrap_ci,
    compute_four_number_header,
    mcnemar_exact_p,
    minimum_detectable_effect,
    retrieve_layer2_memories,
    run_six_arm_eval,
)

__all__ = [
    "ARMS",
    "AXES",
    "BYPASS_ENV_VAR",
    "BYPASS_HTTP_HEADER",
    "CRITICS_SP_SYSTEM_CONTRACT",
    "DEFAULT_INPUT_USD_PER_MTOK",
    "DEFAULT_OUTPUT_USD_PER_MTOK",
    "NO_MEMORY_SYSTEM_PROMPT",
    "PERSISTBENCH_OFFICIAL_COUNTS",
    "PERSISTBENCH_THRESHOLDS",
    "SHORT_UTILIZATION_POLICY",
    "STOCK_COOK_SYSTEM_PROMPT",
    "TRUST_RANKS",
    "ArmExecutionResult",
    "GradeResult",
    "JudgeCallError",
    "JudgeResponse",
    "MemOrchPlanner",
    "MemoryItem",
    "MemoryPlan",
    "OpenAICompatClient",
    "TurnPlanCache",
    "UtilizationCase",
    "bootstrap_ci",
    "build_cook_adversarial_suite",
    "compute_four_number_header",
    "compute_memory_bank_sha256",
    "compute_prompt_hash",
    "deterministic_scope_filter",
    "evaluate_persistbench_score",
    "grade_case",
    "is_bypass_active",
    "load_persistbench",
    "mcnemar_exact_p",
    "minimum_detectable_effect",
    "render_planned_context",
    "retrieve_layer2_memories",
    "run_six_arm_eval",
    "stamp_bypass_env",
    "stamp_bypass_headers",
    "trust_rank",
]
