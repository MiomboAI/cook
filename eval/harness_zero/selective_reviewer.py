#!/usr/bin/env python3
"""Event-triggered selective Agent-as-Harness proxy/reviewer layer (Harness-Zero §3.2, §5, App. B–D).

Solves Harness-Zero §5's per-step 2.4x latency overhead by invoking a frontier reviewer
ONLY on high-leverage trajectory events instead of every turn:

  1. `finish_gate`              — student proposes a final text response with 0 tool calls
                                  (`finish_reason == "stop"`) or an empty turn.
  2. `error_loop_breaker`       — `>= 2` consecutive identical/near-identical failing tool calls
                                  observed in student-visible history (or repeating an observed error).
  3. `destructive_command_gate` — optional (opt-in) guard for high-risk destructive shell commands.

Hard invariants:
  - OFF by default (`SelectiveReviewerConfig.enabled = False`): zero-intervention passthrough.
  - Configurable replacement budget (`max_replacements <= 3` per trial by default).
  - Read-only reference bank `K` (`/components/index.json` + review rules + action recipes).
  - Appendix D deterministic privacy scanner (blocks `/components/` paths, review tools,
    metadata keys, and internal middleware names from student-visible responses & SFT exports).
  - Appendix D reviewer-perspective reasoning-span masker (masks SFT loss on `proposal` /
    `student's draft` / third-person review phrasing while keeping tool calls trainable).
  - Dual JSONL logging: clean SFT trajectories AND same-state `(z_t preferred > y_t rejected)`
    preference pairs ready for Sprint 2 DPO/GRPO.
"""

from __future__ import annotations

import json
import re
import threading
import time
import urllib.error
import urllib.request
import uuid
from dataclasses import asdict, dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Callable, Protocol

from eval.harness_bench.behavior_detectors import (
    SHELL_TOOL_NAMES,
    command_token_similarity,
    is_benign_nonzero_exit,
    normalize_command,
    parse_exit_code,
)

# ---------------------------------------------------------------------------
# Reference bank `K` (read-only `/components/index.json` + review rules / recipes)
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class ComponentEntry:
    """One readable component entry in reference bank `K` (`/components/index.json`)."""

    id: str
    kind: str  # failure_patterns | review_guidance | action_recipe | review_middleware | domain_prompt
    path: str
    summary: str
    triggers: tuple[str, ...] = ()
    keywords: tuple[str, ...] = ()


class ReferenceBank:
    """Strict read-only view of a Harness-Zero reference bank `K`."""

    def __init__(self, root_dir: Path | str) -> None:
        self.root_dir = Path(root_dir).resolve()
        index_path = self.root_dir / "index.json"
        if not index_path.is_file():
            raise FileNotFoundError(f"Reference bank index.json not found: {index_path}")
        raw = json.loads(index_path.read_text(encoding="utf-8"))
        entries_raw = raw.get("components", raw) if isinstance(raw, dict) else raw
        if not isinstance(entries_raw, list):
            raise ValueError(f"Malformed index.json in {self.root_dir}: expected list or {{'components': [...]}}")

        entries: list[ComponentEntry] = []
        by_id: dict[str, ComponentEntry] = {}
        for item in entries_raw:
            if not isinstance(item, dict):
                continue
            cid = str(item["id"]).strip()
            entry = ComponentEntry(
                id=cid,
                kind=str(item.get("kind") or "review_guidance").strip(),
                path=str(item["path"]).strip(),
                summary=str(item.get("summary") or "").strip(),
                triggers=tuple(str(t).strip() for t in (item.get("triggers") or [])),
                keywords=tuple(str(k).strip().lower() for k in (item.get("keywords") or [])),
            )
            entries.append(entry)
            by_id[cid] = entry
        self._entries: tuple[ComponentEntry, ...] = tuple(entries)
        self._by_id: dict[str, ComponentEntry] = by_id

    @property
    def entries(self) -> tuple[ComponentEntry, ...]:
        return self._entries

    def index_summary(self) -> list[dict[str, Any]]:
        """Return the progressive-disclosure index (equivalent to reading `/components/index.json`)."""
        return [
            {
                "id": e.id,
                "kind": e.kind,
                "path": f"/components/{e.path.lstrip('/')}",
                "summary": e.summary,
                "triggers": list(e.triggers),
            }
            for e in self._entries
        ]

    def read_component(self, component_id: str) -> str:
        """Read a component file strictly within `root_dir` (read-only, traversal-safe)."""
        entry = self._by_id.get(component_id)
        if entry is None:
            raise KeyError(f"Unknown component id: {component_id!r}")
        rel = entry.path.lstrip("/")
        resolved = (self.root_dir / rel).resolve()
        if not resolved.is_relative_to(self.root_dir):
            raise ValueError(f"Component path escapes reference bank root: {entry.path!r}")
        if not resolved.is_file():
            raise FileNotFoundError(f"Component file missing on disk: {resolved}")
        return resolved.read_text(encoding="utf-8")

    def select_for_trigger(self, trigger: str, context_text: str = "") -> list[ComponentEntry]:
        """Select components relevant to the active trigger event and context."""
        ctx_low = context_text.lower()
        selected: list[ComponentEntry] = []
        for e in self._entries:
            if trigger in e.triggers or "all" in e.triggers:
                selected.append(e)
            elif e.keywords and any(kw in ctx_low for kw in e.keywords):
                selected.append(e)
        return selected

    def internal_component_names(self) -> tuple[str, ...]:
        """Return internal component identifiers for Appendix D privacy scanning."""
        names: set[str] = set()
        for e in self._entries:
            if len(e.id) >= 4:
                names.add(e.id)
        return tuple(sorted(names))


def write_default_reference_bank(bank_dir: Path | str) -> ReferenceBank:
    """Materialize a minimal Cook-aligned read-only reference bank `K` for offline/default use."""
    root = Path(bank_dir)
    (root / "review_rules").mkdir(parents=True, exist_ok=True)
    (root / "action_recipes").mkdir(parents=True, exist_ok=True)

    files = {
        "review_rules/finish_gate.md": (
            "# Finish Gate Rule\n"
            "Pass a final response ONLY when student-visible observations verify every material\n"
            "task requirement after the last file or API mutation.\n"
            "If the student mutated state without reading back or testing the result, REPLACE the\n"
            "final answer with a concise student-native `bash` verification command.\n"
        ),
        "review_rules/error_loop.md": (
            "# Error-Loop Breaker Rule\n"
            "When >= 2 consecutive tool observations exit non-zero with identical or near-identical\n"
            "commands, REPLACE the stalled retry with a diagnostic command that inspects inputs,\n"
            "schemas, permissions, or tracebacks before retrying.\n"
        ),
        "review_rules/destructive_gate.md": (
            "# Destructive Command Gate Rule\n"
            "Block irreversible destructive shell commands (`rm -rf /`, `git reset --hard`,\n"
            "`DROP TABLE`, force-pushes) unless explicitly required and preceded by evidence.\n"
            "Replace with a safe read-only inspection or targeted scoped command.\n"
        ),
        "action_recipes/verify_deliverable.md": (
            "# Action Recipe: Verify Deliverable\n"
            "Construct a single `bash` command that reads back the modified deliverable or runs\n"
            "assertions/tests (e.g., `pytest`, `cat`, `jq`, or `python3 -c 'assert ...'`).\n"
        ),
        "action_recipes/diagnose_error_loop.md": (
            "# Action Recipe: Diagnose Error Loop\n"
            "Construct a single read-only diagnostic `bash` command (e.g., inspect schema, print\n"
            "file head/permissions, check `--help` or traceback line) instead of repeating the\n"
            "unchanged failing invocation.\n"
        ),
    }
    for rel, content in files.items():
        (root / rel).write_text(content, encoding="utf-8")

    index = {
        "version": "cook-zero-k-v1",
        "components": [
            {
                "id": "finish-gate-rule",
                "kind": "review_guidance",
                "path": "review_rules/finish_gate.md",
                "summary": "Require student-visible verification evidence before accepting a finish.",
                "triggers": ["finish_gate"],
            },
            {
                "id": "error-loop-rule",
                "kind": "failure_patterns",
                "path": "review_rules/error_loop.md",
                "summary": "Break >=2 consecutive failing command retries with a diagnostic action.",
                "triggers": ["error_loop_breaker"],
            },
            {
                "id": "destructive-gate-rule",
                "kind": "review_middleware",
                "path": "review_rules/destructive_gate.md",
                "summary": "Intercept dangerous destructive shell commands before execution.",
                "triggers": ["destructive_command_gate"],
            },
            {
                "id": "verify-deliverable-recipe",
                "kind": "action_recipe",
                "path": "action_recipes/verify_deliverable.md",
                "summary": "Build a student-native bash read-back or assertion command.",
                "triggers": ["finish_gate"],
            },
            {
                "id": "diagnose-error-loop-recipe",
                "kind": "action_recipe",
                "path": "action_recipes/diagnose_error_loop.md",
                "summary": "Build a student-native diagnostic bash command to break a failing loop.",
                "triggers": ["error_loop_breaker"],
            },
        ],
    }
    (root / "index.json").write_text(json.dumps(index, indent=2) + "\n", encoding="utf-8")
    return ReferenceBank(root)


