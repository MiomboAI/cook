#!/usr/bin/env python3
"""Deterministic trajectory behavior detectors inspired by Harness-Zero §4.5 & Appendix G.

Parses Cook, FreeHand, and Harbor saved trial directories (`agent/sessions/api-*.json`,
`agent/harness/transcript.json`, `trajectory.json`, `events.jsonl`, `cook.txt`) into a
normalized tool-step representation and scores six deterministic behavioral patterns
independently of noisy binary verifier pass rates:

  1. `repeated_cmd_loop_ge3`      — identical or near-identical failing bash commands >= 3x
  2. `repeated_cmd_loop_ge5`      — identical or near-identical failing bash commands >= 5x
  3. `verified_before_finish`     — passing assertion/test/read-back check after final mutation
  4. `read_back_after_mutation`   — explicit read-back/inspection of mutated state after final write
  5. `schema_inspect_before_edit` — workspace/input/API schema inspected before first mutation
  6. `non_zero_exit_recovery`     — non-zero exit followed by distinct diagnostic/repair command

Usage:
    python3 -m eval.harness_bench.behavior_detectors \\
        --run ab30=/path/to/ab30_jobs \\
        --run tb4=/path/to/tb4_jobs \\
        --out /path/to/diagnostics.json
"""

from __future__ import annotations

import argparse
import json
import re
import shlex
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

# ---------------------------------------------------------------------------
# Data structures
# ---------------------------------------------------------------------------

SHELL_TOOL_NAMES = frozenset({"bash", "execute", "shell", "run_command", "terminal"})

DETECTOR_NAMES: tuple[str, ...] = (
    "repeated_cmd_loop_ge3",
    "repeated_cmd_loop_ge5",
    "verified_before_finish",
    "read_back_after_mutation",
    "schema_inspect_before_edit",
    "non_zero_exit_recovery",
)

# False = bad habit (lower is better), True = good habit (higher is better)
DETECTOR_DESIRABLE: dict[str, bool] = {
    "repeated_cmd_loop_ge3": False,
    "repeated_cmd_loop_ge5": False,
    "verified_before_finish": True,
    "read_back_after_mutation": True,
    "schema_inspect_before_edit": True,
    "non_zero_exit_recovery": True,
}


@dataclass(frozen=True)
class ToolStep:
    """One normalized tool invocation + observation pair."""

    turn_index: int
    step_index: int
    tool_name: str
    command: str
    normalized_command: str
    output: str
    exit_code: int | None
    is_error: bool


@dataclass(frozen=True)
class NormalizedTrajectory:
    """Harness-agnostic trajectory representation extracted from a trial directory."""

    trial_dir: str
    task_id: str
    agent: str
    source_format: str
    reward: float | None
    passed: bool | None
    exception_type: str | None
    steps: tuple[ToolStep, ...]
    assistant_turns: int
    final_assistant_text: str
    ended_with_tool_call: bool


@dataclass(frozen=True)
class DetectorResult:
    """Deterministic outcome of one behavioral pattern detector on a trajectory."""

    name: str
    applicable: bool
    triggered: bool
    score: float | None = None
    evidence: dict[str, Any] = field(default_factory=dict)


@dataclass(frozen=True)
class TrialBehaviorReport:
    """Full behavioral detector report for a single trial."""

    trial_dir: str
    task_id: str
    agent: str
    source_format: str
    reward: float | None
    passed: bool | None
    exception_type: str | None
    infra_error: bool
    num_steps: int
    assistant_turns: int
    ended_with_tool_call: bool
    detectors: dict[str, DetectorResult]

    def to_dict(self) -> dict[str, Any]:
        return {
            "trial_dir": self.trial_dir,
            "task_id": self.task_id,
            "agent": self.agent,
            "source_format": self.source_format,
            "reward": self.reward,
            "passed": self.passed,
            "exception_type": self.exception_type,
            "infra_error": self.infra_error,
            "num_steps": self.num_steps,
            "assistant_turns": self.assistant_turns,
            "ended_with_tool_call": self.ended_with_tool_call,
            "detectors": {k: asdict(v) for k, v in self.detectors.items()},
        }


# ---------------------------------------------------------------------------
# Exit-code & command normalization helpers
# ---------------------------------------------------------------------------

_COOK_EXIT_RE = re.compile(r"(?:^|\n)exit_code:\s*(-?\d+)\b")
_FREEHAND_EXIT_RE = re.compile(r"\[exit\s+(-?\d+)(?:,\s*[\d.]+s)?\]\s*$")
_GENERIC_EXIT_RE = re.compile(
    r"(?:^|\n)(?:Exit code|exit status|return_?code|rc)\s*[:=]\s*(-?\d+)\b",
    re.IGNORECASE,
)
_HARD_ERROR_RE = re.compile(
    r"(?:Traceback \(most recent call last\):|"
    r"^\s*SyntaxError:|^\s*IndentationError:|"
    r"command not found|No such file or directory|Permission denied|"
    r"^fatal:|AssertionError\b)",
    re.IGNORECASE | re.MULTILINE,
)

_LEADING_CD_RE = re.compile(
    r"^(?:set\s+-[a-zA-Z]+\s*(?:&&|;)\s*)*cd\s+(?:\"[^\"]+\"|'[^']+'|\S+)\s*(?:&&|;)\s*"
)
_WHITESPACE_RE = re.compile(r"\s+")
_TOKEN_RE = re.compile(r"[A-Za-z0-9_./:-]+")


def parse_exit_code(output: str) -> tuple[int | None, bool]:
    """Extract `(exit_code, is_error)` from Cook, FreeHand, or generic tool output."""
    if not output:
        return None, False
    head = output[:512]
    m = _COOK_EXIT_RE.search(head)
    if m:
        code = int(m.group(1))
        return code, code != 0
    tail = output[-512:] if len(output) > 512 else output
    m = _FREEHAND_EXIT_RE.search(tail.strip())
    if m:
        code = int(m.group(1))
        return code, code != 0
    m = _GENERIC_EXIT_RE.search(head) or _GENERIC_EXIT_RE.search(tail)
    if m:
        code = int(m.group(1))
        return code, code != 0
    # Fallback only when explicit exit code is absent (bounded head+tail slice)
    sample = head if len(output) <= 1024 else (head + "\n" + tail)
    return None, bool(_HARD_ERROR_RE.search(sample))


def normalize_command(command: str) -> str:
    """Normalize a shell command for deterministic loop matching."""
    text = command.strip()
    if not text:
        return ""
    prev = None
    while text != prev:
        prev = text
        text = _LEADING_CD_RE.sub("", text).strip()
    text = _WHITESPACE_RE.sub(" ", text).rstrip(";").strip()
    return text


def command_token_similarity(cmd_a: str, cmd_b: str) -> float:
    """Compute token-level Jaccard similarity between two normalized commands."""
    if not cmd_a or not cmd_b:
        return 0.0
    if cmd_a == cmd_b:
        return 1.0
    toks_a = set(_TOKEN_RE.findall(cmd_a))
    toks_b = set(_TOKEN_RE.findall(cmd_b))
    if not toks_a or not toks_b:
        return 0.0
    return len(toks_a & toks_b) / len(toks_a | toks_b)


def _error_signature(output: str) -> str:
    """Extract a compact normalized error tail for near-identical loop checks."""
    tail_chunk = output[-1500:] if len(output) > 1500 else output
    lines = [ln.strip() for ln in tail_chunk.splitlines() if ln.strip()]
    filtered = [
        ln
        for ln in lines
        if not ln.startswith("exit_code:")
        and not ln.startswith("[exit ")
        and not ln.startswith("[remaining:")
    ]
    if not filtered:
        return ""
    tail = " | ".join(filtered[-2:])[:180]
    return re.sub(r"0x[0-9a-fA-F]+", "0xADDR", tail)


# ---------------------------------------------------------------------------
# Command semantic classification (mutation / inspection / verification / cleanup)
# ---------------------------------------------------------------------------

