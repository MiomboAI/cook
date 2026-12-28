"""Configuration for the FreeHand 0.2.0 CLI deployer in Agents' Last Exam."""
from __future__ import annotations

from dataclasses import dataclass
from typing import ClassVar


@dataclass
class FreehandCliConfig:
    name: ClassVar[str] = "freehand_cli"
    model: str = "deepseek-flash"
    provider: str = "openai-chat"
    base_url: str = "https://api.deepseek.com/v1"
    api_key: str | None = None
    api_key_env: str = "DEEPSEEK_API_KEY"
    effort: str | None = None
    max_turns: int = 250
    max_output_tokens: int = 32768
    repo_url: str = "https://github.com/microsoft/FreeHand.git"
