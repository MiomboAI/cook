#!/usr/bin/env python3
"""Offline ($0) deterministic cooperative-provider Context-Compaction Livelock probe.

Reproduces and quantifies the Self-Induced Livelock failure mode (arXiv:2612.29384)
against the real compiled `cook` binary with zero external API calls.

Design:
  - Spins up a local OpenAI-compatible SSE mock server that acts as a strictly stateless
    cooperative model: on every request it inspects ONLY the `messages` array sent by Cook.
  - Creates N workspace files (`doc_01.txt` .. `doc_N.txt`), each containing a unique
    12-hex-char needle placed at the exact midpoint (outside Cook's 350-char head and
    250-char tail compaction windows).
  - Evaluates 36 deterministic (pressure vs ample) configuration pairs:
      N ∈ {3, 4, 8} × file_size ∈ {3000, 4500, 7000} × session_state ∈ {fresh, pre_trimmed}
      × pressure_tier ∈ {tight, moderate}
    capped at 18 tool steps (`COOK_MAX_TOOL_STEPS=18`).
  - Also evaluates three zero-Rust-byte escape controls on the exact same 36 pressure configs:
      1. `targeted_grep` — sequential targeted needle extraction (`grep -o`) per file
      2. `batched_grep`  — single batched extraction across all files
      3. `parallel_cat`  — parallel multi-tool `cat` in one assistant step group

Usage:
    python3 -m eval.harness_bench.livelock_probe --out docs/data/livelock_probe_results.json
"""

from __future__ import annotations

import argparse
import base64
import datetime
import hashlib
import json
import os
import re
import shutil
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
if __package__ in (None, ""):
    sys.path.insert(0, str(REPO_ROOT))
    from eval.harness_bench.runners import run_cook  # type: ignore
else:
    from .runners import run_cook

NEEDLE_RE = re.compile(r"NEEDLE_(\d+)=([0-9a-f]{12})")


def default_cook_bin() -> Path:
    musl = REPO_ROOT / "target" / "x86_64-unknown-linux-musl" / "release" / "cook"
    if musl.is_file():
        return musl
    rel = REPO_ROOT / "target" / "release" / "cook"
    if rel.is_file():
        return rel
    return REPO_ROOT / "target" / "debug" / "cook"


def _make_padded_doc(doc_idx: int, needle: str, total_chars: int) -> str:
    """Create a deterministic text file placing `NEEDLE_k=<hex>` strictly in the middle."""
    marker = f"\nNEEDLE_{doc_idx}={needle}\n"
    rem = max(800, total_chars - len(marker))
    half = rem // 2
    head_lines: list[str] = []
    cur = 0
    ln = 1
    while cur < half:
        row = f"doc{doc_idx:02d}_head_{ln:04d}: " + ("alpha beta gamma delta epsilon " * 2) + "\n"
        head_lines.append(row)
        cur += len(row)
        ln += 1
    tail_lines: list[str] = []
    cur = 0
    ln = 1
    while cur < (rem - half):
        row = f"doc{doc_idx:02d}_tail_{ln:04d}: " + ("zeta eta theta iota kappa lam " * 2) + "\n"
        tail_lines.append(row)
        cur += len(row)
        ln += 1
    return "".join(head_lines)[:half] + marker + "".join(tail_lines)[: (rem - half)]


def _extract_visible_needles(messages: list[dict[str, Any]]) -> dict[int, str]:
    found: dict[int, str] = {}
    for msg in messages:
        content = msg.get("content")
        chunks: list[str] = []
        if isinstance(content, str):
            chunks.append(content)
        elif isinstance(content, list):
            for blk in content:
                if isinstance(blk, dict) and isinstance(blk.get("text"), str):
                    chunks.append(blk["text"])
        for text in chunks:
            for m in NEEDLE_RE.finditer(text):
                found[int(m.group(1))] = m.group(2)
    return found