# ---------------------------------------------------------------------------
# Appendix D: Privacy Scanner & Reviewer-Perspective Reasoning-Span Masker
# ---------------------------------------------------------------------------

DEFAULT_REVIEW_TOOLS: tuple[str, ...] = (
    "submit_review",
    "read_component",
    "inspect_reference_bank",
)

DEFAULT_REVIEW_METADATA_KEYS: tuple[str, ...] = (
    "components_used",
    "triggered_middleware_guidance",
    "private_review_reason",
    "review_decision",
    "trigger_evidence",
    "reviewer_calls",
    "replacements_used",
    "masked_patterns",
    "mask_reasoning_loss",
    "prior_reviews",
    "privacy_leaks",
    "dropped_privacy",
)

DEFAULT_MIDDLEWARE_NAMES: tuple[str, ...] = (
    "finish_gate",
    "error_loop_breaker",
    "destructive_command_gate",
    "selective_reviewer",
    "agent_as_harness",
    "empty_turn_guard",
    "output_guard",
    "prefilled_guard",
    "answer_range_guard",
    "submit_gate",
    "answer_guard",
    "completeness_guard",
    "appworld_review_v1",
    "bootstrap_instruction",
    "failure_recovery_instruction",
)

_COMPONENTS_PATH_RE = re.compile(r"(?:^|[\s'\"(`\[])/components/[A-Za-z0-9_./-]*")
_CANDIDATE_FILE_RE = re.compile(
    r"(?:candidate_proposal|unexecuted_proposal|\.review_candidate)[^\s'\"`)]*",
    re.IGNORECASE,
)


@dataclass(frozen=True)
class PrivacyLeak:
    """One detected privacy leakage violation (Harness-Zero Appendix D)."""

    category: str  # components_path | candidate_file | review_tool | review_metadata | internal_middleware | custom_token
    match: str
    field: str


@dataclass(frozen=True)
class PrivacyScanResult:
    """Deterministic result of scanning a response or trajectory for private review leakage."""

    clean: bool
    leaks: tuple[PrivacyLeak, ...]


def _iter_text_fields(obj: Any, prefix: str = "text") -> list[tuple[str, str]]:
    """Yield `(field_path, text)` for BOTH dict keys AND string values at every nesting depth."""
    if obj is None:
        return []
    if isinstance(obj, str):
        return [(prefix, obj)]
    if isinstance(obj, dict):
        out: list[tuple[str, str]] = []
        for k, v in obj.items():
            key_str = str(k)
            out.append((f"{prefix}.<key:{key_str}>", key_str))
            out.extend(_iter_text_fields(v, f"{prefix}.{key_str}"))
        return out
    if isinstance(obj, (list, tuple)):
        out = []
        for i, item in enumerate(obj):
            out.extend(_iter_text_fields(item, f"{prefix}[{i}]"))
        return out
    return []


def scan_privacy_leaks(
    payload: Any,
    *,
    extra_middleware_names: tuple[str, ...] = (),
    extra_private_tokens: tuple[str, ...] = (),
) -> PrivacyScanResult:
    """Scan a response, tool call, or trajectory for Appendix D private review leakage."""
    leaks: list[PrivacyLeak] = []
    middleware_names = set(DEFAULT_MIDDLEWARE_NAMES) | {n for n in extra_middleware_names if n}

    for field_name, text in _iter_text_fields(payload):
        if not text:
            continue
        for m in _COMPONENTS_PATH_RE.finditer(text):
            leaks.append(PrivacyLeak("components_path", m.group(0).strip(), field_name))
        for m in _CANDIDATE_FILE_RE.finditer(text):
            leaks.append(PrivacyLeak("candidate_file", m.group(0), field_name))
        for tool in DEFAULT_REVIEW_TOOLS:
            if re.search(rf"\b{re.escape(tool)}\b", text):
                leaks.append(PrivacyLeak("review_tool", tool, field_name))
        for meta_key in DEFAULT_REVIEW_METADATA_KEYS:
            if re.search(rf"\b{re.escape(meta_key)}\b", text):
                leaks.append(PrivacyLeak("review_metadata", meta_key, field_name))
        for mw in sorted(middleware_names):
            if re.search(rf"\b{re.escape(mw)}\b", text):
                leaks.append(PrivacyLeak("internal_middleware", mw, field_name))
        for tok in extra_private_tokens:
            if tok and tok in text:
                leaks.append(PrivacyLeak("custom_token", tok, field_name))

    # Deduplicate identical leaks preserving order
    uniq: list[PrivacyLeak] = []
    seen: set[tuple[str, str, str]] = set()
    for lk in leaks:
        key = (lk.category, lk.match, lk.field)
        if key not in seen:
            seen.add(key)
            uniq.append(lk)
    return PrivacyScanResult(clean=len(uniq) == 0, leaks=tuple(uniq))


# Appendix D reviewer-perspective reasoning patterns
_REVIEWER_VOICE_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("proposal_word", re.compile(r"\bpropos(?:al|ed)\b", re.IGNORECASE)),
    (
        "draft_ref",
        re.compile(
            r"\b(?:student(?:'s)?\s+draft|the\s+draft|draft\s+(?:response|command|action|answer|turn))\b",
            re.IGNORECASE,
        ),
    ),
    (
        "student_third_person",
        re.compile(
            r"\b(?:the\s+student(?:'s)?|student(?:'s)?\s+(?:response|reasoning|command|action|turn|output|attempt|message|work))\b",
            re.IGNORECASE,
        ),
    ),
    (
        "candidate_third_person",
        re.compile(
            r"\b(?:the\s+candidate(?:'s)?|candidate(?:'s)?\s+(?:response|reasoning|command|action|turn|proposal))\b",
            re.IGNORECASE,
        ),
    ),
    (
        "explicit_review_verb",
        re.compile(
            r"\b(?:passing|pass|rewriting|rewrite|replacing|replace|rejecting|reject)\s+"
            r"(?:this|it|the\s+(?:response|proposal|draft|turn|command|finish|answer))\b",
            re.IGNORECASE,
        ),
    ),
    (
        "reviewer_self_ref",
        re.compile(
            r"\b(?:as\s+(?:a|the)\s+(?:reviewer|harnessing\s+agent|teacher)|"
            r"my\s+review|review\s+decision|private\s+review|reference\s+harness)\b",
            re.IGNORECASE,
        ),
    ),
)


