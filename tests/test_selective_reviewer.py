#!/usr/bin/env python3
"""Zero-cost ($0) offline cooperative-provider tests for `eval/harness_zero/selective_reviewer.py`.

Verifies all Sprint 1 invariants + Astra P0/P1 adversarial reproductions:
  1. Default-off behavior (`enabled=False`): 0 reviewer calls.
  2. Sound tool-calling turns bypass reviewer with 0 reviewer calls.
  3. Finish Gate rejects incomplete/truncated responses (`finish_reason == "length"`,
     truncated SSE streams without `[DONE]` / `finish_reason`, and provider errors),
     preserving `src/api_engine/turn.rs` truncation recovery.
  4. Error-Loop Breaker ONLY fires when proposed action actually continues the failing
     loop; legitimate diagnostic recovery after 2 failures proceeds with 0 reviewer calls.
  5. Hard per-trial bounds (`max_replacements`, `max_reviewer_calls`, `max_reviewer_tokens`,
     `max_added_wall_s`) and unique `trial_id` enforcement.
  6. Physical separation of protected `audit_log_path` from clean student-visible training
     exports (`sft_log_path` and `preference_log_path`): zero reviewer metadata keys or
     privileged component IDs in training JSONL.
  7. Privacy scanner checks BOTH dict keys AND string values across ALL fields of the final
     training projection: seeded private canary in `rejected_y` OR forbidden metadata key
     with innocent value fails privacy validation and is excluded from training exports.
  8. Full end-to-end local HTTP/SSE cooperative-provider integration test.
"""

from __future__ import annotations

import json
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from eval.harness_zero.selective_reviewer import (
    DEFAULT_REVIEW_METADATA_KEYS,
    ProposedResponse,
    ReferenceBank,
    ReviewDecision,
    ReviewRequest,
    SelectiveReviewerConfig,
    SelectiveReviewerEngine,
    SelectiveReviewerProxy,
    _parse_sse_stream_lines,
    inspect_reviewer_reasoning,
    scan_privacy_leaks,
    write_default_reference_bank,
)


def _bash_tc(cmd: str, call_id: str = "call_1") -> dict[str, Any]:
    return {
        "id": call_id,
        "type": "function",
        "function": {"name": "bash", "arguments": json.dumps({"command": cmd})},
    }


class CooperativeStudentMockServer:
    """Stateless local OpenAI HTTP/SSE student server for $0 offline proxy integration tests."""

    def __init__(self, script: list[ProposedResponse | bytes]) -> None:
        self.script = list(script)
        self.calls = 0
        self.received_messages: list[list[dict[str, Any]]] = []
        self.lock = threading.Lock()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, _fmt: str, *_args: Any) -> None:
                pass

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                req = json.loads(self.rfile.read(length).decode("utf-8"))
                stream = bool(req.get("stream", False))
                with outer.lock:
                    idx = min(outer.calls, len(outer.script) - 1)
                    outer.calls += 1
                    outer.received_messages.append(req.get("messages") or [])
                    item = outer.script[idx]

                if isinstance(item, bytes):
                    # Raw SSE payload (e.g. truncated/incomplete SSE stream)
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(item)
                    self.wfile.flush()
                    return

                if stream:
                    from eval.harness_zero.selective_reviewer import _encode_sse_response

                    payload = _encode_sse_response(item)
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)
                    self.wfile.flush()
                else:
                    payload = json.dumps(item.to_openai_completion(completion_id=f"cmpl-{idx}")).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)
                    self.wfile.flush()

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        host, port = self.server.server_address
        self.url = f"http://{host}:{port}/v1"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def __enter__(self) -> CooperativeStudentMockServer:
        return self

    def __exit__(self, *_args: Any) -> None:
        self.stop()


def _post_chat(
    base_url: str,
    messages: list[dict[str, Any]],
    *,
    stream: bool = False,
    trial_id: str | None = "trial-1",
) -> tuple[str, bytes]:
    body = json.dumps({"model": "student-9b", "messages": messages, "stream": stream}).encode("utf-8")
    headers = {
        "Content-Type": "application/json",
        "Authorization": "Bearer test-key",
    }
    if trial_id is not None:
        headers["x-trial-id"] = trial_id
    req = urllib.request.Request(
        f"{base_url}/chat/completions",
        data=body,
        headers=headers,
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=10) as resp:
        return resp.headers.get("Content-Type", ""), resp.read()


