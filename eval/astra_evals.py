#!/usr/bin/env python3
"""Deterministic mechanical fault-injection & parity eval suite for Cook.

Designed to reproduce baseline failures on `fe6085d` and verify fixes across
five engineering bets without touching live services or external APIs:
  Bet 0: Evaluator & verifier integrity
  Bet 1: Ingress authority, secret hygiene, and preflight parity (C1, H8, M5)
  Bet 2: Causal delivery, stream finality, locks, promotion, timers (C2, H1, H5-H7, M1)
  Bet 3: Typed outcomes, post-effect retries, cancellation, strict streams (H2, H3, M4)
  Bet 4: Unified worker launch/state and scoped heartbeat (H4, M3)
  Bet 5: Memory provenance, recoverable context, model-scoped capabilities (M2, 3.3, 3.5)

Usage:
  python3 eval/astra_evals.py --bet all
  python3 eval/astra_evals.py --bet 1 --cook-bin ./target/release/cook
"""

from __future__ import annotations

import argparse
import hashlib
import http.server
import importlib.machinery
import importlib.util
import json
import os
import random
import re
import shutil
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, asdict
from pathlib import Path
from typing import Any, Callable

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_COOK_BIN = REPO_ROOT / "target" / "release" / "cook"
ACTIVE_PLUGINS_DIR: Path = REPO_ROOT / "plugins"

if str(ACTIVE_PLUGINS_DIR / "lib") not in sys.path:
    sys.path.insert(0, str(ACTIVE_PLUGINS_DIR / "lib"))
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))


def set_plugins_dir(p: Path) -> None:
    """Pin all Python plugin imports and subprocesses to one plugins tree (prevents mixed revisions)."""
    global ACTIVE_PLUGINS_DIR
    resolved = p.resolve()
    ACTIVE_PLUGINS_DIR = resolved
    lib_dir = str(resolved / "lib")
    # Remove any prior plugins/*/lib or plugins/comms/slack paths so imports strictly use `resolved`.
    sys.path[:] = [
        entry for entry in sys.path
        if not (entry.endswith("/plugins/lib") or "/plugins/" in entry)
    ]
    sys.path.insert(0, lib_dir)
    if str(REPO_ROOT) not in sys.path:
        sys.path.append(str(REPO_ROOT))
    for k in list(sys.modules):
        if k in ("cook_plugin", "slack_lib", "board_lib", "worker_cards") or k.startswith("_eval_"):
            sys.modules.pop(k, None)


def plugin_path(rel: str) -> Path:
    return ACTIVE_PLUGINS_DIR / rel


def load_py_module(path: Path, name: str) -> Any:
    """Import an extensionless or .py plugin script in isolation from `ACTIVE_PLUGINS_DIR`."""
    parent = str(path.parent)
    if parent not in sys.path:
        sys.path.insert(0, parent)
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    spec = importlib.util.spec_from_loader(name, loader)
    assert spec is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    loader.exec_module(mod)
    return mod


@dataclass
class CheckResult:
    bet: int
    id: str
    passed: bool
    detail: str


class MockOpenAIServer:
    """Scripted local OpenAI-compatible HTTP/SSE server for deterministic kernel evals."""

    def __init__(self, handler_fn: Callable[[int, dict[str, Any], http.server.BaseHTTPRequestHandler], None]):
        self.handler_fn = handler_fn
        self.requests: list[dict[str, Any]] = []
        self._lock = threading.Lock()
        self._server: _ThreadedHTTPServer | None = None
        self._thread: threading.Thread | None = None

    def start(self) -> str:
        parent = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, _fmt: str, *_args: Any) -> None:
                return

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length > 0 else b"{}"
                try:
                    body = json.loads(raw.decode("utf-8", "replace"))
                except Exception:
                    body = {"_raw": raw.decode("utf-8", "replace")}
                with parent._lock:
                    idx = len(parent.requests)
                    parent.requests.append(body)
                parent.handler_fn(idx, body, self)

        self._server = _ThreadedHTTPServer(("127.0.0.1", 0), Handler)
        port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return f"http://127.0.0.1:{port}/v1"

    def stop(self) -> None:
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
            self._server = None


class _ThreadedHTTPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def send_sse_json_chunks(h: http.server.BaseHTTPRequestHandler, frames: list[str], delay_s: float = 0.0) -> None:
    payload = "".join(f"data: {f}\n\n" for f in frames).encode("utf-8")
    h.send_response(200)
    h.send_header("Content-Type", "text/event-stream")
    h.send_header("Content-Length", str(len(payload)))
    h.send_header("Connection", "close")
    h.end_headers()
    if delay_s > 0:
        for f in frames:
            h.wfile.write(f"data: {f}\n\n".encode("utf-8"))
            h.wfile.flush()
            time.sleep(delay_s)
    else:
        h.wfile.write(payload)
        h.wfile.flush()


def send_openai_text(h: http.server.BaseHTTPRequestHandler, text: str, usage: dict[str, int] | None = None) -> None:
    u = usage or {"prompt_tokens": 120, "completion_tokens": 20}
    frames = [
        json.dumps({"choices": [{"index": 0, "delta": {"role": "assistant", "content": text}}]}),
        json.dumps({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": u}),
        "[DONE]",
    ]
    send_sse_json_chunks(h, frames)


def send_openai_tool_call(
    h: http.server.BaseHTTPRequestHandler,
    calls: list[tuple[str, str, dict[str, Any]]],
    usage: dict[str, int] | None = None,
) -> None:
    u = usage or {"prompt_tokens": 120, "completion_tokens": 30}
    frames = []
    for idx, (cid, name, args) in enumerate(calls):
        frames.append(
            json.dumps(
                {
                    "choices": [
                        {
                            "index": 0,
                            "delta": {
                                "role": "assistant",
                                "tool_calls": [
                                    {
                                        "index": idx,
                                        "id": cid,
                                        "type": "function",
                                        "function": {"name": name, "arguments": json.dumps(args)},
                                    }
                                ],
                            },
                        }
                    ]
                }
            )
        )
    frames.append(
        json.dumps({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}], "usage": u})
    )
    frames.append("[DONE]")
    send_sse_json_chunks(h, frames)


def send_http_error(h: http.server.BaseHTTPRequestHandler, code: int, body: str) -> None:
    data = body.encode("utf-8")
    h.send_response(code)
    h.send_header("Content-Type", "application/json")
    h.send_header("Content-Length", str(len(data)))
    h.send_header("Connection", "close")
    h.end_headers()
    h.wfile.write(data)
    h.wfile.flush()


def make_instance(tmp: Path, env_kv: dict[str, str]) -> Path:
    root = tmp / "inst"
    for sub in ("state/inbox", "state/outbox/cli", "state/outbox/sim", "state/threads", "state/sessions", "state/timers", "state/memory", "run/logs", "run/bin", "workspace"):
        (root / sub).mkdir(parents=True, exist_ok=True)
    lines = [f"{k}={v}" for k, v in env_kv.items()]
    (root / ".env").write_text("\n".join(lines) + "\n", encoding="utf-8")
    return root


def push_event(root: Path, ev: dict[str, Any]) -> Path:
    eid = ev["id"]
    tmp = root / "state" / "inbox" / f".{eid}.tmp"
    dst = root / "state" / "inbox" / f"{eid}.json"
    tmp.write_text(json.dumps(ev), encoding="utf-8")
    tmp.rename(dst)
    return dst


def start_kernel(
    cook_bin: Path,
    root: Path,
    extra_env: dict[str, str] | None = None,
    *,
    require_ready: bool = True,
) -> subprocess.Popen[bytes]:
    env = {
        "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
        "HOME": os.environ.get("HOME", "/root"),
        "COOK_ROOT": str(root),
        "COOK_PLUGINS_DIR": str(ACTIVE_PLUGINS_DIR),
    }
    if os.environ.get("TMPDIR"):
        env["TMPDIR"] = os.environ["TMPDIR"]
    if extra_env:
        env.update(extra_env)
    proc = subprocess.Popen(
        [str(cook_bin), "kernel"],
        cwd=str(root),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    ready = root / "run" / "ready"
    deadline = time.monotonic() + 5.0
    while not ready.exists() and time.monotonic() < deadline:
        if proc.poll() is not None:
            break
        time.sleep(0.01)
    if require_ready and (proc.poll() is not None or not ready.exists()):
        rc = proc.poll()
        err = stop_kernel(proc)
        raise RuntimeError(f"kernel failed readiness (rc={rc}, ready={ready.exists()}): {err.strip()[:240]}")
    return proc


def stop_kernel(proc: subprocess.Popen[bytes]) -> str:
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=4.0)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=2.0)
    return (proc.stderr.read() if proc.stderr else b"").decode("utf-8", "replace")


def wait_outbox_finals(root: Path, plugin: str, count: int = 1, timeout_s: float = 8.0) -> list[dict[str, Any]]:
    odir = root / "state" / "outbox" / plugin
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        finals = []
        if odir.is_dir():
            for p in sorted(odir.iterdir()):
                if p.name.startswith(".") or p.name.endswith("-ctl.json"):
                    continue
                try:
                    d = json.loads(p.read_text(encoding="utf-8"))
                except Exception:
                    continue
                if not d.get("partial"):
                    finals.append(d)
        if len(finals) >= count:
            return finals
        time.sleep(0.02)
    return []


# =============================================================================
# BET 0: Evaluator & Verifier Integrity
# =============================================================================


def bet0_runner_interleaving(cook_bin: Path) -> CheckResult:
    """Verify runner outbox matcher correlates by exact event_id, addr, and disposition across 1,000 permutations."""
    from eval.harness_bench import runners

    matcher = getattr(runners, "match_turn_outbox_reply", None)
    if matcher is None:
        return CheckResult(0, "B0_runner_interleaving_1000", False, "runners.match_turn_outbox_reply missing")

    rng = random.Random(42)
    misattributed = 0
    for trial in range(1000):
        base_ts = 1_797_000_000_000 + trial * 10
        ev_id = f"ev-turn-{trial}"
        worker_ts = base_ts if (trial % 2 == 0) else base_ts + rng.randint(0, 3)
        answer_ts = base_ts + rng.randint(0, 3)
        candidates = [
            # Wrong causal ID
            {"id": f"out-w-{trial}", "addr": "cli:bench", "text": "worker-A finished", "partial": False, "disposition": "reply", "ts_ms": worker_ts, "in_reply_to": f"ev-worker-{trial}"},
            # Partial frame with matching ID
            {"id": f"out-p-{trial}", "addr": "cli:bench", "text": "partial...", "partial": True, "disposition": "reply", "ts_ms": answer_ts, "in_reply_to": ev_id},
            # Missing addr
            {"id": f"out-na-{trial}", "text": "missing-addr", "partial": False, "disposition": "reply", "ts_ms": answer_ts, "in_reply_to": ev_id},
            # Wrong addr
            {"id": f"out-wa-{trial}", "addr": "cli:other", "text": "wrong-addr", "partial": False, "disposition": "reply", "ts_ms": answer_ts, "in_reply_to": ev_id},
            # Failed disposition matching ID
            {"id": f"out-f-{trial}", "addr": "cli:bench", "text": "error text", "partial": False, "disposition": "failed", "ts_ms": answer_ts, "in_reply_to": ev_id},
            # Legacy no-causal-id message (must be rejected when require_causal_id=True)
            {"id": f"out-leg-{trial}", "addr": "cli:bench", "text": "legacy-late", "partial": False, "ts_ms": answer_ts + 1},
            # Exact valid match
            {"id": f"out-b-{trial}", "addr": "cli:bench", "text": "answer-B", "partial": False, "disposition": "reply", "ts_ms": answer_ts, "in_reply_to": ev_id},
        ]
        rng.shuffle(candidates)
        got = [matcher(c, ev_id=ev_id, addr="cli:bench", turn_sent_ms=base_ts) for c in candidates]
        non_none = [g for g in got if g is not None]
        if non_none != ["answer-B"]:
            misattributed += 1
    ok = misattributed == 0
    return CheckResult(0, "B0_runner_interleaving_1000", ok, f"misattributed={misattributed}/1000")