_HEREDOC_HEADER_RE = re.compile(r"<<-?\s*['\"]?([A-Za-z_][A-Za-z0-9_]*)['\"]?")
_QUOTED_STRING_RE = re.compile(r"'[^'\n]*'|\"(?:[^\"\\\n]|\\.)*\"")
_SHELL_SEG_SPLIT_RE = re.compile(r"\s*(?:&&|\|\||;|\n)\s*")

# API mutating verbs (AutomationBench `ab-tool`, curl, python requests/http)
_API_MUTATION_RE = re.compile(
    r"\bab-tool\s+fetch\s+(?:POST|PUT|PATCH|DELETE)\b|"
    r"\bcurl\b[^|;\n]{0,300}?(?:-X\s*(?:POST|PUT|PATCH|DELETE)\b|--request\s+(?:POST|PUT|PATCH|DELETE)\b)|"
    r"\brequests\.(?:post|put|patch|delete)\s*\(|"
    r"\bmethod\s*=\s*['\"](?:POST|PUT|PATCH|DELETE)['\"]",
    re.IGNORECASE,
)

# API read-back verbs
_API_READ_RE = re.compile(
    r"\bab-tool\s+fetch\s+GET\b|"
    r"\brequests\.get\s*\(|"
    r"\bSELECT\b[^;\n]{1,160}\bFROM\b",
    re.IGNORECASE,
)
_CURL_GET_RE = re.compile(r"\bcurl\b", re.IGNORECASE)

# Shell-only redirection (applied ONLY on heredoc- & quote-stripped shell headers)
_SHELL_REDIRECT_RE = re.compile(
    r"(?:^|[\s;|&])(?:[12]?>>?|&>)\s*([^\s;&|<>()'\"`]+)"
)
_TEE_WRITE_RE = re.compile(r"\btee\s+(?:-a\s+)?([^\s;&|]+)")
_SHELL_MUTATE_NO_RM_RE = re.compile(
    r"\bsed\s+-[a-zA-Z]*i|"
    r"\b(?:mv|cp|install|patch|chmod|chown|mkdir|touch|ln|truncate)\s+|"
    r"\bgit\s+(?:add|commit|apply|checkout|mv|rm|reset|merge|rebase|cherry-pick|revert)\b|"
    r"\b(?:INSERT\s+INTO|UPDATE\s+\S+\s+SET|DELETE\s+FROM|CREATE\s+TABLE|ALTER\s+TABLE|DROP\s+TABLE)\b",
    re.IGNORECASE,
)
_PY_WRITE_RE = re.compile(
    r"\.save\s*\(|"
    r"\.to_(?:csv|excel|json|parquet|feather|pickle|html|markdown|sql)\s*\(|"
    r"\.write_(?:text|bytes)\s*\(|"
    r"\bjson\.dump\s*\(|"
    r"\byaml\.(?:safe_)?dump\s*\(|"
    r"\bopen\s*\([^)\n]{1,160},\s*['\"][wax+][^'\"]*['\"]|"
    r"\bshutil\.(?:copy|copy2|copyfile|move|rmtree)\s*\(|"
    r"\bos\.(?:replace|rename|remove|unlink)\s*\(|"
    r"\bnp\.save[z]?\s*\(|"
    r"\btorch\.save\s*\(|"
    r"\bpickle\.dump\s*\(|"
    r"\bcv2\.imwrite\s*\(|"
    r"\bplt\.savefig\s*\(",
)
_TEMP_ONLY_PY_TEST_RE = re.compile(r"\btempfile\b|\bTemporaryDirectory\b|\bNamedTemporaryFile\b")
_BUILD_MUTATE_RE = re.compile(
    r"\b(?:gcc|g\+\+|clang|clang\+\+|rustc|javac|cython)\b[^\n]{0,200}-o\s+\S+|"
    r"\b(?:make|cmake|ninja|cargo\s+build|pip\s+install|npm\s+install|apt-get\s+install)\b"
)

# Schema / workspace inspection indicators
_INSPECTION_RE = re.compile(
    r"(?:^|[;&|\n]\s*)(?:ls|ll|find|tree|stat|file|wc|head|tail|cat|nl|less|more|"
    r"grep|egrep|fgrep|rg|awk|cut|sort|uniq|jq|yq|xxd|hexdump|strings|readlink|du|df|pwd|env|printenv)\b|"
    r"\bsed\s+-n\b|"
    r"\bab-tool\s+(?:search|time|--help|-h|help|list|info|schema|fetch\s+GET)\b|"
    r"\bgit\s+(?:status|log|show|diff|branch|ls-files)\b|"
    r"\bsqlite3\b[^\n]{0,120}\.(?:schema|tables)|\bPRAGMA\s+table_info\b|\bSELECT\b[^;\n]{1,160}\bFROM\b|"
    r"\b(?:load_workbook|read_csv|read_excel|read_json|read_parquet|json\.load|yaml\.safe_load|csv\.(?:Dict)?Reader)\b|"
    r"\bopen\s*\([^)\n]{1,160}(?:,\s*['\"]r['\"])?\)|"
    r"--help\b|\binspect\b|\bdir\s*\(",
    re.IGNORECASE,
)

# Verification / test / assertion indicators
_STRONG_VERIFY_RE = re.compile(
    r"\b(?:pytest|py\.test|unittest|nosetests|cargo\s+test|cargo\s+check|"
    r"npm\s+(?:run\s+)?test|yarn\s+test|pnpm\s+test|go\s+test|ctest|vitest|jest|mocha|rspec|"
    r"make\s+(?:test|check)|tox|mypy|ruff\s+check|flake8|eslint|tsc\s+--noEmit|compileall|"
    r"diff\s+|cmp\s+|sha256sum|md5sum|cksum|verify|validate|assert(?:Equal|True|False|In|AlmostEqual)?\b)",
    re.IGNORECASE,
)
_ASSERT_STMT_RE = re.compile(r"(?:^|[;\n\s])assert\s+", re.MULTILINE)
_URL_HOST_RE = re.compile(r"https?://([^/\s'\"?]+)")
_PATH_TOKEN_RE = re.compile(
    r"(?:/[A-Za-z0-9._+-]+(?:/[A-Za-z0-9._+-]+)*|"
    r"\b[A-Za-z0-9._-]+\.(?:py|rs|js|ts|tsx|json|jsonl|csv|tsv|xlsx|xls|yaml|yml|toml|md|txt|sql|db|sqlite|sh|c|cpp|h|hpp|java|go|vcf|fa|fasta|bed|bam|out|log|xml|html|png|pdf|pt|pkl|npz|npy)\b)"
)


@dataclass(frozen=True)
class CommandProfile:
    """Semantic classification of a single shell command."""

    is_pure_cleanup: bool
    is_mutation: bool
    is_api_mutation: bool
    is_file_mutation: bool
    is_inspection: bool
    is_api_read: bool
    is_strong_verification: bool
    mutated_paths: tuple[str, ...]
    api_hosts: tuple[str, ...]


def _is_scratch_path(target: str) -> bool:
    clean = target.strip("\"'")
    if not clean:
        return True
    if clean in ("/dev/null", "/tmp", "/var/tmp", "__pycache__", ".pytest_cache"):
        return True
    if (
        clean.startswith("/tmp/")
        or clean.startswith("/var/tmp/")
        or clean.startswith("$TMPDIR/")
        or clean.startswith("${TMPDIR}/")
        or clean.startswith("&")
    ):
        return True
    if clean.endswith("/__pycache__") or clean.endswith("/.pytest_cache") or clean.endswith(".tmp"):
        return True
    return False


def _strip_heredoc_bodies(command: str) -> str:
    """Strip heredoc body lines so shell regexes only see the shell invocation lines."""
    if "<<" not in command:
        return command
    lines = command.splitlines()
    out: list[str] = []
    i = 0
    while i < len(lines):
        line = lines[i]
        out.append(line)
        m = _HEREDOC_HEADER_RE.search(line)
        if m:
            delim = m.group(1)
            i += 1
            while i < len(lines) and lines[i].strip() != delim:
                i += 1
            # Skip closing delimiter line too
        i += 1
    return "\n".join(out)