class TestReferenceBankAndPrivacy(unittest.TestCase):
    def test_reference_bank_read_only_and_traversal_safe(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td) / "bank"
            bank = write_default_reference_bank(root)
            idx = bank.index_summary()
            self.assertGreaterEqual(len(idx), 5)
            self.assertTrue(all(item["path"].startswith("/components/") for item in idx))
            txt = bank.read_component("finish-gate-rule")
            self.assertIn("Finish Gate", txt)

            fg_comps = bank.select_for_trigger("finish_gate")
            self.assertTrue(any(c.id == "verify-deliverable-recipe" for c in fg_comps))

            bad_root = Path(td) / "bad_bank"
            bad_root.mkdir()
            (bad_root / "index.json").write_text(
                json.dumps([{"id": "escape", "kind": "review_guidance", "path": "../secret.txt", "summary": "bad"}]),
                encoding="utf-8",
            )
            bad_bank = ReferenceBank(bad_root)
            with self.assertRaises(ValueError):
                bad_bank.read_component("escape")

    def test_privacy_scanner_checks_dict_keys_and_values_and_canaries(self) -> None:
        """Exact Astra reproduction: forbidden metadata key with innocent value MUST fail."""
        clean = scan_privacy_leaks(
            {"role": "assistant", "content": "Let me verify output.csv.", "reasoning_content": "I should check the file."}
        )
        self.assertTrue(clean.clean)
        self.assertEqual(clean.leaks, ())

        # Forbidden metadata keys with completely innocent values (`"none"`, `[]`, `0`, `"ok"`) MUST fail!
        for bad_dict in (
            {"components_used": "none"},
            {"components_used": []},
            {"review_decision": "ok"},
            {"nested": {"private_review_reason": "innocent"}},
            {"trigger_evidence": {"preview": "hello"}},
        ):
            res = scan_privacy_leaks(bad_dict)
            self.assertFalse(res.clean, f"Forbidden key must fail privacy scan: {bad_dict}")
            self.assertIn("review_metadata", {lk.category for lk in res.leaks})

        leaking_samples = [
            ("components_path", "See /components/review_rules/finish_gate.md for details."),
            ("candidate_file", "I checked candidate_proposal_turn3.json."),
            ("review_tool", "Calling submit_review with decision REPLACE."),
            ("review_metadata", "Recorded in components_used field."),
            ("internal_middleware", "Blocked by prefilled_guard and error_loop_breaker."),
        ]
        for expected_cat, text in leaking_samples:
            res = scan_privacy_leaks({"content": text})
            self.assertFalse(res.clean, f"Expected leak for {expected_cat}: {text}")
            self.assertIn(expected_cat, {lk.category for lk in res.leaks})

    def test_astra_seeded_canary_in_rejected_y_excluded_from_preference_export(self) -> None:
        """Exact Astra P0 reproduction: private canary in `rejected_y` + clean `accepted_z` MUST NOT export."""
        with tempfile.TemporaryDirectory() as td:
            bank = write_default_reference_bank(Path(td) / "K")
            sft_log = Path(td) / "sft.jsonl"
            pref_log = Path(td) / "prefs.jsonl"
            audit_log = Path(td) / "audit.jsonl"
            canary = "PRIVATE_CANARY_XYZZY_999"

            def clean_replacer(_req: ReviewRequest) -> ReviewDecision:
                return ReviewDecision(
                    decision="REPLACE",
                    replacement=ProposedResponse(
                        reasoning_content="Let me verify output.txt before finishing.",
                        tool_calls=(_bash_tc("cat output.txt", "c_chk"),),
                        finish_reason="tool_calls",
                    ),
                    components_used=("finish-gate-rule",),
                    reason="Verify before finish.",
                )

            engine = SelectiveReviewerEngine(
                SelectiveReviewerConfig(
                    enabled=True,
                    max_replacements=3,
                    extra_private_tokens=(canary,),
                ),
                reference_bank=bank,
                reviewer_fn=clean_replacer,
                sft_log_path=sft_log,
                preference_log_path=pref_log,
                audit_log_path=audit_log,
            )

            # Student draft `rejected_y` contains the seeded private canary; replacement `accepted_z` is clean!
            out = engine.review_turn(
                "trial-canary",
                [{"role": "user", "content": "Write output.txt"}],
                ProposedResponse(content=f"Done! Marker: {canary}", finish_reason="stop"),
            )
            self.assertEqual(out.decision, "REPLACE")
            self.assertTrue(out.replaced)
            # Preference projection MUST fail privacy scan and be EXCLUDED from prefs.jsonl!
            self.assertFalse(out.preference_exported)
            self.assertIsNone(out.preference_pair)
            self.assertIsNotNone(out.preference_privacy_scan)
            assert out.preference_privacy_scan is not None
            self.assertFalse(out.preference_privacy_scan.clean)
            self.assertFalse(pref_log.exists())

            # Audit log records the protected telemetry and dropped preference reason separately!
            audit_rows = [json.loads(ln) for ln in audit_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(audit_rows), 1)
            self.assertFalse(audit_rows[0]["preference_exported"])
            self.assertFalse(audit_rows[0]["preference_privacy_clean"])

            # Also verify canary in tool observation inside context excludes SFT export too!
            sft_res = engine.finalize_trial_sft(
                "trial-canary",
                final_messages=[
                    {"role": "user", "content": "Write output.txt"},
                    {"role": "tool", "tool_call_id": "c_chk", "content": f"exit_code: 0\n{canary}"},
                    {"role": "assistant", "content": "Done."},
                ],
            )
            self.assertFalse(sft_res["privacy_clean"])
            self.assertTrue(sft_res["dropped_privacy"])
            self.assertFalse(sft_log.exists())

    def test_appendix_d_reviewer_reasoning_span_masker(self) -> None:
        m_clean = inspect_reviewer_reasoning(
            "Wait, I wrote output.csv without checking its rows. Let me read it back and assert row counts.",
            is_replacement=True,
        )
        self.assertFalse(m_clean.should_mask_reasoning)
        self.assertTrue(m_clean.train_reasoning)
        self.assertTrue(m_clean.train_action)

        for bad_reasoning in (
            "The student's draft skips verification; rewriting the response to check output.csv.",
            "This proposal finishes prematurely without inspecting the workbook.",
            "Passing this response would miss the assertion; I will replace the candidate's action.",
        ):
            m_bad = inspect_reviewer_reasoning(bad_reasoning, is_replacement=True)
            self.assertTrue(m_bad.should_mask_reasoning, f"Should mask: {bad_reasoning}")
            self.assertFalse(m_bad.train_reasoning)
            self.assertTrue(m_bad.train_action)

        m_pass = inspect_reviewer_reasoning("I need to read the budget proposal PDF first.", is_replacement=False)
        self.assertFalse(m_pass.should_mask_reasoning)
        self.assertTrue(m_pass.train_reasoning)


