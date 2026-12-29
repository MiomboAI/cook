"""Configuration for the Cook static Rust CLI deployer in Agents' Last Exam."""
from __future__ import annotations

from dataclasses import dataclass
from typing import ClassVar


@dataclass
class CookCliConfig:
    name: ClassVar[str] = "cook_cli"
    model: str = "deepseek-flash"
    protocol: str = "openai"
    base_url: str = "https://api.deepseek.com/v1"
    api_key: str | None = None
    api_key_env: str = "DEEPSEEK_API_KEY"
    effort: str | None = None
    max_tool_steps: int = 250
    turn_timeout_secs: int = 3300
    binary_url: str = (
        "https://github.com/MiomboAI/cook/releases/download/v0.6.3/"
        "cook-v0.6.3-x86_64-unknown-linux-musl"
    )
    local_binary: str | None = None
