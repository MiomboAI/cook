#!/usr/bin/env python3
"""Reproducible $0 container runtime-overhead benchmark across six persistent & coding agents.

Installs current releases of Cook, FreeHand, Pi, OpenCode, Hermes, and OpenClaw inside isolated
`ubuntu:22.04` Docker containers and benchmarks every agent against the identical `0 ms` localhost
HTTP/1.1 streaming SSE mock server (supporting both `/v1/chat/completions` and `/v1/responses`).

Measured metrics (median of N warm runs per workload, zero LLM wait):
  - `installed_mib`: on-disk footprint of the agent's own runtime/package install
  - `ping_ms`: end-to-end 1-turn response wall time (0 tool calls)
  - `loop5_ms`: end-to-end 5-step sequential shell tool-call loop (`echo step_1..5`)
  - `proc_rss_mib`: peak single-process RSS (`VmHWM`) observed in the agent's process subtree
  - `tree_rss_mib`: peak aggregate RSS summed across all live processes in the subtree (10 ms poll)
  - `wire_bytes` / `tool_count`: Turn-1 JSON request payload size & tool count sent to the model
  - `tcp_sockets`: distinct client TCP ports across the 5-step loop (1 = persistent HTTP keep-alive)

Usage:
  python3 eval/bench_container_6agents.py --out /tmp/bench_6agents.json
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
DEFAULT_COOK_MUSL = REPO_ROOT / "target" / "x86_64-unknown-linux-musl" / "release" / "cook"

# Self-contained inner harness script executed inside each `ubuntu:22.04` container.
INNER_RUNNER = r'''#!/usr/bin/env python3
import json
import os
import secrets
import shlex
import socket
import statistics
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


def pick_bash_tool(tools):
    """Find whichever shell tool name and command field the agent declared."""
    if not isinstance(tools, list):
        return "bash", "command"
    preferred = ("bash", "terminal", "exec", "shell", "run_command", "execute")
    candidates = []
    for t in tools:
        if not isinstance(t, dict):
            continue
        fn = t.get("function") if isinstance(t.get("function"), dict) else t
        name = str(fn.get("name") or "")
        params = fn.get("parameters") or {}
        props = params.get("properties") if isinstance(params, dict) else {}
        cmd_key = "command"
        if isinstance(props, dict) and "command" not in props:
            for k in ("cmd", "script", "code", "input"):
                if k in props:
                    cmd_key = k
                    break
        if name:
            candidates.append((name, cmd_key))
    for pref in preferred:
        for name, ck in candidates:
            if name.lower() == pref:
                return name, ck
    for name, ck in candidates:
        if any(tok in name.lower() for tok in ("bash", "term", "exec", "shell")):
            return name, ck
    return candidates[0] if candidates else ("bash", "command")


def _extract_tool_result_text(body: dict) -> str:
    """Extract ONLY tool-result text (never assistant tool-call arguments) so verification proves real shell execution."""
    chunks = []
    # OpenAI Chat Completions: messages with role == "tool"
    for msg in body.get("messages") or []:
        if not isinstance(msg, dict):
            continue
        role = msg.get("role")
        content = msg.get("content")
        if role == "tool":
            if isinstance(content, str):
                chunks.append(content)
            elif isinstance(content, list):
                for part in content:
                    if isinstance(part, dict) and isinstance(part.get("text"), str):
                        chunks.append(part["text"])
        elif role == "user" and isinstance(content, list):
            # Anthropic-style tool_result blocks
            for part in content:
                if isinstance(part, dict) and part.get("type") == "tool_result":
                    c = part.get("content")
                    if isinstance(c, str):
                        chunks.append(c)
                    elif isinstance(c, list):
                        for sub in c:
                            if isinstance(sub, dict) and isinstance(sub.get("text"), str):
                                chunks.append(sub["text"])
    # OpenAI Responses API: input items with type == "function_call_output"
    for item in body.get("input") or []:
        if isinstance(item, dict) and item.get("type") == "function_call_output":
            out = item.get("output")
            if isinstance(out, str):
                chunks.append(out)
    return "\n".join(chunks)


class MockState:
    def __init__(self, target_steps: int):
        self.lock = threading.Lock()
        self.target_steps = target_steps
        self.nonce = secrets.token_hex(4)
        self.calls = 0
        self.tool_calls = 0
        self.aux_calls = 0
        self.wire_bytes = 0
        self.total_req_bytes = 0
        self.tool_count = 0
        self.sockets = set()
        self.issued_tokens = []
        self.verified_tokens = set()
        self.final_sent = False

    def record(self, raw_bytes: bytes, body: dict, tool_count: int, addr):
        raw_len = len(raw_bytes)
        tool_text = _extract_tool_result_text(body)
        with self.lock:
            self.calls += 1
            self.total_req_bytes += raw_len
            for tok in self.issued_tokens:
                if tok in tool_text:
                    self.verified_tokens.add(tok)
            if tool_count > 0:
                self.tool_calls += 1
                if self.tool_count == 0:
                    self.wire_bytes = raw_len
                    self.tool_count = tool_count
            else:
                self.aux_calls += 1
                if self.calls == 1:
                    self.wire_bytes = raw_len
            self.sockets.add(addr)
            return self.calls, self.tool_calls

    def issue_step_command(self, step_num: int) -> str:
        """Issue a computed arithmetic command whose output never appears in the command string itself."""
        a = 100_000 + secrets.randbelow(400_000)
        b = 100_000 + secrets.randbelow(400_000)
        expected = f"step_{step_num}_{a + b}"
        with self.lock:
            self.issued_tokens.append(expected)
        return f"echo step_{step_num}_$(({a}+{b}))"

    def mark_final(self):
        with self.lock:
            self.final_sent = True


def start_mock(state: MockState):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, fmt, *args):
            pass

        def do_POST(self):
            length = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(length) if length > 0 else b"{}"
            try:
                body = json.loads(raw.decode("utf-8", errors="replace"))
            except Exception:
                body = {}
            tools = body.get("tools") or []
            n_tools = len(tools) if isinstance(tools, list) else 0
            call_n, tool_call_n = state.record(raw, body, n_tools, self.client_address)
            stream = bool(body.get("stream", False))
            model = str(body.get("model") or "mock-model")
            is_responses = "/responses" in self.path
            tool_name, cmd_key = pick_bash_tool(tools)
            need_tool = (n_tools > 0) and (tool_call_n <= state.target_steps)
            if need_tool:
                cmd_str = state.issue_step_command(tool_call_n)
            else:
                cmd_str = ""
                if n_tools > 0 or state.target_steps == 0:
                    state.mark_final()
            args_json = json.dumps({cmd_key: cmd_str})
            call_id = f"call_mock_{call_n}"

            if is_responses:
                if need_tool:
                    out_item = {
                        "type": "function_call",
                        "id": f"fc_{call_n}",
                        "call_id": call_id,
                        "name": tool_name,
                        "arguments": args_json,
                        "status": "completed",
                    }
                else:
                    out_item = {
                        "type": "message",
                        "id": f"msg_{call_n}",
                        "role": "assistant",
                        "status": "completed",
                        "content": [{"type": "output_text", "text": "PONG" if state.target_steps == 0 else "DONE_5"}],
                    }
                resp_obj = {
                    "id": f"resp_{call_n}",
                    "object": "response",
                    "status": "completed",
                    "model": model,
                    "output": [out_item],
                    "usage": {"input_tokens": 100, "output_tokens": 12, "total_tokens": 112},
                }
                if stream:
                    evts = [
                        ("response.output_item.added", {"type": "response.output_item.added", "output_index": 0, "item": out_item}),
                        ("response.output_item.done", {"type": "response.output_item.done", "output_index": 0, "item": out_item}),
                        ("response.completed", {"type": "response.completed", "response": resp_obj}),
                    ]
                    payload = "".join(f"event: {e}\ndata: {json.dumps(d)}\n\n" for e, d in evts).encode()
                    self._send_bytes(200, "text/event-stream", payload)
                else:
                    self._send_bytes(200, "application/json", json.dumps(resp_obj).encode())
                return

            # OpenAI Chat Completions (/v1/chat/completions)
            if stream:
                chunks = []
                if need_tool:
                    chunks.append({
                        "id": f"chatcmpl_{call_n}",
                        "object": "chat.completion.chunk",
                        "created": 1700000000,
                        "model": model,
                        "choices": [{
                            "index": 0,
                            "delta": {
                                "role": "assistant",
                                "content": None,
                                "tool_calls": [{
                                    "index": 0,
                                    "id": call_id,
                                    "type": "function",
                                    "function": {"name": tool_name, "arguments": args_json},
                                }],
                            },
                            "finish_reason": None,
                        }],
                    })
                    chunks.append({
                        "id": f"chatcmpl_{call_n}",
                        "object": "chat.completion.chunk",
                        "created": 1700000000,
                        "model": model,
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                        "usage": {"prompt_tokens": 100, "completion_tokens": 12, "total_tokens": 112},
                    })
                else:
                    txt = "PONG" if state.target_steps == 0 else "DONE_5"
                    chunks.append({
                        "id": f"chatcmpl_{call_n}",
                        "object": "chat.completion.chunk",
                        "created": 1700000000,
                        "model": model,
                        "choices": [{"index": 0, "delta": {"role": "assistant", "content": txt}, "finish_reason": None}],
                    })
                    chunks.append({
                        "id": f"chatcmpl_{call_n}",
                        "object": "chat.completion.chunk",
                        "created": 1700000000,
                        "model": model,
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 100, "completion_tokens": 8, "total_tokens": 108},
                    })
                payload = ("".join(f"data: {json.dumps(c)}\n\n" for c in chunks) + "data: [DONE]\n\n").encode()
                self._send_bytes(200, "text/event-stream", payload)
            else:
                if need_tool:
                    msg = {
                        "role": "assistant",
                        "content": None,
                        "tool_calls": [{
                            "id": call_id,
                            "type": "function",
                            "function": {"name": tool_name, "arguments": args_json},
                        }],
                    }
                    fin = "tool_calls"
                else:
                    msg = {"role": "assistant", "content": "PONG" if state.target_steps == 0 else "DONE_5"}
                    fin = "stop"
                obj = {
                    "id": f"chatcmpl_{call_n}",
                    "object": "chat.completion",
                    "created": 1700000000,
                    "model": model,
                    "choices": [{"index": 0, "message": msg, "finish_reason": fin}],
                    "usage": {"prompt_tokens": 100, "completion_tokens": 12, "total_tokens": 112},
                }
                self._send_bytes(200, "application/json", json.dumps(obj).encode())

        def setup(self):
            super().setup()
            try:
                self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            except Exception:
                pass

        def _send_bytes(self, code: int, ctype: str, data: bytes):
            hdr = (
                f"HTTP/1.1 {code} OK\r\n"
                f"Content-Type: {ctype}\r\n"
                f"Content-Length: {len(data)}\r\n"
                f"Connection: keep-alive\r\n\r\n"
            ).encode("ascii")
            self.wfile.write(hdr + data)
            self.wfile.flush()

    srv = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = srv.server_address[1]
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    return srv, port


def sample_subtree_rss_kb(root_pid: int):
    """Return (max_single_proc_hwm_kb, total_tree_rss_kb) for `root_pid` and all descendants."""
    children = {}
    rss_map = {}
    hwm_map = {}
    try:
        entries = os.listdir("/proc")
    except Exception:
        return 0, 0
    for ent in entries:
        if not ent.isdigit():
            continue
        pid = int(ent)
        try:
            st = Path(f"/proc/{pid}/status").read_text(errors="replace")
        except Exception:
            continue
        ppid = -1
        rss = 0
        hwm = 0
        for line in st.splitlines():
            if line.startswith("PPid:"):
                ppid = int(line.split()[1])
            elif line.startswith("VmRSS:"):
                rss = int(line.split()[1])
            elif line.startswith("VmHWM:"):
                hwm = int(line.split()[1])
        children.setdefault(ppid, []).append(pid)
        rss_map[pid] = rss
        hwm_map[pid] = max(hwm, rss)
    if root_pid not in rss_map:
        return 0, 0
    stack = [root_pid]
    seen = set()
    max_single = 0
    total_rss = 0
    while stack:
        p = stack.pop()
        if p in seen:
            continue
        seen.add(p)
        max_single = max(max_single, hwm_map.get(p, 0))
        total_rss += rss_map.get(p, 0)
        for ch in children.get(p, []):
            stack.append(ch)
    return max_single, total_rss


def run_once(cmd, env, stdin_data, target_steps: int, cwd: str, timeout_s: int = 120):
    state = MockState(target_steps)
    srv, port = start_mock(state)
    base_url = f"http://127.0.0.1:{port}/v1"
    # Allow command & env placeholders `{BASE_URL}`
    eff_env = {k: v.replace("{BASE_URL}", base_url) for k, v in env.items()}
    eff_cmd = [c.replace("{BASE_URL}", base_url) for c in cmd]

    # Run optional pre-command config hook if BENCH_PRE_CMD_PY is set
    pre_hook = eff_env.pop("BENCH_PRE_HOOK", "")
    if pre_hook:
        subprocess.run(["python3", "-c", pre_hook, base_url], check=True, env=eff_env, cwd=cwd)

    t0 = time.perf_counter()
    proc = subprocess.Popen(
        eff_cmd,
        stdin=subprocess.PIPE if stdin_data is not None else subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=eff_env,
        cwd=cwd,
    )

    peak_single_kb = 0
    peak_tree_kb = 0
    stop_flag = threading.Event()

    def poller():
        nonlocal peak_single_kb, peak_tree_kb
        while not stop_flag.is_set():
            s_kb, t_kb = sample_subtree_rss_kb(proc.pid)
            if s_kb > peak_single_kb:
                peak_single_kb = s_kb
            if t_kb > peak_tree_kb:
                peak_tree_kb = t_kb
            time.sleep(0.01)

    pt = threading.Thread(target=poller, daemon=True)
    pt.start()
    try:
        in_bytes = stdin_data.encode("utf-8") if stdin_data is not None else None
        out, err = proc.communicate(input=in_bytes, timeout=timeout_s)
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        timed_out = False
    except subprocess.TimeoutExpired:
        proc.kill()
        out, err = proc.communicate()
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        timed_out = True
    finally:
        stop_flag.set()
        pt.join(timeout=1.0)
        srv.shutdown()
        srv.server_close()

    expected_calls = target_steps + 1
    verified_steps = len(state.verified_tokens)
    out_text = out.decode("utf-8", errors="replace")
    expected_final = "PONG" if target_steps == 0 else f"DONE_{target_steps}"
    final_observed = expected_final in out_text
    ok = (
        (not timed_out)
        and (proc.returncode == 0)
        and (state.tool_calls >= expected_calls or (target_steps == 0 and state.calls >= 1))
        and (verified_steps == target_steps)
        and state.final_sent
        and final_observed
    )
    return {
        "ok": ok,
        "rc": proc.returncode,
        "timed_out": timed_out,
        "calls": state.calls,
        "tool_bearing_calls": state.tool_calls,
        "aux_calls": state.aux_calls,
        "verified_steps": verified_steps,
        "expected_calls": expected_calls,
        "wall_ms": round(elapsed_ms, 2),
        "proc_rss_mib": round(peak_single_kb / 1024.0, 2),
        "tree_rss_mib": round(peak_tree_kb / 1024.0, 2),
        "wire_bytes": state.wire_bytes,
        "total_req_bytes": state.total_req_bytes,
        "tool_count": state.tool_count,
        "tcp_sockets": len(state.sockets),
        "stderr_tail": err.decode("utf-8", errors="replace")[-300:],
        "stdout_tail": out.decode("utf-8", errors="replace")[-200:],
    }


def _iqr(vals):
    if len(vals) < 2:
        v = round(vals[0], 2) if vals else 0.0
        return [v, v]
    qs = statistics.quantiles(vals, n=4)
    return [round(qs[0], 2), round(qs[2], 2)]


def main():
    spec = json.loads(Path(sys.argv[1]).read_text())
    trials = int(spec.get("trials", 3))
    out = {"agent": spec["agent"], "version": spec.get("version", ""), "disk_mib": spec.get("disk_mib")}
    for mode, steps in (("ping", 0), ("loop5", 5)):
        runs = []
        warmup = None
        # 1 warmup + `trials` measured
        for i in range(trials + 1):
            r = run_once(
                cmd=spec["cmd"],
                env={**os.environ, **spec.get("env", {})},
                stdin_data=spec.get("stdin"),
                target_steps=steps,
                cwd=spec.get("cwd", "/tmp/work"),
                timeout_s=int(spec.get("timeout_s", 120)),
            )
            if i == 0:
                warmup = r
                if not r["ok"]:
                    runs.append(r)
                    break
            else:
                runs.append(r)
        ok_runs = [r for r in runs if r["ok"]]
        if ok_runs:
            walls = [r["wall_ms"] for r in ok_runs]
            prss = [r["proc_rss_mib"] for r in ok_runs]
            trss = [r["tree_rss_mib"] for r in ok_runs]
            out[mode] = {
                "ok": len(ok_runs) == trials,
                "n": len(ok_runs),
                "n_attempted": len(runs),
                "verified_steps_all": all(r["verified_steps"] == steps for r in ok_runs),
                "wall_ms": round(statistics.median(walls), 2),
                "wall_iqr_ms": _iqr(walls),
                "proc_rss_mib": round(statistics.median(prss), 2),
                "proc_rss_iqr_mib": _iqr(prss),
                "tree_rss_mib": round(statistics.median(trss), 2),
                "tree_rss_iqr_mib": _iqr(trss),
                "wire_bytes": int(statistics.median(r["wire_bytes"] for r in ok_runs)),
                "total_req_bytes": int(statistics.median(r["total_req_bytes"] for r in ok_runs)),
                "tool_count": ok_runs[0]["tool_count"],
                "tcp_sockets": int(statistics.median(r["tcp_sockets"] for r in ok_runs)),
                "calls": ok_runs[0]["calls"],
                "aux_calls": ok_runs[0]["aux_calls"],
                "raw_wall_ms": walls,
                "raw_proc_rss_mib": prss,
                "raw_tree_rss_mib": trss,
            }
        else:
            out[mode] = {"ok": False, "warmup": warmup, "last": runs[-1] if runs else {}}
    print(json.dumps(out, indent=2))


if __name__ == "__main__":
    main()
'''


def run_docker_agent(agent: str, cook_musl: Path, trials: int) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as td:
        tdir = Path(td)
        (tdir / "runner.py").write_text(INNER_RUNNER, encoding="utf-8")
        mounts = ["-v", f"{tdir}/runner.py:/bench/runner.py:ro"]
        if agent == "cook":
            mounts += ["-v", f"{cook_musl}:/bench/cook:ro"]

        install_and_spec = {
            "cook": r'''
set -euo pipefail
apt-get update -qq && apt-get install -y -qq python3 >/dev/null 2>&1
mkdir -p /opt/cook /tmp/work /tmp/cook_root/state/sessions
cp /bench/cook /opt/cook/cook && chmod +x /opt/cook/cook
VER=$(/opt/cook/cook --version)
DISK=$(du -sk /opt/cook/cook | awk '{printf "%.2f", $1/1024}')
python3 - <<PY > /tmp/spec.json
import json
print(json.dumps({
  "agent": "cook",
  "version": """$VER""".strip(),
  "disk_mib": float("$DISK"),
  "trials": $TRIALS,
  "cmd": ["/opt/cook/cook", "turn", "openai"],
  "stdin": "Run the required steps and reply.",
  "cwd": "/tmp/work",
  "env": {
    "COOK_ROOT": "/tmp/cook_root",
    "COOK_WORKDIR": "/tmp/work",
    "COOK_ENGINE": "openai",
    "COOK_API_URL": "{BASE_URL}",
    "COOK_MODEL": "mock-model",
    "COOK_API_KEY": "sk-mock",
    "COOK_MAX_TOOL_STEPS": "20",
    "COOK_CAPABILITIES_LOCAL_ONLY": "1",
    "BENCH_PRE_HOOK": "import shutil, pathlib; p=pathlib.Path('/tmp/cook_root/state'); shutil.rmtree(p, ignore_errors=True); (p/'sessions').mkdir(parents=True, exist_ok=True)"
  }
}))
PY
python3 /bench/runner.py /tmp/spec.json
''',
            "freehand": r'''
set -euo pipefail
apt-get update -qq && apt-get install -y -qq python3 git ca-certificates >/dev/null 2>&1
git clone --depth 1 https://github.com/microsoft/FreeHand.git /opt/freehand >/dev/null 2>&1
VER=$(python3 -c "import re; m=re.search(r'## \[([0-9.]+)\]', open('/opt/freehand/CHANGELOG.md').read()); print('FreeHand ' + (m.group(1) if m else 'main'))")
DISK=$(du -sk /opt/freehand/src | awk '{printf "%.2f", $1/1024}')
mkdir -p /tmp/work
python3 - <<PY > /tmp/spec.json
import json
pre = """
import json, pathlib, shutil, sys
base = sys.argv[1]
s = pathlib.Path('/tmp/fh_sess')
shutil.rmtree(s, ignore_errors=True)
shutil.copytree('/opt/freehand/src/freehand/runtime', s / 'src')
shutil.copy2('/opt/freehand/src/freehand/prompt.md', s / 'prompt.md')
(s / 'task.md').write_text('Run the required steps and reply.' + chr(10))
(s / 'home').mkdir(parents=True, exist_ok=True)
cfg = {
  'workdir': '/tmp/work',
  'model': 'mock-model',
  'provider': 'openai-chat',
  'api_base': base,
  'auth': 'api_key',
  'api_key_env': 'OPENAI_API_KEY',
  'stream': True,
  'prompt_cache_key': False,
  'max_turns': 20,
}
(s / 'config.json').write_text(json.dumps(cfg))
"""
print(json.dumps({
  "agent": "freehand",
  "version": """$VER""".strip(),
  "disk_mib": float("$DISK"),
  "trials": $TRIALS,
  "cmd": ["bash", "/tmp/fh_sess/src/run.sh"],
  "cwd": "/tmp/work",
  "env": {
    "FREEHAND_SESSION": "/tmp/fh_sess",
    "FREEHAND_HOME": "/tmp/fh_sess/home",
    "OPENAI_API_KEY": "sk-mock",
    "BENCH_PRE_HOOK": pre
  }
}))
PY
python3 /bench/runner.py /tmp/spec.json
''',
            "pi": r'''
set -euo pipefail
apt-get update -qq && apt-get install -y -qq python3 curl ca-certificates >/dev/null 2>&1
curl -fsSL https://deb.nodesource.com/setup_22.x | bash - >/dev/null 2>&1
apt-get install -y -qq nodejs >/dev/null 2>&1
npm install -g --ignore-scripts @earendil-works/pi-coding-agent@latest >/dev/null 2>&1
VER=$(pi --version 2>&1 | head -n 1)
NODE_SZ=$(du -sk /usr/bin/node /usr/lib/node_modules/@earendil-works 2>/dev/null | awk '{s+=$1} END {printf "%.2f", s/1024}')
mkdir -p /tmp/work /tmp/pi_cfg
python3 - <<PY > /tmp/spec.json
import json
pre = """
import json, pathlib, shutil, sys
base = sys.argv[1]
d = pathlib.Path('/tmp/pi_cfg')
d.mkdir(parents=True, exist_ok=True)
shutil.rmtree('/tmp/pi_sess', ignore_errors=True)
pathlib.Path('/tmp/pi_sess').mkdir(parents=True, exist_ok=True)
models = {
  'providers': {
    'bench': {
      'baseUrl': base,
      'apiKey': 'sk-mock',
      'api': 'openai-completions',
      'models': [{'id': 'mock-model', 'name': 'mock-model'}]
    }
  }
}
(d / 'models.json').write_text(json.dumps(models))
"""
print(json.dumps({
  "agent": "pi",
  "version": "Pi " + """$VER""".strip(),
  "disk_mib": float("$NODE_SZ"),
  "trials": $TRIALS,
  "cmd": ["pi", "--print", "--mode", "json", "--session-dir", "/tmp/pi_sess", "--provider", "bench", "--model", "mock-model"],
  "stdin": "Run the required steps and reply.",
  "cwd": "/tmp/work",
  "env": {
    "PI_CODING_AGENT_DIR": "/tmp/pi_cfg",
    "OPENAI_API_KEY": "sk-mock",
    "BENCH_PRE_HOOK": pre
  }
}))
PY
python3 /bench/runner.py /tmp/spec.json
''',
            "opencode": r'''
set -euo pipefail
apt-get update -qq && apt-get install -y -qq python3 curl ca-certificates >/dev/null 2>&1
curl -fsSL https://deb.nodesource.com/setup_22.x | bash - >/dev/null 2>&1
apt-get install -y -qq nodejs >/dev/null 2>&1
npm install -g opencode-ai@latest >/dev/null 2>&1
VER=$(opencode --version 2>&1 | head -n 1)
SZ=$(du -sk /usr/bin/node /usr/lib/node_modules/opencode-ai* /root/.cache/opencode 2>/dev/null | awk '{s+=$1} END {printf "%.2f", s/1024}')
mkdir -p /tmp/work /root/.config/opencode
python3 - <<PY > /tmp/spec.json
import json
pre = """
import json, pathlib, sys
base = sys.argv[1]
cfg = {
  'provider': {
    'custom': {
      'models': {'mock-model': {}},
      'options': {'baseURL': base, 'apiKey': 'sk-mock'},
      'npm': '@ai-sdk/openai-compatible'
    }
  }
}
p = pathlib.Path('/root/.config/opencode/opencode.json')
p.parent.mkdir(parents=True, exist_ok=True)
p.write_text(json.dumps(cfg))
"""
print(json.dumps({
  "agent": "opencode",
  "version": "OpenCode " + """$VER""".strip(),
  "disk_mib": float("$SZ"),
  "trials": $TRIALS,
  "cmd": ["opencode", "--model=custom/mock-model", "run", "--format=json"],
  "stdin": "Run the required steps and reply.",
  "cwd": "/tmp/work",
  "env": {
    "OPENAI_API_KEY": "sk-mock",
    "BENCH_PRE_HOOK": pre
  }
}))
PY
python3 /bench/runner.py /tmp/spec.json
''',
            "openclaw": r'''
set -euo pipefail
apt-get update -qq && apt-get install -y -qq python3 curl ca-certificates >/dev/null 2>&1
curl -fsSL https://deb.nodesource.com/setup_24.x | bash - >/dev/null 2>&1
apt-get install -y -qq nodejs >/dev/null 2>&1
npm install -g openclaw@latest >/dev/null 2>&1
VER=$(openclaw --version 2>&1 | head -n 1)
SZ=$(du -sk /usr/bin/node /usr/lib/node_modules/openclaw 2>/dev/null | awk '{s+=$1} END {printf "%.2f", s/1024}')
mkdir -p /tmp/work /root/.openclaw
openclaw setup --baseline --workspace /tmp/work >/dev/null 2>&1 || true
python3 - <<PY > /tmp/spec.json
import json
pre = """
import json, pathlib, shutil, sys
base = sys.argv[1]
p = pathlib.Path('/root/.openclaw/openclaw.json')
p.parent.mkdir(parents=True, exist_ok=True)
cfg = {
  'agents': {'defaults': {'workspace': '/tmp/work', 'skipBootstrap': True}},
  'gateway': {'mode': 'local'},
  'models': {'providers': {'openai': {
    'models': [{'id': 'mock-model', 'name': 'mock-model'}],
    'api': 'openai-completions',
    'baseUrl': base,
    'apiKey': 'sk-mock'
  }}},
  'tools': {'deny': ['message', 'group:web']}
}
p.write_text(json.dumps(cfg))
shutil.rmtree('/root/.openclaw/agents', ignore_errors=True)
"""
print(json.dumps({
  "agent": "openclaw",
  "version": "OpenClaw " + """$VER""".strip(),
  "disk_mib": float("$SZ"),
  "trials": $TRIALS,
  "cmd": ["openclaw", "agent", "--local", "--json", "--agent", "main", "--model", "openai/mock-model", "--message", "Run the required steps and reply."],
  "cwd": "/tmp/work",
  "env": {
    "OPENAI_API_KEY": "sk-mock",
    "BENCH_PRE_HOOK": pre
  }
}))
PY
python3 /bench/runner.py /tmp/spec.json
''',
            "hermes": r"""
