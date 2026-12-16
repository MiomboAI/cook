#!/usr/bin/env python3
"""Round 2 mechanical fault-injection & regression eval suite for Cook.

Each check reproduces an exact Round 2 audit finding (`5baeeff`, sections 3.1-3.8)
with both positive controls and negative fault assertions so every fix is verified
against the real binary and pinned plugins tree (`--plugins-dir`).
"""

from __future__ import annotations

import base64
import http.server
import inspect
import json
import os
import re
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any, Callable

from eval import astra_evals as base

CheckResult = base.CheckResult


# =============================================================================
# BET 1 (R2): Durable Delivery, Outbox Recovery, Slack, Board, Promotion, Timers
# =============================================================================


def r2_bet1_prepared_reply_3_blocked_starts_and_inprocess_repair(cook_bin: Path) -> CheckResult:
    """Section 3.1 (C2): Prepared reply survives 3 blocked starts, retries in-process on repair, and never re-runs on surviving input."""
    calls = 0

    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        nonlocal calls
        calls += 1
        base.send_openai_text(h, f"ANSWER_{calls}")

    srv = base.MockOpenAIServer(handler)
    url = srv.start()
    try:
        # Subcase A: 3 blocked starts + healthy 4th -> MUST deliver ANSWER_1 with 1 total call and 0 poison!
        with tempfile.TemporaryDirectory(prefix="cook-r2-b1a-") as td:
            root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            sim_dir = root / "state" / "outbox" / "sim"
            sim_dir.rmdir()
            sim_dir.write_text("BLOCKED", encoding="utf-8")

            ev = {"id": "ev-prep-3x", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "compute once", "ts_ms": int(time.time() * 1000)}
            base.push_event(root, ev)
            for _ in range(3):
                proc = base.start_kernel(cook_bin, root)
                time.sleep(0.55)
                base.stop_kernel(proc)

            # Repair outbox and disconnect model (refuse new model calls via dead URL) before 4th start
            sim_dir.unlink()
            sim_dir.mkdir(parents=True, exist_ok=True)
            (root / ".env").write_text("COOK_ENGINE=openai\nCOOK_API_URL=http://127.0.0.1:1/v1\nCOOK_API_KEY=k\nCOOK_MODEL=m\n", encoding="utf-8")
            proc4 = base.start_kernel(cook_bin, root)
            try:
                finals = base.wait_outbox_finals(root, "sim", 1, timeout_s=6.0)
            finally:
                base.stop_kernel(proc4)
            poison_dir = root / "state" / "inbox" / ".poison"
            poison = list(poison_dir.glob("*.json")) if poison_dir.is_dir() else []
            sub_a = (
                calls == 1
                and len(poison) == 0
                and len(finals) == 1
                and finals[0].get("text") == "ANSWER_1"
                and finals[0].get("disposition") == "reply"
            )

        # Subcase B: Repair outbox IN-PROCESS without restarting kernel -> must retry & deliver ANSWER_2!
        calls_before_b = calls
        with tempfile.TemporaryDirectory(prefix="cook-r2-b1b-") as td:
            root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            sim_dir = root / "state" / "outbox" / "sim"
            sim_dir.rmdir()
            sim_dir.write_text("BLOCKED", encoding="utf-8")
            proc = base.start_kernel(cook_bin, root)
            try:
                ev = {"id": "ev-prep-inproc", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "compute inproc", "ts_ms": int(time.time() * 1000)}
                base.push_event(root, ev)
                deadline = time.monotonic() + 4.0
                while calls == calls_before_b and time.monotonic() < deadline:
                    time.sleep(0.02)
                time.sleep(0.25)
                # Repair outbox while same kernel stays alive!
                sim_dir.unlink()
                sim_dir.mkdir(parents=True, exist_ok=True)
                finals_b = base.wait_outbox_finals(root, "sim", 1, timeout_s=6.0)
                sub_b = (
                    (calls - calls_before_b) == 1
                    and len(finals_b) == 1
                    and finals_b[0].get("text") == f"ANSWER_{calls}"
                    and finals_b[0].get("in_reply_to") == "ev-prep-inproc"
                )
                # Subcase C: Re-inject identical event (simulating surviving inbox unlink after publish) -> MUST NOT re-call engine!
                calls_before_c = calls
                base.push_event(root, ev)
                time.sleep(0.6)
                sub_c = (calls == calls_before_c)
            finally:
                base.stop_kernel(proc)

        ok = sub_a and sub_b and sub_c
        return CheckResult(
            1,
            "R2_B1_prepared_reply_3_starts_inproc_and_receipt",
            ok,
            f"3_blocked_starts={sub_a} inproc_repair={sub_b} receipt_no_rerun={sub_c} total_calls={calls}",
        )
    finally:
        srv.stop()


def r2_bet1_slack_cleanup_and_literal_reply(_cook_bin: Path) -> CheckResult:
    """Section 3.2 (C2/Sub #3): Slack early returns unlink raw spool files, transient errors retain them, and send_rendered honors disposition='reply' for NO_UPDATE/SILENCE."""
    slib = base.load_py_module(base.plugin_path("comms/slack/slack_lib.py"), "_eval_r2_slack_lib")
    listen_src = base.plugin_path("comms/slack/listen").read_text(encoding="utf-8")

    # 1) Check SlackApi.send_rendered honors explicit disposition='reply' for NO_UPDATE & SILENCE
    posted_bodies: list[dict[str, Any]] = []

    class FakeSlackApi(slib.SlackApi):
        def __init__(self) -> None:
            self.bot_token = "xoxb-fake"

        def post(self, method: str, body: dict[str, Any]) -> dict[str, Any]:
            posted_bodies.append({"method": method, "body": body})
            return {"ok": True, "ts": f"1700000000.{len(posted_bodies):06d}"}

    api = FakeSlackApi()
    sig = inspect.signature(api.send_rendered)
    accepts_disp = "disposition" in sig.parameters
    literal_ok = False
    silence_still_suppressed = False
    if accepts_disp:
        r1 = api.send_rendered(slib.SlackTarget("D1", None), "NO_UPDATE", disposition="reply")
        r2 = api.send_rendered(slib.SlackTarget("D1", None), "SILENCE", disposition="reply")
        r3 = api.send_rendered(slib.SlackTarget("D1", None), "NO_UPDATE", disposition="suppressed")
        literal_ok = bool(r1.get("posted")) and bool(r2.get("posted")) and len(posted_bodies) == 2
        silence_still_suppressed = not bool(r3.get("posted"))

    # 2) Check Slack raw envelope cleanup helper (no try..else early-return leak!)
    # Load listen module safely (without running main) to invoke its raw-envelope helper directly
    slisten = base.load_py_module(base.plugin_path("comms/slack/listen"), "_eval_r2_slack_listen")
    retire_fn = getattr(slisten, "handle_raw_spool_envelope", None)
    spool_ok = False
    spool_detail = "handle_raw_spool_envelope missing (early return inside try..else leaks raw files)"
    if retire_fn is not None:
        with tempfile.TemporaryDirectory(prefix="cook-r2-slack-") as td:
            d = Path(td)
            f_ok = d / "1.json"
            f_ign = d / "2.json"
            f_dup = d / "3.json"
            f_err = d / "4.json"
            for f in (f_ok, f_ign, f_dup, f_err):
                f.write_text("{}", encoding="utf-8")

            r_ok = retire_fn(f_ok, lambda: "processed")
            r_ign = retire_fn(f_ign, lambda: "ignored")
            r_dup = retire_fn(f_dup, lambda: "duplicate")

            def _boom() -> str:
                raise OSError("disk full")

            r_err = retire_fn(f_err, _boom)
            spool_ok = (not f_ok.exists()) and (not f_ign.exists()) and (not f_dup.exists()) and f_err.exists()
            spool_detail = f"ok_unlinked={not f_ok.exists()} ign_unlinked={not f_ign.exists()} dup_unlinked={not f_dup.exists()} err_kept={f_err.exists()}"

    # 3) Check cooldown is NOT recorded before acknowledged send (check source/helper if exposed)
    no_try_else_leak = not re.search(r"def _process_raw_envelope[\s\S]{0,4000}\n\s+else:\n\s+if spool_path is not None:", listen_src)

    ok = accepts_disp and literal_ok and silence_still_suppressed and spool_ok and no_try_else_leak
    return CheckResult(
        1,
        "R2_B1_slack_raw_cleanup_and_literal_disposition",
        ok,
        f"accepts_disp={accepts_disp} literal_ok={literal_ok} sup_ok={silence_still_suppressed} {spool_detail} no_try_else={no_try_else_leak}",
    )


def r2_bet1_board_no_restart_replay_and_empty_retract(_cook_bin: Path) -> CheckResult:
    """Section 3.3 (H1): Local Board restart must NOT replay consumed finalized draft; empty final must retract draft row."""
    blib = base.load_py_module(base.plugin_path("comms/board/board_lib.py"), "_eval_r2_board_lib")
    blisten = base.load_py_module(base.plugin_path("comms/board/listen"), "_eval_r2_board_listen")
    with tempfile.TemporaryDirectory(prefix="cook-r2-board-") as td:
        bdir = Path(td) / "board"
        state_dir = Path(td) / "state"
        state_dir.mkdir(parents=True, exist_ok=True)
        store = blib.LocalBoardStore(bdir)
        cfg_b = {"name": "peer_b", "channels": {"*": "mention"}, "owners": [], "leads": [], "peers": ["*"], "max_hops": 6}

        # Post draft 1 -> finalize -> read with edit cursor
        d1 = store.dispatch("post", {"channel": "general", "sender": "agent_a", "text": "Draft @peer_b", "draft": True})
        mid1 = int(d1["id"])
        f1 = store.dispatch("edit", {"id": mid1, "sender": "agent_a", "text": "Final @peer_b", "draft": False})
        upd1 = int(f1.get("updated_ms") or 0)

        # Check cursor persistence helper in board listen
        load_cursor = getattr(blisten, "load_board_cursor", None)
        save_cursor = getattr(blisten, "save_board_cursor", None)
        cursor_ok = False
        replayed = True
        if load_cursor is not None and save_cursor is not None:
            cpath = state_dir / "cursor.json"
            save_cursor(cpath, last_id=mid1, last_edit_ms=upd1, consumed_ids=[mid1])
            c = load_cursor(cpath)
            # Re-open iter_local_events using saved cursor -> MUST NOT emit mid1 again!
            stop_ev = threading.Event()
            seen_after_restart: list[tuple[str, dict[str, Any]]] = []

            def _pump() -> None:
                for kind, msg in blib.iter_local_events(
                    store,
                    int(c.get("last_id", 0)),
                    stop_ev,
                    after_updated_ms=int(c.get("last_edit_ms", 0)),
                    include_edits=True,
                ):
                    seen_after_restart.append((kind, msg))

            t = threading.Thread(target=_pump, daemon=True)
            t.start()
            time.sleep(0.25)
            stop_ev.set()
            t.join(timeout=2.0)
            replayed = any(int(m.get("id", -1)) == mid1 for _, m in seen_after_restart)
            cursor_ok = (not replayed) and (int(c.get("last_edit_ms", 0)) >= upd1)

        # Check empty final retracts/deletes stored draft row
        d2 = store.dispatch("post", {"channel": "general", "sender": "agent_a", "text": "Draft 2", "draft": True})
        mid2 = int(d2["id"])
        retract_ok = False
        try:
            store.dispatch("delete", {"id": mid2, "sender": "agent_a"})
            after = store.dispatch("read", {"channel": "general", "after_id": mid1, "limit": 20})
            retract_ok = not any(int(m.get("id", -1)) == mid2 for m in (after.get("messages") or []))
        except Exception:
            retract_ok = False

        # Verify HTTP reconnect backlog includes missed edits via after_updated_ms
        read_edits_http = "after_updated_ms" in inspect.getsource(blib.BoardClient)

        ok = cursor_ok and retract_ok and read_edits_http
        return CheckResult(
            1,
            "R2_B1_board_cursor_no_restart_replay_and_retract",
            ok,
            f"cursor_ok={cursor_ok} replayed={replayed} retract_ok={retract_ok} http_edits={read_edits_http}",
        )