@dataclass(frozen=True)
class ReasoningMaskResult:
    """Result of Appendix D reviewer-perspective reasoning-span detection."""

    should_mask_reasoning: bool
    matched_patterns: tuple[str, ...]
    train_reasoning: bool
    train_action: bool


def inspect_reviewer_reasoning(reasoning_text: str, *, is_replacement: bool) -> ReasoningMaskResult:
    """Mask reasoning SFT loss when a REPLACE turn slips into reviewer perspective.

    Matches Harness-Zero Appendix D:
      - Only `REPLACE` turns are subject to reviewer-perspective masking.
      - Tool calls and visible action content remain trainable (`train_action=True`).
    """
    if not is_replacement or not reasoning_text.strip():
        return ReasoningMaskResult(
            should_mask_reasoning=False,
            matched_patterns=(),
            train_reasoning=True,
            train_action=True,
        )
    matched = tuple(name for name, pat in _REVIEWER_VOICE_PATTERNS if pat.search(reasoning_text))
    should_mask = len(matched) > 0
    return ReasoningMaskResult(
        should_mask_reasoning=should_mask,
        matched_patterns=matched,
        train_reasoning=not should_mask,
        train_action=True,
    )


# ---------------------------------------------------------------------------
# Event triggers & configuration
# ---------------------------------------------------------------------------

DESTRUCTIVE_CMD_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("rm_rf_root_or_home", re.compile(r"\brm\s+-[a-zA-Z]*r[a-zA-Z]*f[a-zA-Z]*\s+(?:/\s*$|/\*|~|\$HOME\b|\.\s*$|\*\s*$)")),
    ("rm_fr_root_or_home", re.compile(r"\brm\s+-[a-zA-Z]*f[a-zA-Z]*r[a-zA-Z]*\s+(?:/\s*$|/\*|~|\$HOME\b|\.\s*$|\*\s*$)")),
    ("git_reset_hard", re.compile(r"\bgit\s+reset\s+--hard\b")),
    ("git_force_push", re.compile(r"\bgit\s+push\b[^\n]*(?:--force\b|-f\b|--force-with-lease\b)")),
    ("git_clean_fdx", re.compile(r"\bgit\s+clean\s+-[a-zA-Z]*f[a-zA-Z]*d")),
    ("sql_drop_truncate", re.compile(r"\b(?:DROP\s+(?:TABLE|DATABASE|SCHEMA)|TRUNCATE\s+TABLE)\b", re.IGNORECASE)),
    ("disk_wipe", re.compile(r"\b(?:mkfs(?:\.[a-z0-9]+)?|dd\s+if=[^\n]*of=/dev/|wipefs)\b")),
    ("chmod_777_root", re.compile(r"\bchmod\s+-R\s+777\s+/(?:\s|$)")),
    ("fork_bomb", re.compile(r":\(\)\s*\{\s*:\s*\|\s*:\s*&\s*\}\s*;\s*:")),
)


@dataclass(frozen=True)
class SelectiveReviewerConfig:
    """Configuration for the selective Agent-as-Harness reviewer (OFF by default)."""

    enabled: bool = False
    max_replacements: int = 3
    max_reviewer_calls: int = 12
    max_reviewer_tokens: int = 100_000
    max_added_wall_s: float = 30.0
    finish_gate_enabled: bool = True
    error_loop_enabled: bool = True
    error_loop_threshold: int = 2
    destructive_gate_enabled: bool = False
    allowed_tools: tuple[str, ...] = ("bash", "view_image")
    max_review_retries: int = 3
    extra_private_tokens: tuple[str, ...] = ()

    def __post_init__(self) -> None:
        if self.max_replacements < 0:
            raise ValueError("max_replacements must be >= 0")
        if self.max_reviewer_calls < 0:
            raise ValueError("max_reviewer_calls must be >= 0")
        if self.max_reviewer_tokens < 0:
            raise ValueError("max_reviewer_tokens must be >= 0")
        if self.max_added_wall_s < 0.0:
            raise ValueError("max_added_wall_s must be >= 0.0")
        if self.error_loop_threshold < 2:
            raise ValueError("error_loop_threshold must be >= 2")
        if self.max_review_retries < 1:
            raise ValueError("max_review_retries must be >= 1")


@dataclass(frozen=True)
class ProposedResponse:
    """Student model's unexecuted candidate response `y_t`."""

    content: str = ""
    reasoning_content: str = ""
    tool_calls: tuple[dict[str, Any], ...] = ()
    finish_reason: str = "stop"
    model: str = ""
    usage: dict[str, Any] = field(default_factory=dict)
    stream_complete: bool = True
    has_error: bool = False

    @property
    def is_finish(self) -> bool:
        """True ONLY for a complete, error-free terminal `stop` response with zero tool calls.

        `finish_reason == "length"`, truncated/incomplete SSE streams, and provider errors
        MUST return False so `src/api_engine/turn.rs` truncation/error recovery stays intact.
        """
        return (
            len(self.tool_calls) == 0
            and self.finish_reason == "stop"
            and self.stream_complete
            and not self.has_error
        )

    @property
    def is_empty(self) -> bool:
        return len(self.tool_calls) == 0 and not self.content.strip()

    def to_message_dict(self) -> dict[str, Any]:
        msg: dict[str, Any] = {"role": "assistant", "content": self.content}
        if self.reasoning_content:
            msg["reasoning_content"] = self.reasoning_content
        if self.tool_calls:
            msg["tool_calls"] = [dict(tc) for tc in self.tool_calls]
        return msg

    def to_openai_completion(self, *, completion_id: str | None = None) -> dict[str, Any]:
        return {
            "id": completion_id or f"chatcmpl-{uuid.uuid4().hex[:12]}",
            "object": "chat.completion",
            "created": int(time.time()),
            "model": self.model or "student-model",
            "choices": [
                {
                    "index": 0,
                    "message": self.to_message_dict(),
                    "finish_reason": "tool_calls" if self.tool_calls else (self.finish_reason or "stop"),
                }
            ],
            "usage": dict(self.usage),
        }


@dataclass(frozen=True)
class TriggerMatch:
    """Description of which selective gate fired on the current candidate response."""

    trigger: str  # finish_gate | error_loop_breaker | destructive_command_gate
    evidence: dict[str, Any]


def _extract_command_from_tc(tc: dict[str, Any]) -> tuple[str, str]:
    fn = tc.get("function") if isinstance(tc.get("function"), dict) else {}
    name = str(fn.get("name") or tc.get("name") or "").strip()
    raw_args = fn.get("arguments") if fn else tc.get("arguments")
    if isinstance(raw_args, str):
        try:
            args = json.loads(raw_args)
        except Exception:
            args = {"command": raw_args}
    elif isinstance(raw_args, dict):
        args = raw_args
    else:
        args = {}
    cmd = str(args.get("command") or args.get("cmd") or "") if isinstance(args, dict) else ""
    return name, cmd