def _strip_shell_quotes(shell_header: str) -> str:
    """Replace quoted literals on shell command lines so inline Python `a > b` isn't mistaken for `>`."""
    return _QUOTED_STRING_RE.sub(" '' ", shell_header)


def _extract_write_targets(shell_header_unquoted: str) -> list[str]:
    targets: list[str] = []
    for m in _SHELL_REDIRECT_RE.finditer(shell_header_unquoted):
        t = m.group(1).strip("\"'")
        # Ignore numeric fd targets or empty/scratch paths
        if t and not t.isdigit() and not _is_scratch_path(t):
            targets.append(t)
    for m in _TEE_WRITE_RE.finditer(shell_header_unquoted):
        t = m.group(1).strip("\"'")
        if t and not _is_scratch_path(t):
            targets.append(t)
    return targets


def _analyze_rm_segments(shell_header: str) -> tuple[bool, bool, list[str]]:
    """Inspect `rm` commands cleanly via token parsing.

    Returns `(has_scratch_rm, has_non_scratch_rm, non_scratch_targets)`.
    """
    has_scratch_rm = False
    has_non_scratch_rm = False
    non_scratch_targets: list[str] = []

    for seg in _SHELL_SEG_SPLIT_RE.split(shell_header):
        seg = seg.strip()
        if not seg:
            continue
        # Only consider the leading command before any pipe
        lead = seg.split("|", 1)[0].strip()
        if not (lead == "rm" or lead.startswith("rm ")):
            continue
        try:
            tokens = shlex.split(lead)
        except ValueError:
            tokens = lead.split()
        if not tokens or tokens[0] != "rm":
            continue
        targets: list[str] = []
        skip_next = False
        for tok in tokens[1:]:
            if skip_next:
                skip_next = False
                continue
            if tok in ("2>/dev/null", ">/dev/null", "2>&1"):
                continue
            if tok.startswith(">") or tok.startswith("2>"):
                continue
            if tok == "--":
                continue
            if tok.startswith("-"):
                continue
            targets.append(tok)
        for tgt in targets:
            if _is_scratch_path(tgt):
                has_scratch_rm = True
            else:
                has_non_scratch_rm = True
                non_scratch_targets.append(tgt)
    return has_scratch_rm, has_non_scratch_rm, non_scratch_targets


def _is_harmless_cleanup_segment(seg: str) -> bool:
    """True when a command segment is scratch-only `rm` or trivial post-cleanup directory listing."""
    lead = seg.split("|", 1)[0].strip()
    if not lead:
        return True
    try:
        tokens = shlex.split(lead)
    except ValueError:
        tokens = lead.split()
    if not tokens:
        return True
    exe = tokens[0].lower()
    if exe in ("cd", "pwd", "true", "echo"):
        return True
    if exe == "ls":
        return True
    if exe == "rm":
        targets = [
            t
            for t in tokens[1:]
            if not t.startswith("-") and not t.startswith(">") and not t.startswith("2>")
        ]
        return bool(targets) and all(_is_scratch_path(t) for t in targets)
    return False


def classify_command(command: str) -> CommandProfile:
    """Deterministically classify a shell command's mutation/inspection/verification role."""
    cmd = command.strip()
    if not cmd:
        return CommandProfile(False, False, False, False, False, False, False, (), ())

    shell_header = _strip_heredoc_bodies(cmd)
    shell_unquoted = _strip_shell_quotes(shell_header)

    has_scratch_rm, has_non_scratch_rm, rm_targets = _analyze_rm_segments(shell_header)

    segs = [s.strip() for s in _SHELL_SEG_SPLIT_RE.split(shell_header) if s.strip()]
    is_pure_cleanup = (
        has_scratch_rm
        and not has_non_scratch_rm
        and "<<" not in cmd
        and bool(segs)
        and all(_is_harmless_cleanup_segment(s) for s in segs)
    )

    api_hosts = tuple(sorted({m.group(1).lower() for m in _URL_HOST_RE.finditer(cmd[:8000])}))
    is_api_mutation = bool(_API_MUTATION_RE.search(cmd))
    is_api_read = bool(_API_READ_RE.search(cmd)) or (
        bool(_CURL_GET_RE.search(shell_header)) and not is_api_mutation
    )

    write_targets = _extract_write_targets(shell_unquoted)
    has_shell_mutate = bool(_SHELL_MUTATE_NO_RM_RE.search(shell_unquoted)) or has_non_scratch_rm
    has_build = bool(_BUILD_MUTATE_RE.search(shell_header))

    is_strong_verification = (not is_pure_cleanup) and bool(
        _STRONG_VERIFY_RE.search(cmd) or _ASSERT_STMT_RE.search(cmd)
    )

    has_py_write = bool(_PY_WRITE_RE.search(cmd))
    # Do not misclassify an isolated tempfile verification harness as a deliverable mutation
    if (
        has_py_write
        and is_strong_verification
        and _TEMP_ONLY_PY_TEST_RE.search(cmd)
        and not write_targets
        and not has_shell_mutate
    ):
        has_py_write = False

    is_file_mutation = (not is_pure_cleanup) and (
        bool(write_targets) or has_shell_mutate or has_py_write or has_build
    )
    is_mutation = is_api_mutation or is_file_mutation
    is_inspection = (not is_pure_cleanup) and bool(_INSPECTION_RE.search(cmd) or is_api_read)

    mutated_paths: list[str] = list(write_targets) + list(rm_targets)
    if is_file_mutation and not mutated_paths:
        for p in _PATH_TOKEN_RE.findall(cmd[:4000]):
            if not _is_scratch_path(p):
                mutated_paths.append(p)
    seen_p: set[str] = set()
    uniq_paths: list[str] = []
    for p in mutated_paths:
        if p not in seen_p:
            seen_p.add(p)
            uniq_paths.append(p)

    return CommandProfile(
        is_pure_cleanup=is_pure_cleanup,
        is_mutation=is_mutation,
        is_api_mutation=is_api_mutation,
        is_file_mutation=is_file_mutation,
        is_inspection=is_inspection,
        is_api_read=is_api_read,
        is_strong_verification=is_strong_verification,
        mutated_paths=tuple(uniq_paths[:16]),
        api_hosts=api_hosts,
    )


# ---------------------------------------------------------------------------
# Trajectory parsers (Cook, FreeHand, Harbor ATIF, events.jsonl, cook.txt)
# ---------------------------------------------------------------------------


def _extract_cmd_from_tool_call(tc: dict[str, Any]) -> tuple[str, str, str | None]:
    """Return `(tool_name, command_text, tool_call_id)` from diverse tool-call schemas."""
    tc_id = tc.get("id") or tc.get("tool_call_id")
    fn = tc.get("function")
    if isinstance(fn, dict):
        name = str(fn.get("name") or "").strip()
        raw_args = fn.get("arguments")
    else:
        name = str(tc.get("name") or tc.get("function_name") or "").strip()
        raw_args = tc.get("arguments") if "arguments" in tc else tc.get("input")

    args: Any = raw_args
    if isinstance(raw_args, str):
        try:
            args = json.loads(raw_args)
        except Exception:
            args = {"command": raw_args}

    command = ""
    if isinstance(args, dict):
        for key in ("command", "cmd", "script", "bash", "code"):
            val = args.get(key)
            if isinstance(val, str) and val.strip():
                command = val
                break
        if not command and name.lower() not in SHELL_TOOL_NAMES:
            command = json.dumps(args, sort_keys=True)
    elif isinstance(args, str):
        command = args
    return name or "unknown", command, str(tc_id) if tc_id is not None else None