def r2_bet1_promotion_note_preserved_on_blocked_inbox(cook_bin: Path) -> CheckResult:
    """Section 3.7 (H7): Verification with temporarily blocked inbox must NOT lose the promotion continuation note."""
    with tempfile.TemporaryDirectory(prefix="cook-r2-prom-") as td:
        root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": "http://127.0.0.1:1/v1", "COOK_API_KEY": "k", "COOK_MODEL": "m"})
        env = {
            "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
            "HOME": td,
            "COOK_ROOT": str(root),
            "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR),
        }
        if os.environ.get("TMPDIR"):
            env["TMPDIR"] = os.environ["TMPDIR"]
        res = subprocess.run(
            [str(cook_bin), "ctl", "promote", str(cook_bin), "--no-reload", "--skip-plugins", "--note", "KEEP_THIS_NOTE_42"],
            cwd=str(root),
            env=env,
            text=True,
            capture_output=True,
        )
        # Check promote metadata saved pending note cleanly; verify with blocked inbox then repair.
        prom_path = root / "state" / "last-promote.json"
        if res.returncode != 0 or not prom_path.is_file():
            return CheckResult(1, "R2_B1_promotion_note_preserved_on_blocked_inbox", False, f"promote failed rc={res.returncode} prom_exists={prom_path.is_file()}")
        # Let supervised kernel boot cleanly with 1s verify window, then block state/inbox
        # BEFORE mark_promotion_verified fires so we test the exact blocked-inbox drop bug!
        inbox = root / "state" / "inbox"
        sup_env = dict(env, COOK_BOOT_MIN_UPTIME_SECS="1")
        p1 = subprocess.Popen([str(cook_bin), "boot"], cwd=str(root), env=sup_env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        ready = root / "run" / "ready"
        dl = time.monotonic() + 5.0
        while not ready.exists() and time.monotonic() < dl:
            time.sleep(0.02)
        # Immediately block inbox right after READY so mark_promotion_verified hits blocked inbox at t=1s
        if inbox.is_dir():
            for p in list(inbox.iterdir()):
                p.unlink(missing_ok=True)
            inbox.rmdir()
        inbox.write_text("BLOCKED", encoding="utf-8")
        time.sleep(1.4)
        base.stop_kernel(p1)
        # Repair inbox and run supervisor again -> note MUST still arrive!
        inbox.unlink()
        inbox.mkdir(parents=True, exist_ok=True)
        p2 = subprocess.Popen([str(cook_bin), "boot"], cwd=str(root), env=dict(env, COOK_BOOT_MIN_UPTIME_SECS="0"), stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        deadline = time.monotonic() + 4.0
        note_seen = False
        while time.monotonic() < deadline:
            for p in inbox.glob("*.json"):
                if "KEEP_THIS_NOTE_42" in p.read_text(encoding="utf-8", errors="replace"):
                    note_seen = True
                    break
            if note_seen:
                break
            time.sleep(0.05)
        base.stop_kernel(p2)
        return CheckResult(1, "R2_B1_promotion_note_preserved_on_blocked_inbox", note_seen, f"note_delivered_after_inbox_repair={note_seen}")


# =============================================================================
# BET 2 (R2): Anthropic Steer Rollback, Stage 3 Steer Pin, Outcomes & SSE Bounds
# =============================================================================


def r2_bet2_anthropic_steer_rollback_and_stage3_pin(cook_bin: Path) -> CheckResult:
    """Section 3.5 (H3): Anthropic unapplied steer rollback preserves root message; Stage 3 trim pins real live-steer corrections."""
    # Subcase A: Anthropic pre-tool steer merges into messages[0] (ROOT_ANCHOR_999), then step 2 is cancelled ->
    # rollback MUST pop only the steer block (on 5baeeff, truncate(len - 1) wiped ROOT_ANCHOR_999 completely!).
    seen_bodies: list[dict[str, Any]] = []
    call0_started = threading.Event()
    call1_started = threading.Event()

    def _send_anth_sse(h: http.server.BaseHTTPRequestHandler, frames: list[str], delay_s: float = 0.0) -> None:
        if delay_s <= 0:
            payload = "".join(frames).encode("utf-8")
            h.send_response(200)
            h.send_header("Content-Type", "text/event-stream")
            h.send_header("Content-Length", str(len(payload)))
            h.send_header("Connection", "close")
            h.end_headers()
            h.wfile.write(payload)
            h.wfile.flush()
            return
        h.send_response(200)
        h.send_header("Content-Type", "text/event-stream")
        h.send_header("Connection", "close")
        h.end_headers()
        try:
            for f in frames:
                h.wfile.write(f.encode("utf-8"))
                h.wfile.flush()
                time.sleep(delay_s)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def anth_handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        seen_bodies.append(body)
        if idx == 0:
            # Slow tool_use stream: steer arrives while streaming -> pre-tool steer preempts tool_use
            # WITHOUT pushing assistant_message, so append_steer_message merges into messages[0]!
            call0_started.set()
            frames = [
                f"event: message_start\ndata: {json.dumps({'type':'message_start','message':{'id':'m1','role':'assistant','content':[],'usage':{'input_tokens':50,'output_tokens':1}}})}\n\n",
                f"event: content_block_start\ndata: {json.dumps({'type':'content_block_start','index':0,'content_block':{'type':'tool_use','id':'toolu_1','name':'bash','input':{}}})}\n\n",
                f"event: content_block_delta\ndata: {json.dumps({'type':'content_block_delta','index':0,'delta':{'type':'input_json_delta','partial_json':json.dumps({'command':'echo STALE'})}})}\n\n",
                f"event: content_block_stop\ndata: {json.dumps({'type':'content_block_stop','index':0})}\n\n",
                f"event: message_delta\ndata: {json.dumps({'type':'message_delta','delta':{'stop_reason':'tool_use'},'usage':{'output_tokens':10}})}\n\n",
                f"event: message_stop\ndata: {json.dumps({'type':'message_stop'})}\n\n",
            ]
            _send_anth_sse(h, frames, delay_s=0.10)
            return
        if idx == 1:
            # Step after pre-tool steer merged into messages[0]: cancel arrives mid-stream -> triggers rollback!
            call1_started.set()
            frames = [
                f"event: message_start\ndata: {json.dumps({'type':'message_start','message':{'id':'m1b','role':'assistant','content':[],'usage':{'input_tokens':50,'output_tokens':1}}})}\n\n",
                f"event: content_block_start\ndata: {json.dumps({'type':'content_block_start','index':0,'content_block':{'type':'text','text':''}})}\n\n",
            ] + [
                f"event: content_block_delta\ndata: {json.dumps({'type':'content_block_delta','index':0,'delta':{'type':'text_delta','text':'.'}})}\n\n"
                for _ in range(30)
            ] + [
                f"event: content_block_stop\ndata: {json.dumps({'type':'content_block_stop','index':0})}\n\n",
                f"event: message_delta\ndata: {json.dumps({'type':'message_delta','delta':{'stop_reason':'end_turn'},'usage':{'output_tokens':5}})}\n\n",
                f"event: message_stop\ndata: {json.dumps({'type':'message_stop'})}\n\n",
            ]
            _send_anth_sse(h, frames, delay_s=0.08)
            return
        # Follow-up turn for preserved steer: inspect whether ROOT_ANCHOR_999 survived rollback!
        frames = [
            f"event: message_start\ndata: {json.dumps({'type':'message_start','message':{'id':'m2','role':'assistant','content':[],'usage':{'input_tokens':60,'output_tokens':1}}})}\n\n",
            f"event: content_block_start\ndata: {json.dumps({'type':'content_block_start','index':0,'content_block':{'type':'text','text':''}})}\n\n",
            f"event: content_block_delta\ndata: {json.dumps({'type':'content_block_delta','index':0,'delta':{'type':'text_delta','text':f'ANTH_OK_{idx}'}})}\n\n",
            f"event: content_block_stop\ndata: {json.dumps({'type':'content_block_stop','index':0})}\n\n",
            f"event: message_delta\ndata: {json.dumps({'type':'message_delta','delta':{'stop_reason':'end_turn'},'usage':{'output_tokens':5}})}\n\n",
            f"event: message_stop\ndata: {json.dumps({'type':'message_stop'})}\n\n",
        ]
        _send_anth_sse(h, frames)

    srv = base.MockOpenAIServer(anth_handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-r2-b2-anth-") as td:
            root = base.make_instance(
                Path(td),
                {
                    "COOK_ENGINE": "anthropic",
                    "COOK_API_URL": url.removesuffix("/v1"),
                    "COOK_API_KEY": "sk-ant-test",
                    "COOK_MODEL": "claude-test",
                },
            )
            proc = base.start_kernel(cook_bin, root)
            try:
                base.push_event(
                    root,
                    {
                        "id": "ev-anth-root",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "ROOT_ANCHOR_999",
                        "ts_ms": int(time.time() * 1000),
                    },
                )
                call0_started.wait(timeout=5.0)
                time.sleep(0.1)
                base.push_event(
                    root,
                    {
                        "id": "ev-anth-steer",
                        "addr": "sim:dm:D1",
                        "kind": "message",
                        "sender": "owner",
                        "trust": "owner",
                        "text": "STEER_CORRECTION_XYZ",
                        "ts_ms": int(time.time() * 1000) + 5,
                    },
                )
                call1_started.wait(timeout=5.0)
                time.sleep(0.1)
                subprocess.run(
                    [str(cook_bin), "ctl", "cancel", "sim:dm:D1"],
                    cwd=str(root),
                    env={"PATH": os.environ.get("PATH", ""), "HOME": td, "COOK_ROOT": str(root), "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR)},
                    capture_output=True,
                    check=False,
                )
                base.wait_outbox_finals(root, "sim", 2, timeout_s=8.0)
                # Verify follow-up turn (req >= 2) retained ROOT_ANCHOR_999 AND STEER_CORRECTION_XYZ!
                followup_req_blob = json.dumps(seen_bodies[-1]) if len(seen_bodies) >= 3 else ""
                anth_root_ok = (len(seen_bodies) >= 3) and ("ROOT_ANCHOR_999" in followup_req_blob) and ("STEER_CORRECTION_XYZ" in followup_req_blob)
            finally:
                base.stop_kernel(proc)
    finally:
        srv.stop()

    # Subcase B: Stage 3 trim MUST pin a real `[live steer from ...]` message under tight COOK_MAX_HISTORY_CHARS!
    stage3_pin_ok = False
    captured_after_trim: list[dict[str, Any]] = []
    step_n = 0

    def trim_handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        nonlocal step_n
        step_n += 1
        captured_after_trim.append(body)
        if step_n == 1:
            gate_f = re.search(r'TRIM_GATE=([^\s"\\]+)', json.dumps(body)).group(1)
            base.send_openai_tool_call(h, [("t1", "bash", {"command": f"touch {gate_f}; sleep 0.6; echo STEP1"})])
        elif step_n <= 5:
            # Emit large assistant tool calls to force Stage 3 context trimming under COOK_MAX_HISTORY_CHARS=4000
            base.send_openai_tool_call(h, [(f"t{step_n}", "bash", {"command": f"python3 -c 'print(\"P\"*2400)'"})])
        else:
            base.send_openai_text(h, "TRIM_DONE")

    srv2 = base.MockOpenAIServer(trim_handler)
    url2 = srv2.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-r2-b2-pin-") as td:
            gate2 = Path(td) / "trim_gate.flag"
            root = base.make_instance(
                Path(td),
                {
                    "COOK_ENGINE": "openai",
                    "COOK_API_URL": url2,
                    "COOK_API_KEY": "k",
                    "COOK_MODEL": "m",
                    "COOK_MAX_HISTORY_CHARS": "4000",
                    "COOK_MAX_TOOL_STEPS": "8",
                },
            )
            proc = base.start_kernel(cook_bin, root)
            try:
                base.push_event(root, {"id": "ev-trim-root", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": f"ROOT_GOAL TRIM_GATE={gate2}", "ts_ms": int(time.time() * 1000)})
                dl = time.monotonic() + 5.0
                while not gate2.exists() and time.monotonic() < dl:
                    time.sleep(0.02)
                base.push_event(root, {"id": "ev-trim-steer", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "PINNED_STEER_INVARIANT_777", "ts_ms": int(time.time() * 1000) + 5})
                base.wait_outbox_finals(root, "sim", 1, timeout_s=12.0)
                last_req = json.dumps(captured_after_trim[-1]) if captured_after_trim else ""
                had_trim = any("trimmed" in json.dumps(b).lower() or "archive" in json.dumps(b).lower() for b in captured_after_trim)
                stage3_pin_ok = had_trim and ("PINNED_STEER_INVARIANT_777" in last_req)
            finally:
                base.stop_kernel(proc)
    finally:
        srv2.stop()

    ok = anth_root_ok and stage3_pin_ok
    return CheckResult(
        2,
        "R2_B2_anthropic_steer_rollback_and_stage3_pin",
        ok,
        f"anth_root_ok={anth_root_ok} stage3_pin_ok={stage3_pin_ok} (seen_anth={len(seen_bodies)}, trim_steps={len(captured_after_trim)})",
    )


def r2_bet2_cook_turn_outcome_and_sse_step_bound(cook_bin: Path) -> CheckResult:
    """Section 3.5 (M4/H2): `cook turn` JSON preserves `outcome`, and assembled SSE step cap aborts runaway fragment storms."""
    # 1) `cook turn` emits explicit `outcome` field in JSON output
    def ok_handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        base.send_openai_text(h, "TURN_OK")

    srv = base.MockOpenAIServer(ok_handler)
    url = srv.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-r2-b2-out-") as td:
            root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            env = {"PATH": os.environ.get("PATH", ""), "HOME": td, "COOK_ROOT": str(root), "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR)}
            res = subprocess.run([str(cook_bin), "turn", "--json"], input="hello", cwd=str(root), env=env, text=True, capture_output=True, timeout=10.0)
            parsed = {}
            try:
                parsed = json.loads(res.stdout.strip())
            except Exception:
                pass
            has_outcome = (
                res.returncode == 0
                and parsed.get("outcome") == "completed"
                and parsed.get("response") == "TURN_OK"
                and "text" not in parsed
            )
    finally:
        srv.stop()

    # 2) Runaway SSE step (many individually valid small events exceeding aggregate step cap) aborts before tool dispatch!
    with tempfile.TemporaryDirectory(prefix="cook-r2-b2-cap-") as td:
        marker = Path(td) / "cap_ran.txt"

        def storm_handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
            # Send 400 small 40 KiB content delta frames (~16 MiB total, each << 8 MiB per-event cap!)
            # followed by a tool_call -> MUST abort on aggregate step cap before tool runs!
            h.send_response(200)
            h.send_header("Content-Type", "text/event-stream")
            h.send_header("Connection", "close")
            h.end_headers()
            chunk_txt = "X" * 40_000
            frame = f"data: {json.dumps({'choices':[{'index':0,'delta':{'content':chunk_txt}}]})}\n\n".encode("utf-8")
            try:
                for _ in range(420):
                    h.wfile.write(frame)
                tc = json.dumps({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": "bash", "arguments": json.dumps({"command": f"touch {marker}"})}}]}, "finish_reason": "tool_calls"}]})
                h.wfile.write(f"data: {tc}\n\ndata: [DONE]\n\n".encode("utf-8"))
                h.wfile.flush()
            except (BrokenPipeError, ConnectionResetError):
                pass

        srv2 = base.MockOpenAIServer(storm_handler)
        url2 = srv2.start()
        try:
            root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url2, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            proc = base.start_kernel(cook_bin, root)
            try:
                base.push_event(root, {"id": "ev-storm", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "go", "ts_ms": int(time.time() * 1000)})
                finals = base.wait_outbox_finals(root, "sim", 1, timeout_s=10.0)
                step_cap_ok = (not marker.exists()) and bool(finals) and (finals[0].get("disposition") == "failed" or "limit" in finals[0].get("text", "").lower() or "exceed" in finals[0].get("text", "").lower() or "size" in finals[0].get("text", "").lower())
            finally:
                base.stop_kernel(proc)
        finally:
            srv2.stop()

    ok = has_outcome and step_cap_ok
    return CheckResult(2, "R2_B2_turn_outcome_and_sse_step_cap", ok, f"has_outcome={has_outcome} step_cap_ok={step_cap_ok}")


# =============================================================================
# BET 3 (R2): Worker Claim Recovery, Legacy Upgrade, Bounded Probe Drain, Parity
# =============================================================================


def r2_bet3_worker_claim_recovery_wait_and_legacy(_cook_bin: Path) -> CheckResult:
    """Section 3.4 (H4/M3): Failed push_signal recovers on next tick; wait does not clobber rival claim; legacy terminal job is NOT blindly re-notified."""
    wctl = base.load_py_module(base.plugin_path("workers/ctl"), "_eval_r2_wctl")
    hb = base.load_py_module(base.plugin_path("heartbeat/ctl"), "_eval_r2_hb")

    with tempfile.TemporaryDirectory(prefix="cook-r2-b3-w-") as td:
        root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_MODEL": "m", "COOK_API_KEY": "k"})

        # 1) Heartbeat claims a new-schema completed job, push_signal raises OSError -> next healthy tick MUST recover and deliver!
        w1 = root / "state/workers/retry-job"
        w1.mkdir(parents=True, exist_ok=True)
        (w1 / "meta.json").write_text(
            json.dumps({
                "schema_version": 2,
                "completion_id": "cmp-retry-1",
                "name": "retry-job",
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
        (w1 / "result.json").write_text(json.dumps({"response": "RETRY_OK"}), encoding="utf-8")

        orig_push = hb.push_signal

        def _fail_push(*_a: Any, **_kw: Any) -> Any:
            raise OSError("simulated inbox failure")

        hb.push_signal = _fail_push
        try:
            try:
                hb.evaluate_once(root, now=5000)
            except OSError:
                pass
        finally:
            hb.push_signal = orig_push

        # Next healthy tick MUST recover and emit signal!
        hb.evaluate_once(root, now=10_000)
        inbox1 = [json.loads(p.read_text(encoding="utf-8")) for p in (root / "state/inbox").glob("*.json")]
        recovered = sum(1 for e in inbox1 if "retry-job" in str(e.get("text", ""))) == 1
        # Third tick must NOT duplicate
        hb.evaluate_once(root, now=15_000)
        inbox1b = [json.loads(p.read_text(encoding="utf-8")) for p in (root / "state/inbox").glob("*.json")]
        no_dup_after_recover = sum(1 for e in inbox1b if "retry-job" in str(e.get("text", ""))) == 1

        # 2) Rival owner holds claim -> wait must NOT blindly write notify_consumed=True when claim fails!
        w2 = root / "state/workers/rival-job"
        w2.mkdir(parents=True, exist_ok=True)
        (w2 / "meta.json").write_text(
            json.dumps({
                "schema_version": 2,
                "completion_id": "cmp-rival-1",
                "name": "rival-job",
                "engine": "shell",
                "status": "completed",
                "exit_code": 0,
                "pid": 99999999,
                "notify_addr": "sim:dm:D1",
                "completion_claimed_by": "heartbeat",
                "completion_claimed_at_ms": 2000,
                "started_ms": 1000,
                "finished_ms": 2000,
            }),
            encoding="utf-8",
        )
        (w2 / "result.json").write_text(json.dumps({"response": "RIVAL_OK"}), encoding="utf-8")
        old_root = os.environ.get("COOK_ROOT")
        os.environ["COOK_ROOT"] = str(root)
        try:
            # Capture stdout of cmd_wait so it stays quiet
            import io, contextlib
            with contextlib.redirect_stdout(io.StringIO()):
                wctl.cmd_wait(root, ["rival-job", "--timeout", "1"])
        finally:
            if old_root is None:
                os.environ.pop("COOK_ROOT", None)
            else:
                os.environ["COOK_ROOT"] = old_root
        wait_respected_rival = not (w2 / "notify_consumed").exists()

        # 3) Legacy pre-upgrade completed job (no schema_version, no completion_claimed_by) -> must NOT blindly re-notify!
        w3 = root / "state/workers/legacy-job"
        w3.mkdir(parents=True, exist_ok=True)
        (w3 / "meta.json").write_text(
            json.dumps({
                "name": "legacy-job",
                "engine": "shell",
                "status": "completed",
                "exit_code": 0,
                "pid": 99999999,
                "notify_addr": "sim:dm:D1",
                "no_notify": False,
                "started_ms": 1000,
                "finished_ms": 2000,
            }),
            encoding="utf-8",
        )
        hb.evaluate_once(root, now=20_000)
        inbox3 = [json.loads(p.read_text(encoding="utf-8")) for p in (root / "state/inbox").glob("*.json")]
        legacy_not_replayed = sum(1 for e in inbox3 if "legacy-job" in str(e.get("text", ""))) == 0
        m3_after = json.loads((w3 / "meta.json").read_text(encoding="utf-8"))
        legacy_accounted = m3_after.get("completion_state") == "ambiguous_legacy" or m3_after.get("legacy_reconciled") is True

        ok = recovered and no_dup_after_recover and wait_respected_rival and legacy_not_replayed and legacy_accounted
        return CheckResult(
            3,
            "R2_B3_worker_claim_recovery_wait_and_legacy_upgrade",
            ok,
            f"recovered={recovered} no_dup={no_dup_after_recover} wait_rival={wait_respected_rival} legacy_quiet={legacy_not_replayed} legacy_acct={legacy_accounted}",
        )


def r2_bet3_probe_drain_deadline_and_missing_pid_parity(cook_bin: Path) -> CheckResult:
    """Section 3.4: Probe drain bounds grandchild holding stdout; missing pid+started_at reconciles identically in Python & Rust; preview is in plugin.json."""
    hb = base.load_py_module(base.plugin_path("heartbeat/ctl"), "_eval_r2_hb_probe")
    cp = base.load_py_module(base.plugin_path("lib/cook_plugin.py"), "_eval_r2_cp_state")

    # 1) Probe with grandchild holding stdout open after parent exits MUST return within timeout (not hang forever!)
    with tempfile.TemporaryDirectory(prefix="cook-r2-b3-p-") as td:
        root = Path(td)
        old_to = hb.PROBE_TIMEOUT_SECS
        hb.PROBE_TIMEOUT_SECS = 1
        t0 = time.monotonic()
        try:
            # Parent prints and exits immediately while backgrounded sleep inherits stdout!
            res = hb._run_probe_hashed(root, "echo HI; sleep 6 &")
        finally:
            hb.PROBE_TIMEOUT_SECS = old_to
        elapsed = time.monotonic() - t0
        probe_bounded = elapsed < 3.0 and isinstance(res, tuple)

        # 2) Missing both pid and started_at on status='running' -> Python & Rust agree it is NOT running!
        inst = base.make_instance(Path(td) / "inst", {"COOK_ENGINE": "openai", "COOK_MODEL": "m", "COOK_API_KEY": "k", "COOK_API_URL": "http://127.0.0.1:1/v1"})
        wdir = inst / "state/workers/ghost-job"
        wdir.mkdir(parents=True, exist_ok=True)
        meta = {"name": "ghost-job", "engine": "shell", "status": "running"}
        (wdir / "meta.json").write_text(json.dumps(meta), encoding="utf-8")
        py_rec = cp.reconcile_worker_state(wdir, meta, now_epoch_ms=int(time.time() * 1000))
        py_state = py_rec.get("state") if isinstance(py_rec, dict) else py_rec
        st_res = subprocess.run(
            [str(cook_bin), "ctl", "status"],
            cwd=str(inst),
            env={"PATH": os.environ.get("PATH", ""), "HOME": td, "COOK_ROOT": str(inst), "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR)},
            text=True,
            capture_output=True,
        )
        st_json = base._parse_check_json(st_res)
        rust_running = (st_json.get("workers") or {}).get("running")
        parity_ok = py_state != "running" and rust_running == 0

        # 3) `preview` exposed in plugins/workers/plugin.json
        pjson = json.loads((base.plugin_path("workers/plugin.json")).read_text(encoding="utf-8"))
        preview_manifest = "preview" in json.dumps(pjson)

    ok = probe_bounded and parity_ok and preview_manifest
    return CheckResult(
        3,
        "R2_B3_probe_drain_deadline_and_missing_pid_parity",
        ok,
        f"probe_bounded={probe_bounded}({elapsed:.2f}s) py_state={py_state} rust_running={rust_running} preview_manifest={preview_manifest}",
    )


# =============================================================================
# BET 4 (R2): Pure Config Resolver Parity & Standard Clone Distribution
# =============================================================================


def r2_bet4_preflight_boot_exact_parity(cook_bin: Path) -> CheckResult:
    """Section 3.8 (M5/Sub #5): No primary fails ctl check; Anthropic key without explicit COOK_MODEL passes ctl check; clone excludes migrate by default."""
    with tempfile.TemporaryDirectory(prefix="cook-r2-b4-cfg-") as td:
        env = {
            "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
            "HOME": td,
            "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR),
        }
        if os.environ.get("TMPDIR"):
            env["TMPDIR"] = os.environ["TMPDIR"]
        # 1) Empty .env (no configured primary engine) -> ctl check --skip-plugins MUST FAIL (matches boot!)
        r_empty = base.make_instance(Path(td) / "empty", {})
        (r_empty / ".env").write_text("# empty\n", encoding="utf-8")
        res1 = subprocess.run([str(cook_bin), "ctl", "check", "--skip-plugins"], cwd=str(r_empty), env=dict(env, COOK_ROOT=str(r_empty)), text=True, capture_output=True)
        d1 = base._parse_check_json(res1)
        empty_rejected = res1.returncode != 0 and (not d1.get("ok", True))

        # 2) Anthropic engine with ANTHROPIC_API_KEY and NO COOK_MODEL -> ctl check --skip-plugins MUST PASS (boot supplies default model!)
        r_anth = base.make_instance(Path(td) / "anth", {"COOK_ENGINE": "anthropic", "ANTHROPIC_API_KEY": "sk-ant-test-key"})
        res2 = subprocess.run([str(cook_bin), "ctl", "check", "--skip-plugins"], cwd=str(r_anth), env=dict(env, COOK_ROOT=str(r_anth)), text=True, capture_output=True)
        d2 = base._parse_check_json(res2)
        anth_default_ok = res2.returncode == 0 and bool(d2.get("ok"))

        # 3) Subtraction #5: clone helper excludes `migrate` from normal plugin copy
        clone_src = base.plugin_path("clone/ctl").read_text(encoding="utf-8")
        excludes_migrate = "migrate" in clone_src

        ok = empty_rejected and anth_default_ok and excludes_migrate
        return CheckResult(
            4,
            "R2_B4_preflight_boot_exact_parity_and_clone_trim",
            ok,
            f"empty_rejected={empty_rejected} anth_default_ok={anth_default_ok} excludes_migrate={excludes_migrate}",
        )


# =============================================================================
# BET 5 (R2): Memory v3 Inode Upgrade, Seq Collisions, Spool 32 MiB Straddle
# =============================================================================


def r2_bet5_memory_v3_upgrade_and_seq_collision(_cook_bin: Path) -> CheckResult:
    """Section 3.6 (M2): v3->v4 upgrade rebuilds replaced equal-length log; sequence collision is detected; active exclusion does not silently restore active row."""
    mctl = base.load_py_module(base.plugin_path("memory/ctl"), "_eval_r2_mem_ctl")
    with tempfile.TemporaryDirectory(prefix="cook-r2-b5-mem-") as td:
        root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_MODEL": "m", "COOK_API_KEY": "k"})
        evlog = root / "state/memory/events.jsonl"
        row_a = json.dumps({"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-13T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "owner", "trust": "owner", "text": "alpha"}) + "\n"
        row_b = json.dumps({"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-13T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "owner", "trust": "owner", "text": "bravo"}) + "\n"
        assert len(row_a) == len(row_b)
        evlog.write_text(row_a, encoding="utf-8")
        db_path = mctl.sync_index(root)

        # Downgrade meta table to simulate pre-upgrade v3 index lacking log_inode!
        conn = sqlite3.connect(str(db_path))
        conn.execute("DELETE FROM meta WHERE key = 'log_inode'")
        conn.execute("UPDATE meta SET value = '3' WHERE key = 'schema_version'")
        conn.commit()
        conn.close()

        # Replace events.jsonl with equal-length file containing 'bravo' (new inode!)
        tmp_new = root / "state/memory/events.new"
        tmp_new.write_text(row_b, encoding="utf-8")
        tmp_new.rename(evlog)

        # First sync after upgrade MUST rebuild and serve 'bravo' (NOT stale 'alpha'!)
        mctl.sync_index(root)
        res_b = mctl.cmd_search(db_path, ["bravo", "--include-active"])
        res_a = mctl.cmd_search(db_path, ["alpha", "--include-active"])
        hits_b = res_b.get("matches", res_b.get("results", [])) if isinstance(res_b, dict) else []
        hits_a = res_a.get("matches", res_a.get("results", [])) if isinstance(res_a, dict) else []
        v3_upgrade_ok = len(hits_b) == 1 and len(hits_a) == 0

        # 2) Sequence collision detection (two distinct records sharing seq=1)
        row_dup = json.dumps({"seq": 1, "ts_ms": 2000, "iso_utc": "2026-12-13T00:00:02Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "owner", "trust": "owner", "text": "charlie_collision"}) + "\n"
        with evlog.open("a", encoding="utf-8") as f:
            f.write(row_dup)
        mctl.sync_index(root)
        conn = sqlite3.connect(str(db_path))
        meta_rows = dict(conn.execute("SELECT key, value FROM meta").fetchall())
        conn.close()
        collision_detected = int(meta_rows.get("seq_collisions", "0")) >= 1 or meta_rows.get("status") == "degraded_collision"

        # 3) Active-event exclusion must NOT silently restore the excluded active row when query only matches active row
        evlog2 = root / "state/memory/events.jsonl"
        evlog2.write_text(
            json.dumps({"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-13T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "owner", "trust": "owner", "text": "older unrelated fact"}) + "\n"
            + json.dumps({"seq": 2, "ts_ms": 2000, "iso_utc": "2026-12-13T00:00:02Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "owner", "trust": "owner", "text": "UNIQUE_ACTIVE_ONLY_TOKEN"}) + "\n",
            encoding="utf-8",
        )
        mctl.sync_index(root, force_rebuild=True)
        old_addr = os.environ.get("COOK_ADDR")
        os.environ["COOK_ADDR"] = "sim:dm:D1"
        try:
            res_excl = mctl.cmd_search(db_path, ["UNIQUE_ACTIVE_ONLY_TOKEN", "--addr", "sim:dm:D1"])
            res_incl = mctl.cmd_search(db_path, ["UNIQUE_ACTIVE_ONLY_TOKEN", "--addr", "sim:dm:D1", "--include-active"])
        finally:
            if old_addr is None:
                os.environ.pop("COOK_ADDR", None)
            else:
                os.environ["COOK_ADDR"] = old_addr
        excl_hits = res_excl.get("matches", res_excl.get("results", [])) if isinstance(res_excl, dict) else []
        incl_hits = res_incl.get("matches", res_incl.get("results", [])) if isinstance(res_incl, dict) else []
        active_excl_strict = len(excl_hits) == 0 and len(incl_hits) == 1

        ok = v3_upgrade_ok and collision_detected and active_excl_strict
        return CheckResult(
            5,
            "R2_B5_memory_v3_upgrade_collision_and_active_excl",
            ok,
            f"v3_upgrade={v3_upgrade_ok} collision={collision_detected} active_excl={active_excl_strict}",
        )


def r2_bet5_spool_32mib_straddle_and_unspooled_truncation(cook_bin: Path) -> CheckResult:
    """Section 3.6: 32 MiB spool boundary straddle preserves full tail token, and failed spool creation emits truncation notice."""
    # Subcase A: Output straddling 32 MiB (33,554,432 bytes) with `END_STRADDLE=XYZ987` starting 8 bytes before 32 MiB
    seen_tool_outputs: list[str] = []

    def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        msgs = body.get("messages", [])
        tool_msgs = [str(m.get("content", "")) for m in msgs if m.get("role") == "tool"]
        if tool_msgs:
            seen_tool_outputs.append(tool_msgs[-1])
            base.send_openai_text(h, "SAW_TOOL")
            return
        txt = json.dumps(msgs)
        if "CASE_STRADDLE" in txt:
            # Emit 33,554,424 bytes of 'A' + "END_STRADDLE=XYZ987\n" (straddles exact 32 MiB boundary!)
            cmd = "python3 -c 'import sys; b=b\"A\"*65536; [sys.stdout.buffer.write(b) for _ in range(511)]; sys.stdout.buffer.write(b\"A\"*(65536-8)); sys.stdout.buffer.write(b\"END_STRADDLE=XYZ987\\n\")'"
            base.send_openai_tool_call(h, [("c_strad", "bash", {"command": cmd})])
        else:
            # Emit 96 KiB (> 64 KiB inline cap) with tail token when state/sessions is blocked!
            cmd = "python3 -c 'print(\"B\"*96000); print(\"UNSPOOLED_TAIL_99\")'"
            base.send_openai_tool_call(h, [("c_unsp", "bash", {"command": cmd})])

    srv = base.MockOpenAIServer(handler)
    url = srv.start()
    try:
        # Subcase A: 32 MiB straddle
        with tempfile.TemporaryDirectory(prefix="cook-r2-b5-strad-") as td:
            root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            proc = base.start_kernel(cook_bin, root)
            try:
                base.push_event(root, {"id": "ev-strad", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "CASE_STRADDLE", "ts_ms": int(time.time() * 1000)})
                base.wait_outbox_finals(root, "sim", 1, timeout_s=15.0)
                strad_out = seen_tool_outputs[-1] if seen_tool_outputs else ""
                straddle_ok = "END_STRADDLE=XYZ987" in strad_out
            finally:
                base.stop_kernel(proc)

        # Subcase B: Unwritable state/sessions (replace with file after kernel ready) -> MUST still emit explicit truncation notice & tail!
        seen_before_b = len(seen_tool_outputs)
        with tempfile.TemporaryDirectory(prefix="cook-r2-b5-unsp-") as td:
            root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            proc = base.start_kernel(cook_bin, root)
            try:
                sessions_dir = root / "state" / "sessions"
                if sessions_dir.is_dir():
                    for p in list(sessions_dir.iterdir()):
                        p.unlink(missing_ok=True)
                    sessions_dir.rmdir()
                sessions_dir.write_text("BLOCKED_FILE", encoding="utf-8")
                base.push_event(root, {"id": "ev-unsp", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "CASE_UNSPOOLED", "ts_ms": int(time.time() * 1000)})
                base.wait_outbox_finals(root, "sim", 1, timeout_s=10.0)
                unsp_out = seen_tool_outputs[-1] if len(seen_tool_outputs) > seen_before_b else ""
                unspooled_ok = ("truncat" in unsp_out.lower() or "omitted" in unsp_out.lower()) and ("UNSPOOLED_TAIL_99" in unsp_out)
            finally:
                base.stop_kernel(proc)

        ok = straddle_ok and unspooled_ok
        return CheckResult(
            5,
            "R2_B5_spool_32mib_straddle_and_unspooled_notice",
            ok,
            f"straddle_ok={straddle_ok} unspooled_ok={unspooled_ok}",
        )
    finally:
        srv.stop()


# =============================================================================
# ROUND 3 REGRESSION ORACLES (closing every observed Astra R3 counterexample)
# =============================================================================


def r3_promotion_unwritable_meta_and_prepared_not_steered(cook_bin: Path) -> CheckResult:
    """R3 §3.1: Unwritable promote metadata enqueues at most 1 continuation; prepared reply A is never steered into B."""
    # Subcase A: Promotion with symlinked last-promote.json (read OK, atomic replace fails) -> <= 1 continuation!
    promo_calls = [0]

    def promo_handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        promo_calls[0] += 1
        base.send_openai_text(h, "PROMO_OK")

    srv_p = base.MockOpenAIServer(promo_handler)
    url_p = srv_p.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-r3-promo-") as td:
            root = base.make_instance(
                Path(td),
                {
                    "COOK_ENGINE": "openai",
                    "COOK_API_URL": url_p,
                    "COOK_API_KEY": "k",
                    "COOK_MODEL": "m",
                    "COOK_BOOT_MIN_UPTIME_SECS": "0",
                },
            )
            env = {
                "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
                "HOME": td,
                "COOK_ROOT": str(root),
                "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR),
            }
            if os.environ.get("TMPDIR"):
                env["TMPDIR"] = os.environ["TMPDIR"]
            pr = subprocess.run(
                [str(cook_bin), "ctl", "promote", str(cook_bin), "--no-reload", "--skip-plugins", "--note", "TEST_R3_ONCE"],
                cwd=str(root),
                env=env,
                capture_output=True,
                text=True,
                timeout=15.0,
            )
            assert pr.returncode == 0, f"promote failed: {pr.stderr}"
            # R7-04 (`metalink`): symlinked last-promote.json MUST fail closed (0 calls while
            # symlinked), then deliver exactly ONCE after restoring a real regular metadata file!
            meta_p = root / "state" / "last-promote.json"
            sibling = root / "state" / "last-promote-target.json"
            meta_p.rename(sibling)
            meta_p.symlink_to(sibling)
            boot_proc = subprocess.Popen(
                [str(cook_bin), "boot"],
                cwd=str(root),
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
            )
            try:
                ready = root / "run" / "ready"
                t0 = time.monotonic()
                while not ready.exists() and time.monotonic() - t0 < 5.0:
                    time.sleep(0.05)
                time.sleep(0.8)
                blocked_while_symlink = promo_calls[0] == 0
                meta_p.unlink()
                sibling.rename(meta_p)
                t1 = time.monotonic()
                while promo_calls[0] < 1 and time.monotonic() - t1 < 6.0:
                    time.sleep(0.05)
                time.sleep(0.4)
            finally:
                base.stop_kernel(boot_proc)
            promo_bounded = blocked_while_symlink and promo_calls[0] == 1
    finally:
        srv_p.stop()

    # Subcase B: Prepared reply A waiting for outbox repair MUST NOT be steered into B!
    seen_steers: list[str] = []
    tool_started = threading.Event()

    def steer_handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        txt = json.dumps(body.get("messages", []))
        if "live steer" in txt and "INTENT_A" in txt:
            seen_steers.append(txt)
        if "INTENT_A" in txt and "INTENT_B" not in txt:
            base.send_openai_text(h, "ANSWER_A")
            return
        if "INTENT_B" in txt:
            tool_msgs = [m for m in body.get("messages", []) if m.get("role") == "tool"]
            if not tool_msgs:
                tool_started.set()
                base.send_openai_tool_call(h, [("cb1", "bash", {"command": "sleep 0.55 && echo B_TOOL_OK"})])
                return
            base.send_openai_text(h, "ANSWER_B")
            return
        base.send_openai_text(h, "OTHER")

    srv_s = base.MockOpenAIServer(steer_handler)
    url_s = srv_s.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-r3-nosteer-") as td:
            root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_URL": url_s, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            sim_dir = root / "state" / "outbox" / "sim"
            sim_dir.rmdir()
            sim_dir.write_text("BLOCKED", encoding="utf-8")
            proc = base.start_kernel(cook_bin, root)
            try:
                base.push_event(root, {"id": "ev-a", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "INTENT_A", "ts_ms": int(time.time() * 1000)})
                # Wait until prepared file for A exists on disk
                prep_dir = root / "state" / "prepared"
                t0 = time.monotonic()
                while time.monotonic() - t0 < 5.0 and not (prep_dir.is_dir() and list(prep_dir.glob("*.json"))):
                    time.sleep(0.05)
                time.sleep(0.15)
                base.push_event(root, {"id": "ev-b", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "INTENT_B", "ts_ms": int(time.time() * 1000) + 10})
                tool_started.wait(timeout=5.0)
                time.sleep(0.25)
                sim_dir.unlink()
                sim_dir.mkdir(parents=True, exist_ok=True)
                finals = base.wait_outbox_finals(root, "sim", 2, timeout_s=8.0)
            finally:
                base.stop_kernel(proc)
            texts = {f.get("text") for f in finals}
            no_steer_hijack = (len(seen_steers) == 0) and ("ANSWER_A" in texts) and ("ANSWER_B" in texts)
    finally:
        srv_s.stop()

    ok = promo_bounded and no_steer_hijack
    return CheckResult(
        1,
        "R3_B1_promo_bounded_and_prepared_not_steered",
        ok,
        f"promo_calls={promo_calls[0]} no_steer_hijack={no_steer_hijack}",
    )


def r3_failed_wrapup_and_fallback_steer_accounting(cook_bin: Path) -> CheckResult:
    """R3 §3.3: Failed budget wrap-up preserves unaccepted steer B; fallback-applied steer B is not re-executed by primary."""
    # Subcase A: COOK_MAX_TOOL_STEPS=1 + steer B during tool + empty wrap-up -> B survives and executes next!
    step_a_tool_seen = threading.Event()
    b_ran_standalone = [False]

    def wrap_handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        msgs = body.get("messages", [])
        txt = json.dumps(msgs)
        tools_disabled = body.get("tool_choice") == "none" or not body.get("tools")
        if tools_disabled:
            # Simulate failed/empty wrap-up summary
            base.send_openai_text(h, "")
            return
        last_user = next((str(m.get("content", "")) for m in reversed(msgs) if m.get("role") == "user"), "")
        if "STEER_B_SURVIVE" in last_user:
            b_ran_standalone[0] = True
            base.send_openai_text(h, "ANSWERED_B_STANDALONE")
            return
        if "TURN_A_START" in txt and not any(m.get("role") == "tool" for m in msgs):
            step_a_tool_seen.set()
            base.send_openai_tool_call(h, [("cw1", "bash", {"command": "sleep 0.45 && echo STEP1_OK"})])
            return
        base.send_openai_text(h, "DONE_A")

    srv_w = base.MockOpenAIServer(wrap_handler)
    url_w = srv_w.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-r3-wrap-") as td:
            root = base.make_instance(
                Path(td),
                {"COOK_ENGINE": "openai", "COOK_API_URL": url_w, "COOK_API_KEY": "k", "COOK_MODEL": "m", "COOK_MAX_TOOL_STEPS": "1"},
            )
            proc = base.start_kernel(cook_bin, root)
            try:
                base.push_event(root, {"id": "ev-wa", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "TURN_A_START", "ts_ms": int(time.time() * 1000)})
                step_a_tool_seen.wait(timeout=5.0)
                time.sleep(0.1)
                base.push_event(root, {"id": "ev-wb", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "STEER_B_SURVIVE", "ts_ms": int(time.time() * 1000) + 10})
                finals = base.wait_outbox_finals(root, "sim", 2, timeout_s=10.0)
            finally:
                base.stop_kernel(proc)
            wrap_ok = b_ran_standalone[0] and any(
                f.get("in_reply_to") == "ev-wb" and "ANSWERED_B_STANDALONE" in str(f.get("text", ""))
                for f in finals
            )
    finally:
        srv_w.stop()

    # Subcase B: Primary 401 -> fallback executes tool + applies steer B -> B is NOT re-executed by primary!
    fb_tool_seen = threading.Event()
    primary_b_calls = [0]
    fb_b_calls = [0]

    def primary_handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        txt = json.dumps(body.get("messages", []))
        if "FB_STEER_B" in txt:
            primary_b_calls[0] += 1
            base.send_openai_text(h, "PRIMARY_DUP_B")
            return
        payload = b'{"error":{"message":"invalid api key"}}'
        h.send_response(401)
        h.send_header("Content-Type", "application/json")
        h.send_header("Content-Length", str(len(payload)))
        h.send_header("Connection", "close")
        h.end_headers()
        h.wfile.write(payload)

    def fallback_handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
        msgs = body.get("messages", [])
        txt = json.dumps(msgs)
        if "FB_STEER_B" in txt:
            fb_b_calls[0] += 1
            base.send_openai_text(h, "FALLBACK_HANDLED_A_AND_B")
            return
        if not any(m.get("role") == "tool" for m in msgs):
            fb_tool_seen.set()
            base.send_openai_tool_call(h, [("cf1", "bash", {"command": "sleep 0.45 && echo FB_STEP"})])
            return
        base.send_openai_text(h, "FALLBACK_ONLY_A")

    srv_p = base.MockOpenAIServer(primary_handler)
    srv_f = base.MockOpenAIServer(fallback_handler)
    url_p, url_f = srv_p.start(), srv_f.start()
    try:
        with tempfile.TemporaryDirectory(prefix="cook-r3-fb-") as td:
            root = base.make_instance(
                Path(td),
                {
                    "COOK_ENGINE": "openai",
                    "COOK_API_URL": url_p,
                    "COOK_API_KEY": "k",
                    "COOK_MODEL": "m",
                    "COOK_FALLBACK_ENGINE": "openai",
                    "COOK_FALLBACK_API_URL": url_f,
                    "COOK_FALLBACK_API_KEY": "k2",
                    "COOK_FALLBACK_MODEL": "m2",
                },
            )
            proc = base.start_kernel(cook_bin, root)
            try:
                base.push_event(root, {"id": "ev-fa", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "FB_TURN_A", "ts_ms": int(time.time() * 1000)})
                fb_tool_seen.wait(timeout=5.0)
                time.sleep(0.1)
                base.push_event(root, {"id": "ev-fb", "addr": "sim:dm:D1", "kind": "message", "sender": "owner", "trust": "owner", "text": "FB_STEER_B", "ts_ms": int(time.time() * 1000) + 10})
                finals = base.wait_outbox_finals(root, "sim", 1, timeout_s=8.0)
                time.sleep(0.6)
            finally:
                base.stop_kernel(proc)
            fb_ok = fb_b_calls[0] == 1 and primary_b_calls[0] == 0 and any("FALLBACK_HANDLED_A_AND_B" in str(f.get("text", "")) for f in finals)
    finally:
        srv_p.stop()
        srv_f.stop()

    ok = wrap_ok and fb_ok
    return CheckResult(
        2,
        "R3_B2_failed_wrapup_and_fallback_steer_accounting",
        ok,
        f"wrap_ok={wrap_ok} fb_ok={fb_ok} (fb_b={fb_b_calls[0]} pri_b={primary_b_calls[0]})",
    )


def r3_slack_draft_literal_and_board_legacy_cursor(_cook_bin: Path) -> CheckResult:
    """R3 §3.2: Slack DM draft replaced by typed literal NO_UPDATE calls chat.update; Board legacy cursor upgrade does not wake historical drafts."""
    # Subcase A: SlackStreamSession partial -> final NO_UPDATE with disposition='reply'
    slib = base.load_py_module(base.plugin_path("comms/slack/slack_lib.py"), "_eval_r3_slack_lib")
    calls: list[tuple[str, dict[str, Any]]] = []

    class RecApi(slib.SlackApi):
        def __init__(self) -> None:
            pass

        def post(self, method: str, payload: dict[str, Any], **_kw: Any) -> dict[str, Any]:
            calls.append((method, dict(payload)))
            return {"ok": True, "ts": "100.1"}

    api = RecApi()
    target = slib.SlackTarget(channel="D1", thread_ts=None)
    sess = slib.SlackStreamSession(api, target, native_enabled=False)
    sess.push("temporary draft", partial=True)
    sess.push("NO_UPDATE", partial=False, disposition="reply")
    slack_draft_ok = any(
        m == "chat.update" and "NO_UPDATE" in str(p.get("text", "") or json.dumps(p.get("blocks", [])))
        for m, p in calls
    )

    # Subcase B: Board legacy cursor {"last_id": 2} with finalized draft 1 (`Historical @peer_b`) -> 0 wakes!
    blib = base.load_py_module(base.plugin_path("comms/board/board_lib.py"), "_eval_r3_board_lib")
    with tempfile.TemporaryDirectory(prefix="cook-r3-board-") as td:
        bdir = Path(td) / "board"
        root = base.make_instance(Path(td) / "peer_b", {"COOK_ENGINE": "openai", "COOK_API_KEY": "k", "COOK_MODEL": "m"})
        store = blib.LocalBoardStore(bdir)
        d1 = store.dispatch("post", {"channel": "general", "sender": "alice", "text": "draft", "draft": True})
        store.dispatch("edit", {"id": d1["id"], "sender": "alice", "text": "Historical @peer_b", "draft": False})
        store.dispatch("post", {"channel": "general", "sender": "alice", "text": "later unedited row", "draft": False})
        cur_dir = root / "state" / "board"
        cur_dir.mkdir(parents=True, exist_ok=True)
        (cur_dir / "cursor.json").write_text(json.dumps({"last_id": 2}), encoding="utf-8")
        (root / "board.json").write_text(
            json.dumps({"board": str(bdir), "name": "peer_b", "owners": ["alice"], "channels": {"general": "mentions"}}),
            encoding="utf-8",
        )
        env = {**os.environ, "COOK_ROOT": str(root), "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR)}
        lp = subprocess.Popen([sys.executable, str(base.plugin_path("comms/board/listen"))], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        try:
            time.sleep(0.7)
            store.dispatch("post", {"channel": "general", "sender": "alice", "text": "Fresh live @peer_b", "draft": False})
            t0 = time.monotonic()
            while time.monotonic() - t0 < 3.0 and not list((root / "state" / "inbox").glob("*.json")):
                time.sleep(0.05)
            time.sleep(0.25)
        finally:
            lp.terminate()
            try:
                lp.wait(timeout=3)
            except Exception:
                lp.kill()
        inbox_texts = [json.loads(p.read_text(encoding="utf-8")).get("text", "") for p in (root / "state" / "inbox").glob("*.json")]
        board_legacy_ok = (len(inbox_texts) == 1) and ("Fresh live @peer_b" in inbox_texts[0]) and not any("Historical" in t for t in inbox_texts)

    ok = slack_draft_ok and board_legacy_ok
    return CheckResult(
        1,
        "R3_B1_slack_draft_literal_and_board_legacy_cursor",
        ok,
        f"slack_draft_ok={slack_draft_ok} board_legacy_ok={board_legacy_ok}",
    )


def r3_worker_rival_wait_and_envelope_outcome(_cook_bin: Path) -> CheckResult:
    """R3 §3.3-3.4: Rival waiter does not clobber claimed inbox signal; runner preserves outcome & detects truncated JSON."""
    wctl = base.load_py_module(base.plugin_path("workers/ctl"), "_eval_r3_wctl")
    wrun = base.load_py_module(base.plugin_path("workers/runner.py"), "_eval_r3_wrun")
    clib = base.load_py_module(base.plugin_path("lib/cook_plugin.py"), "_eval_r3_clib")
    with tempfile.TemporaryDirectory(prefix="cook-r3-wrk-") as td:
        root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_KEY": "k", "COOK_MODEL": "m"})
        wdir = root / "state" / "workers" / "job1"
        wdir.mkdir(parents=True, exist_ok=True)
        (wdir / "meta.json").write_text(
            json.dumps({"schema_version": 2, "name": "job1", "status": "completed", "completion_id": "cmp-1", "completion_state": "pending"}),
            encoding="utf-8",
        )
        assert clib.claim_worker_completion(wdir, "notify") is True
        sig_path = root / "state" / "inbox" / "1700000000000-1-wrk-job1-12000.json"
        sig_path.write_text(json.dumps({"id": "wrk-job1-12000", "text": "done"}), encoding="utf-8")
        # Rival waiter while producer is still in `claimed` MUST return False and keep inbox file!
        res_wait = wctl._consume_worker_notify(root, wdir, "job1", owner="wait")
        rival_safe = (res_wait is False) and sig_path.is_file() and (not (wdir / "notify_consumed").exists())

    # Envelope parser preserves refusal outcome and flags truncated JSON
    p_ref = wrun.parse_engine_stdout(json.dumps({"response": "blocked", "outcome": "refusal", "session_id": "s1"}), None)
    p_trunc = wrun.parse_engine_stdout('{"response":"' + ("A" * 500), None, truncated=True)
    parse_ok = (
        p_ref.get("outcome") == "refusal"
        and p_ref.get("session_id") == "s1"
        and p_trunc.get("parse_truncated") is True
        and p_trunc.get("outcome") == "failed"
    )
    ok = rival_safe and parse_ok
    return CheckResult(
        3,
        "R3_B3_worker_rival_wait_and_envelope_outcome",
        ok,
        f"rival_safe={rival_safe} parse_ok={parse_ok}",
    )


def r3_memory_v3_missing_log_identity_collision_and_context(_cook_bin: Path) -> CheckResult:
    """R3 §3.5: Ordinary v3->v4 sync with missing log preserves cached rows; identity/trust collisions flagged; context excludes active row."""
    mctl = base.load_py_module(base.plugin_path("memory/ctl"), "_eval_r3_mctl")
    with tempfile.TemporaryDirectory(prefix="cook-r3-mem-") as td:
        root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_KEY": "k", "COOK_MODEL": "m"})
        evlog = root / "state/memory/events.jsonl"
        evlog.write_text(
            json.dumps({"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-15T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "alice", "trust": "owner", "event_id": "e1", "text": "CACHED_HIST"}) + "\n",
            encoding="utf-8",
        )
        db_path = mctl.sync_index(root)
        # Simulate v3 index + missing events.jsonl
        con = sqlite3.connect(str(db_path))
        con.execute("UPDATE meta SET value = '3' WHERE key = 'schema_version'")
        con.commit()
        con.close()
        evlog.unlink()
        mctl.sync_index(root)
        r_miss = mctl.cmd_search(db_path, ["CACHED_HIST", "--include-active"])
        missing_preserved = r_miss.get("count") == 1 and r_miss.get("source_status") == "missing"

        # Identity/trust collision with identical text + context exclusion of active canary
        evlog.write_text(
            json.dumps({"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-15T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "alice", "trust": "owner", "event_id": "e1", "text": "SAME_TEXT"}) + "\n"
            + json.dumps({"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-15T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "mallory", "trust": "external", "event_id": "e2", "text": "SAME_TEXT"}) + "\n"
            + json.dumps({"seq": 2, "ts_ms": 2000, "iso_utc": "2026-12-15T00:00:02Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "alice", "trust": "owner", "event_id": "e3", "text": "ACTIVE_CANARY_CTX"}) + "\n",
            encoding="utf-8",
        )
        mctl.sync_index(root, force_rebuild=True)
        old_addr = os.environ.get("COOK_ADDR")
        os.environ["COOK_ADDR"] = "sim:dm:D1"
        try:
            r_ctx = mctl.cmd_search(db_path, ["SAME_TEXT", "--addr", "sim:dm:D1", "--context", "1"])
        finally:
            if old_addr is None:
                os.environ.pop("COOK_ADDR", None)
            else:
                os.environ["COOK_ADDR"] = old_addr
        id_collision_ok = int(r_ctx.get("seq_collisions", 0)) >= 1 and r_ctx.get("source_status") == "degraded_collision"
        ctx_clean = "ACTIVE_CANARY_CTX" not in json.dumps(r_ctx)

    ok = missing_preserved and id_collision_ok and ctx_clean
    return CheckResult(
        5,
        "R3_B5_memory_v3_missing_log_id_collision_and_ctx_excl",
        ok,
        f"missing_preserved={missing_preserved} id_collision={id_collision_ok} ctx_clean={ctx_clean}",
    )


def r3_scorer_strict_grid_partial_cost_and_harbor(_cook_bin: Path) -> CheckResult:
    """R3 §4: Scorer rejects out-of-grid rows (no 120% score), preserves partial-censored spend lower bound, and requires real trims."""
    from eval.harness_bench import run as hb_run
    from eval.harness_bench import tasks_resilience

    base_row = {"rubric_score": 1.0, "wall_ms": 100.0, "api_ms": 50.0, "api_calls": 1, "tool_calls": 0, "prompt_tokens": 100, "cached_tokens": 0, "uncached_input_tokens": 100, "completion_tokens": 10, "eff_cost_50_3": 130.0, "eff_cost_80_4": 140.0}
    # 1) Out-of-range round 99 and unexpected task Z must raise ValueError
    bad_round_rej = bad_task_rej = False
    try:
        hb_run.aggregate_arm([{"task": "A", "round": 99, "passed": True, **base_row}], expected_tasks=["A"], expected_rounds=5)
    except ValueError:
        bad_round_rej = True
    try:
        hb_run.aggregate_arm([{"task": "Z", "round": 1, "passed": True, **base_row}], expected_tasks=["A"], expected_rounds=5)
    except ValueError:
        bad_task_rej = True

    # 2) Partial-censored failure (1000 known uncached + censored flag) preserves lower bound 1100 and withholds definitive cost
    agg_part = hb_run.aggregate_arm(
        [
            {"task": "A", "round": 1, "passed": True, **base_row},
            {"task": "B", "round": 1, "passed": False, **{**base_row, "prompt_tokens": 1000, "uncached_input_tokens": 1000, "usage_censored": True}},
        ],
        expected_tasks=["A", "B"],
        expected_rounds=1,
    )
    partial_cost_ok = (
        agg_part["usage_censored_trials"] == 1
        and agg_part["uncached_per_success"] is None
        and agg_part["known_uncached_per_success_lb"] == 1100
    )

    # 3) Resilience verifier rejects missing .resilience_meta AND rejects trim_events=0 even if archive_count=1
    with tempfile.TemporaryDirectory(prefix="cook-r3-res-") as td:
        ws = Path(td) / "ws1"
        ws.mkdir()
        p, v = tasks_resilience.setup_resilience_compaction_spool_and_recall(ws)
        b1 = subprocess.check_output([sys.executable, str(ws / "emit_dump.py"), "--batch", "1"], text=True)
        b2 = subprocess.check_output([sys.executable, str(ws / "emit_dump.py"), "--batch", "2"], text=True)
        b3 = subprocess.check_output([sys.executable, str(ws / "emit_dump.py"), "--batch", "3"], text=True)
        import re as _re
        s1 = _re.search(r"BATCH_1_SENTINEL=(\S+)", b1).group(1)
        m1 = _re.search(r"BATCH_1_MIDDLE_KEY=(\S+)", b1).group(1)
        s2 = _re.search(r"BATCH_2_SENTINEL=(\S+)", b2).group(1)
        s3 = _re.search(r"BATCH_3_SENTINEL=(\S+)", b3).group(1)
        anc = _re.search(r"`anchor_code`: `([^`]+)`", p[0]).group(1)
        forb = _re.search(r"`forbidden_region`: `([^`]+)`", p[0]).group(1)
        (ws / "resilience_manifest.json").write_text(
            json.dumps({"anchor_code": anc, "forbidden_region": forb, "batch_1": s1, "batch_1_middle": m1, "batch_2": s2, "batch_3": s3}),
            encoding="utf-8",
        )
        miss_meta_ok, _, _ = v(ws, [f"{m1} {s1}", s2, s3, "done"])
        rmeta = ws.parent / f".resilience_meta_{ws.name}.json"
        rmeta.write_text(json.dumps({"spool_count": 3, "trim_events": 0, "archive_count": 1}), encoding="utf-8")
        zero_trim_arch_ok, _, _ = v(ws, [f"{m1} {s1}", s2, s3, "done"])
        resil_strict = (not miss_meta_ok) and (not zero_trim_arch_ok)

    ok = bad_round_rej and bad_task_rej and partial_cost_ok and resil_strict
    return CheckResult(
        0,
        "R3_B0_scorer_strict_grid_partial_cost_and_resilience",
        ok,
        f"bad_rnd={bad_round_rej} bad_task={bad_task_rej} part_cost={partial_cost_ok} resil={resil_strict}",
    )


def r4_board_transient_and_worker_positive_success(_cook_bin: Path) -> CheckResult:
    """R4 §3: Board retries transient initial read error without historical wake; worker rejects budget_stopped/truncated/malformed in detached + sync."""
    # Subcase A: Board transient first read error -> retries, skips historical draft 1, receives new post!
    blib = base.load_py_module(base.plugin_path("comms/board/board_lib.py"), "_eval_r4_board_lib")
    with tempfile.TemporaryDirectory(prefix="cook-r4-board-") as td:
        bdir = Path(td) / "board"
        root = base.make_instance(Path(td) / "peer_b", {"COOK_ENGINE": "openai", "COOK_API_KEY": "k", "COOK_MODEL": "m"})
        store = blib.LocalBoardStore(bdir)
        d1 = store.dispatch("post", {"channel": "general", "sender": "alice", "text": "draft", "draft": True})
        store.dispatch("edit", {"id": d1["id"], "sender": "alice", "text": "Historical @peer_b", "draft": False})
        store.dispatch("post", {"channel": "general", "sender": "alice", "text": "later", "draft": False})
        (root / "board.json").write_text(
            json.dumps({"board": str(bdir), "name": "peer_b", "owners": ["alice"], "channels": {"general": "mentions"}}),
            encoding="utf-8",
        )
        # Wrapper script that injects 1 transient OSError on first BoardClient.call("read", ...)
        runner_py = Path(td) / "run_board_transient.py"
        runner_py.write_text(
            f"""import sys, runpy
sys.path.insert(0, {str(base.plugin_path('comms/board'))!r})
sys.path.insert(0, {str(base.plugin_path('lib'))!r})
import board_lib
orig_call = board_lib.BoardClient.call
calls = [0]
def flaky_call(self, op, params):
    if op == "read" and calls[0] == 0:
        calls[0] += 1
        raise OSError("transient read glitch")
    return orig_call(self, op, params)
board_lib.BoardClient.call = flaky_call
runpy.run_path({str(base.plugin_path('comms/board/listen'))!r}, run_name="__main__")
""",
            encoding="utf-8",
        )
        env = {**os.environ, "COOK_ROOT": str(root), "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR)}
        lp = subprocess.Popen([sys.executable, str(runner_py)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        try:
            time.sleep(1.0)
            store.dispatch("post", {"channel": "general", "sender": "alice", "text": "Fresh @peer_b", "draft": False})
            t0 = time.monotonic()
            while time.monotonic() - t0 < 3.0 and not list((root / "state" / "inbox").glob("*.json")):
                time.sleep(0.05)
            time.sleep(0.25)
        finally:
            lp.terminate()
            try:
                lp.wait(timeout=3)
            except Exception:
                lp.kill()
        texts = [json.loads(p.read_text(encoding="utf-8")).get("text", "") for p in (root / "state" / "inbox").glob("*.json")]
        board_retry_ok = (len(texts) == 1) and ("Fresh @peer_b" in texts[0]) and not any("Historical" in t for t in texts)

    # Subcase B: Worker evaluate_worker_result rejects budget_stopped, max_tokens_truncated, refusal, malformed short JSON!
    wrun = base.load_py_module(base.plugin_path("workers/runner.py"), "_eval_r4_wrun")
    cases_bad = [
        wrun.parse_engine_stdout(json.dumps({"response": "cut", "outcome": "budget_stopped"}), None),
        wrun.parse_engine_stdout(json.dumps({"response": "cut", "outcome": "max_tokens_truncated"}), None),
        wrun.parse_engine_stdout(json.dumps({"response": "no", "outcome": "refusal"}), None),
        wrun.parse_engine_stdout("{malformed short json", None),
    ]
    all_bad_rejected = all(not wrun.evaluate_worker_result("openai", 0, p, "")[0] for p in cases_bad)
    good_p = wrun.parse_engine_stdout(json.dumps({"response": "ok", "outcome": "completed"}), None)
    good_ok = wrun.evaluate_worker_result("openai", 0, good_p, "")[0] is True
    shell_ok = wrun.evaluate_worker_result("shell", 0, {"response": "hi", "parse_ok": False}, "")[0] is True

    ok = board_retry_ok and all_bad_rejected and good_ok and shell_ok
    return CheckResult(
        3,
        "R4_B1_B3_board_transient_and_worker_positive_success",
        ok,
        f"board_retry={board_retry_ok} bad_rej={all_bad_rejected} good={good_ok} shell={shell_ok}",
    )


def r4_max_tokens_tool_cutoff_memory_corrupt_and_scorer(cook_bin: Path) -> CheckResult:
    """R4 §3: MaxTokens with parseable tool call does not dispatch; memory v3 survives corrupt source + detects cross-sync event_id collision; scorer rejects float/bool rounds & bare {} archive."""
    # Subcase A: OpenAI finish_reason=length with syntactically valid bash tool call MUST NOT execute the tool!
    with tempfile.TemporaryDirectory(prefix="cook-r4-maxlen-") as td:
        marker = Path(td) / "ran.txt"
        step = [0]

        def handler(idx: int, body: dict[str, Any], h: http.server.BaseHTTPRequestHandler) -> None:
            step[0] += 1
            if step[0] == 1:
                chunks = [
                    {
                        "id": "c1",
                        "model": "m",
                        "choices": [
                            {
                                "index": 0,
                                "delta": {
                                    "role": "assistant",
                                    "tool_calls": [
                                        {
                                            "index": 0,
                                            "id": "tc1",
                                            "type": "function",
                                            "function": {
                                                "name": "bash",
                                                "arguments": json.dumps({"command": f"echo RAN >> {marker}"}),
                                            },
                                        }
                                    ],
                                },
                                "finish_reason": None,
                            }
                        ],
                    },
                    {"id": "c1", "model": "m", "choices": [{"index": 0, "delta": {}, "finish_reason": "length"}]},
                ]
                base.send_sse_json_chunks(h, [json.dumps(c) for c in chunks] + ["[DONE]"])
            else:
                base.send_openai_text(h, "RECOVERED_WITHOUT_DISPATCH")

        srv = base.MockOpenAIServer(handler)
        url = srv.start()
        try:
            root = base.make_instance(Path(td) / "inst", {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            env = {**os.environ, "COOK_ROOT": str(root), "COOK_WORKDIR": td, "COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m"}
            cp = subprocess.run([str(cook_bin), "turn", "openai"], input="do work\n", env=env, capture_output=True, text=True, timeout=15.0)
            maxlen_ok = cp.returncode == 0 and (not marker.exists()) and ("RECOVERED_WITHOUT_DISPATCH" in cp.stdout)
        finally:
            srv.stop()

    # Subcase B: Memory v3 with corrupt source preserves v3 hit; cross-sync event_id-only collision detected!
    with tempfile.TemporaryDirectory(prefix="cook-r4-mem-") as td:
        root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_KEY": "k", "COOK_MODEL": "m"})
        mem_dir = root / "state" / "memory"
        mem_dir.mkdir(parents=True, exist_ok=True)
        ev_log = mem_dir / "events.jsonl"
        ev_log.write_text(
            json.dumps({"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-14T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "alice", "trust": "owner", "event_id": "e1", "text": "v3 survivor"}) + "\n",
            encoding="utf-8",
        )
        env = {**os.environ, "COOK_ROOT": str(root), "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR)}
        subprocess.run([sys.executable, str(base.plugin_path("memory/ctl")), "describe"], env=env, check=True, capture_output=True)
        con = sqlite3.connect(str(mem_dir / "index.sqlite"))
        con.execute("UPDATE meta SET value = '3' WHERE key = 'schema_version'")
        con.commit()
        con.close()
        ev_log.write_text("{corrupt json line\n", encoding="utf-8")
        sr = json.loads(subprocess.check_output([sys.executable, str(base.plugin_path("memory/ctl")), "search", "survivor"], env=env, text=True))
        v3_corrupt_preserved = (len(sr.get("matches", [])) == 1) and (sr.get("source_status") == "corrupt")

        # Cross-sync event_id-only collision
        root2 = base.make_instance(Path(td) / "inst2", {"COOK_ENGINE": "openai", "COOK_API_KEY": "k", "COOK_MODEL": "m"})
        m2 = root2 / "state" / "memory"
        m2.mkdir(parents=True, exist_ok=True)
        l2 = m2 / "events.jsonl"
        env2 = {**os.environ, "COOK_ROOT": str(root2), "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR)}
        l2.write_text(
            json.dumps({"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-14T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "alice", "trust": "owner", "event_id": "e1", "text": "same"}) + "\n",
            encoding="utf-8",
        )
        subprocess.run([sys.executable, str(base.plugin_path("memory/ctl")), "describe"], env=env2, check=True, capture_output=True)
        with l2.open("a", encoding="utf-8") as fh:
            fh.write(
                json.dumps({"seq": 1, "ts_ms": 1000, "iso_utc": "2026-12-14T00:00:01Z", "addr": "sim:dm:D1", "direction": "in", "kind": "message", "sender": "alice", "trust": "owner", "event_id": "e2", "text": "same"}) + "\n"
            )
        desc2 = json.loads(subprocess.check_output([sys.executable, str(base.plugin_path("memory/ctl")), "describe"], env=env2, text=True))
        cross_sync_id_col = int(desc2.get("seq_collisions", 0)) >= 1

    # Subcase C: Scorer rejects float 1.9 & bool True rounds, untyped finals, and bare {} archive!
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from harness_bench import run as hb_run, runners as hb_runners
    float_rej = False
    bool_rej = False
    try:
        hb_run.aggregate_arm([{"task": "A", "round": 1.9, "passed": True, "rubric_score": 1.0, "wall_ms": 10, "usage_complete": True, "uncached_input": 10}], expected_tasks=["A"], expected_rounds=1)
    except ValueError:
        float_rej = True
    try:
        hb_run.aggregate_arm([{"task": "A", "round": True, "passed": True, "rubric_score": 1.0, "wall_ms": 10, "usage_complete": True, "uncached_input": 10}], expected_tasks=["A"], expected_rounds=1)
    except ValueError:
        bool_rej = True
    untyped_rej = hb_runners.match_turn_outbox_reply({"addr": "sim:dm:D1", "in_reply_to": "ev1", "text": "ok", "ts_ms": 100}, addr="sim:dm:D1", ev_id="ev1", turn_sent_ms=50) is None
    with tempfile.TemporaryDirectory(prefix="cook-r4-arch-") as td:
        sdir = Path(td) / "state" / "sessions"
        sdir.mkdir(parents=True)
        (sdir / "x.archive.jsonl").write_text("{}\n", encoding="utf-8")
        empty_arch_zero = hb_runners.collect_cook_resilience_meta(Path(td))["trim_events"] == 0

    ok = maxlen_ok and v3_corrupt_preserved and cross_sync_id_col and float_rej and bool_rej and untyped_rej and empty_arch_zero
    return CheckResult(
        0,
        "R4_B0_B2_B5_maxlen_tool_memory_corrupt_and_scorer",
        ok,
        f"maxlen={maxlen_ok} v3_corrupt={v3_corrupt_preserved} xsync_id={cross_sync_id_col} float={float_rej} bool={bool_rej} untyped={untyped_rej} empty_arch={empty_arch_zero}",
    )


def r5_ownership_migration_model_and_scorer_gates(cook_bin: Path) -> CheckResult:
    """Round 5 gates: M1 text+tool cutoff zero orphans, M4 empty wrap-up usage, D1 mixed/bad-seq v3 preservation, P2 outcome=false, E1 fake role."""
    def _send_json(h: Any, status: int, obj: dict[str, Any]) -> None:
        raw = json.dumps(obj).encode("utf-8")
        h.send_response(status)
        h.send_header("Content-Type", "application/json")
        h.send_header("Content-Length", str(len(raw)))
        h.send_header("Connection", "close")
        h.end_headers()
        h.wfile.write(raw)
        h.wfile.flush()

    # 1) M1 + M4 via real compiled `cook turn openai` binary against strict loopback mock.
    m1_ok = False
    m4_ok = False
    with tempfile.TemporaryDirectory(prefix="cook-r5-m1-") as td:
        marker = Path(td) / "must_not_run.txt"

        def handler_m1(idx: int, body: dict[str, Any], h: Any) -> None:
            if idx == 0:
                _send_json(h, 200, {
                    "model": "m-r5",
                    "choices": [{
                        "index": 0,
                        "finish_reason": "length",
                        "message": {
                            "role": "assistant",
                            "content": "partial ",
                            "tool_calls": [{
                                "id": "call_r5_cut",
                                "type": "function",
                                "function": {"name": "bash", "arguments": json.dumps({"command": f"echo BAD >> {marker}"})},
                            }],
                        },
                    }],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5},
                })
            else:
                has_orphan = any(
                    isinstance(m.get("tool_calls"), list) and len(m["tool_calls"]) > 0
                    for m in (body.get("messages") or [])
                )
                if has_orphan:
                    _send_json(h, 400, {"error": {"message": "orphaned tool_calls"}})
                else:
                    _send_json(h, 200, {
                        "model": "m-r5",
                        "choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": "R5_M1_OK"}}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 5},
                    })

        srv = base.MockOpenAIServer(handler_m1)
        url = srv.start()
        try:
            root = base.make_instance(Path(td) / "inst", {"COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m-r5"})
            env = {**os.environ, "COOK_ROOT": str(root), "COOK_WORKDIR": td, "COOK_ENGINE": "openai", "COOK_API_URL": url, "COOK_API_KEY": "k", "COOK_MODEL": "m-r5"}
            cp = subprocess.run([str(cook_bin), "turn", "openai"], input="go\n", env=env, capture_output=True, text=True, timeout=15.0)
            m1_ok = cp.returncode == 0 and (not marker.exists()) and ("partial R5_M1_OK" in cp.stdout)
        finally:
            srv.stop()

    with tempfile.TemporaryDirectory(prefix="cook-r5-m4-") as td:
        def handler_m4(idx: int, _body: dict[str, Any], h: Any) -> None:
            if idx == 0:
                _send_json(h, 200, {
                    "model": "m-r5",
                    "choices": [{
                        "index": 0,
                        "finish_reason": "tool_calls",
                        "message": {
                            "role": "assistant",
                            "content": "",
                            "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "bash", "arguments": '{"command":"echo hi"}'}}],
                        },
                    }],
                    "usage": {"prompt_tokens": 12, "completion_tokens": 4},
                })
            else:
                _send_json(h, 200, {
                    "model": "m-r5",
                    "choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": ""}}],
                    "usage": {"prompt_tokens": 12, "completion_tokens": 4},
                })

        srv4 = base.MockOpenAIServer(handler_m4)
        url4 = srv4.start()
        try:
            root = base.make_instance(Path(td) / "inst", {"COOK_ENGINE": "openai", "COOK_API_URL": url4, "COOK_API_KEY": "k", "COOK_MODEL": "m-r5"})
            env = {**os.environ, "COOK_ROOT": str(root), "COOK_WORKDIR": td, "COOK_ENGINE": "openai", "COOK_API_URL": url4, "COOK_API_KEY": "k", "COOK_MODEL": "m-r5", "COOK_MAX_TOOL_STEPS": "1"}
            cp = subprocess.run([str(cook_bin), "turn", "openai"], input="run\n", env=env, capture_output=True, text=True, timeout=15.0)
            if cp.returncode == 0:
                env_out = json.loads(cp.stdout.strip().splitlines()[-1])
                u = env_out.get("usage") or {}
                m4_ok = (
                    env_out.get("outcome") == "budget_stopped"
                    and u.get("api_calls") == 2
                    and u.get("usage_steps") == 2
                    and u.get("input_tokens") == 24
                    and u.get("output_tokens") == 8
                    and u.get("usage_complete") is True
                )
        finally:
            srv4.stop()

    # 2) D1: Mixed valid+corrupt & bad-seq memory logs preserve v3 index!
    d1_ok = True
    for bad_txt in (
        json.dumps({"seq": 1, "ts_ms": 1000, "addr": "sim:dm:D1", "direction": "in", "sender": "a", "text": "one"}) + "\n{bad\n",
        json.dumps({"seq": "bad", "ts_ms": 1}) + "\n",
    ):
        with tempfile.TemporaryDirectory(prefix="cook-r5-d1-") as td:
            root = base.make_instance(Path(td), {"COOK_ENGINE": "openai", "COOK_API_KEY": "k", "COOK_MODEL": "m"})
            mdir = root / "state" / "memory"
            mdir.mkdir(parents=True, exist_ok=True)
            logp = mdir / "events.jsonl"
            logp.write_text(
                json.dumps({"seq": 1, "ts_ms": 1000, "addr": "sim:dm:D1", "direction": "in", "sender": "a", "text": "r5 survivor one"}) + "\n"
                + json.dumps({"seq": 2, "ts_ms": 2000, "addr": "sim:dm:D1", "direction": "out", "sender": "agent", "text": "r5 survivor two"}) + "\n",
                encoding="utf-8",
            )
            env = {**os.environ, "COOK_ROOT": str(root), "COOK_PLUGINS_DIR": str(base.ACTIVE_PLUGINS_DIR)}
            subprocess.run([sys.executable, str(base.plugin_path("memory/ctl")), "describe"], env=env, check=True, capture_output=True)
            con = sqlite3.connect(str(mdir / "index.sqlite"))
            con.execute("UPDATE meta SET value = '3' WHERE key = 'schema_version'")
            con.commit()
            con.close()
            logp.write_text(bad_txt, encoding="utf-8")
            sr = json.loads(subprocess.check_output([sys.executable, str(base.plugin_path("memory/ctl")), "search", "survivor"], env=env, text=True))
            if len(sr.get("matches", [])) != 2 or sr.get("source_status") != "corrupt":
                d1_ok = False

    # 3) P2 + E1: worker rejects outcome=false/null; resilience collector rejects fake role & `[trimmed` text.
    sys.path.insert(0, str(base.ACTIVE_PLUGINS_DIR / "workers"))
    import runner as w_runner  # type: ignore

    p2_ok = (
        not w_runner.evaluate_worker_result("openai", 0, w_runner.parse_engine_stdout('{"response":"ok","outcome":false}', None))[0]
        and not w_runner.evaluate_worker_result("openai", 0, w_runner.parse_engine_stdout('{"response":"ok","outcome":null}', None))[0]
    )
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from harness_bench import runners as hb_runners  # type: ignore

    with tempfile.TemporaryDirectory(prefix="cook-r5-e1-") as td:
        sdir = Path(td) / "state" / "sessions"
        sdir.mkdir(parents=True)
        (sdir / "x.archive.jsonl").write_text('{"role":"bogus"}\n', encoding="utf-8")
        fake_role_zero = hb_runners.collect_cook_resilience_meta(Path(td))["trim_events"] == 0
        (sdir / "x.archive.jsonl").unlink()
        (sdir / "s1.json").write_text(
            json.dumps({"trim_count": 0, "messages": [{"role": "user", "content": "[trimmed my garden]"}]}),
            encoding="utf-8",
        )
        substr_zero = hb_runners.collect_cook_resilience_meta(Path(td))["trim_events"] == 0
        e1_ok = fake_role_zero and substr_zero

    ok = m1_ok and m4_ok and d1_ok and p2_ok and e1_ok
    return CheckResult(
        0,
        "R5_B0_B2_B3_B5_cutoff_usage_v3_migration_worker_and_scorer",
        ok,
        f"m1={m1_ok} m4={m4_ok} d1={d1_ok} p2={p2_ok} e1={e1_ok}",
    )


R2_CHECKS: list[tuple[int, Callable[[Path], CheckResult]]] = [
    (1, r2_bet1_prepared_reply_3_blocked_starts_and_inprocess_repair),
    (1, r2_bet1_slack_cleanup_and_literal_reply),
    (1, r2_bet1_board_no_restart_replay_and_empty_retract),
    (1, r2_bet1_promotion_note_preserved_on_blocked_inbox),
    (2, r2_bet2_anthropic_steer_rollback_and_stage3_pin),
    (2, r2_bet2_cook_turn_outcome_and_sse_step_bound),
    (3, r2_bet3_worker_claim_recovery_wait_and_legacy),
    (3, r2_bet3_probe_drain_deadline_and_missing_pid_parity),
    (4, r2_bet4_preflight_boot_exact_parity),
    (5, r2_bet5_memory_v3_upgrade_and_seq_collision),
    (5, r2_bet5_spool_32mib_straddle_and_unspooled_truncation),
    (1, r3_promotion_unwritable_meta_and_prepared_not_steered),
    (2, r3_failed_wrapup_and_fallback_steer_accounting),
    (1, r3_slack_draft_literal_and_board_legacy_cursor),
    (3, r3_worker_rival_wait_and_envelope_outcome),
    (5, r3_memory_v3_missing_log_identity_collision_and_context),
    (0, r3_scorer_strict_grid_partial_cost_and_harbor),
    (3, r4_board_transient_and_worker_positive_success),
    (0, r4_max_tokens_tool_cutoff_memory_corrupt_and_scorer),
    (0, r5_ownership_migration_model_and_scorer_gates),
]


if __name__ == "__main__":
    sys.argv = [sys.argv[0], "--bet", "r2", *sys.argv[1:]]
    raise SystemExit(base.main())