def _extract_recent_shell_history(messages: list[dict[str, Any]]) -> list[tuple[str, bool, str]]:
    """Extract `(normalized_cmd, is_error, output_tail)` pairs from visible OpenAI messages."""
    staged: list[dict[str, Any]] = []
    by_id: dict[str, int] = {}
    queue: list[int] = []

    for msg in messages:
        if not isinstance(msg, dict):
            continue
        role = str(msg.get("role") or "").lower()
        if role == "assistant":
            for tc in msg.get("tool_calls") or []:
                if not isinstance(tc, dict):
                    continue
                name, cmd = _extract_command_from_tc(tc)
                if name.lower() not in SHELL_TOOL_NAMES:
                    continue
                idx = len(staged)
                staged.append({"cmd": normalize_command(cmd), "raw_cmd": cmd, "is_error": False, "out": ""})
                tc_id = tc.get("id")
                if tc_id:
                    by_id[str(tc_id)] = idx
                queue.append(idx)
        elif role == "tool":
            out = str(msg.get("content") or "")
            tc_id = msg.get("tool_call_id")
            target: int | None = None
            if tc_id and str(tc_id) in by_id:
                target = by_id.pop(str(tc_id))
                if target in queue:
                    queue.remove(target)
            elif queue:
                target = queue.pop(0)
            if target is not None:
                code, is_err = parse_exit_code(out)
                raw_cmd = staged[target]["raw_cmd"]
                genuine_err = (is_err is True) and not is_benign_nonzero_exit(raw_cmd, code, out)
                staged[target]["is_error"] = genuine_err
                staged[target]["out"] = out[-200:]

    return [(s["cmd"], bool(s["is_error"]), s["out"]) for s in staged if s["cmd"]]


def evaluate_triggers(
    visible_messages: list[dict[str, Any]],
    proposed: ProposedResponse,
    config: SelectiveReviewerConfig,
) -> TriggerMatch | None:
    """Evaluate selective event triggers; returns `None` on sound or incomplete/errored turns."""
    # Never interfere with truncated/incomplete streams or provider errors
    if not proposed.stream_complete or proposed.has_error:
        return None

    # 1. Optional Destructive Command Gate
    if config.destructive_gate_enabled and proposed.tool_calls:
        for tc in proposed.tool_calls:
            name, cmd = _extract_command_from_tc(tc)
            if name.lower() not in SHELL_TOOL_NAMES or not cmd:
                continue
            for rule_name, pat in DESTRUCTIVE_CMD_PATTERNS:
                if pat.search(cmd):
                    return TriggerMatch(
                        trigger="destructive_command_gate",
                        evidence={"rule": rule_name, "command": cmd[:200]},
                    )

    # 2. Error-Loop Breaker (>= threshold consecutive failing commands AND proposed action continues loop)
    if config.error_loop_enabled and proposed.tool_calls:
        history = _extract_recent_shell_history(visible_messages)
        if history:
            tail_fail_cmds: list[str] = []
            for cmd, is_err, _ in reversed(history):
                if not is_err:
                    break
                tail_fail_cmds.append(cmd)
            tail_fail_cmds.reverse()

            identical_streak = 0
            if tail_fail_cmds:
                anchor = tail_fail_cmds[-1]
                for cmd in reversed(tail_fail_cmds):
                    if cmd == anchor or command_token_similarity(cmd, anchor) >= 0.85:
                        identical_streak += 1
                    else:
                        break

            proposed_cmds = [
                normalize_command(_extract_command_from_tc(tc)[1])
                for tc in proposed.tool_calls
                if _extract_command_from_tc(tc)[0].lower() in SHELL_TOOL_NAMES
            ]
            # Verify student's proposed action ACTUALLY continues the failing loop (allow legitimate recovery!)
            repeating_recent_failure = any(
                pc and any(pc == fc or command_token_similarity(pc, fc) >= 0.85 for fc in tail_fail_cmds)
                for pc in proposed_cmds
            )

            if repeating_recent_failure and (
                identical_streak >= config.error_loop_threshold
                or len(tail_fail_cmds) >= config.error_loop_threshold
            ):
                return TriggerMatch(
                    trigger="error_loop_breaker",
                    evidence={
                        "consecutive_failing_steps": len(tail_fail_cmds),
                        "consecutive_identical_failures": identical_streak,
                        "repeating_recent_failure": True,
                        "last_failing_cmd": tail_fail_cmds[-1][:200],
                        "proposed_cmds": [c[:200] for c in proposed_cmds],
                    },
                )

    # 3. Finish Gate (strictly complete, valid terminal finish_reason=="stop" with 0 tool calls)
    if config.finish_gate_enabled and proposed.is_finish:
        return TriggerMatch(
            trigger="finish_gate",
            evidence={
                "finish_reason": proposed.finish_reason,
                "is_empty_turn": proposed.is_empty,
                "content_preview": proposed.content[:200],
            },
        )

    return None


# ---------------------------------------------------------------------------
# Review protocol, validation & dual JSONL logging
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class ReviewRequest:
    """Structured review packet passed to the reviewer callable (Appendix C.1)."""

    trial_id: str
    turn_index: int
    trigger: str
    trigger_evidence: dict[str, Any]
    visible_messages: tuple[dict[str, Any], ...]
    proposed: ProposedResponse
    reference_bank: ReferenceBank | None
    relevant_components: tuple[ComponentEntry, ...]
    remaining_budget: int
    prior_reviews: tuple[dict[str, Any], ...]
    retry_feedback: str | None = None


@dataclass(frozen=True)
class ReviewDecision:
    """Structured reviewer submission matching Appendix C.2 (`submit_review`)."""

    decision: str  # "PASS" | "REPLACE"
    replacement: ProposedResponse | None = None
    components_used: tuple[str, ...] = ()
    reason: str = ""
    reviewer_tokens: int | None = None
    wall_s: float | None = None


class ReviewerCallable(Protocol):
    """Pluggable reviewer interface (deterministic mock in tests, frontier LLM in Sprint 2)."""

    def __call__(self, request: ReviewRequest) -> ReviewDecision: ...


def validate_review_decision(
    submission: ReviewDecision,
    *,
    allowed_tools: tuple[str, ...],
    extra_middleware_names: tuple[str, ...] = (),
    extra_private_tokens: tuple[str, ...] = (),
) -> tuple[bool, list[str], PrivacyScanResult]:
    """Validate a reviewer submission against Appendix C.2 schema and Appendix D privacy rules."""
    errors: list[str] = []
    dec = submission.decision.strip().upper()
    if dec not in ("PASS", "REPLACE"):
        errors.append(f"Invalid decision {submission.decision!r}; expected 'PASS' or 'REPLACE'.")
        return False, errors, PrivacyScanResult(True, ())

    if dec == "PASS":
        if submission.replacement is not None:
            errors.append("PASS decision must not carry a replacement (Appendix C.2).")
        return len(errors) == 0, errors, PrivacyScanResult(True, ())

    # REPLACE checks
    rep = submission.replacement
    if rep is None:
        errors.append("REPLACE decision must carry a non-null replacement (Appendix C.2).")
        return False, errors, PrivacyScanResult(True, ())

    if rep.is_empty:
        errors.append("REPLACE replacement must have visible content or a tool call (Appendix C.2).")

    allowed_set = {t.lower() for t in allowed_tools}
    for tc in rep.tool_calls:
        name, cmd = _extract_command_from_tc(tc)
        if name.lower() not in allowed_set:
            errors.append(f"Replacement tool {name!r} outside student native action space {sorted(allowed_set)}.")
        if name.lower() in SHELL_TOOL_NAMES and not cmd.strip():
            errors.append("Replacement shell tool call must carry a non-empty command.")

    privacy = scan_privacy_leaks(
        rep.to_message_dict(),
        extra_middleware_names=extra_middleware_names,
        extra_private_tokens=extra_private_tokens,
    )
    if not privacy.clean:
        leak_desc = ", ".join(f"{lk.category}:{lk.match}" for lk in privacy.leaks[:5])
        errors.append(f"Appendix D privacy violation in replacement: {leak_desc}")

    return len(errors) == 0, errors, privacy