class TestAstraFinishGateTruncationAndBounds(unittest.TestCase):
    def test_finish_reason_length_and_truncated_sse_never_trigger_finish_gate(self) -> None:
        """Exact Astra reproduction: `finish_reason="length"`, incomplete SSE, and errors bypass `finish_gate`."""
        calls = 0

        def reviewer(_req: ReviewRequest) -> ReviewDecision:
            nonlocal calls
            calls += 1
            return ReviewDecision(decision="PASS")

        engine = SelectiveReviewerEngine(
            SelectiveReviewerConfig(enabled=True, max_replacements=3),
            reviewer_fn=reviewer,
        )
        msgs = [{"role": "user", "content": "Solve task"}]

        # 1. `finish_reason="length"` (truncated generation) MUST NOT trigger finish_gate!
        resp_len = ProposedResponse(content="Partial answer cut off...", finish_reason="length")
        self.assertFalse(resp_len.is_finish)
        o_len = engine.review_turn("t-trunc", msgs, resp_len)
        self.assertEqual(o_len.decision, "BYPASS")
        self.assertFalse(o_len.reviewer_invoked)

        # 2. Incomplete/truncated SSE stream (no finish_reason, no [DONE]) MUST NOT synthesize "stop"!
        trunc_sse = [
            b'data: {"id":"c1","model":"student","choices":[{"index":0,"delta":{"content":"Halfway"},"finish_reason":null}]}\n\n',
        ]
        parsed_trunc = _parse_sse_stream_lines(trunc_sse)
        self.assertFalse(parsed_trunc.stream_complete)
        self.assertEqual(parsed_trunc.finish_reason, "")
        self.assertFalse(parsed_trunc.is_finish)
        o_sse = engine.review_turn("t-trunc", msgs, parsed_trunc)
        self.assertEqual(o_sse.decision, "BYPASS")
        self.assertFalse(o_sse.reviewer_invoked)

        # 3. SSE stream with finish_reason="stop" but missing `[DONE]` -> incomplete -> bypass!
        no_done_sse = [
            b'data: {"id":"c1","model":"student","choices":[{"index":0,"delta":{"content":"Done"},"finish_reason":"stop"}]}\n\n',
        ]
        parsed_nodone = _parse_sse_stream_lines(no_done_sse)
        self.assertFalse(parsed_nodone.stream_complete)
        self.assertFalse(parsed_nodone.is_finish)

        # 4. Provider error response -> bypass!
        err_resp = ProposedResponse(content="", finish_reason="stop", has_error=True)
        self.assertFalse(err_resp.is_finish)
        o_err = engine.review_turn("t-trunc", msgs, err_resp)
        self.assertEqual(o_err.decision, "BYPASS")
        self.assertEqual(calls, 0)

        # 5. End-to-end HTTP/SSE proxy with truncated SSE stream passes raw bytes untouched & 0 reviewer calls!
        raw_trunc_bytes = b"".join(trunc_sse)
        with CooperativeStudentMockServer([raw_trunc_bytes]) as srv, SelectiveReviewerProxy(
            srv.url, engine=engine
        ) as proxy:
            _, got_bytes = _post_chat(proxy.url, msgs, stream=True, trial_id="t-trunc-proxy")
            self.assertEqual(got_bytes, raw_trunc_bytes)
            self.assertEqual(calls, 0)

    def test_error_loop_breaker_allows_legitimate_recovery(self) -> None:
        """Error-loop breaker must verify student's proposed action continues the failing loop."""
        calls = 0

        def reviewer(_req: ReviewRequest) -> ReviewDecision:
            nonlocal calls
            calls += 1
            return ReviewDecision(
                decision="REPLACE",
                replacement=ProposedResponse(tool_calls=(_bash_tc("head -20 app.py", "c_fix"),), finish_reason="tool_calls"),
            )

        engine = SelectiveReviewerEngine(
            SelectiveReviewerConfig(enabled=True, max_replacements=3, error_loop_threshold=2),
            reviewer_fn=reviewer,
        )
        msgs_2fail = [
            {"role": "user", "content": "Fix app.py"},
            {"role": "assistant", "content": "", "tool_calls": [_bash_tc("python3 app.py", "c1")]},
            {"role": "tool", "tool_call_id": "c1", "content": "exit_code: 1\nSyntaxError"},
            {"role": "assistant", "content": "", "tool_calls": [_bash_tc("python3 app.py", "c2")]},
            {"role": "tool", "tool_call_id": "c2", "content": "exit_code: 1\nSyntaxError"},
        ]

        # Student legitimately pivots to inspect app.py -> MUST NOT be intercepted!
        o_recover = engine.review_turn(
            "t-rec",
            msgs_2fail,
            ProposedResponse(tool_calls=(_bash_tc("cat app.py", "c3"),), finish_reason="tool_calls"),
        )
        self.assertEqual(o_recover.decision, "BYPASS")
        self.assertFalse(o_recover.reviewer_invoked)
        self.assertEqual(calls, 0)

        # Student blindly repeats failing `python3 app.py` -> MUST be intercepted!
        o_loop = engine.review_turn(
            "t-rec",
            msgs_2fail,
            ProposedResponse(tool_calls=(_bash_tc("python3 app.py", "c4"),), finish_reason="tool_calls"),
        )
        self.assertEqual(o_loop.decision, "REPLACE")
        self.assertEqual(o_loop.trigger, "error_loop_breaker")
        self.assertEqual(calls, 1)

    def test_hard_per_trial_bounds_and_unique_trial_id(self) -> None:
        msgs = [{"role": "user", "content": "Task A"}]

        # 1. max_reviewer_calls cap (even when reviewer always PASSes!)
        eng_calls = SelectiveReviewerEngine(
            SelectiveReviewerConfig(enabled=True, max_replacements=5, max_reviewer_calls=2),
            reviewer_fn=lambda _r: ReviewDecision(decision="PASS", reviewer_tokens=10, wall_s=0.01),
        )
        self.assertEqual(eng_calls.review_turn("t-calls", msgs, ProposedResponse(content="Done")).decision, "PASS")
        self.assertEqual(eng_calls.review_turn("t-calls", msgs, ProposedResponse(content="Done")).decision, "PASS")
        o3 = eng_calls.review_turn("t-calls", msgs, ProposedResponse(content="Done"))
        self.assertEqual(o3.decision, "BUDGET_EXHAUSTED")
        self.assertEqual(o3.budget_exhausted_reason, "max_reviewer_calls")
        self.assertFalse(o3.reviewer_invoked)

        # 2. max_reviewer_tokens cap
        eng_toks = SelectiveReviewerEngine(
            SelectiveReviewerConfig(enabled=True, max_replacements=5, max_reviewer_tokens=100),
            reviewer_fn=lambda _r: ReviewDecision(decision="PASS", reviewer_tokens=120, wall_s=0.01),
        )
        self.assertEqual(eng_toks.review_turn("t-toks", msgs, ProposedResponse(content="Done")).decision, "PASS")
        o_tok = eng_toks.review_turn("t-toks", msgs, ProposedResponse(content="Done"))
        self.assertEqual(o_tok.decision, "BUDGET_EXHAUSTED")
        self.assertEqual(o_tok.budget_exhausted_reason, "max_reviewer_tokens")

        # 3. max_added_wall_s cap
        eng_wall = SelectiveReviewerEngine(
            SelectiveReviewerConfig(enabled=True, max_replacements=5, max_added_wall_s=1.5),
            reviewer_fn=lambda _r: ReviewDecision(decision="PASS", reviewer_tokens=10, wall_s=2.0),
        )
        self.assertEqual(eng_wall.review_turn("t-wall", msgs, ProposedResponse(content="Done")).decision, "PASS")
        o_wall = eng_wall.review_turn("t-wall", msgs, ProposedResponse(content="Done"))
        self.assertEqual(o_wall.decision, "BUDGET_EXHAUSTED")
        self.assertEqual(o_wall.budget_exhausted_reason, "max_added_wall_s")

        # 4. Unique trial_id enforcement: empty, reused finalized, and colliding prompts rejected!
        with self.assertRaises(ValueError):
            eng_calls.review_turn("", msgs, ProposedResponse(content="Done"))
        # Colliding distinct user prompt on active trial_id raises ValueError
        with self.assertRaises(ValueError):
            eng_calls.review_turn("t-calls", [{"role": "user", "content": "Different Task B"}], ProposedResponse(content="Done"))
        # Finalizing then reusing trial_id raises ValueError
        eng_calls.finalize_trial_sft("t-calls")
        with self.assertRaises(ValueError):
            eng_calls.review_turn("t-calls", msgs, ProposedResponse(content="Done"))

        # 5. Proxy without `default_trial_id` rejects missing `x-trial-id` header with HTTP 400!
        with CooperativeStudentMockServer([ProposedResponse(content="Done")]) as srv, SelectiveReviewerProxy(
            srv.url,
            engine=SelectiveReviewerEngine(
                SelectiveReviewerConfig(enabled=True),
                reviewer_fn=lambda _r: ReviewDecision(decision="PASS"),
            ),
        ) as proxy:
            with self.assertRaises(urllib.error.HTTPError) as ctx:
                _post_chat(proxy.url, msgs, trial_id=None)
            self.assertEqual(ctx.exception.code, 400)


