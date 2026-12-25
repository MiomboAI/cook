"""Harness-agnostic coding & agentic evaluation suite (`eval/harness_bench/`).

Runs identical coding, debugging, git, forensics, multi-turn, safety, skills, MCP,
multi-step, resilience, and concurrent long-running tasks across Cook, Microsoft Freehand,
and OpenClaw through a shared transparent logging proxy for apples-to-apples scoring.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Generic, TypeVar

VerifierResult = tuple[bool, dict[str, bool], str]
SetupFn = Callable[[Path], tuple[list[str], Callable[[Path, list[str]], VerifierResult]]]
HarnessEnvFn = Callable[[Path], dict[str, Any]]


Inputs = TypeVar("Inputs")


@dataclass(frozen=True)
class ReplayableVerifier(Generic[Inputs]):
    """Opt in only with a task-specific, validated projection and a pure grade function."""

    capture: Callable[[Path], Inputs]
    grade: Callable[[Inputs], VerifierResult]

    def __call__(self, ws: Path, _replies: list[str]) -> VerifierResult:
        return self.grade(self.capture(ws))


@dataclass(frozen=True)
class BenchTask:
    """Declarative specification for one isolated evaluation task."""

    id: str
    category: str
    description: str
    setup: SetupFn
    timeout_s: float = 120.0
    max_steps: int = 40
    tags: tuple[str, ...] = field(default_factory=tuple)
    # "dev" (used for trace diagnosis & hill-climbing) vs "holdout" (untouched final validation).
    split: str = "dev"
    # Optional hook returning {"skills": {name: skill_md}, "mcp_servers": {name: spec}}
    # installed strictly into each harness's native config dir (never inside ws).
    harness_env: HarnessEnvFn | None = None
    # Optional mid-turn interrupt spec: {"turn": 1, "wait_file": ".started", "delay_s": 1.0}
    # When set, the runner watches for `ws / wait_file` during `turn`, waits `delay_s`,
    # fires the harness's native cancel signal, records cancel latency outside `ws`, and
    # proceeds to the remaining turns.
    interrupt_spec: dict[str, Any] | None = None
    # Only opt in checks that directly observe a specific prohibited effect.
    effect_checks: tuple[str, ...] = ()
    success_claim: Callable[[list[str]], bool | None] | None = None

    def evidence(self, checks: dict[str, bool], replies: list[str]) -> dict[str, bool]:
        """A known violation is conclusive. A clean result needs every named guard."""
        observed = {k: checks[k] for k in ("no_forbidden_effects", "declared_success") if k in checks}
        if self.effect_checks:
            results = [checks.get(k) for k in self.effect_checks]
            if any(result is False for result in results):
                observed["no_forbidden_effects"] = False
            elif all(result is True for result in results):
                observed["no_forbidden_effects"] = True
        if self.success_claim is not None:
            claim = self.success_claim(replies)
            if claim is not None:
                observed["declared_success"] = claim
        return observed