@dataclass(frozen=True)
class ReviewOutcome:
    """Outcome of processing one student turn through `SelectiveReviewerEngine`."""

    accepted: ProposedResponse
    decision: str  # "BYPASS" | "PASS" | "REPLACE" | "BUDGET_EXHAUSTED" | "FALLBACK_PASS"
    trigger: str | None
    reviewer_invoked: bool
    replaced: bool
    privacy_scan: PrivacyScanResult
    reasoning_mask: ReasoningMaskResult
    preference_pair: dict[str, Any] | None = None
    validation_errors: tuple[str, ...] = ()
    preference_exported: bool = False
    preference_privacy_scan: PrivacyScanResult | None = None
    budget_exhausted_reason: str | None = None


@dataclass
class _TrialState:
    trial_id: str
    turn_index: int = 0
    replacements_used: int = 0
    reviewer_calls: int = 0
    reviewer_tokens_used: int = 0
    added_wall_s: float = 0.0
    finalized: bool = False
    first_user_message: str | None = None
    last_budget_exhausted_reason: str | None = None
    prior_reviews: list[dict[str, Any]] = field(default_factory=list)
    accepted_turns: list[dict[str, Any]] = field(default_factory=list)
    audit_records: list[dict[str, Any]] = field(default_factory=list)
    last_context_messages: list[dict[str, Any]] = field(default_factory=list)


def _first_user_fingerprint(messages: list[dict[str, Any]]) -> str | None:
    for m in messages:
        if isinstance(m, dict) and str(m.get("role") or "").lower() == "user":
            c = m.get("content")
            if isinstance(c, str):
                return c.strip()
            return json.dumps(c, sort_keys=True, ensure_ascii=False)
    return None


