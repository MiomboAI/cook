"""Harness-Zero components for Cook (0 new Rust core bytes).

Implements:
  - `selective_reviewer`: Event-triggered Agent-as-Harness selective proxy/reviewer layer,
    read-only reference bank `K`, Appendix D privacy scanner & reviewer-perspective
    reasoning-span masker, and dual SFT + same-state preference-pair JSONL logging.
  - `dream_evolve`: Iterative failed-only multi-round consolidation loop (`Appendix A Skill 1`)
    with the 5-point Attribution Checklist and 2-round anti-bloat pruning rule.
"""

from __future__ import annotations

__all__ = [
    "selective_reviewer",
    "dream_evolve",
]