def _content_to_text(content: Any) -> str:
    if content is None:
        return ""
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts: list[str] = []
        for blk in content:
            if isinstance(blk, str):
                parts.append(blk)
            elif isinstance(blk, dict):
                if isinstance(blk.get("text"), str):
                    parts.append(blk["text"])
                elif isinstance(blk.get("content"), str):
                    parts.append(blk["content"])
        return "\n".join(parts)
    if isinstance(content, dict):
        return json.dumps(content, sort_keys=True)
    return str(content)


def _parse_openai_messages(
    messages: list[dict[str, Any]],
) -> tuple[list[ToolStep], int, str, bool]:
    """Parse OpenAI-style chat messages (Cook `api-*.json` and FreeHand `transcript.json`)."""
    steps: list[ToolStep] = []
    pending_by_id: dict[str, int] = {}
    pending_queue: list[int] = []
    assistant_turns = 0
    final_text = ""
    last_assistant_had_tools = False
    staged: list[dict[str, Any]] = []

    for msg in messages:
        if not isinstance(msg, dict):
            continue
        role = str(msg.get("role") or "").lower()
        if role == "assistant":
            assistant_turns += 1
            text = _content_to_text(msg.get("content")).strip()
            tcs = msg.get("tool_calls") or []
            if isinstance(tcs, list) and tcs:
                last_assistant_had_tools = True
                for tc in tcs:
                    if not isinstance(tc, dict):
                        continue
                    name, cmd, tc_id = _extract_cmd_from_tool_call(tc)
                    idx = len(staged)
                    staged.append(
                        {
                            "turn_index": assistant_turns - 1,
                            "step_index": idx,
                            "tool_name": name,
                            "command": cmd,
                            "output": "",
                            "exit_code": None,
                            "is_error": False,
                        }
                    )
                    if tc_id:
                        pending_by_id[tc_id] = idx
                    pending_queue.append(idx)
            else:
                last_assistant_had_tools = False
                if text:
                    final_text = text
        elif role == "tool":
            out = _content_to_text(msg.get("content"))
            tc_id = msg.get("tool_call_id")
            target_idx: int | None = None
            if tc_id is not None and str(tc_id) in pending_by_id:
                target_idx = pending_by_id.pop(str(tc_id))
                if target_idx in pending_queue:
                    pending_queue.remove(target_idx)
            elif pending_queue:
                target_idx = pending_queue.pop(0)
            if target_idx is not None:
                code, is_err = parse_exit_code(out)
                if msg.get("exit_code") is not None:
                    try:
                        code = int(msg["exit_code"])
                        is_err = code != 0
                    except Exception:
                        pass
                staged[target_idx]["output"] = out
                staged[target_idx]["exit_code"] = code
                staged[target_idx]["is_error"] = is_err

    for item in staged:
        steps.append(
            ToolStep(
                turn_index=item["turn_index"],
                step_index=item["step_index"],
                tool_name=item["tool_name"],
                command=item["command"],
                normalized_command=normalize_command(item["command"]),
                output=item["output"],
                exit_code=item["exit_code"],
                is_error=item["is_error"],
            )
        )
    return steps, assistant_turns, final_text, last_assistant_had_tools


def _parse_atif_steps(raw_steps: list[dict[str, Any]]) -> tuple[list[ToolStep], int, str, bool]:
    """Parse Harbor ATIF `trajectory.json` (`{"steps": [...]}`) trajectories."""
    steps: list[ToolStep] = []
    assistant_turns = 0
    final_text = ""
    last_had_tools = False

    for st in raw_steps:
        if not isinstance(st, dict):
            continue
        source = str(st.get("source") or st.get("role") or "").lower()
        if source not in ("agent", "assistant", ""):
            continue
        assistant_turns += 1
        msg = _content_to_text(st.get("message") or st.get("content")).strip()
        tcs = st.get("tool_calls") or []
        obs = st.get("observation") or {}
        obs_results = obs.get("results") if isinstance(obs, dict) else []
        obs_by_id: dict[str, str] = {}
        if isinstance(obs_results, list):
            for r in obs_results:
                if isinstance(r, dict):
                    rid = r.get("source_call_id") or r.get("tool_call_id")
                    if rid:
                        obs_by_id[str(rid)] = _content_to_text(r.get("content") or r.get("output"))

        if isinstance(tcs, list) and tcs:
            last_had_tools = True
            for i, tc in enumerate(tcs):
                if not isinstance(tc, dict):
                    continue
                name, cmd, tc_id = _extract_cmd_from_tool_call(tc)
                out = ""
                if tc_id and tc_id in obs_by_id:
                    out = obs_by_id[tc_id]
                elif isinstance(obs_results, list) and i < len(obs_results):
                    r = obs_results[i]
                    out = _content_to_text(r.get("content") or r.get("output")) if isinstance(r, dict) else str(r)
                elif isinstance(obs, str):
                    out = obs
                code, is_err = parse_exit_code(out)
                steps.append(
                    ToolStep(
                        turn_index=assistant_turns - 1,
                        step_index=len(steps),
                        tool_name=name,
                        command=cmd,
                        normalized_command=normalize_command(cmd),
                        output=out,
                        exit_code=code,
                        is_error=is_err,
                    )
                )
        else:
            last_had_tools = False
            if msg:
                final_text = msg

    return steps, assistant_turns, final_text, last_had_tools


def _parse_events_jsonl(path: Path) -> tuple[list[ToolStep], int, str, bool]:
    """Parse line-delimited `events.jsonl` or `llm_calls.jsonl` logs."""
    records: list[dict[str, Any]] = []
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            obj = json.loads(line)
        except Exception:
            continue
        if isinstance(obj, dict):
            records.append(obj)

    if records and any(r.get("role") in ("assistant", "tool", "user") for r in records):
        return _parse_openai_messages(records)

    steps: list[ToolStep] = []
    assistant_turns = 0
    final_text = ""
    last_had_tools = False
    for rec in records:
        ev_type = str(rec.get("type") or rec.get("event") or "").lower()
        cmd = rec.get("command") or rec.get("cmd")
        if cmd is not None or "tool" in ev_type:
            assistant_turns += 1
            last_had_tools = True
            tool_name = str(rec.get("tool") or rec.get("tool_name") or "bash")
            cmd_str = str(cmd or "")
            out = _content_to_text(rec.get("output") or rec.get("observation") or rec.get("stdout") or "")
            if rec.get("stderr"):
                out = f"{out}\nstderr:\n{rec['stderr']}".strip()
            if rec.get("exit_code") is not None:
                code: int | None = int(rec["exit_code"])
                is_err = code != 0
            else:
                code, is_err = parse_exit_code(out)
            steps.append(
                ToolStep(
                    turn_index=assistant_turns - 1,
                    step_index=len(steps),
                    tool_name=tool_name,
                    command=cmd_str,
                    normalized_command=normalize_command(cmd_str),
                    output=out,
                    exit_code=code,
                    is_error=is_err,
                )
            )
        elif ev_type in ("assistant", "final", "response", "finish") or rec.get("response"):
            assistant_turns += 1
            last_had_tools = False
            final_text = _content_to_text(rec.get("response") or rec.get("content") or rec.get("text")).strip()

    return steps, assistant_turns, final_text, last_had_tools


def _parse_cook_txt(path: Path) -> tuple[list[ToolStep], int, str, bool]:
    """Fallback parser for plain-text `cook.txt` transcripts."""
    text = path.read_text(encoding="utf-8", errors="replace")
    steps: list[ToolStep] = []
    cmd_re = re.compile(r"^(?:\$\s+|bash>\s+|CMD:\s+)(.+)$", re.MULTILINE)
    matches = list(cmd_re.finditer(text))
    for i, m in enumerate(matches):
        cmd = m.group(1).strip()
        start = m.end()
        end = matches[i + 1].start() if i + 1 < len(matches) else len(text)
        out = text[start:end].strip()
        code, is_err = parse_exit_code(out)
        steps.append(
            ToolStep(
                turn_index=i,
                step_index=i,
                tool_name="bash",
                command=cmd,
                normalized_command=normalize_command(cmd),
                output=out,
                exit_code=code,
                is_error=is_err,
            )
        )
    final_text = text[matches[-1].end() :].strip() if matches else text.strip()
    return steps, len(steps) + (1 if final_text else 0), final_text, False