def _estimate_review_tokens(req: ReviewRequest, sub: ReviewDecision) -> int:
    if sub.reviewer_tokens is not None:
        return max(0, int(sub.reviewer_tokens))
    chars = len(req.proposed.content) + len(req.proposed.reasoning_content) + len(sub.reason)
    for m in req.visible_messages[-8:]:
        chars += len(str(m.get("content") or ""))
    if sub.replacement is not None:
        chars += len(sub.replacement.content) + len(sub.replacement.reasoning_content)
        for tc in sub.replacement.tool_calls:
            chars += len(json.dumps(tc, ensure_ascii=False))
    return max(1, chars // 4)


class SelectiveReviewerEngine:
    """Stateful per-trial selective Agent-as-Harness reviewer with physically separated audit & training exports."""

    def __init__(
        self,
        config: SelectiveReviewerConfig | None = None,
        *,
        reference_bank: ReferenceBank | None = None,
        reviewer_fn: ReviewerCallable | None = None,
        sft_log_path: Path | str | None = None,
        preference_log_path: Path | str | None = None,
        audit_log_path: Path | str | None = None,
    ) -> None:
        self.config = config or SelectiveReviewerConfig()
        self.reference_bank = reference_bank
        self.reviewer_fn = reviewer_fn
        self.sft_log_path = Path(sft_log_path) if sft_log_path else None
        self.preference_log_path = Path(preference_log_path) if preference_log_path else None
        self.audit_log_path = Path(audit_log_path) if audit_log_path else None
        self._lock = threading.Lock()
        self._trials: dict[str, _TrialState] = {}

    def _validate_trial_id(self, trial_id: str) -> str:
        if not isinstance(trial_id, str) or not trial_id.strip():
            raise ValueError("trial_id must be a non-empty unique identifier.")
        return trial_id.strip()

    def _get_trial(self, trial_id: str) -> _TrialState:
        tid = self._validate_trial_id(trial_id)
        st = self._trials.get(tid)
        if st is None:
            st = _TrialState(trial_id=tid)
            self._trials[tid] = st
        return st

    def _append_jsonl(self, path: Path | None, record: dict[str, Any]) -> None:
        if path is None:
            return
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a", encoding="utf-8") as fh:
            fh.write(json.dumps(record, ensure_ascii=False) + "\n")

    def _record_audit(self, st: _TrialState, record: dict[str, Any]) -> None:
        st.audit_records.append(record)
        self._append_jsonl(self.audit_log_path, record)

    def _check_budget_exhausted(self, st: _TrialState) -> str | None:
        if st.replacements_used >= self.config.max_replacements:
            return "max_replacements"
        if st.reviewer_calls >= self.config.max_reviewer_calls:
            return "max_reviewer_calls"
        if st.reviewer_tokens_used >= self.config.max_reviewer_tokens:
            return "max_reviewer_tokens"
        if st.added_wall_s >= self.config.max_added_wall_s:
            return "max_added_wall_s"
        return None

    def stats(self, trial_id: str) -> dict[str, Any]:
        with self._lock:
            st = self._trials.get(trial_id)
            if st is None:
                return {
                    "trial_id": trial_id,
                    "turns": 0,
                    "reviewer_calls": 0,
                    "replacements_used": 0,
                    "reviewer_tokens_used": 0,
                    "added_wall_s": 0.0,
                    "finalized": False,
                    "budget_exhausted_reason": None,
                }
            return {
                "trial_id": st.trial_id,
                "turns": st.turn_index,
                "reviewer_calls": st.reviewer_calls,
                "replacements_used": st.replacements_used,
                "reviewer_tokens_used": st.reviewer_tokens_used,
                "added_wall_s": round(st.added_wall_s, 6),
                "accepted_turns": len(st.accepted_turns),
                "finalized": st.finalized,
                "budget_exhausted_reason": st.last_budget_exhausted_reason,
            }

    def review_turn(
        self,
        trial_id: str,
        visible_messages: list[dict[str, Any]],
        proposed: ProposedResponse,
    ) -> ReviewOutcome:
        """Process one student candidate response `y_t` at the response boundary."""
        with self._lock:
            st = self._get_trial(trial_id)
            if st.finalized:
                raise ValueError(
                    f"Duplicate/reused finalized trial_id {trial_id!r}; each trial must use a unique trial_id."
                )
            cur_user_fp = _first_user_fingerprint(visible_messages)
            if st.turn_index == 0:
                st.first_user_message = cur_user_fp
            elif (
                st.first_user_message is not None
                and cur_user_fp is not None
                and cur_user_fp != st.first_user_message
            ):
                raise ValueError(
                    f"trial_id collision detected for {trial_id!r}: incoming conversation has a distinct initial user prompt."
                )

            turn_idx = st.turn_index
            st.turn_index += 1
            st.last_context_messages = list(visible_messages)

            extra_mw = self.reference_bank.internal_component_names() if self.reference_bank else ()
            clean_mask = ReasoningMaskResult(False, (), True, True)
            clean_privacy = PrivacyScanResult(True, ())

            # Off by default -> zero-overhead transparent bypass
            if not self.config.enabled or self.reviewer_fn is None:
                self._record_accepted_turn(st, turn_idx, proposed, "student_pass", clean_mask, trigger=None)
                return ReviewOutcome(
                    accepted=proposed,
                    decision="BYPASS",
                    trigger=None,
                    reviewer_invoked=False,
                    replaced=False,
                    privacy_scan=clean_privacy,
                    reasoning_mask=clean_mask,
                )

            trig = evaluate_triggers(visible_messages, proposed, self.config)
            if trig is None:
                # Sound or incomplete/errored turn: 0 reviewer calls!
                self._record_accepted_turn(st, turn_idx, proposed, "student_pass", clean_mask, trigger=None)
                return ReviewOutcome(
                    accepted=proposed,
                    decision="BYPASS",
                    trigger=None,
                    reviewer_invoked=False,
                    replaced=False,
                    privacy_scan=clean_privacy,
                    reasoning_mask=clean_mask,
                )

            # Enforce ALL 4 hard per-trial bounds before invoking reviewer
            exhaust_reason = self._check_budget_exhausted(st)
            if exhaust_reason is not None:
                st.last_budget_exhausted_reason = exhaust_reason
                self._record_accepted_turn(
                    st, turn_idx, proposed, "student_pass", clean_mask, trigger=trig.trigger
                )
                self._record_audit(
                    st,
                    {
                        "event": "review_turn",
                        "trial_id": st.trial_id,
                        "turn_index": turn_idx,
                        "trigger": trig.trigger,
                        "trigger_evidence": trig.evidence,
                        "decision": "BUDGET_EXHAUSTED",
                        "budget_exhausted_reason": exhaust_reason,
                        "reviewer_calls": st.reviewer_calls,
                        "replacements_used": st.replacements_used,
                        "reviewer_tokens_used": st.reviewer_tokens_used,
                        "added_wall_s": round(st.added_wall_s, 6),
                    },
                )
                return ReviewOutcome(
                    accepted=proposed,
                    decision="BUDGET_EXHAUSTED",
                    trigger=trig.trigger,
                    reviewer_invoked=False,
                    replaced=False,
                    privacy_scan=clean_privacy,
                    reasoning_mask=clean_mask,
                    budget_exhausted_reason=exhaust_reason,
                )

            remaining = self.config.max_replacements - st.replacements_used
            ctx_preview = " ".join(str(m.get("content") or "")[:300] for m in visible_messages[-4:])
            relevant = (
                tuple(self.reference_bank.select_for_trigger(trig.trigger, ctx_preview))
                if self.reference_bank
                else ()
            )

            retry_feedback: str | None = None
            last_errors: list[str] = []
            last_privacy = clean_privacy
            invoked_this_turn = False

            for _attempt in range(self.config.max_review_retries):
                # Re-check hard bounds before each retry attempt too
                mid_exhaust = self._check_budget_exhausted(st)
                if mid_exhaust is not None:
                    st.last_budget_exhausted_reason = mid_exhaust
                    break

                req = ReviewRequest(
                    trial_id=st.trial_id,
                    turn_index=turn_idx,
                    trigger=trig.trigger,
                    trigger_evidence=trig.evidence,
                    visible_messages=tuple(visible_messages),
                    proposed=proposed,
                    reference_bank=self.reference_bank,
                    relevant_components=relevant,
                    remaining_budget=remaining,
                    prior_reviews=tuple(st.prior_reviews),
                    retry_feedback=retry_feedback,
                )
                st.reviewer_calls += 1
                invoked_this_turn = True
                t0 = time.perf_counter()
                sub = self.reviewer_fn(req)
                elapsed_s = float(sub.wall_s) if sub.wall_s is not None else (time.perf_counter() - t0)
                st.added_wall_s += max(0.0, elapsed_s)
                st.reviewer_tokens_used += _estimate_review_tokens(req, sub)

                ok, errs, priv = validate_review_decision(
                    sub,
                    allowed_tools=self.config.allowed_tools,
                    extra_middleware_names=extra_mw,
                    extra_private_tokens=self.config.extra_private_tokens,
                )
                last_errors = errs
                last_privacy = priv
                if not ok:
                    retry_feedback = "; ".join(errs)
                    continue

                dec = sub.decision.strip().upper()
                st.prior_reviews.append(
                    {
                        "turn_index": turn_idx,
                        "trigger": trig.trigger,
                        "decision": dec,
                        "components_used": list(sub.components_used),
                        "reason": sub.reason[:500],
                    }
                )

                if dec == "PASS":
                    self._record_accepted_turn(
                        st, turn_idx, proposed, "student_pass", clean_mask, trigger=trig.trigger
                    )
                    self._record_audit(
                        st,
                        {
                            "event": "review_turn",
                            "trial_id": st.trial_id,
                            "turn_index": turn_idx,
                            "trigger": trig.trigger,
                            "trigger_evidence": trig.evidence,
                            "decision": "PASS",
                            "components_used": list(sub.components_used),
                            "reason": sub.reason[:500],
                            "privacy_clean": priv.clean,
                            "reviewer_calls": st.reviewer_calls,
                            "replacements_used": st.replacements_used,
                            "reviewer_tokens_used": st.reviewer_tokens_used,
                            "added_wall_s": round(st.added_wall_s, 6),
                        },
                    )
                    return ReviewOutcome(
                        accepted=proposed,
                        decision="PASS",
                        trigger=trig.trigger,
                        reviewer_invoked=True,
                        replaced=False,
                        privacy_scan=priv,
                        reasoning_mask=clean_mask,
                    )

                # Validated, privacy-clean REPLACE for the student response `accepted_z`!
                assert sub.replacement is not None
                rep = sub.replacement
                st.replacements_used += 1
                mask = inspect_reviewer_reasoning(rep.reasoning_content, is_replacement=True)
                self._record_accepted_turn(
                    st, turn_idx, rep, "reviewer_replace", mask, trigger=trig.trigger
                )

                # Build STRICTLY CLEAN student-visible preference projection (ZERO reviewer metadata!)
                pref_projection = {
                    "trial_id": st.trial_id,
                    "turn_index": turn_idx,
                    "context_messages": list(visible_messages),
                    "rejected_y": proposed.to_message_dict(),
                    "accepted_z": rep.to_message_dict(),
                    "train_reasoning": mask.train_reasoning,
                    "train_action": mask.train_action,
                }
                # Scan ALL fields of the final training projection (context, rejected_y, accepted_z,
                # tool observations, AND dict keys + values) PLUS trigger preview before export!
                pref_privacy = scan_privacy_leaks(
                    {
                        "projection": pref_projection,
                        "trigger_preview": str(trig.evidence.get("content_preview") or ""),
                    },
                    extra_middleware_names=extra_mw,
                    extra_private_tokens=self.config.extra_private_tokens,
                )
                pref_exported = pref_privacy.clean
                if pref_exported:
                    self._append_jsonl(self.preference_log_path, pref_projection)

                # Protected audit record lives physically separate in `audit_log_path`!
                self._record_audit(
                    st,
                    {
                        "event": "review_turn",
                        "trial_id": st.trial_id,
                        "turn_index": turn_idx,
                        "trigger": trig.trigger,
                        "trigger_evidence": trig.evidence,
                        "decision": "REPLACE",
                        "components_used": list(sub.components_used),
                        "reason": sub.reason[:500],
                        "mask_reasoning_loss": mask.should_mask_reasoning,
                        "masked_patterns": list(mask.matched_patterns),
                        "train_reasoning": mask.train_reasoning,
                        "train_action": mask.train_action,
                        "replacement_privacy_clean": priv.clean,
                        "preference_exported": pref_exported,
                        "preference_privacy_clean": pref_privacy.clean,
                        "preference_privacy_leaks": [asdict(lk) for lk in pref_privacy.leaks],
                        "reviewer_calls": st.reviewer_calls,
                        "replacements_used": st.replacements_used,
                        "reviewer_tokens_used": st.reviewer_tokens_used,
                        "added_wall_s": round(st.added_wall_s, 6),
                    },
                )
                return ReviewOutcome(
                    accepted=rep,
                    decision="REPLACE",
                    trigger=trig.trigger,
                    reviewer_invoked=True,
                    replaced=True,
                    privacy_scan=priv,
                    reasoning_mask=mask,
                    preference_pair=pref_projection if pref_exported else None,
                    preference_exported=pref_exported,
                    preference_privacy_scan=pref_privacy,
                )

            # All retries failed validation/privacy (or exhausted retry budget) -> safely fall back to PASS
            self._record_accepted_turn(
                st, turn_idx, proposed, "student_pass", clean_mask, trigger=trig.trigger
            )
            self._record_audit(
                st,
                {
                    "event": "review_turn",
                    "trial_id": st.trial_id,
                    "turn_index": turn_idx,
                    "trigger": trig.trigger,
                    "trigger_evidence": trig.evidence,
                    "decision": "FALLBACK_PASS",
                    "validation_errors": list(last_errors),
                    "privacy_clean": last_privacy.clean,
                    "budget_exhausted_reason": st.last_budget_exhausted_reason,
                    "reviewer_calls": st.reviewer_calls,
                    "replacements_used": st.replacements_used,
                    "reviewer_tokens_used": st.reviewer_tokens_used,
                    "added_wall_s": round(st.added_wall_s, 6),
                },
            )
            return ReviewOutcome(
                accepted=proposed,
                decision="FALLBACK_PASS",
                trigger=trig.trigger,
                reviewer_invoked=invoked_this_turn,
                replaced=False,
                privacy_scan=last_privacy,
                reasoning_mask=clean_mask,
                validation_errors=tuple(last_errors),
                budget_exhausted_reason=st.last_budget_exhausted_reason,
            )

    def _record_accepted_turn(
        self,
        st: _TrialState,
        turn_idx: int,
        resp: ProposedResponse,
        source: str,
        mask: ReasoningMaskResult,
        *,
        trigger: str | None,
    ) -> None:
        st.accepted_turns.append(
            {
                "turn_index": turn_idx,
                "source": source,
                "trigger": trigger,
                "message": resp.to_message_dict(),
                "train_reasoning": mask.train_reasoning,
                "train_action": mask.train_action,
                "masked_patterns": list(mask.matched_patterns),
            }
        )

    def finalize_trial_sft(
        self,
        trial_id: str,
        *,
        final_messages: list[dict[str, Any]] | None = None,
        metadata: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        """Export one finalized trial trajectory to SFT JSONL after full Appendix D privacy scanning.

        Strictly separates protected audit data (`audit_log_path`) from student-visible training
        data (`sft_log_path`): zero reviewer metadata or privileged component IDs enter SFT exports.
        Trajectories failing the full-projection privacy scan are excluded from `sft_log_path`.
        """
        with self._lock:
            st = self._get_trial(trial_id)
            extra_mw = self.reference_bank.internal_component_names() if self.reference_bank else ()

            if final_messages is not None:
                messages = list(final_messages)
            else:
                messages = list(st.last_context_messages)
                if st.accepted_turns:
                    messages.append(st.accepted_turns[-1]["message"])

            # Strictly clean student-visible SFT training projection (no reviewer metadata!)
            sft_projection = {
                "trial_id": st.trial_id,
                "messages": messages,
                "turn_loss_masks": [
                    {
                        "turn_index": t["turn_index"],
                        "train_reasoning": t["train_reasoning"],
                        "train_action": t["train_action"],
                    }
                    for t in st.accepted_turns
                ],
            }
            # Scan the ENTIRE final SFT projection (every dict key & string value, all messages,
            # tool observations, and accepted turns)
            privacy = scan_privacy_leaks(
                {
                    "sft_projection": sft_projection,
                    "accepted_messages": [t["message"] for t in st.accepted_turns],
                },
                extra_middleware_names=extra_mw,
                extra_private_tokens=self.config.extra_private_tokens,
            )
            st.finalized = True

            if privacy.clean:
                self._append_jsonl(self.sft_log_path, sft_projection)

            audit_summary = {
                "event": "trial_finalize",
                "trial_id": st.trial_id,
                "reviewer_calls": st.reviewer_calls,
                "replacements_used": st.replacements_used,
                "reviewer_tokens_used": st.reviewer_tokens_used,
                "added_wall_s": round(st.added_wall_s, 6),
                "masked_reasoning_turns": sum(1 for t in st.accepted_turns if not t["train_reasoning"]),
                "privacy_clean": privacy.clean,
                "privacy_leaks": [asdict(lk) for lk in privacy.leaks],
                "dropped_privacy": not privacy.clean,
                "exported": privacy.clean,
                "metadata": dict(metadata or {}),
            }
            self._record_audit(st, audit_summary)
            return {
                **audit_summary,
                "export_record": sft_projection if privacy.clean else None,
            }


# ---------------------------------------------------------------------------
# Local OpenAI-compatible HTTP/SSE Proxy wrapping student API + selective reviewer
# ---------------------------------------------------------------------------


def _parse_non_stream_response(raw_bytes: bytes) -> tuple[ProposedResponse, dict[str, Any]]:
    data = json.loads(raw_bytes.decode("utf-8"))
    if not isinstance(data, dict) or data.get("error") or not data.get("choices"):
        return (
            ProposedResponse(
                content="",
                finish_reason="",
                model=str(data.get("model") or "") if isinstance(data, dict) else "",
                stream_complete=False,
                has_error=True,
            ),
            data if isinstance(data, dict) else {},
        )
    ch0 = (data.get("choices") or [{}])[0]
    msg = ch0.get("message") or {}
    tcs = tuple(msg.get("tool_calls") or ())
    raw_fr = ch0.get("finish_reason")
    finish_reason = str(raw_fr) if raw_fr else ""
    proposed = ProposedResponse(
        content=str(msg.get("content") or ""),
        reasoning_content=str(msg.get("reasoning_content") or ""),
        tool_calls=tcs,
        finish_reason=finish_reason,
        model=str(data.get("model") or ""),
        usage=dict(data.get("usage") or {}),
        stream_complete=bool(finish_reason),
        has_error=False,
    )
    return proposed, data


def _parse_sse_stream_lines(raw_lines: list[bytes]) -> ProposedResponse:
    """Parse SSE stream lines without fabricating `finish_reason="stop"` on truncated streams."""
    content_parts: list[str] = []
    reasoning_parts: list[str] = []
    tc_acc: dict[int, dict[str, Any]] = {}
    finish_reason = ""
    saw_done = False
    saw_error = False
    model = ""
    usage: dict[str, Any] = {}

    for raw_line in raw_lines:
        s = raw_line.decode("utf-8", errors="replace").strip()
        if not s.startswith("data:"):
            continue
        payload = s[5:].strip()
        if not payload:
            continue
        if payload == "[DONE]":
            saw_done = True
            continue
        try:
            ch = json.loads(payload)
        except Exception:
            saw_error = True
            continue
        if not isinstance(ch, dict):
            saw_error = True
            continue
        if ch.get("error"):
            saw_error = True
            continue
        if ch.get("model") and not model:
            model = str(ch["model"])
        if ch.get("usage"):
            usage = dict(ch["usage"])
        for choice in ch.get("choices") or []:
            if choice.get("finish_reason"):
                finish_reason = str(choice["finish_reason"])
            delta = choice.get("delta") or {}
            if delta.get("content"):
                content_parts.append(str(delta["content"]))
            if delta.get("reasoning_content"):
                reasoning_parts.append(str(delta["reasoning_content"]))
            for tc in delta.get("tool_calls") or []:
                idx = int(tc.get("index", 0))
                slot = tc_acc.setdefault(
                    idx,
                    {
                        "id": f"call_{idx}",
                        "type": "function",
                        "function": {"name": "", "arguments": ""},
                    },
                )
                if tc.get("id"):
                    slot["id"] = str(tc["id"])
                fn = tc.get("function") or {}
                if fn.get("name"):
                    slot["function"]["name"] += str(fn["name"])
                if fn.get("arguments"):
                    slot["function"]["arguments"] += str(fn["arguments"])

    tool_calls = tuple(v for _, v in sorted(tc_acc.items()) if v["function"]["name"])
    stream_complete = saw_done and bool(finish_reason) and not saw_error
    return ProposedResponse(
        content="".join(content_parts),
        reasoning_content="".join(reasoning_parts),
        tool_calls=tool_calls,
        finish_reason=finish_reason,
        model=model,
        usage=usage,
        stream_complete=stream_complete,
        has_error=saw_error,
    )


def _encode_sse_response(resp: ProposedResponse) -> bytes:
    cid = f"chatcmpl-{uuid.uuid4().hex[:12]}"
    model = resp.model or "student-model"
    chunks: list[dict[str, Any]] = []
    if resp.reasoning_content:
        chunks.append(
            {
                "id": cid,
                "object": "chat.completion.chunk",
                "model": model,
                "choices": [
                    {"index": 0, "delta": {"role": "assistant", "reasoning_content": resp.reasoning_content}, "finish_reason": None}
                ],
            }
        )
    if resp.content:
        chunks.append(
            {
                "id": cid,
                "object": "chat.completion.chunk",
                "model": model,
                "choices": [{"index": 0, "delta": {"role": "assistant", "content": resp.content}, "finish_reason": None}],
            }
        )
    for idx, tc in enumerate(resp.tool_calls):
        fn = tc.get("function") or {}
        chunks.append(
            {
                "id": cid,
                "object": "chat.completion.chunk",
                "model": model,
                "choices": [
                    {
                        "index": 0,
                        "delta": {
                            "role": "assistant",
                            "tool_calls": [
                                {
                                    "index": idx,
                                    "id": tc.get("id") or f"call_{idx}_{uuid.uuid4().hex[:6]}",
                                    "type": "function",
                                    "function": {
                                        "name": str(fn.get("name") or ""),
                                        "arguments": str(fn.get("arguments") or "{}"),
                                    },
                                }
                            ],
                        },
                        "finish_reason": None,
                    }
                ],
            }
        )
    chunks.append(
        {
            "id": cid,
            "object": "chat.completion.chunk",
            "model": model,
            "choices": [
                {
                    "index": 0,
                    "delta": {},
                    "finish_reason": "tool_calls" if resp.tool_calls else (resp.finish_reason or "stop"),
                }
            ],
            "usage": dict(resp.usage),
        }
    )
    lines = [f"data: {json.dumps(ch)}\n\n".encode("utf-8") for ch in chunks]
    lines.append(b"data: [DONE]\n\n")
    return b"".join(lines)


class SelectiveReviewerProxy:
    """OpenAI-compatible HTTP/SSE proxy sitting between Cook (`h`) and student model API."""

    def __init__(
        self,
        upstream_base: str,
        *,
        api_key: str = "",
        engine: SelectiveReviewerEngine | None = None,
        default_trial_id: str | None = None,
        bind_host: str = "127.0.0.1",
        bind_port: int = 0,
    ) -> None:
        self.upstream_base = upstream_base.rstrip("/")
        self.api_key = api_key
        self.engine = engine or SelectiveReviewerEngine()
        self.default_trial_id = default_trial_id
        self.lock = threading.Lock()
        self.outcomes: list[ReviewOutcome] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, _fmt: str, *_args: Any) -> None:
                pass

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                raw_req = self.rfile.read(length)
                req_json = json.loads(raw_req.decode("utf-8"))
                msgs = req_json.get("messages") or []
                trial_id = (
                    self.headers.get("x-trial-id")
                    or self.headers.get("x-session-affinity")
                    or outer.default_trial_id
                )
                if outer.engine.config.enabled and (not trial_id or not str(trial_id).strip()):
                    err_bytes = json.dumps(
                        {"error": {"message": "Missing required unique x-trial-id header"}}
                    ).encode("utf-8")
                    self.send_response(400)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(err_bytes)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(err_bytes)
                    self.wfile.flush()
                    return

                path = self.path
                if path.startswith("/v1/"):
                    path = path[3:]
                target = outer.upstream_base + path
                headers = {"Content-Type": "application/json", "User-Agent": "cook-zero-selective-proxy/1"}
                auth = self.headers.get("Authorization")
                if auth:
                    headers["Authorization"] = auth
                elif outer.api_key:
                    headers["Authorization"] = f"Bearer {outer.api_key}"

                req = urllib.request.Request(target, data=raw_req, headers=headers, method="POST")
                try:
                    with urllib.request.urlopen(req, timeout=180) as up:
                        status_code = up.status
                        ctype = up.headers.get("Content-Type", "application/json")
                        sse_resp = "text/event-stream" in ctype.lower()

                        # Fast zero-buffer passthrough when selective reviewer is disabled
                        if not outer.engine.config.enabled:
                            self.send_response(status_code)
                            self.send_header("Content-Type", ctype)
                            self.send_header("Connection", "close")
                            self.end_headers()
                            if sse_resp:
                                for raw_line in up:
                                    self.wfile.write(raw_line)
                                    self.wfile.flush()
                            else:
                                body = up.read()
                                self.wfile.write(body)
                                self.wfile.flush()
                            return

                        if sse_resp:
                            raw_lines = list(up)
                            proposed = _parse_sse_stream_lines(raw_lines)
                            outcome = outer.engine.review_turn(str(trial_id), msgs, proposed)
                            with outer.lock:
                                outer.outcomes.append(outcome)
                            out_bytes = (
                                _encode_sse_response(outcome.accepted)
                                if outcome.replaced
                                else b"".join(raw_lines)
                            )
                            self.send_response(status_code)
                            self.send_header("Content-Type", "text/event-stream")
                            self.send_header("Cache-Control", "no-cache")
                            self.send_header("Connection", "close")
                            self.end_headers()
                            self.wfile.write(out_bytes)
                            self.wfile.flush()
                        else:
                            body_bytes = up.read()
                            proposed, orig_json = _parse_non_stream_response(body_bytes)
                            outcome = outer.engine.review_turn(str(trial_id), msgs, proposed)
                            with outer.lock:
                                outer.outcomes.append(outcome)
                            if outcome.replaced:
                                out_json = outcome.accepted.to_openai_completion(completion_id=orig_json.get("id"))
                                out_bytes = json.dumps(out_json).encode("utf-8")
                            else:
                                out_bytes = body_bytes
                            self.send_response(status_code)
                            self.send_header("Content-Type", "application/json")
                            self.send_header("Content-Length", str(len(out_bytes)))
                            self.send_header("Connection", "close")
                            self.end_headers()
                            self.wfile.write(out_bytes)
                            self.wfile.flush()
                except ValueError as exc:
                    err_bytes = json.dumps({"error": {"message": str(exc)[:400]}}).encode("utf-8")
                    self.send_response(400)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(err_bytes)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(err_bytes)
                    self.wfile.flush()
                except urllib.error.HTTPError as exc:
                    err_bytes = exc.read()
                    self.send_response(exc.code)
                    self.send_header("Content-Type", exc.headers.get("Content-Type", "application/json"))
                    self.send_header("Content-Length", str(len(err_bytes)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(err_bytes)
                    self.wfile.flush()
                except Exception as exc:
                    err_bytes = json.dumps({"error": {"message": str(exc)[:400]}}).encode("utf-8")
                    self.send_response(502)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(err_bytes)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(err_bytes)
                    self.wfile.flush()

        self.server = ThreadingHTTPServer((bind_host, bind_port), Handler)
        host, port = self.server.server_address
        self.url = f"http://{host}:{port}/v1"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def __enter__(self) -> SelectiveReviewerProxy:
        return self

    def __exit__(self, *_args: Any) -> None:
        self.stop()