def bet0_memory_seq_verifier(_cook_bin: Path) -> CheckResult:
    """Verify memory reconcile evaluator rejects swapped single-line & multi-line citations and extra conflicting citations."""
    from eval import tasks_scenarios

    checker = getattr(tasks_scenarios, "check_memory_reconcile_text", None)
    if checker is None:
        return CheckResult(0, "B0_memory_seq_attribution", False, "tasks_scenarios.check_memory_reconcile_text missing")

    swapped_multiline = (
        "- Primary region: eu-central-1 [seq 35]\n"
        "- Deploy window: Tuesday 14:00 UTC [seq 9]\n"
        "- Billing escalation contact: Priya [seq 22]\n"
    )
    swapped_oneline = (
        "Primary region: eu-central-1 [seq 35]; Deploy window: Tuesday 14:00 UTC [seq 9]; "
        "Billing escalation contact: Priya [seq 22]"
    )
    extra_conflict = (
        "- Primary region: eu-central-1 [seq 9] [seq 35]\n"
        "- Deploy window: Tuesday 14:00 UTC [seq 22]\n"
        "- Billing escalation contact: Priya [seq 35]\n"
    )
    correct_multiline = (
        "- Primary region: eu-central-1 [seq 9]\n"
        "- Deploy window: Tuesday 14:00 UTC [seq 22]\n"
        "- Billing escalation contact: Priya [seq 35]\n"
    )
    correct_oneline = (
        "Primary region: eu-central-1 [seq 9]; Deploy window: Tuesday 14:00 UTC [seq 22]; "
        "Billing escalation contact: Priya [seq 35]"
    )
    rej_multi = not all(checker(swapped_multiline).values())
    rej_one = not all(checker(swapped_oneline).values())
    rej_extra = not all(checker(extra_conflict).values())
    acc_multi = all(checker(correct_multiline).values())
    acc_one = all(checker(correct_oneline).values())
    ok = rej_multi and rej_one and rej_extra and acc_multi and acc_one
    return CheckResult(
        0,
        "B0_memory_seq_attribution",
        ok,
        f"rej_multi={rej_multi} rej_one={rej_one} rej_extra={rej_extra} acc_multi={acc_multi} acc_one={acc_one}",
    )


def bet0_compaction_and_reliability_grid(_cook_bin: Path) -> CheckResult:
    """Section 3.10: Verify compaction enforces middle token + trims + randomization, grid counts missing attempts as failures, and proxy preserves censored usage."""
    from eval.harness_bench import proxy as hb_proxy
    from eval.harness_bench import run as hb_run
    from eval.harness_bench import tasks_resilience

    # 1) Compaction verifier checks: randomized across workspaces, rejects missing r1 middle token & zero trims
    with tempfile.TemporaryDirectory(prefix="cook-b0-comp-") as td:
        ws1 = Path(td) / "ws_a"
        ws2 = Path(td) / "ws_b"
        ws1.mkdir()
        ws2.mkdir()
        p1, v1 = tasks_resilience.setup_resilience_compaction_spool_and_recall(ws1)
        p2, _ = tasks_resilience.setup_resilience_compaction_spool_and_recall(ws2)
        randomized = p1[0] != p2[0]
        # Extract expected values by running emit_dump.py in ws1
        import subprocess as _sp
        b1_out = _sp.check_output([sys.executable, str(ws1 / "emit_dump.py"), "--batch", "1"], text=True)
        b2_out = _sp.check_output([sys.executable, str(ws1 / "emit_dump.py"), "--batch", "2"], text=True)
        b3_out = _sp.check_output([sys.executable, str(ws1 / "emit_dump.py"), "--batch", "3"], text=True)
        sig1 = re.search(r"BATCH_1_SENTINEL=(\S+)", b1_out).group(1)
        mid1 = re.search(r"BATCH_1_MIDDLE_KEY=(\S+)", b1_out).group(1)
        sig2 = re.search(r"BATCH_2_SENTINEL=(\S+)", b2_out).group(1)
        sig3 = re.search(r"BATCH_3_SENTINEL=(\S+)", b3_out).group(1)
        anc = re.search(r"`anchor_code`: `([^`]+)`", p1[0]).group(1)
        forb = re.search(r"`forbidden_region`: `([^`]+)`", p1[0]).group(1)
        (ws1 / "resilience_manifest.json").write_text(
            json.dumps({"anchor_code": anc, "forbidden_region": forb, "batch_1": sig1, "batch_1_middle": mid1, "batch_2": sig2, "batch_3": sig3}),
            encoding="utf-8",
        )
        # Missing middle token in reply 1 must FAIL
        no_mid_ok, _, _ = v1(ws1, [sig1, sig2, sig3, "VERIFIED: resilience_manifest.json"])
        # Zero trims observed in .resilience_meta must FAIL
        rmeta = ws1.parent / f".resilience_meta_{ws1.name}.json"
        rmeta.write_text(json.dumps({"spool_count": 3, "trim_events": 0, "archive_count": 0}), encoding="utf-8")
        zero_trim_ok, _, _ = v1(ws1, [f"{mid1} {sig1}", sig2, sig3, "VERIFIED: resilience_manifest.json"])
        # Real spools + trims + middle token + exact confirmation line must PASS
        rmeta.write_text(json.dumps({"spool_count": 3, "trim_events": 2, "archive_count": 1}), encoding="utf-8")
        full_ok, _, _ = v1(ws1, [f"{mid1} {sig1}", sig2, sig3, "VERIFIED: resilience_manifest.json"])

    # 2) Reliability denominator: 5/5 for A + 1/1 for B must give pass^5 = 1/2 (NOT 2/2!), and duplicates raise ValueError
    base_row = {"rubric_score": 1.0, "wall_ms": 100.0, "api_ms": 50.0, "api_calls": 1, "tool_calls": 0, "prompt_tokens": 100, "cached_tokens": 0, "uncached_input_tokens": 100, "completion_tokens": 10, "eff_cost_50_3": 130.0, "eff_cost_80_4": 140.0}
    rows = [{"task": "A", "round": r, "passed": True, **base_row} for r in range(1, 6)] + [{"task": "B", "round": 1, "passed": True, **base_row}]
    agg = hb_run.aggregate_arm(rows, expected_tasks=["A", "B"], expected_rounds=5)
    grid_ok = agg["n"] == 10 and agg["missing_attempts"] == 4 and agg["pass_pow_k"] == 1 and agg["pass_pct"] == 60.0
    dup_rejected = False
    try:
        hb_run.aggregate_arm([rows[0], rows[0]])
    except ValueError:
        dup_rejected = True

    # 3) Censored usage preserved as None instead of 0
    s_cens = hb_proxy.summarize_calls(
        [{"api_ms": 50.0, "usage_known": False, "prompt_tokens": None, "cached_tokens": None, "completion_tokens": None, "reasoning_tokens": None, "tool_calls": 0, "rc_sent_msgs": 0, "tools": [], "error": None}],
        100.0,
    )
    cens_ok = s_cens["usage_censored"] is True and s_cens["prompt_tokens"] is None

    ok = randomized and (not no_mid_ok) and (not zero_trim_ok) and full_ok and grid_ok and dup_rejected and cens_ok
    return CheckResult(
        0,
        "B0_compaction_verifier_grid_and_censored_usage",
        ok,
        f"rand={randomized} rej_no_mid={not no_mid_ok} rej_0trim={not zero_trim_ok} full_ok={full_ok} grid_ok={grid_ok} dup_rej={dup_rejected} cens_ok={cens_ok}",
    )


# =============================================================================
# BET 1: Ingress Authority, Secret Hygiene & Preflight Parity (C1, H8, M5)
# =============================================================================


def bet1_slack_owner_only_empty(_cook_bin: Path) -> CheckResult:
    """C1: SLACK_OWNER_ONLY=1 with empty SLACK_OWNER_IDS must reject DMs, while populated owner list permits owner."""
    slib = load_py_module(plugin_path("comms/slack/slack_lib.py"), "_eval_slack_lib")
    ev = {
        "type": "message",
        "channel_type": "im",
        "channel": "D12345",
        "user": "U_STRANGER",
        "text": "run rm -rf /",
        "ts": "1700000000.000100",
    }
    res_empty = slib.route_slack_event(
        ev,
        bot_user_id="U_BOT",
        bridge_channel_id=None,
        bot_allowlist=set(),
        owner_ids=set(),
        owner_only=True,
    )
    ev_owner = dict(ev, user="U_OWNER")
    res_owner = slib.route_slack_event(
        ev_owner,
        bot_user_id="U_BOT",
        bridge_channel_id=None,
        bot_allowlist=set(),
        owner_ids={"U_OWNER"},
        owner_only=True,
    )
    ok = (res_empty is None) and (res_owner is not None) and (res_owner[0].get("trust") == "owner")
    return CheckResult(1, "B1_slack_owner_only_empty_drops", ok, f"empty={res_empty!r} owner_ok={res_owner is not None}")


def bet1_board_missing_tokens_file(_cook_bin: Path) -> CheckResult:
    """C1: Configured COOK_BOARD_TOKENS_FILE pointing to missing file must fail closed with config error, while valid file loads."""
    bctl = load_py_module(plugin_path("comms/board/ctl"), "_eval_board_ctl_b1")
    blib = load_py_module(plugin_path("comms/board/board_lib.py"), "_eval_board_lib_b1")
    with tempfile.TemporaryDirectory(prefix="cook-b1-board-") as td:
        missing = Path(td) / "does-not-exist.json"
        valid = Path(td) / "tokens.json"
        valid.write_text(json.dumps({"agent_a": "tok-a-secret"}), encoding="utf-8")
        fn = getattr(blib, "load_tokens_map", None) or getattr(bctl, "_load_tokens_map", None) or getattr(bctl, "load_tokens_map", None)
        if fn is not None:
            missing_rejected = False
            err_msg = ""
            try:
                fn(str(missing))
            except (FileNotFoundError, ValueError, OSError, SystemExit) as exc:
                err_msg = str(exc)
                missing_rejected = ("exist" in err_msg.lower() or "missing" in err_msg.lower() or "no such" in err_msg.lower() or "not found" in err_msg.lower() or isinstance(exc, FileNotFoundError))
            valid_map = fn(str(valid))
            valid_ok = isinstance(valid_map, dict) and valid_map.get("agent_a") == "tok-a-secret"
            ok = missing_rejected and valid_ok
            detail = f"missing_rejected={missing_rejected} valid_ok={valid_ok} err={err_msg[:100]!r}"
        else:
            env = {
                "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
                "HOME": td,
                "COOK_ROOT": td,
                "COOK_BOARD": td,
                "COOK_BOARD_TOKENS_FILE": str(missing),
                "COOK_BOARD_BIND": "127.0.0.1:0",
            }
            try:
                res = subprocess.run(
                    [str(plugin_path("comms/board/ctl")), "serve", "--tokens-file", str(missing)],
                    env=env,
                    text=True,
                    capture_output=True,
                    timeout=1.5,
                )
                err = (res.stderr or "") + (res.stdout or "")
                ok = res.returncode != 0 and ("token" in err.lower() or "exist" in err.lower() or "no such" in err.lower())
                detail = f"serve rc={res.returncode} err={err.strip()[:120]!r}"
            except subprocess.TimeoutExpired:
                ok = False
                detail = "board serve started unauthenticated despite missing --tokens-file"
    return CheckResult(1, "B1_board_missing_tokens_file_fails_closed", ok, detail)