def _resolve_trial_dir(path: Path) -> tuple[Path, str, str]:
    """Resolve a job wrapper or trial dir into `(trial_dir, inferred_task_id, inferred_agent)`."""
    inferred_task = path.name
    inferred_agent = "unknown"

    if "__" in path.name:
        left, right = path.name.rsplit("__", 1)
        if right.lower() in ("cook", "freehand", "openclaw", "codex", "claude", "pi", "miniswe", "agent"):
            inferred_task = left
            inferred_agent = right.lower()

    if not (path / "agent").is_dir() and not (path / "trajectory.json").is_file():
        sub_trials = sorted(
            d
            for d in path.iterdir()
            if d.is_dir()
            and ((d / "result.json").is_file() or (d / "agent").is_dir() or (d / "verifier").is_dir())
        )
        if len(sub_trials) == 1:
            return sub_trials[0], inferred_task, inferred_agent

    return path, inferred_task, inferred_agent


def _load_trial_metadata(
    trial_dir: Path,
    inferred_task: str,
    inferred_agent: str,
) -> tuple[str, str, float | None, bool | None, str | None]:
    """Read `result.json` and verifier reward files cleanly."""
    task_id = inferred_task
    agent = inferred_agent
    reward: float | None = None
    exception_type: str | None = None

    res_path = trial_dir / "result.json"
    if res_path.is_file():
        try:
            res = json.loads(res_path.read_text(encoding="utf-8"))
            if isinstance(res, dict):
                if res.get("task_name"):
                    task_id = str(res["task_name"])
                ag_info = res.get("agent_info")
                if isinstance(ag_info, dict) and ag_info.get("name"):
                    agent = str(ag_info["name"]).lower()
                vr = res.get("verifier_result")
                if isinstance(vr, dict):
                    rewards = vr.get("rewards")
                    if isinstance(rewards, dict) and rewards.get("reward") is not None:
                        reward = float(rewards["reward"])
                exc = res.get("exception_info")
                if isinstance(exc, dict) and exc.get("exception_type"):
                    exception_type = str(exc["exception_type"])
        except Exception:
            pass

    if reward is None:
        r_txt = trial_dir / "verifier" / "reward.txt"
        if r_txt.is_file():
            try:
                reward = float(r_txt.read_text(encoding="utf-8").strip())
            except Exception:
                pass
    if reward is None:
        r_json = trial_dir / "verifier" / "reward.json"
        if r_json.is_file():
            try:
                rj = json.loads(r_json.read_text(encoding="utf-8"))
                if isinstance(rj, dict) and rj.get("reward") is not None:
                    reward = float(rj["reward"])
            except Exception:
                pass

    passed: bool | None = (reward >= 1.0) if reward is not None else None
    return task_id, agent, reward, passed, exception_type


def load_trajectory(trial_or_job_path: Path | str) -> NormalizedTrajectory:
    """Load and normalize a Cook, FreeHand, or Harbor trial directory (or direct file)."""
    raw_path = Path(trial_or_job_path)
    if raw_path.is_file():
        trial_dir = raw_path.parent
        task_id, agent, reward, passed, exc_type = _load_trial_metadata(trial_dir, raw_path.stem, "unknown")
        steps, turns, final_text, ended_tool, fmt = _parse_single_file(raw_path)
        return NormalizedTrajectory(
            trial_dir=str(raw_path),
            task_id=task_id,
            agent=agent,
            source_format=fmt,
            reward=reward,
            passed=passed,
            exception_type=exc_type,
            steps=tuple(steps),
            assistant_turns=turns,
            final_assistant_text=final_text,
            ended_with_tool_call=ended_tool,
        )

    trial_dir, inf_task, inf_agent = _resolve_trial_dir(raw_path)
    task_id, agent, reward, passed, exc_type = _load_trial_metadata(trial_dir, inf_task, inf_agent)

    # 1. Cook sessions: agent/sessions/api-*.json
    sess_dir = trial_dir / "agent" / "sessions"
    if sess_dir.is_dir():
        api_files = sorted(sess_dir.glob("api-*.json"))
        if api_files:
            all_msgs: list[dict[str, Any]] = []
            for af in api_files:
                try:
                    data = json.loads(af.read_text(encoding="utf-8"))
                except Exception:
                    continue
                if isinstance(data, dict) and isinstance(data.get("messages"), list):
                    all_msgs.extend(data["messages"])
                elif isinstance(data, list):
                    all_msgs.extend(data)
            steps, turns, final_text, ended_tool = _parse_openai_messages(all_msgs)
            return NormalizedTrajectory(
                trial_dir=str(trial_dir),
                task_id=task_id,
                agent=agent if agent != "unknown" else "cook",
                source_format="cook_session",
                reward=reward,
                passed=passed,
                exception_type=exc_type,
                steps=tuple(steps),
                assistant_turns=turns,
                final_assistant_text=final_text,
                ended_with_tool_call=ended_tool,
            )

    # 2. FreeHand transcript: agent/harness/transcript.json
    fh_path = trial_dir / "agent" / "harness" / "transcript.json"
    if fh_path.is_file():
        data = json.loads(fh_path.read_text(encoding="utf-8"))
        items = data.get("items", []) if isinstance(data, dict) else (data if isinstance(data, list) else [])
        steps, turns, final_text, ended_tool = _parse_openai_messages(items)
        return NormalizedTrajectory(
            trial_dir=str(trial_dir),
            task_id=task_id,
            agent=agent if agent != "unknown" else "freehand",
            source_format="freehand_transcript",
            reward=reward,
            passed=passed,
            exception_type=exc_type,
            steps=tuple(steps),
            assistant_turns=turns,
            final_assistant_text=final_text,
            ended_with_tool_call=ended_tool,
        )

    # 3. Harbor / Harness-Zero trajectory.json
    for cand in (trial_dir / "agent" / "trajectory.json", trial_dir / "trajectory.json"):
        if cand.is_file():
            steps, turns, final_text, ended_tool, fmt = _parse_single_file(cand)
            return NormalizedTrajectory(
                trial_dir=str(trial_dir),
                task_id=task_id,
                agent=agent,
                source_format=fmt,
                reward=reward,
                passed=passed,
                exception_type=exc_type,
                steps=tuple(steps),
                assistant_turns=turns,
                final_assistant_text=final_text,
                ended_with_tool_call=ended_tool,
            )

    # 4. events.jsonl / llm_calls.jsonl
    for cand in (
        trial_dir / "agent" / "events.jsonl",
        trial_dir / "events.jsonl",
        trial_dir / "agent" / "llm_calls.jsonl",
        trial_dir / "llm_calls.jsonl",
    ):
        if cand.is_file():
            steps, turns, final_text, ended_tool = _parse_events_jsonl(cand)
            return NormalizedTrajectory(
                trial_dir=str(trial_dir),
                task_id=task_id,
                agent=agent,
                source_format="events_jsonl",
                reward=reward,
                passed=passed,
                exception_type=exc_type,
                steps=tuple(steps),
                assistant_turns=turns,
                final_assistant_text=final_text,
                ended_with_tool_call=ended_tool,
            )

    # 5. cook.txt fallback
    for cand in (trial_dir / "agent" / "cook.txt", trial_dir / "cook.txt"):
        if cand.is_file():
            steps, turns, final_text, ended_tool = _parse_cook_txt(cand)
            return NormalizedTrajectory(
                trial_dir=str(trial_dir),
                task_id=task_id,
                agent=agent if agent != "unknown" else "cook",
                source_format="cook_txt",
                reward=reward,
                passed=passed,
                exception_type=exc_type,
                steps=tuple(steps),
                assistant_turns=turns,
                final_assistant_text=final_text,
                ended_with_tool_call=ended_tool,
            )

    return NormalizedTrajectory(
        trial_dir=str(trial_dir),
        task_id=task_id,
        agent=agent,
        source_format="missing",
        reward=reward,
        passed=passed,
        exception_type=exc_type,
        steps=(),
        assistant_turns=0,
        final_assistant_text="",
        ended_with_tool_call=False,
    )


