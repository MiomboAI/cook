"""Harness-Zero components for Cook (0 new Rust core bytes).

Implements:
  - `selective_reviewer`: Event-triggered Agent-as-Harness selective proxy/reviewer layer,
    read-only reference bank `K`, Appendix D privacy scanner & reviewer-perspective
    reasoning-span masker, and physically separated audit + clean SFT/preference JSONL exports.
  - `dream_evolve`: Iterative failed-only multi-round consolidation loop (`Appendix A Skill 1`
    + Brainmaxxing recurrence/contradiction auditing), exposure-aware attribution & pruning,
    and fixed regression panel replay on the frozen post-pruning bank.
  - `bank_renderer`: Deterministic atomic 3-artifact renderer (`student/`, `reviewer/`, `evidence/`).
"""

from __future__ import annotations

__all__ = [
    "bank_renderer",
    "selective_reviewer",
    "dream_evolve",
]