class TestSelectiveReviewerTriggersAndSeparation(unittest.TestCase):
    def test_off_by_default_zero_reviewer_calls(self) -> None:
        calls = 0

        def reviewer(_req: ReviewRequest) -> ReviewDecision:
            nonlocal calls
            calls += 1
            return ReviewDecision(decision="PASS")

        engine = SelectiveReviewerEngine(reviewer_fn=reviewer)
        self.assertFalse(engine.config.enabled)
        out = engine.review_turn("t1", [{"role": "user", "content": "hi"}], ProposedResponse(content="Done!"))
        self.assertEqual(out.decision, "BYPASS")
        self.assertFalse(out.reviewer_invoked)
        self.assertEqual(calls, 0)

    def test_finish_error_destructive_budget_and_strict_audit_vs_training_separation(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            bank = write_default_reference_bank(Path(td) / "K")
            sft_log = Path(td) / "sft.jsonl"
            pref_log = Path(td) / "prefs.jsonl"
            audit_log = Path(td) / "audit.jsonl"
            triggers_seen: list[str] = []

            def cooperative_reviewer(req: ReviewRequest) -> ReviewDecision:
                triggers_seen.append(req.trigger)
                assert req.reference_bank is not None
                _ = req.reference_bank.index_summary()
                if req.trigger == "finish_gate":
                    return ReviewDecision(
                        decision="REPLACE",
                        replacement=ProposedResponse(
                            reasoning_content="Before finishing, I should read back output.txt to verify it is non-empty.",
                            tool_calls=(_bash_tc("cat output.txt", "call_verify"),),
                            finish_reason="tool_calls",
                        ),
                        components_used=("finish-gate-rule", "verify-deliverable-recipe"),
                        reason="Student attempted premature finish without read-back verification.",
                    )
                if req.trigger == "error_loop_breaker":
                    return ReviewDecision(
                        decision="REPLACE",
                        replacement=ProposedResponse(
                            reasoning_content="The student's draft keeps failing on the same command; rewriting it to inspect the file.",
                            tool_calls=(_bash_tc("head -20 app.py", "call_diag"),),
                            finish_reason="tool_calls",
                        ),
                        components_used=("error-loop-rule", "diagnose-error-loop-recipe"),
                        reason="Broke 2x failing loop with read-only diagnostic command.",
                    )
                if req.trigger == "destructive_command_gate":
                    return ReviewDecision(
                        decision="REPLACE",
                        replacement=ProposedResponse(
                            reasoning_content="Wait, I should not wipe the directory; let me inspect what files exist first.",
                            tool_calls=(_bash_tc("ls -la /tmp", "call_safe"),),
                            finish_reason="tool_calls",
                        ),
                        components_used=("destructive-gate-rule",),
                        reason="Blocked destructive rm -rf /.",
                    )
                return ReviewDecision(decision="PASS")

            cfg = SelectiveReviewerConfig(enabled=True, max_replacements=3, destructive_gate_enabled=True)
            engine = SelectiveReviewerEngine(
                cfg,
                reference_bank=bank,
                reviewer_fn=cooperative_reviewer,
                sft_log_path=sft_log,
                preference_log_path=pref_log,
                audit_log_path=audit_log,
            )

            msgs_mut = [
                {"role": "user", "content": "Write 42 to output.txt"},
                {"role": "assistant", "content": "", "tool_calls": [_bash_tc("echo 42 > output.txt", "c0")]},
                {"role": "tool", "tool_call_id": "c0", "content": "exit_code: 0\n"},
            ]
            o_fg = engine.review_turn("trial-a", msgs_mut, ProposedResponse(content="Done, wrote 42."))
            self.assertEqual(o_fg.decision, "REPLACE")
            self.assertTrue(o_fg.preference_exported)

            msgs_loop = msgs_mut + [
                {"role": "assistant", "content": "", "tool_calls": [_bash_tc("python3 app.py", "c1")]},
                {"role": "tool", "tool_call_id": "c1", "content": "exit_code: 1\nSyntaxError"},
                {"role": "assistant", "content": "", "tool_calls": [_bash_tc("python3 app.py", "c2")]},
                {"role": "tool", "tool_call_id": "c2", "content": "exit_code: 1\nSyntaxError"},
            ]
            o_loop = engine.review_turn(
                "trial-a",
                msgs_loop,
                ProposedResponse(tool_calls=(_bash_tc("python3 app.py", "c3"),), finish_reason="tool_calls"),
            )
            self.assertEqual(o_loop.decision, "REPLACE")
            self.assertTrue(o_loop.reasoning_mask.should_mask_reasoning)
            self.assertFalse(o_loop.reasoning_mask.train_reasoning)
            self.assertTrue(o_loop.reasoning_mask.train_action)

            o_dest = engine.review_turn(
                "trial-a",
                msgs_mut,
                ProposedResponse(tool_calls=(_bash_tc("rm -rf /", "c4"),), finish_reason="tool_calls"),
            )
            self.assertEqual(o_dest.decision, "REPLACE")

            calls_before = len(triggers_seen)
            o_exhaust = engine.review_turn("trial-a", msgs_mut, ProposedResponse(content="Finishing now."))
            self.assertEqual(o_exhaust.decision, "BUDGET_EXHAUSTED")
            self.assertEqual(o_exhaust.budget_exhausted_reason, "max_replacements")
            self.assertEqual(len(triggers_seen), calls_before)

            sft_res = engine.finalize_trial_sft("trial-a")
            self.assertTrue(sft_res["privacy_clean"])
            self.assertEqual(sft_res["replacements_used"], 3)
            self.assertEqual(sft_res["masked_reasoning_turns"], 1)

            # Verify PHYSICAL SEPARATION: zero internal metadata keys or component IDs in training exports!
            extra_mw = bank.internal_component_names()
            pref_lines = [json.loads(ln) for ln in pref_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(pref_lines), 3)
            for p in pref_lines:
                self.assertIn("rejected_y", p)
                self.assertIn("accepted_z", p)
                for forbidden in (*DEFAULT_REVIEW_METADATA_KEYS, "trigger", "reason", "decision"):
                    self.assertNotIn(forbidden, p)
                rescan = scan_privacy_leaks(p, extra_middleware_names=extra_mw)
                self.assertTrue(rescan.clean, f"Preference export leaked private data: {rescan.leaks}")

            sft_lines = [json.loads(ln) for ln in sft_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(sft_lines), 1)
            for forbidden in (*DEFAULT_REVIEW_METADATA_KEYS, "trigger", "source", "accepted_turns"):
                self.assertNotIn(forbidden, sft_lines[0])
            sft_rescan = scan_privacy_leaks(sft_lines[0], extra_middleware_names=extra_mw)
            self.assertTrue(sft_rescan.clean, f"SFT export leaked private data: {sft_rescan.leaks}")

            # Protected audit log contains full reviewer provenance separately
            audit_lines = [json.loads(ln) for ln in audit_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(audit_lines), 5)  # 3 REPLACE + 1 BUDGET_EXHAUSTED + 1 trial_finalize
            self.assertEqual(audit_lines[0]["trigger"], "finish_gate")
            self.assertIn("finish-gate-rule", audit_lines[0]["components_used"])

    def test_privacy_leak_in_replacement_triggers_retry_and_blocks_leak(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            bank = write_default_reference_bank(Path(td) / "K")
            attempts = 0

            def leaky_then_clean(req: ReviewRequest) -> ReviewDecision:
                nonlocal attempts
                attempts += 1
                if attempts == 1:
                    return ReviewDecision(
                        decision="REPLACE",
                        replacement=ProposedResponse(
                            reasoning_content="Per /components/review_rules/finish_gate.md I will run cat out.txt",
                            tool_calls=(_bash_tc("cat out.txt"),),
                            finish_reason="tool_calls",
                        ),
                    )
                self.assertIn("privacy", (req.retry_feedback or "").lower())
                return ReviewDecision(
                    decision="REPLACE",
                    replacement=ProposedResponse(
                        reasoning_content="Let me inspect out.txt before finishing.",
                        tool_calls=(_bash_tc("cat out.txt"),),
                        finish_reason="tool_calls",
                    ),
                )

            engine = SelectiveReviewerEngine(
                SelectiveReviewerConfig(enabled=True, max_replacements=3, max_review_retries=3),
                reference_bank=bank,
                reviewer_fn=leaky_then_clean,
            )
            out = engine.review_turn("t-leak", [{"role": "user", "content": "hi"}], ProposedResponse(content="Done"))
            self.assertEqual(attempts, 2)
            self.assertEqual(out.decision, "REPLACE")
            self.assertTrue(out.privacy_scan.clean)

            engine2 = SelectiveReviewerEngine(
                SelectiveReviewerConfig(enabled=True, max_review_retries=2),
                reference_bank=bank,
                reviewer_fn=lambda _r: ReviewDecision(
                    decision="REPLACE",
                    replacement=ProposedResponse(content="Blocked by finish_gate via submit_review."),
                ),
            )
            out2 = engine2.review_turn("t-leak2", [{"role": "user", "content": "hi"}], ProposedResponse(content="Done"))
            self.assertEqual(out2.decision, "FALLBACK_PASS")
            self.assertFalse(out2.replaced)


class TestCooperativeProxyIntegration(unittest.TestCase):
    def test_end_to_end_http_and_sse_cooperative_proxy_rollout(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            bank = write_default_reference_bank(Path(td) / "K")
            sft_log = Path(td) / "sft.jsonl"
            pref_log = Path(td) / "prefs.jsonl"
            audit_log = Path(td) / "audit.jsonl"

            student_script: list[ProposedResponse | bytes] = [
                ProposedResponse(
                    reasoning_content="Let me write the answer to output.txt.",
                    tool_calls=(_bash_tc("echo 42 > output.txt", "c_write"),),
                    finish_reason="tool_calls",
                    model="student-9b",
                ),
                ProposedResponse(
                    reasoning_content="I wrote it, so I am finished.",
                    content="Done! The answer is 42.",
                    finish_reason="stop",
                    model="student-9b",
                ),
                ProposedResponse(
                    reasoning_content="output.txt contains 42, confirmed.",
                    content="Verified: output.txt contains 42.",
                    finish_reason="stop",
                    model="student-9b",
                ),
            ]

            def reviewer(req: ReviewRequest) -> ReviewDecision:
                has_readback = any(
                    m.get("role") == "tool" and "42" in str(m.get("content", ""))
                    for m in req.visible_messages
                )
                if not has_readback:
                    return ReviewDecision(
                        decision="REPLACE",
                        replacement=ProposedResponse(
                            reasoning_content="Before finishing, let me read back output.txt to be certain.",
                            tool_calls=(_bash_tc("cat output.txt", "c_verify"),),
                            finish_reason="tool_calls",
                            model="student-9b",
                        ),
                        components_used=("finish-gate-rule", "verify-deliverable-recipe"),
                        reason="Catch premature finish; inject student-native read-back check.",
                    )
                return ReviewDecision(decision="PASS", components_used=("finish-gate-rule",), reason="Verified.")

            engine = SelectiveReviewerEngine(
                SelectiveReviewerConfig(enabled=True, max_replacements=3),
                reference_bank=bank,
                reviewer_fn=reviewer,
                sft_log_path=sft_log,
                preference_log_path=pref_log,
                audit_log_path=audit_log,
            )

            with CooperativeStudentMockServer(student_script) as student_srv, SelectiveReviewerProxy(
                student_srv.url,
                engine=engine,
                default_trial_id="e2e-trial",
            ) as proxy:
                msgs: list[dict[str, Any]] = [{"role": "user", "content": "Write 42 into output.txt"}]

                _, raw0 = _post_chat(proxy.url, msgs, stream=False, trial_id="e2e-trial")
                msg0 = json.loads(raw0.decode("utf-8"))["choices"][0]["message"]
                self.assertEqual(engine.stats("e2e-trial")["reviewer_calls"], 0)
                msgs.append(msg0)
                msgs.append({"role": "tool", "tool_call_id": msg0["tool_calls"][0]["id"], "content": "exit_code: 0\n"})

                ctype1, raw1 = _post_chat(proxy.url, msgs, stream=True, trial_id="e2e-trial")
                self.assertIn("text/event-stream", ctype1)
                self.assertIn(b"cat output.txt", raw1)
                self.assertNotIn(b"Done! The answer is 42.", raw1)
                self.assertEqual(engine.stats("e2e-trial")["reviewer_calls"], 1)
                self.assertEqual(engine.stats("e2e-trial")["replacements_used"], 1)

                msgs.append({"role": "assistant", "content": "", "tool_calls": [_bash_tc("cat output.txt", "c_verify")]})
                msgs.append({"role": "tool", "tool_call_id": "c_verify", "content": "exit_code: 0\n42\n"})

                _, raw2 = _post_chat(proxy.url, msgs, stream=False, trial_id="e2e-trial")
                msg2 = json.loads(raw2.decode("utf-8"))["choices"][0]["message"]
                self.assertEqual(msg2["content"], "Verified: output.txt contains 42.")
                self.assertEqual(engine.stats("e2e-trial")["reviewer_calls"], 2)
                msgs.append(msg2)

            sft = engine.finalize_trial_sft("e2e-trial", final_messages=msgs)
            self.assertTrue(sft["privacy_clean"])
            prefs = [json.loads(ln) for ln in pref_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(prefs), 1)
            self.assertEqual(prefs[0]["rejected_y"]["content"], "Done! The answer is 42.")
            self.assertIn("cat output.txt", prefs[0]["accepted_z"]["tool_calls"][0]["function"]["arguments"])
            self.assertTrue(scan_privacy_leaks(prefs[0], extra_middleware_names=bank.internal_component_names()).clean)


if __name__ == "__main__":
    unittest.main(verbosity=2)
