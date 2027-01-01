[← Back to README](../README.md) · Previous: [Performance & Footprint](performance.md) · Next: [Official Benchmarks →](benchmarks.md)

# Running Benchmarks

Use Cook's standalone static binary (`cook turn`) inside each isolated task environment. If your benchmark uses [Harbor](https://github.com/laude-institute/harbor), [the built-in adapter](#using-harbor) copies the static binary into the task container, executes the turn, and collects structured session metrics for you. Otherwise, your runner can invoke `cook turn` directly—no Python, Node, or `glibc` dependencies are required inside the container.

For everyday interactive use, `cook` connects to Slack, the local web board, or CLI daemons under `$COOK_ROOT`. For controlled evaluations, always start a fresh isolated `COOK_ROOT` per trial without your personal `AGENTS.md`, skills, or memory archive. See [Security](security.md) before running untrusted tasks.

---

## Using other evaluation frameworks (standalone headless `cook turn`)

Cook's direct engine (`cook turn`) ships as a single **3.15 MiB** (`3,306,600` bytes logical; `v0.6.3`) static `x86_64` musl binary with embedded `webpki-roots` TLS certificates—it runs with zero Python, Node, or `glibc` dependencies on Ubuntu, Debian, Alpine, and minimal containers (note that `bash` tool execution itself still requires a shell and whatever task utilities the benchmark needs inside the container).

| Path / Env Var | Purpose |
| :--- | :--- |
| `COOK_ROOT` | Isolated per-trial Cook state directory (contains `state/sessions/<id>.json` and optional `.archive.jsonl`) |
| `COOK_WORKDIR` | Prepared task workspace (`bash` working directory) |
| `COOK_ENGINE` | Wire protocol: `openai` (Chat Completions), `openai-responses` (Responses API), or `anthropic` |
| `COOK_API_URL` | Upstream or proxy base URL (e.g. `http://127.0.0.1:8080/v1`) |
| `COOK_MODEL` | Model identifier sent to the API endpoint |
| `COOK_MAX_TOOL_STEPS` | Hard tool-step budget for the turn (default `120`) |
| `COOK_TURN_TIMEOUT_SECS` | Hard wall-clock deadline before Cook triggers its 20 s wrap-up grace (default `900`) |

### Run a sample task

Run this from the repository root **inside an isolated task environment**. Set `API_BASE` to an OpenAI-compatible proxy reachable from that environment (including `/v1`). Keep real credentials on the proxy outside the trial directory.

```sh
trial=$(mktemp -d)
mkdir -p "$trial/root" "$trial/work"
export COOK_ROOT="$trial/root"
export COOK_WORKDIR="$trial/work"
export COOK_ENGINE="openai"
export COOK_API_URL="${API_BASE:?Set API_BASE to your proxy URL including /v1}"
export COOK_API_KEY="proxy-key"
export COOK_MODEL="deepseek-flash"
export COOK_MAX_TOOL_STEPS=100

printf '%s\n' 'Create hello.txt containing hello in the working directory.' | \
  ./target/x86_64-unknown-linux-musl/release/cook turn openai \
  > "$trial/result.json"

cat "$trial/result.json"
```

### Configure and collect each trial