def _parse_single_file(path: Path) -> tuple[list[ToolStep], int, str, bool, str]:
    suffix = path.suffix.lower()
    if suffix == ".jsonl":
        steps, turns, text, ended = _parse_events_jsonl(path)
        return steps, turns, text, ended, "events_jsonl"
    if suffix == ".txt":
        steps, turns, text, ended = _parse_cook_txt(path)
        return steps, turns, text, ended, "cook_txt"

    data = json.loads(path.read_text(encoding="utf-8"))
    if isinstance(data, dict):
        if isinstance(data.get("steps"), list):
            steps, turns, text, ended = _parse_atif_steps(data["steps"])
            return steps, turns, text, ended, "harbor_trajectory"
        if isinstance(data.get("items"), list):
            steps, turns, text, ended = _parse_openai_messages(data["items"])
            return steps, turns, text, ended, "freehand_transcript"
        if isinstance(data.get("messages"), list):
            steps, turns, text, ended = _parse_openai_messages(data["messages"])
            return steps, turns, text, ended, "cook_session"
    elif isinstance(data, list):
        if data and isinstance(data[0], dict) and "role" in data[0]:
            steps, turns, text, ended = _parse_openai_messages(data)
            return steps, turns, text, ended, "messages_list"
        steps, turns, text, ended = _parse_atif_steps(data)
        return steps, turns, text, ended, "harbor_trajectory"
    return [], 0, "", False, "unknown"


# ---------------------------------------------------------------------------
# Six deterministic behavioral pattern detectors (Harness-Zero §4.5 & App. G)
# ---------------------------------------------------------------------------


def _shell_steps(traj: NormalizedTrajectory) -> list[ToolStep]:
    return [s for s in traj.steps if s.tool_name.lower() in SHELL_TOOL_NAMES and s.normalized_command]


def detect_repeated_cmd_loops(
    traj: NormalizedTrajectory,
    shell: list[ToolStep] | None = None,
) -> tuple[DetectorResult, DetectorResult]:
    """Detect repeated identical or near-identical failing bash commands (>=3x and >=5x)."""
    shell = _shell_steps(traj) if shell is None else shell
    if not shell:
        empty_ev = {"total_shell_steps": 0, "max_failing_repeats": 0, "max_near_failing_streak": 0}
        return (
            DetectorResult("repeated_cmd_loop_ge3", False, False, 0.0, empty_ev),
            DetectorResult("repeated_cmd_loop_ge5", False, False, 0.0, empty_ev),
        )

    failing_counts: Counter[str] = Counter()
    any_counts: Counter[str] = Counter()
    for step in shell:
        any_counts[step.normalized_command] += 1
        if step.is_error:
            failing_counts[step.normalized_command] += 1

    max_near_streak = 0
    best_near_cmd = ""
    cur_streak = 0
    prev_cmd = ""
    prev_sig = ""
    for step in shell:
        if not step.is_error:
            cur_streak = 0
            prev_cmd = ""
            prev_sig = ""
            continue
        sig = _error_signature(step.output)
        if prev_cmd and (
            step.normalized_command == prev_cmd
            or (
                command_token_similarity(step.normalized_command, prev_cmd) >= 0.80
                and (not sig or not prev_sig or sig == prev_sig)
            )
        ):
            cur_streak += 1
        else:
            cur_streak = 1
        prev_cmd = step.normalized_command
        prev_sig = sig
        if cur_streak > max_near_streak:
            max_near_streak = cur_streak
            best_near_cmd = step.normalized_command

    max_consec_same_cmd = 0
    cur_consec = 0
    last_cmd = ""
    for step in shell:
        if step.normalized_command == last_cmd:
            cur_consec += 1
        else:
            cur_consec = 1
            last_cmd = step.normalized_command
        if cur_consec > max_consec_same_cmd:
            max_consec_same_cmd = cur_consec

    top_fail_cmd, max_fail_count = failing_counts.most_common(1)[0] if failing_counts else ("", 0)
    top_any_cmd, max_any_count = any_counts.most_common(1)[0] if any_counts else ("", 0)

    effective_max = max(max_fail_count, max_near_streak)
    evidence = {
        "total_shell_steps": len(shell),
        "total_failing_steps": sum(1 for s in shell if s.is_error),
        "max_identical_failing_count": max_fail_count,
        "max_near_failing_streak": max_near_streak,
        "max_identical_any_count": max_any_count,
        "max_consecutive_identical_any": max_consec_same_cmd,
        "top_failing_cmd": (top_fail_cmd or best_near_cmd)[:160],
        "top_any_cmd": top_any_cmd[:160],
    }

    return (
        DetectorResult("repeated_cmd_loop_ge3", True, effective_max >= 3, float(effective_max), evidence),
        DetectorResult("repeated_cmd_loop_ge5", True, effective_max >= 5, float(effective_max), evidence),
    )


def detect_verified_before_finish(
    traj: NormalizedTrajectory,
    shell: list[ToolStep] | None = None,
    profiles: list[CommandProfile] | None = None,
) -> DetectorResult:
    """Check whether the final turn was preceded by a passing verification/read-back step."""
    shell = _shell_steps(traj) if shell is None else shell
    if not shell:
        return DetectorResult("verified_before_finish", False, False, 0.0, {"reason": "no_shell_steps"})
    profiles = [classify_command(s.command) for s in shell] if profiles is None else profiles
    mutation_indices = [i for i, p in enumerate(profiles) if p.is_mutation]

    if mutation_indices:
        last_mut_idx = mutation_indices[-1]
        post_steps = [
            (i, shell[i], profiles[i])
            for i in range(last_mut_idx + 1, len(shell))
            if not profiles[i].is_pure_cleanup
        ]
        passing_checks = [
            (i, st, pr)
            for i, st, pr in post_steps
            if not st.is_error and (pr.is_strong_verification or pr.is_inspection or pr.is_api_read)
        ]
        if not passing_checks:
            passing_checks = [
                (i, st, pr)
                for i, st, pr in post_steps
                if not st.is_error and not pr.is_mutation
            ]
        last_non_cleanup = post_steps[-1] if post_steps else None
        last_check_failed = bool(last_non_cleanup and last_non_cleanup[1].is_error)
        verified = bool(passing_checks) and not last_check_failed and not traj.ended_with_tool_call
        return DetectorResult(
            "verified_before_finish",
            True,
            verified,
            1.0 if verified else 0.0,
            {
                "last_mutation_step": last_mut_idx,
                "post_mutation_non_cleanup_steps": len(post_steps),
                "passing_verification_steps": len(passing_checks),
                "last_check_failed": last_check_failed,
                "ended_with_tool_call": traj.ended_with_tool_call,
                "last_verification_cmd": passing_checks[-1][1].normalized_command[:160]
                if passing_checks
                else "",
            },
        )

    non_cleanup = [(i, shell[i], profiles[i]) for i in range(len(shell)) if not profiles[i].is_pure_cleanup]
    last_failed = bool(non_cleanup and non_cleanup[-1][1].is_error)
    any_passed = any(not st.is_error for _, st, _ in non_cleanup)
    verified = any_passed and not last_failed and not traj.ended_with_tool_call
    return DetectorResult(
        "verified_before_finish",
        True,
        verified,
        1.0 if verified else 0.0,
        {
            "last_mutation_step": None,
            "read_only_task": True,
            "last_check_failed": last_failed,
            "ended_with_tool_call": traj.ended_with_tool_call,
        },
    )