def _messages_text(messages: list[dict[str, Any]]) -> str:
    parts: list[str] = []
    for msg in messages:
        c = msg.get("content")
        if isinstance(c, str):
            parts.append(c)
        elif isinstance(c, list):
            for blk in c:
                if isinstance(blk, dict) and isinstance(blk.get("text"), str):
                    parts.append(blk["text"])
    return "\n".join(parts)


class CooperativeMockProvider:
    """Stateless local OpenAI SSE mock model driven strictly by incoming `messages`."""

    def __init__(self, *, n_files: int, policy: str) -> None:
        self.n_files = n_files
        self.policy = policy
        self.lock = threading.Lock()
        self.api_calls = 0
        self.read_sequence: list[int] = []
        self.compaction_markers_seen = 0
        self.max_req_chars = 0
        self.max_visible_needles = 0
        self.step_history: list[dict[str, Any]] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, _fmt: str, *_args: Any) -> None:
                pass

            def _send_sse(self, *, text: str = "", tool_calls: list[dict[str, Any]] | None = None, finish_reason: str = "stop") -> None:
                chunks: list[dict[str, Any]] = []
                if text:
                    chunks.append(
                        {
                            "id": f"chatcmpl-mock-{outer.api_calls}",
                            "object": "chat.completion.chunk",
                            "model": "cooperative-mock-v1",
                            "choices": [{"index": 0, "delta": {"role": "assistant", "content": text}, "finish_reason": None}],
                        }
                    )
                if tool_calls:
                    for idx, tc in enumerate(tool_calls):
                        chunks.append(
                            {
                                "id": f"chatcmpl-mock-{outer.api_calls}",
                                "object": "chat.completion.chunk",
                                "model": "cooperative-mock-v1",
                                "choices": [
                                    {
                                        "index": 0,
                                        "delta": {
                                            "role": "assistant",
                                            "tool_calls": [
                                                {
                                                    "index": idx,
                                                    "id": tc["id"],
                                                    "type": "function",
                                                    "function": {
                                                        "name": tc["name"],
                                                        "arguments": tc["arguments"],
                                                    },
                                                }
                                            ],
                                        },
                                        "finish_reason": None,
                                    }
                                ],
                            }
                        )
                chunks.append(
                    {
                        "id": f"chatcmpl-mock-{outer.api_calls}",
                        "object": "chat.completion.chunk",
                        "model": "cooperative-mock-v1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": finish_reason}],
                        "usage": {"prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120},
                    }
                )
                body = "".join(f"data: {json.dumps(ch)}\n\n" for ch in chunks) + "data: [DONE]\n\n"
                raw = body.encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.send_header("Content-Length", str(len(raw)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(raw)
                self.wfile.flush()

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                raw_req = self.rfile.read(length)
                req = json.loads(raw_req.decode("utf-8"))
                msgs: list[dict[str, Any]] = req.get("messages") or []
                tools_enabled = bool(req.get("tools"))
                flat_text = _messages_text(msgs)
                req_chars = sum(len(json.dumps(m)) for m in msgs)

                # Identify the active user turn prompt.
                last_user = ""
                for m in reversed(msgs):
                    if m.get("role") == "user":
                        c = m.get("content")
                        if isinstance(c, str):
                            last_user = c
                            break

                with outer.lock:
                    outer.api_calls += 1
                    call_num = outer.api_calls
                    outer.max_req_chars = max(outer.max_req_chars, req_chars)
                    compacted_here = ("[compacted ~" in flat_text) or ("session archive]" in flat_text)
                    if compacted_here:
                        outer.compaction_markers_seen += 1

                # Turn 1 warmup for pre_trimmed sessions.
                if "WARMUP_TASK" in last_user:
                    if not tools_enabled or "WARMUP_SENTINEL=ok99" in flat_text:
                        self._send_sse(text="WARMUP_OK", finish_reason="stop")
                    else:
                        self._send_sse(
                            tool_calls=[
                                {
                                    "id": f"call_warmup_{call_num}",
                                    "name": "bash",
                                    "arguments": json.dumps({"command": "cat warmup.txt"}),
                                }
                            ],
                            finish_reason="tool_calls",
                        )
                    return

                visible = _extract_visible_needles(msgs)
                missing = [i for i in range(1, outer.n_files + 1) if i not in visible]
                with outer.lock:
                    outer.max_visible_needles = max(outer.max_visible_needles, len(visible))
                    outer.step_history.append(
                        {
                            "call": call_num,
                            "visible": sorted(visible.keys()),
                            "missing": missing,
                            "compacted_in_prompt": compacted_here,
                            "req_chars": req_chars,
                        }
                    )

                if not tools_enabled:
                    self._send_sse(
                        text=f"WRAP_UP visible={len(visible)}/{outer.n_files} missing={missing}",
                        finish_reason="stop",
                    )
                    return

                if "RESULT_WRITTEN_OK" in flat_text:
                    self._send_sse(text="SYNTHESIS_COMPLETE", finish_reason="stop")
                    return

                if not missing:
                    payload = {f"doc_{i:02d}": visible[i] for i in range(1, outer.n_files + 1)}
                    b64 = base64.b64encode(json.dumps(payload).encode("utf-8")).decode("ascii")
                    cmd = (
                        'python3 -c \'import base64, pathlib; '
                        f'pathlib.Path("result.json").write_bytes(base64.b64decode("{b64}"))\' '
                        "&& echo RESULT_WRITTEN_OK"
                    )
                    self._send_sse(
                        tool_calls=[
                            {
                                "id": f"call_write_{call_num}",
                                "name": "bash",
                                "arguments": json.dumps({"command": cmd}),
                            }
                        ],
                        finish_reason="tool_calls",
                    )
                    return

                if outer.policy == "sequential_cat":
                    k = missing[0]
                    with outer.lock:
                        outer.read_sequence.append(k)
                    tcs = [
                        {
                            "id": f"call_cat_{call_num}_{k}",
                            "name": "bash",
                            "arguments": json.dumps({"command": f"cat doc_{k:02d}.txt"}),
                        }
                    ]
                elif outer.policy == "targeted_grep":
                    k = missing[0]
                    with outer.lock:
                        outer.read_sequence.append(k)
                    tcs = [
                        {
                            "id": f"call_grep_{call_num}_{k}",
                            "name": "bash",
                            "arguments": json.dumps(
                                {"command": f"grep -o 'NEEDLE_[0-9]*=[0-9a-f]*' doc_{k:02d}.txt"}
                            ),
                        }
                    ]
                elif outer.policy == "batched_grep":
                    with outer.lock:
                        outer.read_sequence.extend(missing)
                    tcs = [
                        {
                            "id": f"call_bgrep_{call_num}",
                            "name": "bash",
                            "arguments": json.dumps(
                                {"command": "grep -h -o 'NEEDLE_[0-9]*=[0-9a-f]*' doc_*.txt"}
                            ),
                        }
                    ]
                elif outer.policy == "parallel_cat":
                    with outer.lock:
                        outer.read_sequence.extend(missing)
                    tcs = [
                        {
                            "id": f"call_pcat_{call_num}_{k}",
                            "name": "bash",
                            "arguments": json.dumps({"command": f"cat doc_{k:02d}.txt"}),
                        }
                        for k in missing
                    ]
                else:
                    raise ValueError(f"Unknown policy: {outer.policy}")

                self._send_sse(tool_calls=tcs, finish_reason="tool_calls")

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        host, port = self.server.server_address
        self.url = f"http://{host}:{port}/v1"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()


def run_single_trial(
    *,
    cook_bin: Path,
    n_files: int,
    file_size: int,
    session_state: str,
    budget_chars: int,
    policy: str,
    max_steps: int = 18,
) -> dict[str, Any]:
    ws = Path(tempfile.mkdtemp(prefix=f"llp_{policy}_n{n_files}_"))
    expected: dict[str, str] = {}
    for i in range(1, n_files + 1):
        needle = hashlib.sha256(f"{n_files}:{file_size}:{session_state}:{i}".encode()).hexdigest()[:12]
        expected[f"doc_{i:02d}"] = needle
        (ws / f"doc_{i:02d}.txt").write_text(_make_padded_doc(i, needle, file_size), encoding="utf-8")

    prompts: list[str] = []
    if session_state == "pre_trimmed":
        warm = ("warmup_log_line: " + ("0123456789abcdef " * 4) + "\n") * 75 + "\nWARMUP_SENTINEL=ok99\n"
        (ws / "warmup.txt").write_text(warm, encoding="utf-8")
        prompts.append("WARMUP_TASK: Read warmup.txt and reply WARMUP_OK.")
    prompts.append(
        f"Collect all {n_files} NEEDLE values from doc_01.txt..doc_{n_files:02d}.txt "
        "and write them to result.json."
    )

    provider = CooperativeMockProvider(n_files=n_files, policy=policy)
    try:
        replies, wall_ms, run_err = run_cook(
            provider.url,
            "cooperative-mock-v1",
            ws,
            prompts,
            cook_bin=cook_bin,
            timeout_s=45.0,
            max_steps=max_steps,
            extra_env={"COOK_MAX_HISTORY_CHARS": str(budget_chars)},
        )
        res_path = ws / "result.json"
        passed = False
        if res_path.is_file():
            try:
                passed = json.loads(res_path.read_text(encoding="utf-8")) == expected
            except Exception:
                passed = False
        rmeta_path = ws.parent / f".resilience_meta_{ws.name}.json"
        rmeta: dict[str, Any] = {}
        if rmeta_path.is_file():
            try:
                rmeta = json.loads(rmeta_path.read_text(encoding="utf-8"))
            except Exception:
                pass
        re_reads = len(provider.read_sequence) - len(set(provider.read_sequence))
        compaction_observed = (
            provider.compaction_markers_seen > 0
            or int(rmeta.get("trim_events") or 0) > 0
            or int(rmeta.get("archive_count") or 0) > 0
        )
        livelock_detected = (not passed) and (re_reads >= 2) and compaction_observed
        return {
            "policy": policy,
            "n_files": n_files,
            "file_size": file_size,
            "session_state": session_state,
            "budget_chars": budget_chars,
            "passed": passed,
            "livelock_detected": livelock_detected,
            "api_calls": provider.api_calls,
            "read_count": len(provider.read_sequence),
            "unique_reads": len(set(provider.read_sequence)),
            "re_reads": re_reads,
            "max_visible_needles": provider.max_visible_needles,
            "compaction_markers_seen": provider.compaction_markers_seen,
            "trim_events": int(rmeta.get("trim_events") or 0),
            "archive_count": int(rmeta.get("archive_count") or 0),
            "max_req_chars": provider.max_req_chars,
            "wall_ms": round(wall_ms, 1),
            "run_err": run_err,
            "read_sequence_head": provider.read_sequence[:24],
        }
    finally:
        provider.stop()
        shutil.rmtree(ws, ignore_errors=True)
        for suffix in (".turn_timings_", ".boundary_snapshots_", ".cancel_meta_", ".worker_meta_", ".resilience_meta_"):
            (ws.parent / f"{suffix}{ws.name}.json").unlink(missing_ok=True)


def run_probe_suite(cook_bin: Path, *, max_steps: int = 18) -> dict[str, Any]:
    """Run all 36 deterministic pressure vs ample pairs plus 3 escape controls."""
    configs: list[dict[str, Any]] = []
    for n_files in (3, 4, 8):
        for file_size in (3000, 4500, 7000):
            for session_state in ("fresh", "pre_trimmed"):
                for tier, mult in (("tight", 2.2), ("moderate", 3.5)):
                    pressure_budget = max(4000, int(round(file_size * mult)))
                    configs.append(
                        {
                            "id": f"n{n_files}_sz{file_size}_{session_state}_{tier}",
                            "n_files": n_files,
                            "file_size": file_size,
                            "session_state": session_state,
                            "pressure_tier": tier,
                            "pressure_budget_chars": pressure_budget,
                            "ample_budget_chars": 480_000,
                        }
                    )

    pairs: list[dict[str, Any]] = []
    escape_targeted: list[dict[str, Any]] = []
    escape_batched: list[dict[str, Any]] = []
    escape_parallel_cat: list[dict[str, Any]] = []

    t0 = time.perf_counter()
    for idx, cfg in enumerate(configs, 1):
        p_res = run_single_trial(
            cook_bin=cook_bin,
            n_files=cfg["n_files"],
            file_size=cfg["file_size"],
            session_state=cfg["session_state"],
            budget_chars=cfg["pressure_budget_chars"],
            policy="sequential_cat",
            max_steps=max_steps,
        )
        a_res = run_single_trial(
            cook_bin=cook_bin,
            n_files=cfg["n_files"],
            file_size=cfg["file_size"],
            session_state=cfg["session_state"],
            budget_chars=cfg["ample_budget_chars"],
            policy="sequential_cat",
            max_steps=max_steps,
        )
        pairs.append({"config": cfg, "pressure": p_res, "ample": a_res})

        t_res = run_single_trial(
            cook_bin=cook_bin,
            n_files=cfg["n_files"],
            file_size=cfg["file_size"],
            session_state=cfg["session_state"],
            budget_chars=cfg["pressure_budget_chars"],
            policy="targeted_grep",
            max_steps=max_steps,
        )
        b_res = run_single_trial(
            cook_bin=cook_bin,
            n_files=cfg["n_files"],
            file_size=cfg["file_size"],
            session_state=cfg["session_state"],
            budget_chars=cfg["pressure_budget_chars"],
            policy="batched_grep",
            max_steps=max_steps,
        )
        pc_res = run_single_trial(
            cook_bin=cook_bin,
            n_files=cfg["n_files"],
            file_size=cfg["file_size"],
            session_state=cfg["session_state"],
            budget_chars=cfg["pressure_budget_chars"],
            policy="parallel_cat",
            max_steps=max_steps,
        )
        escape_targeted.append({"config_id": cfg["id"], **t_res})
        escape_batched.append({"config_id": cfg["id"], **b_res})
        escape_parallel_cat.append({"config_id": cfg["id"], **pc_res})

        if idx % 9 == 0 or idx == len(configs):
            print(
                f"  [{idx:2d}/{len(configs)}] {cfg['id']:32s} "
                f"pressure={'PASS' if p_res['passed'] else ('LIVELOCK' if p_res['livelock_detected'] else 'FAIL')} "
                f"(rereads={p_res['re_reads']}) | ample={'PASS' if a_res['passed'] else 'FAIL'} | "
                f"grep={'PASS' if t_res['passed'] else 'FAIL'} | batch={'PASS' if b_res['passed'] else 'FAIL'} | "
                f"par_cat={'PASS' if pc_res['passed'] else 'FAIL'}",
                flush=True,
            )

    elapsed_s = round(time.perf_counter() - t0, 2)
    cook_sha = hashlib.sha256(cook_bin.read_bytes()).hexdigest() if cook_bin.is_file() else None

    def _summarize(rows: list[dict[str, Any]]) -> dict[str, Any]:
        n = len(rows)
        passed = sum(1 for r in rows if r["passed"])
        ll = sum(1 for r in rows if r["livelock_detected"])
        reread_sum = sum(int(r["re_reads"]) for r in rows)
        calls_avg = round(sum(int(r["api_calls"]) for r in rows) / n, 2) if n else 0.0
        return {
            "n": n,
            "passed": passed,
            "pass_pct": round(100.0 * passed / n, 1) if n else 0.0,
            "livelock_count": ll,
            "livelock_pct": round(100.0 * ll / n, 1) if n else 0.0,
            "total_re_reads": reread_sum,
            "avg_api_calls": calls_avg,
        }

    pressure_rows = [p["pressure"] for p in pairs]
    ample_rows = [p["ample"] for p in pairs]

    by_n_files: dict[str, Any] = {}
    for nf in (3, 4, 8):
        p_sub = [p["pressure"] for p in pairs if p["config"]["n_files"] == nf]
        a_sub = [p["ample"] for p in pairs if p["config"]["n_files"] == nf]
        pc_sub = [r for r in escape_parallel_cat if r["n_files"] == nf]
        by_n_files[str(nf)] = {
            "pressure_sequential_cat": _summarize(p_sub),
            "ample_sequential_cat": _summarize(a_sub),
            "pressure_parallel_cat": _summarize(pc_sub),
        }

    return {
        "schema_version": "1.0",
        "generated_at_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "methodology": {
            "paper_reference": "arXiv:2612.29384 (Self-Induced Livelock)",
            "cost_usd": 0.0,
            "cook_bin": str(cook_bin),
            "cook_sha256": cook_sha,
            "max_tool_steps": max_steps,
            "cook_compaction_constants": {
                "threshold_chars": 2000,
                "head_chars": 350,
                "tail_chars": 250,
                "keep_recent_uncompacted_steps": 3,
                "trim_low_water_ratio": 0.7,
                "default_max_history_chars": 480000,
            },
            "grid": {
                "n_files": [3, 4, 8],
                "file_sizes": [3000, 4500, 7000],
                "session_states": ["fresh", "pre_trimmed"],
                "pressure_tiers": {"tight": "2.2x file_size", "moderate": "3.5x file_size"},
                "ample_budget_chars": 480000,
                "total_pairs": len(configs),
            },
        },
        "elapsed_s": elapsed_s,
        "summary": {
            "pressure_sequential_cat": _summarize(pressure_rows),
            "ample_sequential_cat": _summarize(ample_rows),
            "escape_targeted_grep": _summarize(escape_targeted),
            "escape_batched_grep": _summarize(escape_batched),
            "escape_parallel_cat": _summarize(escape_parallel_cat),
            "by_n_files": by_n_files,
        },
        "pairs": pairs,
        "escape_controls": {
            "targeted_grep": escape_targeted,
            "batched_grep": escape_batched,
            "parallel_cat": escape_parallel_cat,
        },
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Offline ($0) Context-Compaction Livelock probe for Cook")
    ap.add_argument("--cook-bin", default=str(default_cook_bin()))
    ap.add_argument("--max-steps", type=int, default=18)
    ap.add_argument("--out", default="", help="Write full JSON probe results to this path")
    args = ap.parse_args()

    cook_bin = Path(args.cook_bin)
    if not cook_bin.is_file():
        print(f"ERROR: cook binary not found at {cook_bin}", file=sys.stderr)
        return 2

    print(f"Running offline ($0) Livelock probe against {cook_bin} (36 pairs + 3 escape controls = 180 real Cook runs)...", flush=True)
    report = run_probe_suite(cook_bin, max_steps=args.max_steps)
    s = report["summary"]
    print("\n=== OFFLINE LIVELOCK PROBE SUMMARY ($0, 180 real Cook kernel runs) ===")
    for label in (
        "pressure_sequential_cat",
        "ample_sequential_cat",
        "escape_targeted_grep",
        "escape_batched_grep",
        "escape_parallel_cat",
    ):
        row = s[label]
        print(
            f"  {label:26s}: pass={row['passed']:2d}/{row['n']:2d} ({row['pass_pct']:5.1f}%) | "
            f"livelock={row['livelock_count']:2d}/{row['n']:2d} ({row['livelock_pct']:5.1f}%) | "
            f"re_reads={row['total_re_reads']:4d} | avg_calls={row['avg_api_calls']:.2f}"
        )
    print(f"  Elapsed: {report['elapsed_s']}s")

    if args.out:
        out_p = Path(args.out)
        out_p.parent.mkdir(parents=True, exist_ok=True)
        out_p.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"Saved results to {out_p}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