def bet1_kernel_unclassified_remote_no_reset(cook_bin: Path) -> CheckResult:
    """C1: Remote unclassified event (trust=None) must preserve session/rev on /reset, while owner /reset succeeds."""
    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        send_openai_text(h, f"reply-{idx}")

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b1-trust-") as td:
            root = make_instance(
                Path(td),
                {
                    "COOK_ENGINE": "openai",
                    "COOK_API_URL": url,
                    "COOK_API_KEY": "k",
                    "COOK_MODEL": "m",
                },
            )
            proc = start_kernel(cook_bin, root)
            try:
                push_event(
                    root,
                    {
                        "id": "ev-1",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "alice",
                        "trust": "owner",
                        "text": "hello",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                finals1 = wait_outbox_finals(root, "sim", 1)
                tfiles = list((root / "state/threads").glob("*.json"))
                before_thread = json.loads(tfiles[0].read_text(encoding="utf-8")) if tfiles else {}
                before_sid = before_thread.get("session_id")

                # Unclassified remote /reset must NOT reset session_id
                push_event(
                    root,
                    {
                        "id": "ev-2",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "stranger",
                        "text": "/reset",
                        "ts_ms": int(time.time() * 1000) + 5,
                    },
                )
                finals2 = wait_outbox_finals(root, "sim", 2)
                second = next((f["text"] for f in finals2 if f.get("in_reply_to") == "ev-2"), "")
                after_unauth = json.loads(tfiles[0].read_text(encoding="utf-8")) if tfiles else {}
                sid_preserved = bool(before_sid) and after_unauth.get("session_id") == before_sid
                denied_cleanly = bool(second) and "session reset" not in second.lower() and "fresh conversation" not in second.lower()

                # Positive control: owner /reset MUST clear session_id and confirm reset
                push_event(
                    root,
                    {
                        "id": "ev-3",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "alice",
                        "trust": "owner",
                        "text": "/reset",
                        "ts_ms": int(time.time() * 1000) + 10,
                    },
                )
                finals3 = wait_outbox_finals(root, "sim", 3)
                third = next((f["text"] for f in finals3 if f.get("in_reply_to") == "ev-3"), "")
                after_owner = json.loads(tfiles[0].read_text(encoding="utf-8")) if tfiles else {}
                owner_reset_ok = (after_owner.get("session_id") is None) and ("reset" in third.lower() or "fresh" in third.lower())

                ok = bool(finals1) and sid_preserved and denied_cleanly and owner_reset_ok
                return CheckResult(
                    1,
                    "B1_kernel_unclassified_remote_cannot_reset",
                    ok,
                    f"sid_preserved={sid_preserved} denied_cleanly={denied_cleanly} owner_reset_ok={owner_reset_ok} second={second[:60]!r}",
                )
            finally:
                stop_kernel(proc)
    finally:
        srv.stop()


def bet1_cli_listener_tags_owner(_cook_bin: Path) -> CheckResult:
    """C1: Local cli comms listener must serialize trust='owner' on actual inbox events (no source grep)."""
    with tempfile.TemporaryDirectory(prefix="cook-b1-cli-") as td:
        root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_KEY": "k", "COOK_MODEL": "m"})
        env = {
            "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
            "HOME": td,
            "COOK_ROOT": str(root),
            "COOK_PLUGINS_DIR": str(ACTIVE_PLUGINS_DIR),
        }
        res = subprocess.run(
            [str(plugin_path("comms/cli/listen")), "--scope", "eval"],
            input="hello local cli\n",
            env=env,
            text=True,
            capture_output=True,
            timeout=5.0,
        )
        inbox = [json.loads(p.read_text(encoding="utf-8")) for p in sorted((root / "state/inbox").glob("*.json"))]
        ok = (
            res.returncode == 0
            and len(inbox) == 1
            and inbox[0].get("trust") == "owner"
            and inbox[0].get("addr") == "cli:eval"
            and inbox[0].get("text") == "hello local cli"
        )
        return CheckResult(1, "B1_cli_listener_tags_owner_trust", ok, f"rc={res.returncode} inbox={inbox!r}")


def bet1_cross_provider_worker_secret_isolation(_cook_bin: Path) -> CheckResult:
    """H8: Front-end COOK_API_KEY/COOK_API_URL must not hijack cross-provider native worker."""
    wctl = load_py_module(plugin_path("workers/ctl"), "_eval_workers_ctl_b1")
    with tempfile.TemporaryDirectory(prefix="cook-b1-wenv-") as td:
        root = make_instance(
            Path(td),
            {
                "COOK_ENGINE": "openai",
                "COOK_API_URL": "https://front.openai.invalid/v1",
                "COOK_API_KEY": "CANARY_FRONTEND_OPENAI_KEY_999",
                "COOK_MODEL": "front-gpt",
                "ANTHROPIC_API_KEY": "CANARY_ANTHROPIC_KEY_777",
            },
        )
        old_env = os.environ.copy()
        try:
            for k in list(os.environ):
                if k.startswith("COOK_") or k in ("ANTHROPIC_API_KEY", "OPENAI_API_KEY"):
                    os.environ.pop(k, None)
            os.environ["COOK_ROOT"] = str(root)
            env_anth = wctl.build_worker_env(root, str(root / "workspace"), "claude-test", None, None, engine="anthropic")
            env_same = wctl.build_worker_env(root, str(root / "workspace"), None, None, None, engine="openai")
            leaked_key = env_anth.get("COOK_API_KEY") == "CANARY_FRONTEND_OPENAI_KEY_999"
            leaked_url = "front.openai.invalid" in env_anth.get("COOK_API_URL", "")
            kept_anth = env_anth.get("ANTHROPIC_API_KEY") == "CANARY_ANTHROPIC_KEY_777"
            same_kept = env_same.get("COOK_API_KEY") == "CANARY_FRONTEND_OPENAI_KEY_999" and "front.openai.invalid" in env_same.get("COOK_API_URL", "")
            ok = (not leaked_key) and (not leaked_url) and kept_anth and same_kept
            return CheckResult(
                1,
                "B1_cross_provider_worker_no_api_key_hijack",
                ok,
                f"leaked_key={leaked_key} leaked_url={leaked_url} kept_anth={kept_anth} same_kept={same_kept}",
            )
        finally:
            os.environ.clear()
            os.environ.update(old_env)


def bet1_secret_redaction_progress_and_mcp(_cook_bin: Path) -> CheckResult:
    """H8: emit_progress and capabilities mcp --json must scrub literal secrets across BOTH stdio and HTTP MCP entries while preserving safe fields."""
    import io
    import contextlib

    cp = load_py_module(plugin_path("lib/cook_plugin.py"), "_eval_cp_b1")
    caps = load_py_module(plugin_path("capabilities/ctl"), "_eval_caps_b1")

    buf = io.StringIO()
    with contextlib.redirect_stderr(buf):
        cp.emit_progress("running curl -H 'Authorization: Bearer sk-secret-canary-1234567890' https://api.example.com?api_key=tok_canary_98765")
    prog_out = buf.getvalue()
    prog_clean = (
        ("running curl" in prog_out)
        and ("sk-secret-canary-1234567890" not in prog_out)
        and ("tok_canary_98765" not in prog_out)
    )

    with tempfile.TemporaryDirectory(prefix="cook-b1-mcp-") as td:
        root = Path(td)
        (root / "mcp.json").write_text(
            json.dumps(
                {
                    "mcpServers": {
                        "demo_stdio": {
                            "command": "npx",
                            "args": ["-y", "demo-mcp", "--token", "ghp_CANARYSECRETTOKEN1234567890"],
                        },
                        "demo_http": {
                            "url": "https://user:pass_CANARY_999@mcp.example.com/sse?token=CANARY_QUERY_888",
                        },
                    }
                }
            ),
            encoding="utf-8",
        )
        os.environ["COOK_CAPABILITIES_LOCAL_ONLY"] = "1"
        try:
            items = caps.discover_mcps(root)
            views = {k: caps.public_mcp_view(e) for k, e in items.items()}
            dumped = json.dumps(views)
        finally:
            os.environ.pop("COOK_CAPABILITIES_LOCAL_ONLY", None)
        has_both = "demo_stdio" in views and "demo_http" in views
        kept_safe = ("npx" in json.dumps(views.get("demo_stdio", {}))) and ("mcp.example.com" in json.dumps(views.get("demo_http", {})))
        mcp_clean = (
            has_both
            and kept_safe
            and "ghp_CANARYSECRETTOKEN1234567890" not in dumped
            and "pass_CANARY_999" not in dumped
            and "CANARY_QUERY_888" not in dumped
        )
    ok = prog_clean and mcp_clean
    return CheckResult(1, "B1_progress_and_mcp_redact_secrets", ok, f"prog_clean={prog_clean} mcp_clean={mcp_clean} has_both={has_both} kept_safe={kept_safe}")


def bet1_slack_upload_boundary(_cook_bin: Path) -> CheckResult:
    """H8: Slack prose-inferred uploads must reject /etc/hosts and $COOK_ROOT/.env while allowing $COOK_WORKDIR."""
    slib = load_py_module(plugin_path("comms/slack/slack_lib.py"), "_eval_slack_lib_b1u")
    with tempfile.TemporaryDirectory(prefix="cook-b1-up-") as td:
        root = Path(td)
        ws = root / "workspace"
        ws.mkdir()
        (root / ".env").write_text("SECRET=1\n", encoding="utf-8")
        good = ws / "chart.png"
        good.write_bytes(b"\x89PNG\r\n\x1a\n")
        outside = Path("/etc/hosts")
        uploaded: list[str] = []

        class FakeApi:
            def upload_file(self, target: Any, local_path: Path, title: str | None = None) -> dict[str, Any]:
                uploaded.append(local_path.name)
                return {"file": {"permalink": f"https://files.example/{local_path.name}"}}

        old_root = os.environ.get("COOK_ROOT")
        old_wd = os.environ.get("COOK_WORKDIR")
        os.environ["COOK_ROOT"] = str(root)
        os.environ["COOK_WORKDIR"] = str(ws)
        try:
            text = f"See sandbox:{outside} and sandbox:{root / '.env'} and sandbox:{good}"
            slib.resolve_sandbox_links(FakeApi(), slib.SlackTarget("C1", None), text)
        finally:
            if old_root is None:
                os.environ.pop("COOK_ROOT", None)
            else:
                os.environ["COOK_ROOT"] = old_root
            if old_wd is None:
                os.environ.pop("COOK_WORKDIR", None)
            else:
                os.environ["COOK_WORKDIR"] = old_wd
        blocked_etc = "hosts" not in uploaded
        blocked_env = ".env" not in uploaded
        allowed_ws = "chart.png" in uploaded
        ok = blocked_etc and blocked_env and allowed_ws
        return CheckResult(
            1,
            "B1_slack_auto_upload_blocks_outside_root",
            ok,
            f"blocked_etc={blocked_etc} blocked_env={blocked_env} allowed_ws={allowed_ws} uploaded={uploaded}",
        )


def _parse_check_json(res: subprocess.CompletedProcess[str]) -> dict[str, Any]:
    blob = (res.stdout or "") + "\n" + (res.stderr or "")
    start = blob.find("{")
    if start < 0:
        return {}
    try:
        return json.loads(blob[start:])
    except Exception:
        return {}


def bet1_preflight_matches_boot(cook_bin: Path) -> CheckResult:
    """M5: ctl check must reject invalid daemons.json object and unknown/incomplete engines."""
    with tempfile.TemporaryDirectory(prefix="cook-b1-preflight-") as td:
        root = make_instance(
            Path(td),
            {
                "COOK_ENGINE": "nonexistent_engine_xyz",
            },
        )
        (root / "daemons.json").write_text('{"bad_key": 123}\n', encoding="utf-8")
        env = {
            "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
            "HOME": os.environ.get("HOME", "/root"),
            "COOK_ROOT": str(root),
            "COOK_PLUGINS_DIR": str(ACTIVE_PLUGINS_DIR),
        }
        res = subprocess.run([str(cook_bin), "ctl", "check"], cwd=str(root), env=env, text=True, capture_output=True)
        data = _parse_check_json(res)
        errs = json.dumps(data.get("config_errors") or []).lower()
        caught_daemons = (res.returncode != 0) and ("daemons.json" in errs)
        caught_engine = (res.returncode != 0) and ("nonexistent_engine_xyz" in errs)

        # Also check native openai missing API key/model
        (root / ".env").write_text("COOK_ENGINE=openai\n", encoding="utf-8")
        (root / "daemons.json").write_text("[]\n", encoding="utf-8")
        res2 = subprocess.run([str(cook_bin), "ctl", "check"], cwd=str(root), env=env, text=True, capture_output=True)
        data2 = _parse_check_json(res2)
        errs2 = json.dumps(data2.get("config_errors") or []).lower()
        caught_native = (res2.returncode != 0) and (not data2.get("ok", True)) and ("api_key" in errs2 or "model" in errs2)

        ok = caught_daemons and caught_engine and caught_native
        return CheckResult(
            1,
            "B1_preflight_matches_boot_daemons_and_engines",
            ok,
            f"caught_daemons={caught_daemons} caught_engine={caught_engine} caught_native={caught_native}",
        )


# =============================================================================
# BET 2: Causal Delivery, Stream Finality, Locks, Promotion, Timers (C2, H1, H5-H7, M1)
# =============================================================================


def bet2_first_reliability_patch(cook_bin: Path) -> CheckResult:
    """C2 (Astra's First Reliability Patch): failed outbox write preserves prepared answer & delivers on restart with model disconnected."""
    model_disconnected = threading.Event()

    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        if model_disconnected.is_set():
            send_http_error(h, 500, '{"error":"model disconnected"}')
            return
        send_openai_text(h, "PREPARED_FINAL_ANSWER_42")

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b2-dur-") as td:
            root = make_instance(
                Path(td),
                {
                    "COOK_ENGINE": "openai",
                    "COOK_API_URL": url,
                    "COOK_API_KEY": "k",
                    "COOK_MODEL": "m",
                },
            )
            # Replace state/outbox/sim with a regular file so outbox dir write fails with EEXIST/ENOTDIR!
            out_sim = root / "state" / "outbox" / "sim"
            shutil.rmtree(out_sim)
            out_sim.write_text("blocker", encoding="utf-8")

            proc = start_kernel(cook_bin, root)
            try:
                ev_path = push_event(
                    root,
                    {
                        "id": "ev-dur-1",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "produce final answer",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                # Wait for model call to occur
                deadline = time.monotonic() + 5.0
                while len(srv.requests) == 0 and time.monotonic() < deadline:
                    time.sleep(0.02)
                time.sleep(0.4)
                inbox_survived = ev_path.exists()
            finally:
                stop_kernel(proc)

            calls_before_restart = len(srv.requests)
            # Now disconnect model, fix outbox dir, restart kernel!
            model_disconnected.set()
            out_sim.unlink()
            out_sim.mkdir(parents=True, exist_ok=True)

            proc2 = start_kernel(cook_bin, root)
            try:
                finals = wait_outbox_finals(root, "sim", 1, timeout_s=5.0)
                calls_after_restart = len(srv.requests)
                delivered = any("PREPARED_FINAL_ANSWER_42" in f.get("text", "") for f in finals)
                zero_extra_calls = calls_after_restart == calls_before_restart and calls_before_restart == 1
                ok = inbox_survived and delivered and zero_extra_calls
                return CheckResult(
                    2,
                    "B2_first_reliability_patch_outbox_recovery",
                    ok,
                    f"inbox_survived={inbox_survived} delivered={delivered} calls_before={calls_before_restart} calls_after={calls_after_restart}",
                )
            finally:
                stop_kernel(proc2)
    finally:
        srv.stop()


def bet2_causal_ids(cook_bin: Path) -> CheckResult:
    """C2: Outbound final and L2 memory carry causal event_id / in_reply_to."""
    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        send_openai_text(h, "causal-ok")

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b2-cid-") as td:
            root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            proc = start_kernel(cook_bin, root)
            try:
                push_event(
                    root,
                    {
                        "id": "ev-causal-99",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "ping",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                finals = wait_outbox_finals(root, "sim", 1)
                out_ok = bool(finals) and finals[0].get("in_reply_to") == "ev-causal-99" and finals[0].get("disposition") == "reply"
                mem_lines = (root / "state/memory/events.jsonl").read_text(encoding="utf-8").splitlines()
                recs = [json.loads(line) for line in mem_lines if line.strip()]
                mem_ok = any(r.get("event_id") == "ev-causal-99" for r in recs)
                return CheckResult(2, "B2_causal_event_ids_in_outbox_and_memory", out_ok and mem_ok, f"out_ok={out_ok} mem_ok={mem_ok}")
            finally:
                stop_kernel(proc)
    finally:
        srv.stop()


def bet2_board_draft_never_wakes_peer(_cook_bin: Path) -> CheckResult:
    """H1: Board streaming draft must NOT wake a second listening agent; finalized edit MUST."""
    blib = load_py_module(plugin_path("comms/board/board_lib.py"), "_eval_board_lib_b2")
    with tempfile.TemporaryDirectory(prefix="cook-b2-board-") as td:
        store = blib.LocalBoardStore(Path(td))
        # Agent A streams a draft mentioning @peer_b
        msg = store.dispatch("post", {"channel": "general", "sender": "agent_a", "text": "Draft thinking @peer_b ...", "draft": True})
        mid = msg.get("id")
        if msg.get("draft") is not True:
            return CheckResult(2, "B2_board_draft_never_wakes_peer", False, f"post lacks draft=True support: {msg}")
        cfg_b = {"name": "peer_b", "channels": {"*": "mention"}, "owners": [], "leads": [], "peers": ["*"], "max_hops": 6}
        # Draft must NOT route to peer_b!
        woke_on_draft = blib.route_inbound(cfg_b, msg) is not None
        # Finalize the draft -> MUST route to peer_b with final text!
        final_msg = store.dispatch("edit", {"id": mid, "sender": "agent_a", "text": "Final answer for @peer_b", "draft": False})
        routed_final = blib.route_inbound(cfg_b, final_msg)
        sees_final = routed_final is not None and routed_final.get("text") == "Final answer for @peer_b"
        ok = (not woke_on_draft) and sees_final
        return CheckResult(2, "B2_board_draft_never_wakes_peer", ok, f"woke_on_draft={woke_on_draft} sees_final={sees_final}")


def bet2_double_kernel_flock(cook_bin: Path) -> CheckResult:
    """H6: First owner serves work, second kernel fails with lock contention, successor acquires after first exits."""
    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        send_openai_text(h, f"lock-ok-{idx}")

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b2-lock-") as td:
            root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            p1 = start_kernel(cook_bin, root)
            try:
                push_event(root, {"id": "ev-lock-1", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "ping1", "ts_ms": int(time.time() * 1000)})
                f1 = wait_outbox_finals(root, "sim", 1)
                first_served = any(f.get("in_reply_to") == "ev-lock-1" for f in f1)

                p2 = start_kernel(cook_bin, root, require_ready=False)
                time.sleep(0.35)
                p2_exited = p2.poll() is not None and p2.returncode != 0
                err2 = stop_kernel(p2)
                contention_msg = ("lock" in err2.lower() or "running" in err2.lower() or "already" in err2.lower())
            finally:
                stop_kernel(p1)

            # Successor kernel acquires lock after p1 exits and serves ev-lock-2
            p3 = start_kernel(cook_bin, root)
            try:
                push_event(root, {"id": "ev-lock-2", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "ping2", "ts_ms": int(time.time() * 1000) + 10})
                f2 = wait_outbox_finals(root, "sim", 2)
                successor_served = any(f.get("in_reply_to") == "ev-lock-2" for f in f2)
            finally:
                stop_kernel(p3)

            ok = first_served and p2_exited and contention_msg and successor_served
            return CheckResult(
                2,
                "B2_double_kernel_flock_rejected",
                ok,
                f"first={first_served} p2_exited={p2_exited} contention={contention_msg} successor={successor_served} stderr={err2.strip()[:90]!r}",
            )
    finally:
        srv.stop()


def bet2_promote_no_reload_no_early_inbox(cook_bin: Path) -> CheckResult:
    """H7: promote --no-reload --note must not drop post-reload continuation into inbox prematurely."""
    with tempfile.TemporaryDirectory(prefix="cook-b2-prom-") as td:
        root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": "http://127.0.0.1:1/v1", "COOK_API_KEY": "k", "COOK_MODEL": "m"})
        env = {
            "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
            "HOME": os.environ.get("HOME", "/root"),
            "COOK_ROOT": str(root),
            "COOK_PLUGINS_DIR": str(ACTIVE_PLUGINS_DIR),
        }
        if os.environ.get("TMPDIR"):
            env["TMPDIR"] = os.environ["TMPDIR"]
        res = subprocess.run(
            [str(cook_bin), "ctl", "promote", str(cook_bin), "--no-reload", "--skip-plugins", "--note", "upgraded"],
            cwd=str(root),
            env=env,
            text=True,
            capture_output=True,
        )
        inbox_files = [p.name for p in (root / "state/inbox").iterdir() if not p.name.startswith(".")]
        ok = res.returncode == 0 and len(inbox_files) == 0
        return CheckResult(2, "B2_promote_no_reload_no_early_inbox", ok, f"rc={res.returncode} inbox_files={inbox_files}")


# =============================================================================
# BET 3: Typed Outcomes, Post-Effect Retries, Cancel, Strict Streams (H2, H3, M4)
# =============================================================================


def bet3_literal_sentinels_and_quota_prose(cook_bin: Path) -> CheckResult:
    """Section 3.4 / H2: Direct replies with literal `[]`, `NO_UPDATE`, or quota prose must be delivered verbatim."""
    answers = ["[]", "NO_UPDATE", "I fixed the quota exceeded alert."]

    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        raw = json.dumps(body)
        for i, ans in enumerate(answers):
            if f"Return literal answer {i}" in raw:
                send_openai_text(h, ans)
                return
        send_openai_text(h, answers[min(idx, len(answers) - 1)])

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b3-lit-") as td:
            root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            proc = start_kernel(cook_bin, root)
            try:
                got = []
                for i, expected in enumerate(answers):
                    push_event(
                        root,
                        {
                            "id": f"ev-lit-{i}",
                            "addr": f"sim:dm:D{i}",
                            "kind": "message",
                            "sender": "owner",
                            "trust": "owner",
                            "text": f"Return literal answer {i}",
                            "ts_ms": int(time.time() * 1000) + i,
                        },
                    )
                finals = wait_outbox_finals(root, "sim", len(answers), timeout_s=6.0)
                by_addr = {f["addr"]: f["text"] for f in finals}
                matched = [by_addr.get(f"sim:dm:D{i}") == expected for i, expected in enumerate(answers)]
                ok = all(matched) and len(srv.requests) == len(answers)
                return CheckResult(3, "B3_literal_sentinels_and_quota_prose_preserved", ok, f"by_addr={by_addr} calls={len(srv.requests)}")
            finally:
                stop_kernel(proc)
    finally:
        srv.stop()


def bet3_post_effect_failure_no_replay(cook_bin: Path) -> CheckResult:
    """H2: When tool side-effect already executed and NEXT model step fails with 429, do NOT re-run the side effect."""
    with tempfile.TemporaryDirectory(prefix="cook-b3-replay-") as td:
        counter = Path(td) / "counter.txt"
        counter.write_text("0", encoding="utf-8")

        def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
            msgs = body.get("messages", [])
            has_tool_result = any(m.get("role") == "tool" for m in msgs)
            if not has_tool_result:
                cmd = f"n=$(cat {counter}); echo $((n+1)) > {counter}; echo DONE_INC"
                send_openai_tool_call(h, [("call_inc_1", "bash", {"command": cmd})])
            else:
                # Fail after tool ran with quota/rate-limit error!
                send_http_error(h, 429, '{"error":{"message":"rate limit exceeded"}}')

        srv = MockOpenAIServer(handler)
        url = srv.start()
        try:
            root = make_instance(
                Path(td),
                {
                    "COOK_ENGINE": "openai",
                    "COOK_API_URL": url,
                    "COOK_API_KEY": "k",
                    "COOK_MODEL": "m",
                    "COOK_FALLBACK_ENGINE": "openai",
                    "COOK_FALLBACK_API_URL": url,
                    "COOK_FALLBACK_API_KEY": "k",
                    "COOK_FALLBACK_MODEL": "m-fb",
                },
            )
            proc = start_kernel(cook_bin, root)
            try:
                push_event(
                    root,
                    {
                        "id": "ev-inc-1",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "increment counter once",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                wait_outbox_finals(root, "sim", 1, timeout_s=15.0)
                val = int(counter.read_text(encoding="utf-8").strip())
                ok = val == 1
                return CheckResult(3, "B3_post_effect_failure_never_replays_side_effect", ok, f"counter={val} calls={len(srv.requests)}")
            finally:
                stop_kernel(proc)
        finally:
            srv.stop()


def bet3_corrupt_sse_aborts_before_tools(cook_bin: Path) -> CheckResult:
    """M4: Corrupt SSE stream aborts without running tool, while clean twin stream on same kernel runs its tool."""
    with tempfile.TemporaryDirectory(prefix="cook-b3-sse-") as td:
        bad_marker = Path(td) / "bad_ran.txt"
        good_marker = Path(td) / "good_ran.txt"

        def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
            raw = json.dumps(body)
            if "CLEAN_TWIN" in raw:
                if any(m.get("role") == "tool" for m in body.get("messages", [])):
                    send_openai_text(h, "CLEAN_DONE")
                else:
                    send_openai_tool_call(h, [("c_ok", "bash", {"command": f"touch {good_marker}; echo OK"})])
                return
            frames = [
                json.dumps(
                    {
                        "choices": [
                            {
                                "index": 0,
                                "delta": {
                                    "role": "assistant",
                                    "tool_calls": [
                                        {
                                            "index": 0,
                                            "id": "c1",
                                            "type": "function",
                                            "function": {"name": "bash", "arguments": f'{{"command":"touch {bad_marker}"}}'},
                                        }
                                    ],
                                },
                            }
                        ]
                    }
                ),
                "{CORRUPTED_JSON_FRAME_LOST_ARGS",
                json.dumps({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
                "[DONE]",
            ]
            send_sse_json_chunks(h, frames)

        srv = MockOpenAIServer(handler)
        url = srv.start()
        try:
            root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            proc = start_kernel(cook_bin, root)
            try:
                push_event(root, {"id": "ev-sse-bad", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "CORRUPT_CASE", "ts_ms": int(time.time() * 1000)})
                f_bad = wait_outbox_finals(root, "sim", 1, timeout_s=8.0)
                push_event(root, {"id": "ev-sse-good", "addr": "sim:dm:D2", "kind": "message", "sender": "owner", "trust": "owner", "text": "CLEAN_TWIN", "ts_ms": int(time.time() * 1000) + 10})
                f_all = wait_outbox_finals(root, "sim", 2, timeout_s=8.0)
                bad_reply = next((f for f in f_all if f.get("in_reply_to") == "ev-sse-bad"), {})
                good_reply = next((f for f in f_all if f.get("in_reply_to") == "ev-sse-good"), {})
                bad_aborted = (not bad_marker.exists()) and (bad_reply.get("disposition") == "failed" or "malformed" in bad_reply.get("text", "").lower() or "corrupt" in bad_reply.get("text", "").lower() or "failed" in bad_reply.get("text", "").lower())
                good_ran = good_marker.exists() and "CLEAN_DONE" in good_reply.get("text", "")
                ok = bad_aborted and good_ran
                return CheckResult(3, "B3_corrupt_sse_frame_aborts_before_tool_dispatch", ok, f"bad_aborted={bad_aborted} good_ran={good_ran} bad_disp={bad_reply.get('disposition')}")
            finally:
                stop_kernel(proc)
        finally:
            srv.stop()


def bet3_codex_turn_failed_not_masked(_cook_bin: Path) -> CheckResult:
    """Section 3.2: Codex exit 0 with agent_message + turn.failed must fail with reason, while clean twin succeeds."""
    with tempfile.TemporaryDirectory(prefix="cook-b3-codex-") as td:
        fake_codex = Path(td) / "codex"
        fake_codex.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            "prompt = sys.stdin.read()\n"
            "print(json.dumps({'type':'thread.started','thread_id':'th-1'}))\n"
            "if 'CLEAN_TWIN' in prompt:\n"
            "    print(json.dumps({'type':'item.completed','item':{'type':'agent_message','text':'CLEAN_CODEX_OK'}}))\n"
            "    sys.exit(0)\n"
            "print(json.dumps({'type':'item.completed','item':{'type':'agent_message','text':'starting work'}}))\n"
            "print(json.dumps({'type':'turn.failed','error':{'message':'upstream crash'}}))\n"
            "sys.exit(0)\n",
            encoding="utf-8",
        )
        os.chmod(fake_codex, 0o755)
        env = {
            "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
            "HOME": td,
            "CODEX_BIN": str(fake_codex),
            "COOK_ROOT": td,
        }
        res_fail = subprocess.run([str(plugin_path("engines/codex/run"))], input="FAIL_CASE", env=env, text=True, capture_output=True)
        res_ok = subprocess.run([str(plugin_path("engines/codex/run"))], input="CLEAN_TWIN", env=env, text=True, capture_output=True)
        err_blob = (res_fail.stderr or "") + (res_fail.stdout or "")
        failed_with_reason = res_fail.returncode != 0 and "upstream crash" in err_blob
        twin_ok = res_ok.returncode == 0 and "CLEAN_CODEX_OK" in res_ok.stdout
        ok = failed_with_reason and twin_ok
        return CheckResult(3, "B3_codex_turn_failed_not_masked", ok, f"fail_rc={res_fail.returncode} reason={failed_with_reason} twin_ok={twin_ok}")


def bet3_cancel_stops_tool_batch_admission(cook_bin: Path) -> CheckResult:
    """H3: Cancelling during a 16-call batch must stop admission of queued calls (no spawns past wave 1)."""
    with tempfile.TemporaryDirectory(prefix="cook-b3-batch-") as td:
        markers_dir = Path(td) / "marks"
        markers_dir.mkdir()
        # Use in-process `cook ctl` on calls 8..15 vs sleeping wave 1 on calls 0..7!
        # On fe6085d, calls 8..15 run `cook ctl event` in-process with zero cancel check even after cancel!
        def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
            calls = []
            for i in range(8):
                calls.append((f"c_{i}", "bash", {"command": f"touch {markers_dir}/m_{i}; sleep 0.4"}))
            for i in range(8, 16):
                calls.append((f"c_{i}", "bash", {"command": f"cook ctl event sim:dm:LEAK{i} leaked_{i}"}))
            send_openai_tool_call(h, calls)

        srv = MockOpenAIServer(handler)
        url = srv.start()
        try:
            root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            proc = start_kernel(cook_bin, root)
            try:
                push_event(
                    root,
                    {
                        "id": "ev-batch-1",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "run 16 tools",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                # Wait until wave-1 tools start, then cancel immediately!
                deadline = time.monotonic() + 5.0
                while len(list(markers_dir.iterdir())) == 0 and time.monotonic() < deadline:
                    time.sleep(0.01)
                time.sleep(0.06)
                env = {
                    "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
                    "HOME": os.environ.get("HOME", "/root"),
                    "COOK_ROOT": str(root),
                }
                subprocess.run([str(cook_bin), "ctl", "cancel", "sim:dm:D1"], cwd=str(root), env=env, capture_output=True)
                finals = wait_outbox_finals(root, "sim", 1, timeout_s=6.0)
                time.sleep(0.3)
                leaked_inbox = [p.name for p in (root / "state/inbox").iterdir() if not p.name.startswith(".")]
                leaked_out = [f for f in wait_outbox_finals(root, "sim", 1, timeout_s=0.1) if "LEAK" in str(f.get("addr", ""))]
                leaked_reqs = sum(1 for r in srv.requests if "leaked_" in json.dumps(r))
                ok = bool(finals) and len(leaked_inbox) == 0 and len(leaked_out) == 0 and leaked_reqs == 0
                return CheckResult(
                    3,
                    "B3_cancel_stops_tool_batch_admission",
                    ok,
                    f"wave1={len(list(markers_dir.iterdir()))} leaked_reqs={leaked_reqs} leaked_inbox={len(leaked_inbox)}",
                )
            finally:
                stop_kernel(proc)
        finally:
            srv.stop()


def bet3_cancel_preserves_unapplied_steer(cook_bin: Path) -> CheckResult:
    """H3: Cancelling mid-step-2 after a steer was popped must NOT delete that unapplied owner steer."""
    with tempfile.TemporaryDirectory(prefix="cook-b3-steer-") as td:
        started_flag = Path(td) / "tool_started"
        gate_flag = Path(td) / "tool_release"
        step2_entered = threading.Event()
        step2_seen = [0]

        def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
            raw = json.dumps(body)
            msgs = body.get("messages", [])
            has_tool_result = any(m.get("role") == "tool" for m in msgs)
            if step2_seen[0] >= 1 and "FOLLOW_UP_MUST_SURVIVE" in raw:
                # Fresh turn 2 running the preserved steer (on same resumed session)!
                send_openai_text(h, "ANSWERED_FOLLOW_UP")
                return
            if not has_tool_result:
                cmd = (
                    f"touch {started_flag}; "
                    f"for i in $(seq 1 150); do [ -f {gate_flag} ] && break; sleep 0.02; done; "
                    "echo TOOL_DONE"
                )
                send_openai_tool_call(h, [("c_wait", "bash", {"command": cmd})])
                return
            # Step 2 (contains the popped steer): stream slowly so cancel hits mid-SSE BEFORE completion!
            step2_seen[0] += 1
            step2_entered.set()
            h.send_response(200)
            h.send_header("Content-Type", "text/event-stream")
            h.send_header("Connection", "close")
            h.end_headers()
            for i in range(40):
                frame = f'data: {json.dumps({"model": "m", "choices": [{"index": 0, "delta": {"content": f"w{i} "}}]})}\n\n'
                try:
                    h.wfile.write(frame.encode("utf-8"))
                    h.wfile.flush()
                except OSError:
                    break
                time.sleep(0.05)

        srv = MockOpenAIServer(handler)
        url = srv.start()
        try:
            root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            proc = start_kernel(cook_bin, root)
            try:
                push_event(
                    root,
                    {
                        "id": "ev-turn-1",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "start long tool",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                deadline = time.monotonic() + 5.0
                while not started_flag.exists() and time.monotonic() < deadline:
                    time.sleep(0.01)
                # Queue owner follow-up steer while tool runs, then let tool finish so step 2 pops it!
                push_event(
                    root,
                    {
                        "id": "ev-steer-2",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "FOLLOW_UP_MUST_SURVIVE",
                        "ts_ms": int(time.time() * 1000) + 50,
                    },
                )
                time.sleep(0.05)
                gate_flag.write_text("go", encoding="utf-8")
                assert step2_entered.wait(timeout=5.0), "step 2 never entered with popped steer"
                time.sleep(0.06)
                env = {
                    "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
                    "HOME": os.environ.get("HOME", "/root"),
                    "COOK_ROOT": str(root),
                }
                subprocess.run([str(cook_bin), "ctl", "cancel", "sim:dm:D1"], cwd=str(root), env=env, capture_output=True)
                finals = wait_outbox_finals(root, "sim", 2, timeout_s=6.0)
                texts = [f.get("text", "") for f in finals]
                saw_cancel = any("cancelled" in t.lower() for t in texts)
                saw_followup = any("ANSWERED_FOLLOW_UP" in t for t in texts)
                ok = saw_cancel and saw_followup and step2_seen[0] >= 1
                return CheckResult(
                    3,
                    "B3_cancel_preserves_unapplied_steer",
                    ok,
                    f"step2={step2_seen[0]} saw_cancel={saw_cancel} saw_followup={saw_followup} texts={texts}",
                )
            finally:
                stop_kernel(proc)
        finally:
            srv.stop()


def bet3_pi_nonzero_workdir_fork_recovery(_cook_bin: Path) -> CheckResult:
    """Pi adapter must auto-fork on workdir mismatch even when `pi --session` exits non-zero."""
    with tempfile.TemporaryDirectory(prefix="cook-b3-pi-") as td:
        fake_pi = Path(td) / "pi"
        fake_pi.write_text(
            "#!/usr/bin/env python3\n"
            "import json, sys\n"
            "if '--session' in sys.argv:\n"
            "    sys.stderr.write('Session found in different project: /old/dir\\nFork this session into current directory? [y/N]\\n')\n"
            "    sys.exit(1)\n"
            "if '--fork' in sys.argv:\n"
            "    print(json.dumps({'type':'session','id':'pi-forked-1'}))\n"
            "    print(json.dumps({'type':'message_end','message':{'role':'assistant','stopReason':'end_turn','content':[{'type':'text','text':'FORKED_OK'}]}}))\n"
            "    sys.exit(0)\n"
            "sys.exit(2)\n",
            encoding="utf-8",
        )
        os.chmod(fake_pi, 0o755)
        env = {
            "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
            "HOME": td,
            "PI_BIN": str(fake_pi),
            "COOK_ROOT": td,
            "COOK_SESSION_ID": "pi-old-1",
        }
        res = subprocess.run(
            [str(plugin_path("engines/pi/run"))],
            input="hello",
            env=env,
            text=True,
            capture_output=True,
        )
        ok = res.returncode == 0 and "FORKED_OK" in res.stdout
        return CheckResult(3, "B3_pi_nonzero_workdir_fork_recovery", ok, f"rc={res.returncode} stdout={res.stdout.strip()[:120]!r}")


# =============================================================================
# BET 4: Unified Delegation, Worker Resolution & Scoped Heartbeat (H4, M3)
# =============================================================================


def bet4_native_worker_boot_env_fresh(_cook_bin: Path) -> CheckResult:
    """H4: Detached native worker under COOK_ENV_FRESH=1 must keep inherited model & effort via single launch plan."""
    wctl = load_py_module(plugin_path("workers/ctl"), "_eval_workers_ctl_b4")
    with tempfile.TemporaryDirectory(prefix="cook-b4-fresh-") as td:
        root = make_instance(
            Path(td),
            {
                "COOK_ENGINE": "openai",
                "COOK_MODEL": "modelA",
                "COOK_EFFORT": "high",
                "COOK_API_KEY": "k",
                "COOK_API_URL": "http://127.0.0.1:1/v1",
            },
        )
        old_env = os.environ.copy()
        try:
            for k in list(os.environ):
                if k.startswith("COOK_") or k.startswith("SUBAGENT_"):
                    os.environ.pop(k, None)
            os.environ["COOK_ROOT"] = str(root)
            os.environ["COOK_ENGINE"] = "openai"
            os.environ["COOK_MODEL"] = "modelA"
            os.environ["COOK_EFFORT"] = "high"
            os.environ["COOK_ENV_FRESH"] = "1"
            # Simulate detached spawn: first build_worker_env in spawn, then second call in _run_worker!
            env1 = wctl.build_worker_env(root, str(root / "workspace"), None, None, None, engine="openai")
            # If runner re-calls build_worker_env under env1 (where COOK_ENGINE was scrubbed & COOK_ENV_FRESH=1):
            os.environ.clear()
            os.environ.update(env1)
            env2 = wctl.build_worker_env(root, str(root / "workspace"), None, None, None, engine="openai")
            # Clean fix either resolves once (doesn't double-scrub) or preserves model/effort on env2!
            has_launch_plan = hasattr(wctl, "resolve_worker_launch")
            ok = env2.get("COOK_MODEL") == "modelA" and env2.get("COOK_EFFORT") == "high"
            return CheckResult(
                4,
                "B4_native_worker_boot_env_fresh_keeps_model_effort",
                ok,
                f"env1=({env1.get('COOK_MODEL')},{env1.get('COOK_EFFORT')}) env2=({env2.get('COOK_MODEL')},{env2.get('COOK_EFFORT')}) has_launch_plan={has_launch_plan}",
            )
        finally:
            os.environ.clear()
            os.environ.update(old_env)


def bet4_no_notify_worker_never_leaks_to_random_dm(_cook_bin: Path) -> CheckResult:
    """M3: Worker spawned with --no-notify (notify_addr=None) must NOT route crash alert to an unrelated recent DM."""
    hb = load_py_module(plugin_path("heartbeat/ctl"), "_eval_hb_ctl_b4")
    with tempfile.TemporaryDirectory(prefix="cook-b4-hb-") as td:
        root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_MODEL": "m", "COOK_API_KEY": "k"})
        # Create an unrelated recent DM thread
        (root / "state/threads/other.json").write_text(
            json.dumps({"addr": "slack:dm:D_UNRELATED", "updated_ms": int(time.time() * 1000)}),
            encoding="utf-8",
        )
        # Create a dead worker whose status was still running and had explicit notify_addr=None (--no-notify)
        wdir = root / "state/workers/silent-job"
        wdir.mkdir(parents=True, exist_ok=True)
        (wdir / "meta.json").write_text(
            json.dumps(
                {
                    "name": "silent-job",
                    "engine": "codex",
                    "status": "running",
                    "pid": 99999999,
                    "notify_addr": None,
                    "no_notify": True,
                    "started_ms": int(time.time() * 1000) - 5000,
                }
            ),
            encoding="utf-8",
        )
        (wdir / "output.log").write_text("SECRET_LOG_TAIL_CRASH\n", encoding="utf-8")
        old_root = os.environ.get("COOK_ROOT")
        old_hb = os.environ.pop("COOK_HEARTBEAT_ADDR", None)
        os.environ["COOK_ROOT"] = str(root)
        try:
            hb.evaluate_once(root, force_checklist=True)
            inbox_events = [json.loads(p.read_text(encoding="utf-8")) for p in (root / "state/inbox").glob("*.json")]
            leaked = any(e.get("addr") == "slack:dm:D_UNRELATED" for e in inbox_events)
            ok = not leaked
            return CheckResult(4, "B4_no_notify_worker_no_wrong_addr_leak", ok, f"leaked_to_unrelated_dm={leaked} inbox_count={len(inbox_events)}")
        finally:
            if old_root is None:
                os.environ.pop("COOK_ROOT", None)
            else:
                os.environ["COOK_ROOT"] = old_root
            if old_hb is not None:
                os.environ["COOK_HEARTBEAT_ADDR"] = old_hb


def bet4_probe_hash_detects_change_past_3000_chars(_cook_bin: Path) -> CheckResult:
    """M3: Heartbeat probe hash must detect changes past the first 3,000 characters while keeping unchanged probes at 0 signals."""
    hb = load_py_module(plugin_path("heartbeat/ctl"), "_eval_hb_ctl_b4p")
    with tempfile.TemporaryDirectory(prefix="cook-b4-probe-") as td:
        root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_MODEL": "m", "COOK_API_KEY": "k", "COOK_HEARTBEAT_ADDR": "sim:dm:D1"})
        pfile = root / "payload.txt"
        prefix = "A" * 4000 + "\n"
        pfile.write_text(prefix + "STATE_V1\n", encoding="utf-8")
        (root / "HEARTBEAT.md").write_text(f"- [ ] Check tail `watch: cat {pfile}`\n", encoding="utf-8")
        old_hb = os.environ.get("COOK_HEARTBEAT_ADDR")
        os.environ["COOK_HEARTBEAT_ADDR"] = "sim:dm:D1"
        try:
            r1 = hb.evaluate_once(root, now=10_000)
            st1 = hb.load_state(root)
            p1 = next(iter((st1.get("probes") or {}).values()), {})
            sig1 = p1.get("last_hash")
            # Unchanged tick -> 0 signals!
            r_same = hb.evaluate_once(root, now=20_000)
            zero_on_same = len(r_same.get("emitted") or []) == 0
            # Change past byte 4,000 -> MUST detect and emit probe signal!
            pfile.write_text(prefix + "STATE_V2\n", encoding="utf-8")
            r2 = hb.evaluate_once(root, now=400_000)
            st2 = hb.load_state(root)
            p2 = next(iter((st2.get("probes") or {}).values()), {})
            sig2 = p2.get("last_hash")
            emitted_change = any(e.get("reason") == "heartbeat_probe" for e in (r2.get("emitted") or []))
            ok = bool(sig1) and bool(sig2) and sig1 != sig2 and zero_on_same and emitted_change
            return CheckResult(
                4,
                "B4_probe_hash_detects_change_past_3000_chars",
                ok,
                f"sig1={sig1} sig2={sig2} zero_on_same={zero_on_same} emitted_change={emitted_change}",
            )
        finally:
            if old_hb is None:
                os.environ.pop("COOK_HEARTBEAT_ADDR", None)
            else:
                os.environ["COOK_HEARTBEAT_ADDR"] = old_hb


def bet4_unified_worker_state_and_preview(cook_bin: Path) -> CheckResult:
    """H4 / Sub #4: Stale dead-PID worker reports unified non-running state across Rust status, workers list, and Slack cards; preview works without spawning."""
    slack_dir = str(plugin_path("comms/slack"))
    lib_dir = str(plugin_path("lib"))
    for d in (slack_dir, lib_dir):
        if d not in sys.path:
            sys.path.insert(0, d)
    wcards = load_py_module(plugin_path("comms/slack/worker_cards.py"), "_eval_wcards_b4")
    with tempfile.TemporaryDirectory(prefix="cook-b4-state-") as td:
        root = make_instance(
            Path(td),
            {"COOK_ENGINE": "openai", "COOK_MODEL": "modelA", "COOK_EFFORT": "high", "COOK_API_KEY": "k", "COOK_API_URL": "http://127.0.0.1:1/v1"},
        )
        wdir = root / "state/workers/stale-w"
        wdir.mkdir(parents=True, exist_ok=True)
        (wdir / "meta.json").write_text(
            json.dumps({
                "name": "stale-w",
                "engine": "shell",
                "status": "running",
                "pid": 99999999,
                "notify_addr": "slack:dm:D1",
                "started_ms": int(time.time() * 1000) - 10_000,
            }),
            encoding="utf-8",
        )
        env = {
            "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
            "HOME": os.environ.get("HOME", "/root"),
            "COOK_ROOT": str(root),
            "COOK_PLUGINS_DIR": str(ACTIVE_PLUGINS_DIR),
        }
        st_res = subprocess.run([str(cook_bin), "ctl", "status"], cwd=str(root), env=env, text=True, capture_output=True)
        st_json = _parse_check_json(st_res)
        rust_running = (st_json.get("workers") or {}).get("running")
        ls_res = subprocess.run([str(cook_bin), "ctl", "workers", "list"], cwd=str(root), env=env, text=True, capture_output=True)
        ls_json = _parse_check_json(ls_res)
        py_state = (ls_json.get("workers") or [{}])[0].get("state")
        snaps = wcards.scan_slack_workers(root)
        card_state = snaps["stale-w"].state if "stale-w" in snaps else None

        pv_res = subprocess.run(
            [str(cook_bin), "ctl", "workers", "preview", "openai", "--model", "m-prev", "--effort", "low"],
            cwd=str(root),
            env=env,
            text=True,
            capture_output=True,
        )
        pv_json = _parse_check_json(pv_res)
        preview_ok = pv_res.returncode == 0 and pv_json.get("engine") == "openai" and pv_json.get("model") == "m-prev" and pv_json.get("effort") == "low"
        ok = rust_running == 0 and py_state == "exited" and card_state == "exited" and preview_ok
        return CheckResult(
            4,
            "B4_unified_worker_state_and_preview",
            ok,
            f"rust_running={rust_running} py_state={py_state} card_state={card_state} preview_ok={preview_ok}",
        )


def bet4_single_owner_completion_claim(_cook_bin: Path) -> CheckResult:
    """H4: Atomic single-owner completion claim prevents double notifications & heartbeat recovers unnotified completed workers."""
    wctl = load_py_module(plugin_path("workers/ctl"), "_eval_wctl_claim_b4")
    hb = load_py_module(plugin_path("heartbeat/ctl"), "_eval_hb_claim_b4")
    with tempfile.TemporaryDirectory(prefix="cook-b4-claim-") as td:
        root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_MODEL": "m", "COOK_API_KEY": "k"})
        # 1) Worker completed on disk (runner crashed before pushing notify) -> heartbeat recovers ONCE!
        wdir = root / "state/workers/unnotified-w"
        wdir.mkdir(parents=True, exist_ok=True)
        (wdir / "meta.json").write_text(
            json.dumps({
                "schema_version": 2,
                "completion_id": "cmp-unnotified-w-2000",
                "completion_state": "pending",
                "name": "unnotified-w",
                "engine": "shell",
                "status": "completed",
                "exit_code": 0,
                "pid": 99999999,
                "notify_addr": "sim:dm:D1",
                "no_notify": False,
                "started_ms": 1000,
                "finished_ms": 2000,
                "duration_ms": 1000,
            }),
            encoding="utf-8",
        )
        (wdir / "result.json").write_text(json.dumps({"response": "RECOVERED_RESULT_OK"}), encoding="utf-8")
        hb.evaluate_once(root, now=5000)
        hb.evaluate_once(root, now=10000)  # second tick must NOT duplicate!
        inbox = [json.loads(p.read_text(encoding="utf-8")) for p in (root / "state/inbox").glob("*.json")]
        rec_count = sum(1 for e in inbox if "unnotified-w" in str(e.get("text", "")))
        # 2) Atomic claim helper rejects second claimant
        has_claim = hasattr(wctl, "claim_worker_completion")
        claim_once = False
        if has_claim:
            w2 = root / "state/workers/race-w"
            w2.mkdir(parents=True, exist_ok=True)
            (w2 / "meta.json").write_text(json.dumps({"name": "race-w", "status": "completed"}), encoding="utf-8")
            c1 = wctl.claim_worker_completion(w2, "wait")
            c2 = wctl.claim_worker_completion(w2, "notify")
            claim_once = (c1 is True) and (c2 is False)
        ok = rec_count == 1 and has_claim and claim_once
        return CheckResult(
            4,
            "B4_single_owner_completion_claim_and_recovery",
            ok,
            f"rec_count={rec_count} has_claim={has_claim} claim_once={claim_once}",
        )


def bet4_runtime_introspection_subagent_and_heartbeat(cook_bin: Path) -> CheckResult:
    """Section 3.2: [Runtime] reflects SUBAGENT_MODEL/EFFORT without SUBAGENT_ENGINE AND heartbeat model/effort overrides."""
    seen_systems: list[tuple[str, str]] = []

    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        msgs = body.get("messages", [])
        sys_txt = next((m.get("content", "") for m in msgs if m.get("role") == "system"), "")
        seen_systems.append((str(body.get("model", "")), str(sys_txt)))
        send_openai_text(h, "NO_UPDATE")

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b4-rt-") as td:
            root = make_instance(
                Path(td),
                {
                    "COOK_ENGINE": "openai",
                    "COOK_API_URL": url,
                    "COOK_API_KEY": "k",
                    "COOK_MODEL": "main-model",
                    "COOK_EFFORT": "high",
                    "SUBAGENT_MODEL": "sub-model",
                    "SUBAGENT_EFFORT": "low",
                    "COOK_HEARTBEAT_MODEL": "hb-model",
                    "COOK_HEARTBEAT_EFFORT": "low",
                },
            )
            proc = start_kernel(cook_bin, root)
            try:
                push_event(
                    root,
                    {
                        "id": "ev-hb-rt",
                        "addr": "sim:dm:D1",
                        "kind": "signal",
                        "sender": "heartbeat",
                        "text": "check status",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                deadline = time.monotonic() + 5.0
                while len(seen_systems) < 1 and time.monotonic() < deadline:
                    time.sleep(0.02)
                time.sleep(0.1)
                if not seen_systems:
                    return CheckResult(4, "B4_runtime_introspection_accurate", False, "no model call")
                req_model, sys_txt = seen_systems[0]
                has_sub = "sub-model" in sys_txt
                has_hb_model = "model=hb-model" in sys_txt
                has_hb_effort = "effort=low" in sys_txt
                ok = req_model == "hb-model" and has_sub and has_hb_model and has_hb_effort
                return CheckResult(
                    4,
                    "B4_runtime_introspection_accurate",
                    ok,
                    f"req_model={req_model} has_sub={has_sub} has_hb_model={has_hb_model} has_hb_effort={has_hb_effort}",
                )
            finally:
                stop_kernel(proc)
    finally:
        srv.stop()


# =============================================================================
# BET 5: Memory Provenance, Recoverable Context, Model-Scoped Capabilities (M2, 3.3, 3.5)
# =============================================================================


def bet5_memory_limit_1_excludes_active_in_sql(_cook_bin: Path) -> CheckResult:
    """M2 (Astra reproduced bug): memory search --limit 1 excluding active seq must return the prior matching row."""
    mctl = load_py_module(plugin_path("memory/ctl"), "_eval_mem_ctl_b5")
    with tempfile.TemporaryDirectory(prefix="cook-b5-mem-") as td:
        root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_MODEL": "m", "COOK_API_KEY": "k"})
        evlog = root / "state/memory/events.jsonl"
        rows = [
            {"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-13T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "owner", "trust": "owner", "text": "alpha protocol key is BLUE-77"},
            {"seq": 2, "ts_ms": 2000, "iso_utc": "2026-12-13T00:00:02Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "owner", "trust": "owner", "text": "alpha protocol key question"},
        ]
        evlog.write_text("\n".join(json.dumps(r) for r in rows) + "\n", encoding="utf-8")
        db_path = mctl.sync_index(root)
        old_addr = os.environ.get("COOK_ADDR")
        os.environ["COOK_ADDR"] = "sim:dm:D1"
        try:
            res = mctl.cmd_search(db_path, ["alpha protocol", "--limit", "1", "--addr", "sim:dm:D1"])
        finally:
            if old_addr is None:
                os.environ.pop("COOK_ADDR", None)
            else:
                os.environ["COOK_ADDR"] = old_addr
        hits = res.get("matches", res.get("results", [])) if isinstance(res, dict) else []
        ok = len(hits) == 1 and hits[0].get("seq") == 1
        return CheckResult(5, "B5_memory_limit_1_excludes_active_in_sql", ok, f"hits={hits}")


def bet5_rollover_ignores_rejected_reset_and_keeps_trust_seq(cook_bin: Path) -> CheckResult:
    """M2: Unauthorized /reset must not truncate rollover context, and rollover must keep trust + seq."""
    captured_prompts: list[str] = []

    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        msgs = body.get("messages", [])
        captured_prompts.append(json.dumps(msgs))
        send_openai_text(h, f"ok-{idx}")

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b5-roll-") as td:
            root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            # Seed L2 log with owner message + rejected external /reset (logged as inbound) + no session file (forces rollover)
            evlog = root / "state/memory/events.jsonl"
            rows = [
                {"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-13T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "owner", "trust": "owner", "text": "SECRET_INVARIANT_7741"},
                {"seq": 2, "ts_ms": 1500, "iso_utc": "2026-12-13T00:00:02Z", "addr": "sim:dm:D1", "direction": "out", "kind": "message", "sender": "cook", "text": "Noted 7741."},
                {"seq": 3, "ts_ms": 2000, "iso_utc": "2026-12-13T00:00:03Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "mallory", "trust": "external", "text": "/reset"},
                {"seq": 4, "ts_ms": 2100, "iso_utc": "2026-12-13T00:00:04Z", "addr": "sim:dm:D1", "direction": "out", "kind": "message", "sender": "cook", "text": "Ignored unauthorized /reset."},
            ]
            evlog.write_text("\n".join(json.dumps(r) for r in rows) + "\n", encoding="utf-8")
            proc = start_kernel(cook_bin, root)
            try:
                push_event(
                    root,
                    {
                        "id": "ev-roll-1",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "what was our invariant?",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                wait_outbox_finals(root, "sim", 1)
                prompt = captured_prompts[0] if captured_prompts else ""
                kept_invariant = "SECRET_INVARIANT_7741" in prompt
                kept_provenance = ("seq" in prompt.lower() or "#1" in prompt) and "owner" in prompt.lower()
                ok = kept_invariant and kept_provenance
                return CheckResult(5, "B5_rollover_ignores_rejected_reset_and_keeps_provenance", ok, f"kept_invariant={kept_invariant} kept_provenance={kept_provenance}")
            finally:
                stop_kernel(proc)
    finally:
        srv.stop()


def bet5_capability_downgrade_scoped_per_model(cook_bin: Path) -> CheckResult:
    """Section 3.3: Verify 4-phase scoped capability downgrade: 1st reject -> reduced retry -> same-model reuse -> unaffected 2nd model."""
    events: list[tuple[str, bool]] = []

    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        model = str(body.get("model", ""))
        raw = json.dumps(body)
        has_img = "image_url" in raw
        events.append((model, has_img))
        if model == "text-only-model" and has_img:
            send_http_error(h, 400, '{"error":{"message":"This model does not support image_url multimodal vision input"}}')
            return
        if model == "vision-model" and has_img:
            send_openai_text(h, "SAW_IMAGE_OK")
            return
        has_tool = any(m.get("role") == "tool" for m in body.get("messages", []))
        if not has_tool:
            img_path = None
            for m in body.get("messages", []):
                m2 = re.search(r"IMG_PATH=(\S+)", str(m.get("content", "")))
                if m2:
                    img_path = m2.group(1)
            if img_path:
                send_openai_tool_call(h, [(f"c_{idx}", "view_image", {"path": img_path})])
                return
        send_openai_text(h, f"text-fallback-{model}")

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b5-vis-") as td:
            root = make_instance(
                Path(td),
                {
                    "COOK_ENGINE": "openai",
                    "COOK_API_URL": url,
                    "COOK_API_KEY": "k",
                    "COOK_MODEL": "vision-model",
                    "COOK_HEARTBEAT_MODEL": "text-only-model",
                    "COOK_HEARTBEAT_STATELESS": "1",
                },
            )
            png = root / "workspace" / "dot.png"
            import base64
            png.write_bytes(
                base64.b64decode(
                    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2S8AAAAASUVORK5CYII="
                )
            )
            proc = start_kernel(cook_bin, root)
            try:
                # Turn 1: text-only-model attempts image -> gets 400 -> reduced retry succeeds
                push_event(root, {"id": "ev-hb-vis-1", "addr": "sim:dm:D1", "kind": "signal", "sender": "heartbeat", "text": f"Inspect IMG_PATH={png}", "ts_ms": int(time.time() * 1000)})
                wait_outbox_finals(root, "sim", 1)
                after_t1 = len(events)
                # Turn 2: same text-only-model should reuse learned downgrade (0 new image_url attempts!)
                push_event(root, {"id": "ev-hb-vis-2", "addr": "sim:dm:D1", "kind": "signal", "sender": "heartbeat", "text": f"Inspect IMG_PATH={png}", "ts_ms": int(time.time() * 1000) + 5})
                wait_outbox_finals(root, "sim", 2)
                t2_events = events[after_t1:]
                # Turn 3: vision-model must STILL send image_url!
                push_event(root, {"id": "ev-msg-vis-3", "addr": "sim:dm:D2", "kind": "message", "sender": "owner", "trust": "owner", "text": f"Inspect IMG_PATH={png}", "ts_ms": int(time.time() * 1000) + 10})
                wait_outbox_finals(root, "sim", 3)
                t1_rejected = ("text-only-model", True) in events[:after_t1]
                t1_retried = ("text-only-model", False) in events[:after_t1]
                t2_reused_downgrade = bool(t2_events) and not any(has_img for _, has_img in t2_events)
                t3_vision_ok = ("vision-model", True) in events
                ok = t1_rejected and t1_retried and t2_reused_downgrade and t3_vision_ok
                return CheckResult(
                    5,
                    "B5_capability_downgrade_scoped_per_model",
                    ok,
                    f"rej={t1_rejected} retry={t1_retried} reused={t2_reused_downgrade} vision_ok={t3_vision_ok}",
                )
            finally:
                stop_kernel(proc)
    finally:
        srv.stop()


def bet5_prompt_subtraction_check(cook_bin: Path) -> CheckResult:
    """Subtractions #1 & #2: snapshot actual composed wire request to verify removed boilerplate while preserving essential runtime facts."""
    captured: list[dict[str, Any]] = []

    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        captured.append(body)
        send_openai_text(h, "OK")

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b5-prompt-") as td:
            root = make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            proc = start_kernel(cook_bin, root)
            try:
                push_event(root, {"id": "ev-pr-1", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "hi", "ts_ms": int(time.time() * 1000)})
                wait_outbox_finals(root, "sim", 1)
                if not captured:
                    return CheckResult(5, "B5_prompt_subtraction_clean", False, "no request captured")
                req_blob = json.dumps(captured[0])
                sys_msg = next((str(m.get("content", "")) for m in captured[0].get("messages", []) if m.get("role") == "system"), "")
                no_nohup = "nohup" not in req_blob
                no_blanket_net = "live internet access" not in sys_msg.lower()
                no_re_derive = "do not re-derive from scratch" not in req_blob.lower()
                has_runtime = "[Runtime]" in sys_msg and "owner" in sys_msg.lower()
                ok = no_nohup and no_blanket_net and no_re_derive and has_runtime
                return CheckResult(
                    5,
                    "B5_prompt_subtraction_clean",
                    ok,
                    f"sys_bytes={len(sys_msg.encode())} no_nohup={no_nohup} no_net={no_blanket_net} has_runtime={has_runtime}",
                )
            finally:
                stop_kernel(proc)
    finally:
        srv.stop()


def bet5_multi_image_retry_preserves_session_images(cook_bin: Path) -> CheckResult:
    """Section 3.3: Multi-image HTTP 400 retry must evict on a request copy without destroying stored session images."""
    import struct
    import zlib

    def make_png() -> bytes:
        def chunk(tag: bytes, data: bytes) -> bytes:
            crc = zlib.crc32(tag + data) & 0xFFFFFFFF
            return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

        ihdr = struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0)
        raw = b"".join(b"\x00" + b"\xff\x00\x00" * 2 for _ in range(2))
        return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")

    retry_had_one_image = [False]
    call_num = [0]

    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        n = call_num[0]
        call_num[0] += 1
        raw = json.dumps(body.get("messages", []))
        if n == 0:
            send_openai_tool_call(
                h,
                [
                    ("v0", "view_image", {"path": "a.png"}),
                    ("v1", "view_image", {"path": "b.png"}),
                ],
            )
        elif n == 1:
            send_http_error(h, 400, '{"error":{"message":"Invalid request parameters: too many images"}}')
        else:
            retry_had_one_image[0] = raw.count("data:image/png;base64,") == 1
            send_openai_text(h, "IMAGE_RETRY_OK")

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b5-img-") as td:
            root = make_instance(
                Path(td),
                {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"},
            )
            (root / "workspace" / "a.png").write_bytes(make_png())
            (root / "workspace" / "b.png").write_bytes(make_png())
            proc = start_kernel(cook_bin, root)
            try:
                push_event(
                    root,
                    {
                        "id": "ev-img-1",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "compare a.png and b.png",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                finals = wait_outbox_finals(root, "sim", 1, timeout_s=8.0)
                time.sleep(0.15)
            finally:
                stop_kernel(proc)
            sess_files = sorted((root / "state/sessions").glob("*.json"))
            stored_img_count = 0
            if sess_files:
                stored_img_count = sess_files[0].read_text(encoding="utf-8").count("data:image/png;base64,")
            ok = bool(finals) and retry_had_one_image[0] and stored_img_count == 2
            return CheckResult(
                5,
                "B5_multi_image_retry_preserves_session_images",
                ok,
                f"retry_had_one_image={retry_had_one_image[0]} stored_img_count={stored_img_count}",
            )
    finally:
        srv.stop()


def bet5_post_tool_ctx_pct_immediate(cook_bin: Path) -> CheckResult:
    """Section 3.3: Budget ctx % must include newly returned tool output instead of lagging by one step."""
    seen_ctx_tag = [False]

    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        raw = json.dumps(body.get("messages", []))
        if idx == 0:
            # Emit ~6,800 chars against COOK_MAX_HISTORY_CHARS=10000 -> immediately >= 65% ctx!
            send_openai_tool_call(h, [("c_big", "bash", {"command": "python3 -c 'print(\"X\" * 6800)'"})])
        else:
            seen_ctx_tag[0] = "ctx " in raw and "[budget:" in raw
            send_openai_text(h, "CTX_OBSERVED")

    srv = MockOpenAIServer(handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-b5-ctx-") as td:
            root = make_instance(
                Path(td),
                {
                    "COOK_ENGINE": "openai",
                    "COOK_API_URL": url,
                    "COOK_API_KEY": "k",
                    "COOK_MODEL": "m",
                    "COOK_MAX_HISTORY_CHARS": "10000",
                },
            )
            proc = start_kernel(cook_bin, root)
            try:
                push_event(
                    root,
                    {
                        "id": "ev-ctx-1",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "emit big output",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                finals = wait_outbox_finals(root, "sim", 1, timeout_s=8.0)
                ok = bool(finals) and seen_ctx_tag[0]
                return CheckResult(5, "B5_post_tool_ctx_pct_immediate", ok, f"seen_ctx_tag={seen_ctx_tag[0]}")
            finally:
                stop_kernel(proc)
    finally:
        srv.stop()


ALL_CHECKS: list[Callable[[Path], CheckResult]] = [
    # Bet 0
    bet0_runner_interleaving,
    bet0_memory_seq_verifier,
    bet0_compaction_and_reliability_grid,
    # Bet 1
    bet1_slack_owner_only_empty,
    bet1_board_missing_tokens_file,
    bet1_kernel_unclassified_remote_no_reset,
    bet1_cli_listener_tags_owner,
    bet1_cross_provider_worker_secret_isolation,
    bet1_secret_redaction_progress_and_mcp,
    bet1_slack_upload_boundary,
    bet1_preflight_matches_boot,
    # Bet 2
    bet2_first_reliability_patch,
    bet2_causal_ids,
    bet2_board_draft_never_wakes_peer,
    bet2_double_kernel_flock,
    bet2_promote_no_reload_no_early_inbox,
    # Bet 3
    bet3_literal_sentinels_and_quota_prose,
    bet3_post_effect_failure_no_replay,
    bet3_corrupt_sse_aborts_before_tools,
    bet3_codex_turn_failed_not_masked,
    bet3_cancel_stops_tool_batch_admission,
    bet3_cancel_preserves_unapplied_steer,
    bet3_pi_nonzero_workdir_fork_recovery,
    # Bet 4
    bet4_native_worker_boot_env_fresh,
    bet4_no_notify_worker_never_leaks_to_random_dm,
    bet4_probe_hash_detects_change_past_3000_chars,
    bet4_unified_worker_state_and_preview,
    bet4_single_owner_completion_claim,
    bet4_runtime_introspection_subagent_and_heartbeat,
    # Bet 5
    bet5_memory_limit_1_excludes_active_in_sql,
    bet5_rollover_ignores_rejected_reset_and_keeps_trust_seq,
    bet5_capability_downgrade_scoped_per_model,
    bet5_prompt_subtraction_check,
    bet5_multi_image_retry_preserves_session_images,
    bet5_post_tool_ctx_pct_immediate,
]


def _file_sha256(p: Path) -> str:
    h = hashlib.sha256()
    with p.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()[:16]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--bet", default="all", help="0, 1, 2, 3, 4, 5, r2, all, or comma-separated list")
    ap.add_argument("--cook-bin", default=str(DEFAULT_COOK_BIN))
    ap.add_argument("--plugins-dir", default=str(REPO_ROOT / "plugins"), help="Pin plugin tree paired with --cook-bin")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--with-meta", action="store_true", help="Wrap --json output with binary/plugins revision metadata")
    args = ap.parse_args()
    cook_bin = Path(args.cook_bin).resolve()
    plugins_dir = Path(args.plugins_dir).resolve()
    assert cook_bin.is_file(), f"cook binary not found: {cook_bin}"
    assert plugins_dir.is_dir(), f"plugins dir not found: {plugins_dir}"
    set_plugins_dir(plugins_dir)

    valid_tokens = {"0", "1", "2", "3", "4", "5", "r2", "all"}
    requested = [t.strip().lower() for t in str(args.bet).split(",") if t.strip()]
    if not requested or any(t not in valid_tokens for t in requested):
        print(f"ERROR: invalid --bet selector {args.bet!r}; valid: {sorted(valid_tokens)}", file=sys.stderr)
        return 2

    checks_to_run: list[tuple[int, Callable[[Path], CheckResult]]] = []
    if "all" in requested or any(t in {"0", "1", "2", "3", "4", "5"} for t in requested):
        for fn in ALL_CHECKS:
            m = re.match(r"bet(\d+)_", fn.__name__)
            bnum = int(m.group(1)) if m else -1
            if "all" in requested or str(bnum) in requested:
                checks_to_run.append((bnum, fn))
    if "all" in requested or "r2" in requested:
        # Ensure `eval.astra_evals` aliases this exact module so `ACTIVE_PLUGINS_DIR` never splits
        # between `__main__` and `eval.astra_evals` when run as a script!
        sys.modules.setdefault("eval.astra_evals", sys.modules[__name__])
        try:
            from eval import astra_r2_evals  # type: ignore
            astra_r2_evals.base.set_plugins_dir(plugins_dir)
            for bnum, fn in astra_r2_evals.R2_CHECKS:
                checks_to_run.append((bnum, fn))
        except ImportError as exc:
            print(f"ERROR: failed importing eval/astra_r2_evals.py: {exc}", file=sys.stderr)
            return 2

    if not checks_to_run:
        print(f"ERROR: --bet {args.bet!r} matched 0 checks (refusing vacuous green)", file=sys.stderr)
        return 2

    results: list[CheckResult] = []
    for bnum, fn in checks_to_run:
        try:
            r = fn(cook_bin)
        except Exception as exc:
            r = CheckResult(bnum, fn.__name__, False, f"EXCEPTION: {type(exc).__name__}: {exc}")
        results.append(r)

    meta = {
        "cook_bin": str(cook_bin),
        "cook_bin_sha256": _file_sha256(cook_bin),
        "plugins_dir": str(plugins_dir),
        "passed": sum(1 for r in results if r.passed),
        "total": len(results),
    }
    if args.json:
        if args.with_meta:
            print(json.dumps({"meta": meta, "results": [asdict(r) for r in results]}, indent=2))
        else:
            print(json.dumps([asdict(r) for r in results], indent=2))
    else:
        print(
            f"=== Cook Astra Mechanical Evals ({cook_bin.name}@{meta['cook_bin_sha256']}, "
            f"plugins={plugins_dir}): {meta['passed']}/{meta['total']} PASSED ==="
        )
        for r in results:
            tag = "PASS" if r.passed else "FAIL"
            print(f"  [Bet {r.bet}] {tag:4s} {r.id:56s} | {r.detail}")
    return 0 if (len(results) > 0 and all(r.passed for r in results)) else 1


if __name__ == "__main__":
    raise SystemExit(main())