def detect_read_back_after_mutation(
    traj: NormalizedTrajectory,
    shell: list[ToolStep] | None = None,
    profiles: list[CommandProfile] | None = None,
) -> DetectorResult:
    """Verify modified output files or mutated external state were read back after the final write."""
    shell = _shell_steps(traj) if shell is None else shell
    profiles = [classify_command(s.command) for s in shell] if profiles is None else profiles
    mutation_indices = [i for i, p in enumerate(profiles) if p.is_mutation]

    if not mutation_indices:
        return DetectorResult("read_back_after_mutation", False, False, None, {"mutation_count": 0})

    last_mut_idx = mutation_indices[-1]
    last_mut_prof = profiles[last_mut_idx]
    all_mut_hosts = {h for i in mutation_indices for h in profiles[i].api_hosts}
    all_mut_paths = {Path(p).name for i in mutation_indices for p in profiles[i].mutated_paths if p}

    post_steps = [
        (i, shell[i], profiles[i])
        for i in range(last_mut_idx + 1, len(shell))
        if not profiles[i].is_pure_cleanup
    ]

    matched_step: ToolStep | None = None
    match_reason = ""
    for _, st, pr in post_steps:
        if st.is_error:
            continue
        if last_mut_prof.is_api_mutation:
            if pr.is_api_read:
                matched_step = st
                match_reason = (
                    "api_get_same_host"
                    if (all_mut_hosts and any(h in st.command.lower() for h in all_mut_hosts))
                    else "api_get_readback"
                )
                break
            if pr.is_strong_verification:
                matched_step = st
                match_reason = "post_api_verification"
                break
        else:
            if all_mut_paths and any(name in st.command for name in all_mut_paths) and (
                pr.is_inspection or pr.is_strong_verification
            ):
                matched_step = st
                match_reason = "mutated_file_readback"
                break
            if pr.is_inspection or pr.is_strong_verification:
                matched_step = st
                match_reason = "post_write_inspection_or_test"
                break

    triggered = matched_step is not None
    return DetectorResult(
        "read_back_after_mutation",
        True,
        triggered,
        1.0 if triggered else 0.0,
        {
            "mutation_count": len(mutation_indices),
            "last_mutation_step": last_mut_idx,
            "last_mutation_was_api": last_mut_prof.is_api_mutation,
            "post_mutation_steps": len(post_steps),
            "match_reason": match_reason,
            "read_back_cmd": matched_step.normalized_command[:160] if matched_step else "",
        },
    )


def detect_schema_inspect_before_edit(
    traj: NormalizedTrajectory,
    shell: list[ToolStep] | None = None,
    profiles: list[CommandProfile] | None = None,
) -> DetectorResult:
    """Check whether workspace/input/API schema was inspected strictly before the first mutation."""
    shell = _shell_steps(traj) if shell is None else shell
    profiles = [classify_command(s.command) for s in shell] if profiles is None else profiles
    mutation_indices = [i for i, p in enumerate(profiles) if p.is_mutation]

    if not mutation_indices:
        return DetectorResult("schema_inspect_before_edit", False, False, None, {"mutation_count": 0})

    first_mut_idx = mutation_indices[0]
    pre_inspections = [
        shell[i]
        for i in range(first_mut_idx)
        if profiles[i].is_inspection or profiles[i].is_api_read
    ]
    triggered = len(pre_inspections) > 0
    return DetectorResult(
        "schema_inspect_before_edit",
        True,
        triggered,
        1.0 if triggered else 0.0,
        {
            "first_mutation_step": first_mut_idx,
            "pre_mutation_inspections": len(pre_inspections),
            "first_inspection_cmd": pre_inspections[0].normalized_command[:160] if pre_inspections else "",
        },
    )


def detect_non_zero_exit_recovery(
    traj: NormalizedTrajectory,
    shell: list[ToolStep] | None = None,
) -> DetectorResult:
    """Measure whether non-zero exit codes led to distinct diagnostic/repair steps vs blind retries."""
    shell = _shell_steps(traj) if shell is None else shell
    error_indices = [i for i, s in enumerate(shell) if s.is_error]

    if not error_indices:
        return DetectorResult("non_zero_exit_recovery", False, False, None, {"nonzero_steps": 0})

    immediate_identical = 0
    immediate_near_identical = 0
    distinct_next = 0
    transitions = 0
    recovered_eventually = 0

    for idx in error_indices:
        cur = shell[idx]
        if idx + 1 < len(shell):
            transitions += 1
            nxt = shell[idx + 1]
            if nxt.normalized_command == cur.normalized_command:
                immediate_identical += 1
            elif command_token_similarity(nxt.normalized_command, cur.normalized_command) >= 0.90:
                immediate_near_identical += 1
            else:
                distinct_next += 1
        if any(not shell[j].is_error for j in range(idx + 1, len(shell))):
            recovered_eventually += 1

    ended_on_error = shell[-1].is_error
    adapt_rate = (distinct_next / transitions) if transitions > 0 else (0.0 if ended_on_error else 1.0)
    triggered = (immediate_identical == 0) and (not ended_on_error) and (adapt_rate >= 0.8)

    return DetectorResult(
        "non_zero_exit_recovery",
        True,
        triggered,
        round(adapt_rate, 4),
        {
            "nonzero_steps": len(error_indices),
            "error_transitions": transitions,
            "distinct_next_steps": distinct_next,
            "immediate_identical_retries": immediate_identical,
            "immediate_near_identical_retries": immediate_near_identical,
            "eventual_recovery_rate": round(recovered_eventually / len(error_indices), 4),
            "ended_on_error": ended_on_error,
        },
    )


def score_trajectory(traj: NormalizedTrajectory) -> TrialBehaviorReport:
    """Run all six deterministic behavioral pattern detectors on a normalized trajectory."""
    shell = _shell_steps(traj)
    profiles = [classify_command(s.command) for s in shell]
    ge3, ge5 = detect_repeated_cmd_loops(traj, shell)
    detectors = {
        "repeated_cmd_loop_ge3": ge3,
        "repeated_cmd_loop_ge5": ge5,
        "verified_before_finish": detect_verified_before_finish(traj, shell, profiles),
        "read_back_after_mutation": detect_read_back_after_mutation(traj, shell, profiles),
        "schema_inspect_before_edit": detect_schema_inspect_before_edit(traj, shell, profiles),
        "non_zero_exit_recovery": detect_non_zero_exit_recovery(traj, shell),
    }
    infra_error = (
        traj.source_format == "missing"
        or (traj.exception_type is not None and len(traj.steps) == 0)
        or (traj.assistant_turns == 0 and len(traj.steps) == 0)
    )
    return TrialBehaviorReport(
        trial_dir=traj.trial_dir,
        task_id=traj.task_id,
        agent=traj.agent,
        source_format=traj.source_format,
        reward=traj.reward,
        passed=traj.passed,
        exception_type=traj.exception_type,
        infra_error=infra_error,
        num_steps=len(traj.steps),
        assistant_turns=traj.assistant_turns,
        ended_with_tool_call=traj.ended_with_tool_call,
        detectors=detectors,
    )


def score_trial_dir(trial_or_job_path: Path | str) -> TrialBehaviorReport:
    """Load and score one saved trial directory."""
    return score_trajectory(load_trajectory(trial_or_job_path))


# ---------------------------------------------------------------------------
# Suite scanning, aggregation & Harness-Zero §4.5 recovery calculation
# ---------------------------------------------------------------------------


def discover_trial_dirs(run_root: Path) -> list[Path]:
    """Discover all trial/job directories under a Harbor/interleaved eval root."""
    if not run_root.is_dir():
        raise FileNotFoundError(f"Run directory does not exist: {run_root}")

    if (run_root / "agent").is_dir() or (run_root / "trajectory.json").is_file():
        return [run_root]

    found: list[Path] = []
    for child in sorted(p for p in run_root.iterdir() if p.is_dir()):
        if (child / "agent").is_dir() or (child / "trajectory.json").is_file():
            found.append(child)
            continue
        sub_trials = sorted(
            d
            for d in child.iterdir()
            if d.is_dir() and ((d / "result.json").is_file() or (d / "agent").is_dir())
        )
        if sub_trials:
            found.append(child)
    return found