set -euo pipefail
apt-get update -qq && apt-get install -y -qq python3 curl git ca-certificates ripgrep xz-utils >/dev/null 2>&1
curl -fsSL https://raw.githubusercontent.com/NousResearch/hermes-agent/main/scripts/install.sh | bash -s -- --skip-setup >/dev/null 2>&1
export PATH="$HOME/.local/bin:$PATH"
VER=$(hermes --version 2>&1 | grep -i hermes | head -n 1 || echo "Hermes")
SZ=$(du -sk /root/.hermes /root/.local/share/uv 2>/dev/null | awk '{s+=$1} END {printf "%.2f", s/1024}')
mkdir -p /tmp/work /tmp/hermes/sessions /tmp/hermes/skills /tmp/hermes/memories
python3 - <<PY > /tmp/spec.json
import json
pre = '''
import pathlib, sys
p = pathlib.Path('/tmp/hermes/config.yaml')
p.parent.mkdir(parents=True, exist_ok=True)
p.write_text(chr(10).join(["model: mock-model", "provider: auto", "toolsets:", "- hermes-cli", "memory:", "  memory_enabled: false", "  user_profile_enabled: false", "terminal:", "  backend: local", "  timeout: 60", "checkpoints:", "  enabled: false", ""]))
'''
print(json.dumps({
  "agent": "hermes",
  "version": "$VER".strip(),
  "disk_mib": float("$SZ"),
  "trials": $TRIALS,
  "cmd": ["/root/.local/bin/hermes", "--yolo", "chat", "-q", "Run the required steps and reply.", "-Q", "--model", "mock-model", "--provider", "openai-api", "--base-url", "{BASE_URL}"],
  "cwd": "/tmp/work",
  "env": {
    "HERMES_HOME": "/tmp/hermes",
    "OPENAI_API_KEY": "sk-mock",
    "OPENAI_BASE_URL": "{BASE_URL}",
    "PATH": "/root/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    "BENCH_PRE_HOOK": pre
  }
}))
PY
python3 /bench/runner.py /tmp/spec.json
""",
        }[agent].replace("$TRIALS", str(trials))

        cmd = ["docker", "run", "--rm", *mounts, "ubuntu:22.04", "bash", "-c", install_and_spec]
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=600)
        if proc.returncode != 0:
            return {"agent": agent, "error": proc.stderr[-1000:], "stdout": proc.stdout[-500:]}
        txt = proc.stdout.strip()
        idx = txt.rfind("\n{")
        raw_json = txt[idx + 1 :] if idx != -1 else txt
        try:
            return json.loads(raw_json)
        except Exception as exc:
            return {"agent": agent, "error": f"parse failed: {exc}", "stdout": txt[-800:], "stderr": proc.stderr[-500:]}


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--agents", nargs="+", default=["cook", "freehand", "pi", "opencode", "openclaw", "hermes"])
    ap.add_argument("--cook-musl", type=Path, default=DEFAULT_COOK_MUSL)
    ap.add_argument("--trials", type=int, default=3)
    ap.add_argument("--out", type=Path, required=True)
    args = ap.parse_args()

    results = []
    for ag in args.agents:
        print(f"=== Benchmarking {ag} inside ubuntu:22.04 (trials={args.trials}) ===", flush=True)
        res = run_docker_agent(ag, args.cook_musl, args.trials)
        results.append(res)
        print(json.dumps(res, indent=2), flush=True)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps({"trials": args.trials, "results": results}, indent=2) + "\n", encoding="utf-8")
    print(f"\nSaved -> {args.out}", flush=True)


if __name__ == "__main__":
    main()