- **Isolate every trial:** Point `COOK_ROOT` at a fresh temp directory per attempt. Reusing `COOK_ROOT` with the same session ID resumes prior history instead of starting clean.
- **Verify workspace state, not exit code:** A zero exit code only means the turn terminated cleanly; always grade the task workspace with your evaluator.
- **Collect exact ground-truth telemetry:**
  - `state/sessions/<id>.json` records exact provider-aware `usage` (`input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, `reasoning_tokens`, `api_calls`), `trim_count`, and per-step checkpoints.
  - `state/sessions/<id>.archive.jsonl` preserves any compacted tool outputs or trimmed messages losslessly (private `0600`).
  - Keep session logs private—they contain raw workspace outputs and tool traces.
- **Strict accounting rule:** When usage or cost fields are missing from an upstream API response, record them as censored/unknown (`null`), **never** `0`. Missing attempts in a planned `(task, round)` grid count as failures against the planned denominator.

---

## Using Harbor

Cook includes a Harbor adapter at [`eval/harness_bench/harbor_adapter.py`](../eval/harness_bench/harbor_adapter.py) (`harness_bench.harbor_adapter:CookHarborAgent`). It copies the static musl `cook` binary into an isolated trial root inside the container, invokes `cook turn` over stdin (`task.md` → `result.json`), reports token usage to Harbor's `AgentContext`, and downloads the `sessions/` directory and stderr logs into the trial directory.

Harbor is not a dependency of Cook. Install it in an isolated host venv (Python 3.12+):

```sh
uv venv .venv-harbor && uv pip install --python .venv-harbor/bin/python harbor

PYTHONPATH="$PWD/eval" .venv-harbor/bin/harbor run \
  -p "$TASK_DIR" \
  -a harness_bench.harbor_adapter:CookHarborAgent \
  -m deepseek/deepseek-flash \
  --ak api_base=https://api.deepseek.com/v1 \
  --ak max_turns=250 \
  --ae OPENAI_API_KEY="$DEEPSEEK_API_KEY"
```

Key adapter flags (`--ak`):

| Flag | Default | Notes |
| :--- | :--- | :--- |
| `api_base` | Fireworks URL | OpenAI-compatible or Anthropic base URL |
| `protocol` | `openai` | `openai`, `openai-responses`, or `anthropic` |
| `max_turns` | `250` | Maps to `COOK_MAX_TOOL_STEPS` |
| `max_output_tokens` | uncapped (`None`) | Left uncapped by default (artificial 32K caps truncated reasoning CoT on DeepSeek V4.1 & GPT-6 Luna in A/B tests) |
| `cook_bin` | musl release binary | Override path to static `cook` binary |

---

## Built-in `$0` Verification, Integrity & Diagnostic Suites

Cook ships four local, zero-API-cost verification suites covering internal grader hygiene, accounting invariants, deterministic livelock mechanics, and container runtime overhead (external public benchmarks such as TB2/TB4/ALE/TB-Science/Memory require their respective Harbor/memory datasets and API keys):

### 1. Eval Grader Self-Check (`61` Tasks · `$0`)

Proves every task's initial unsolved workspace fails verification cleanly with zero crashes before spending any API tokens:

```sh
python3 -m eval.harness_bench.run --self-check
```

### 2. Verifier Admission & Authorization Boundary Gate (`184` Cases · `$0`)

Enforces [INTELLECT-4 §3.2.3](https://arxiv.org/abs/2612.35428) verifier hygiene across four hardened agentic workflows (`40` valid reference/alternative solutions + `80` single-defect exploits = `120` cases) plus evaluator-owned authorization-at-boundary snapshots ([arXiv:2612.33053](https://arxiv.org/abs/2612.33053), [arXiv:2612.39739](https://arxiv.org/abs/2612.39739); `32` compliant + `32` premature/unauthorized edits = `64` cases):

```sh
python3 -m eval.harness_bench.verifier_admission
python3 tests/test_eval_p0_gates.py
```

### 3. Offline Context-Compaction Livelock Probe (`180` Real Cook Runs · `$0`)

Reproduces and quantifies closed-loop context-compaction livelock ([arXiv:2612.29384](https://arxiv.org/abs/2612.29384)) against the compiled static `cook` binary using a deterministic stateless local SSE mock across `36` pressure-vs-ample pairs plus `3` behavioral escape controls (`targeted_grep`, `batched_grep`, `parallel_cat`):

```sh
python3 -m eval.harness_bench.livelock_probe --out docs/data/livelock_probe_results.json
```

### 4. Nonce-Verified 6-Agent Container Runtime Benchmark (`10` Trials · `$0`)

Times `Cook`, `FreeHand`, `Pi`, `Hermes`, `OpenCode`, and `OpenClaw` inside isolated `ubuntu:22.04` containers against a `0 ms` localhost streaming SSE mock (`1` warm-up + `10` measured runs for `ping` and `loop5`), verifying per-step execution nonces and sampling both single-process `VmHWM` and full process-tree RSS:

```sh
python3 eval/bench_container_6agents.py --trials 10 --out /tmp/bench_6agents_verified.json
```

### 5. Manifested Head-to-Head Runs (`eval/harness_bench/run.py`)

When running live head-to-head evaluations with `--out`, Cook persists a secret-free `schema_version: 2.0` experiment manifest **before** launching tasks (expected task grid, expected rounds, arm-order rotation, `cook` SHA-256, git revision, and upstream routes), then updates it on completion. Passing two run files to `--compare` enforces the planned grid denominator so dropped or crashed trials cannot silently inflate pass rates (note: `--models deepseek-direct` maps to `deepseek-reasoner` in `eval/harness_bench/run.py`; pass `--freehand-src` if FreeHand is installed outside `/root/projects/freehand/src`):

```sh
python3 -m eval.harness_bench.run --arms cook,freehand,openclaw --models deepseek-direct --rounds 3 --out /tmp/run.json
python3 -m eval.harness_bench.run --compare /tmp/base.json /tmp/cand.json
```

---

[← Back to README](../README.md) · Previous: [Performance & Footprint](performance.md) · Next: [Official Benchmarks →](benchmarks.md)