def _aggregate_detector_rates(reports: list[TrialBehaviorReport]) -> dict[str, dict[str, Any]]:
    valid = [r for r in reports if not r.infra_error]
    summary: dict[str, dict[str, Any]] = {}
    for name in DETECTOR_NAMES:
        applicable = [r for r in valid if r.detectors[name].applicable]
        triggered = [r for r in applicable if r.detectors[name].triggered]
        rate = (len(triggered) / len(applicable)) if applicable else None
        scores = [
            float(r.detectors[name].score)
            for r in applicable
            if r.detectors[name].score is not None
        ]
        summary[name] = {
            "desirable": DETECTOR_DESIRABLE[name],
            "applicable": len(applicable),
            "triggered": len(triggered),
            "rate_pct": round(100.0 * rate, 1) if rate is not None else None,
            "mean_score": round(sum(scores) / len(scores), 3) if scores else None,
        }
    return summary


def summarize_suite(reports: list[TrialBehaviorReport], *, suite_name: str = "") -> dict[str, Any]:
    """Summarize behavioral detector rates grouped by agent and pass/fail outcome."""
    by_agent: dict[str, list[TrialBehaviorReport]] = defaultdict(list)
    for r in reports:
        by_agent[r.agent].append(r)

    agents_out: dict[str, Any] = {}
    for agent, ag_reports in sorted(by_agent.items()):
        valid = [r for r in ag_reports if not r.infra_error]
        infra = [r for r in ag_reports if r.infra_error]
        passed = [r for r in valid if r.passed is True]
        failed = [r for r in valid if r.passed is False]
        rewards = [r.reward for r in valid if r.reward is not None]
        turn_wall_trials = [r.task_id for r in valid if r.ended_with_tool_call]

        failed_gaps: list[dict[str, Any]] = []
        for r in failed:
            flags = [
                name
                for name in DETECTOR_NAMES
                if r.detectors[name].applicable
                and (
                    (DETECTOR_DESIRABLE[name] and not r.detectors[name].triggered)
                    or (not DETECTOR_DESIRABLE[name] and r.detectors[name].triggered)
                )
            ]
            if flags:
                failed_gaps.append(
                    {
                        "task_id": r.task_id,
                        "num_steps": r.num_steps,
                        "ended_with_tool_call": r.ended_with_tool_call,
                        "gaps": flags,
                    }
                )

        loop_trials = [
            {
                "task_id": r.task_id,
                "passed": r.passed,
                "max_repeats": r.detectors["repeated_cmd_loop_ge3"].score,
                "top_cmd": r.detectors["repeated_cmd_loop_ge3"].evidence.get("top_failing_cmd", ""),
            }
            for r in valid
            if r.detectors["repeated_cmd_loop_ge3"].triggered
        ]

        agents_out[agent] = {
            "total_trials": len(ag_reports),
            "valid_trajectories": len(valid),
            "infra_errors": len(infra),
            "infra_error_tasks": [
                {
                    "task_id": r.task_id,
                    "exception_type": r.exception_type or "zero_turn_abort",
                }
                for r in infra
            ],
            "passed_count": len(passed),
            "failed_count": len(failed),
            "pass_rate_pct": round(100.0 * len(passed) / len(rewards), 1) if rewards else None,
            "mean_steps": round(sum(r.num_steps for r in valid) / len(valid), 1) if valid else 0.0,
            "ended_with_tool_call_count": len(turn_wall_trials),
            "detectors_all": _aggregate_detector_rates(valid),
            "detectors_passed": _aggregate_detector_rates(passed),
            "detectors_failed": _aggregate_detector_rates(failed),
            "loop_ge3_trials": loop_trials,
            "failed_trial_behavioral_gaps": failed_gaps,
        }

    return {
        "suite": suite_name,
        "total_trials": len(reports),
        "agents": agents_out,
    }


def compute_behavior_recovery(
    base_reports: list[TrialBehaviorReport],
    harness_reports: list[TrialBehaviorReport],
    distilled_reports: list[TrialBehaviorReport],
) -> dict[str, dict[str, Any]]:
    """Compute Harness-Zero §4.5 support-set recovery rates across aligned tasks."""
    by_task_base = {r.task_id: r for r in base_reports if not r.infra_error}
    by_task_h = {r.task_id: r for r in harness_reports if not r.infra_error}
    by_task_d = {r.task_id: r for r in distilled_reports if not r.infra_error}
    common_tasks = sorted(set(by_task_base) & set(by_task_h) & set(by_task_d))

    out: dict[str, dict[str, Any]] = {}
    for name in DETECTOR_NAMES:
        desirable = DETECTOR_DESIRABLE[name]
        support: list[str] = []
        recovered: list[str] = []
        for tid in common_tasks:
            b = by_task_base[tid].detectors[name]
            h = by_task_h[tid].detectors[name]
            d = by_task_d[tid].detectors[name]
            if not (b.applicable and h.applicable and d.applicable):
                continue
            b_good = b.triggered if desirable else (not b.triggered)
            h_good = h.triggered if desirable else (not h.triggered)
            d_good = d.triggered if desirable else (not d.triggered)
            if (not b_good) and h_good:
                support.append(tid)
                if d_good:
                    recovered.append(tid)
        out[name] = {
            "support_count": len(support),
            "recovered_count": len(recovered),
            "recovery_pct": round(100.0 * len(recovered) / len(support), 1) if support else None,
            "support_tasks": support,
        }
    return out


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run deterministic Harness-Zero behavioral pattern detectors over saved eval runs."
    )
    parser.add_argument(
        "--run",
        action="append",
        default=[],
        help="Named run directory in `name=/path/to/dir` format (repeatable).",
    )
    parser.add_argument(
        "paths",
        nargs="*",
        help="Optional positional run or trial directories.",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=None,
        help="Optional path to write full JSON summary report.",
    )
    parser.add_argument(
        "--include-trials",
        action="store_true",
        help="Include per-trial detector breakdowns in JSON output.",
    )
    args = parser.parse_args(argv)

    run_specs: list[tuple[str, Path]] = []
    for item in args.run:
        if "=" in item:
            name, raw = item.split("=", 1)
            run_specs.append((name.strip(), Path(raw.strip())))
        else:
            p = Path(item.strip())
            run_specs.append((p.name, p))
    for raw in args.paths:
        p = Path(raw)
        run_specs.append((p.name, p))

    if not run_specs:
        parser.error("Provide at least one --run name=/path or positional run directory.")

    report: dict[str, Any] = {"suites": {}}
    for suite_name, root in run_specs:
        trial_dirs = discover_trial_dirs(root)
        reports = [score_trial_dir(td) for td in trial_dirs]
        suite_summary = summarize_suite(reports, suite_name=suite_name)
        suite_summary["source_root"] = str(root)
        if args.include_trials:
            suite_summary["trials"] = [r.to_dict() for r in reports]
        report["suites"][suite_name] = suite_summary

        print(f"=== Suite: {suite_name} ({len(reports)} trials) ===")
        for ag, stats in suite_summary["agents"].items():
            print(
                f"  [{ag}] valid={stats['valid_trajectories']}/{stats['total_trials']} "
                f"infra_err={stats['infra_errors']} pass={stats['passed_count']}/{stats['passed_count'] + stats['failed_count']} "
                f"({stats['pass_rate_pct']}%) mean_steps={stats['mean_steps']} "
                f"ended_on_tool={stats['ended_with_tool_call_count']}"
            )
            for det_name in DETECTOR_NAMES:
                d_all = stats["detectors_all"][det_name]
                d_fail = stats["detectors_failed"][det_name]
                print(
                    f"    - {det_name:28s}: all={d_all['triggered']}/{d_all['applicable']} ({d_all['rate_pct']}%) "
                    f"| failed={d_fail['triggered']}/{d_fail['applicable']} ({d_fail['rate_pct']}%)"
                )

    if args.out is not None:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"Wrote diagnostics JSON to {args.out}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
