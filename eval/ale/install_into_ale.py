#!/usr/bin/env python3
"""Install Cook & FreeHand deployers + DeepSeek Flash configs into an upstream ALE checkout.

Usage:
    python3 eval/ale/install_into_ale.py /path/to/agents-last-exam
"""
from __future__ import annotations

import shutil
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: install_into_ale.py <agents-last-exam-dir>", file=sys.stderr)
        return 2
    ale_dir = Path(sys.argv[1]).resolve()
    agents_dir = ale_dir / "ale_run" / "agents"
    factory_py = ale_dir / "ale_run" / "orchestration" / "factory.py"
    if not factory_py.is_file():
        print(f"ERROR: {factory_py} not found", file=sys.stderr)
        return 2

    for pkg in ("cook_cli", "freehand_cli"):
        dst = agents_dir / pkg
        if dst.exists():
            shutil.rmtree(dst)
        shutil.copytree(HERE / pkg, dst, ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))

    ftxt = factory_py.read_text(encoding="utf-8")
    anchor = '"pi_cli": "ale_run.agents.pi_cli.deployer.PiCliDeployer",'
    additions = (
        '    "cook_cli": "ale_run.agents.cook_cli.deployer.CookCliDeployer",\n'
        '    "freehand_cli": "ale_run.agents.freehand_cli.deployer.FreehandCliDeployer",'
    )
    if '"cook_cli":' not in ftxt:
        assert anchor in ftxt, "pi_cli anchor missing in factory.py"
        ftxt = ftxt.replace(anchor, anchor + "\n" + additions, 1)
        factory_py.write_text(ftxt, encoding="utf-8")

    cfg_agents = ale_dir / "configs" / "agents"
    (cfg_agents / "cook_dsflash.yaml").write_text(
        """harness: cook_cli
model: deepseek-flash
config:
  protocol: openai
  base_url: https://api.deepseek.com/v1
  api_key: ${env:DEEPSEEK_API_KEY}
  api_key_env: DEEPSEEK_API_KEY
  max_tool_steps: 250
  turn_timeout_secs: 3300
""",
        encoding="utf-8",
    )
    (cfg_agents / "freehand_dsflash.yaml").write_text(
        """harness: freehand_cli
model: deepseek-flash
config:
  provider: openai-chat
  base_url: https://api.deepseek.com/v1
  api_key: ${env:DEEPSEEK_API_KEY}
  api_key_env: DEEPSEEK_API_KEY
  max_turns: 250
  max_output_tokens: 32768
""",
        encoding="utf-8",
    )

    (ale_dir / "configs" / "environments" / "docker_bakkie.yaml").write_text(
        """snapshots:
  cpu-free-ubuntu:
    provider: docker
    image: ale-ubuntu22-docker
    docker:
      shm_size: 2g
      resolution: [1024, 768]
task_data_source: local:task-data
output_path: local
""",
        encoding="utf-8",
    )
    (ale_dir / "selected_tasks" / "smoke_linux.txt").write_text("demo/hello\n", encoding="utf-8")

    (ale_dir / "exp_ale99_cook_vs_freehand_dsflash.yaml").write_text(
        """name: ale99_cook_vs_freehand_dsflash

agents:
  - configs/agents/cook_dsflash.yaml
  - configs/agents/freehand_dsflash.yaml

environment: configs/environments/docker_bakkie.yaml
tasks: selected_tasks/docker_support.txt

output:
  root: .logs/ale_dsflash
concurrency: 2
wall_time_s: 3600
auto_resume: true
max_attempts: 1
cleanup_mode: delete
""",
        encoding="utf-8",
    )
    (ale_dir / "exp_ale_smoke_cook_vs_freehand_dsflash.yaml").write_text(
        """name: ale_smoke_cook_vs_freehand_dsflash

agents:
  - configs/agents/cook_dsflash.yaml
  - configs/agents/freehand_dsflash.yaml

environment: configs/environments/docker_bakkie.yaml
tasks: selected_tasks/smoke_linux.txt

output:
  root: .logs/ale_smoke
concurrency: 2
wall_time_s: 600
auto_resume: false
max_attempts: 1
cleanup_mode: delete
""",
        encoding="utf-8",
    )
    print(f"Installed cook_cli & freehand_cli + DeepSeek Flash configs into {ale_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
