#!/usr/bin/env python3
"""Zero-cost ($0) offline cooperative-provider tests for `eval/harness_zero/selective_reviewer.py`.

Verifies:
  1. Default-off behavior (`enabled=False`): 0 reviewer calls even on premature finish or loops.
  2. Sound tool-calling turns bypass the reviewer with 0 reviewer calls (solving §5 2.4x overhead).
  3. Finish Gate catches premature finish, replaces with student-native `bash` verification (`z_t`),
     and passes after verification evidence enters student-visible context.
  4. Error-Loop Breaker detects `>= 2` consecutive identical/near-identical failing commands and
     replaces the stalled retry with a diagnostic action recipe from read-only reference bank `K`.
  5. Optional Destructive Command Gate blocks `rm -rf /` when enabled and stays off when disabled.
  6. Replacement budget (`<= 3` per trial) is strictly enforced.
  7. Appendix D privacy scanner rejects `/components/` paths, `submit_review`, `components_used`,
     and internal middleware names both online (re-prompt / fallback) and at SFT export.
  8. Appendix D reviewer-perspective reasoning-span masker masks `proposal` / `student's draft`
     from SFT loss while keeping tool calls trainable and leaving student-voice / PASS unmasked.
  9. Full end-to-end local HTTP/SSE cooperative-provider integration test logging both clean SFT
     trajectories AND same-state `(z_t > y_t)` preference pairs to JSONL.
"""

from __future__ import annotations

import json
import sys
import tempfile
import threading
import unittest
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from eval.harness_zero.selective_reviewer import (
    ProposedResponse,
    ReferenceBank,
    ReviewDecision,
    ReviewRequest,
    SelectiveReviewerConfig,
    SelectiveReviewerEngine,
    SelectiveReviewerProxy,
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

    def __init__(self, script: list[ProposedResponse]) -> None:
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
                    resp = outer.script[idx]

                if stream:
                    from eval.harness_zero.selective_reviewer import _encode_sse_response

                    payload = _encode_sse_response(resp)
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)
                    self.wfile.flush()
                else:
                    payload = json.dumps(resp.to_openai_completion(completion_id=f"cmpl-{idx}")).encode("utf-8")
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
    trial_id: str = "trial-1",
) -> tuple[str, bytes]:
    body = json.dumps({"model": "student-9b", "messages": messages, "stream": stream}).encode("utf-8")
    req = urllib.request.Request(
        f"{base_url}/chat/completions",
        data=body,
        headers={
            "Content-Type": "application/json",
            "Authorization": "Bearer test-key",
            "x-trial-id": trial_id,
        },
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

            # Path traversal attack must be rejected
            bad_root = Path(td) / "bad_bank"
            bad_root.mkdir()
            (bad_root / "index.json").write_text(
                json.dumps([{"id": "escape", "kind": "review_guidance", "path": "../secret.txt", "summary": "bad"}]),
                encoding="utf-8",
            )
            bad_bank = ReferenceBank(bad_root)
            with self.assertRaises(ValueError):
                bad_bank.read_component("escape")

    def test_appendix_d_privacy_scanner_catches_all_leak_categories(self) -> None:
        clean = scan_privacy_leaks(
            {"role": "assistant", "content": "Let me verify output.csv.", "reasoning_content": "I should check the file."}
        )
        self.assertTrue(clean.clean)
        self.assertEqual(clean.leaks, ())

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

    def test_appendix_d_reviewer_reasoning_span_masker(self) -> None:
        # Student-voice first-person reasoning on REPLACE -> unmasked (trainable!)
        m_clean = inspect_reviewer_reasoning(
            "Wait, I wrote output.csv without checking its rows. Let me read it back and assert row counts.",
            is_replacement=True,
        )
        self.assertFalse(m_clean.should_mask_reasoning)
        self.assertTrue(m_clean.train_reasoning)
        self.assertTrue(m_clean.train_action)

        # Reviewer-perspective phrasing on REPLACE -> masked reasoning, trainable action!
        for bad_reasoning in (
            "The student's draft skips verification; rewriting the response to check output.csv.",
            "This proposal finishes prematurely without inspecting the workbook.",
            "Passing this response would miss the assertion; I will replace the candidate's action.",
        ):
            m_bad = inspect_reviewer_reasoning(bad_reasoning, is_replacement=True)
            self.assertTrue(m_bad.should_mask_reasoning, f"Should mask: {bad_reasoning}")
            self.assertFalse(m_bad.train_reasoning)
            self.assertTrue(m_bad.train_action)

        # PASS turns are NEVER masked even if the student naturally uses the word "proposal"
        m_pass = inspect_reviewer_reasoning(
            "I need to read the budget proposal PDF first.",
            is_replacement=False,
        )
        self.assertFalse(m_pass.should_mask_reasoning)
        self.assertTrue(m_pass.train_reasoning)


class TestSelectiveReviewerTriggersAndBudget(unittest.TestCase):
    def test_off_by_default_zero_reviewer_calls(self) -> None:
        calls = 0

        def reviewer(_req: ReviewRequest) -> ReviewDecision:
            nonlocal calls
            calls += 1
            return ReviewDecision(decision="PASS")

        engine = SelectiveReviewerEngine(reviewer_fn=reviewer)  # default config: enabled=False
        self.assertFalse(engine.config.enabled)
        out = engine.review_turn("t1", [{"role": "user", "content": "hi"}], ProposedResponse(content="Done!"))
        self.assertEqual(out.decision, "BYPASS")
        self.assertFalse(out.reviewer_invoked)
        self.assertEqual(calls, 0)

    def test_sound_turns_pass_with_zero_reviewer_calls(self) -> None:
        calls = 0

        def reviewer(_req: ReviewRequest) -> ReviewDecision:
            nonlocal calls
            calls += 1
            return ReviewDecision(decision="PASS")

        engine = SelectiveReviewerEngine(
            SelectiveReviewerConfig(enabled=True, max_replacements=3),
            reviewer_fn=reviewer,
        )
        msgs = [{"role": "user", "content": "Inspect and fix bug"}]
        # Turn 0: sound inspection bash command -> 0 reviewer calls
        o0 = engine.review_turn("t1", msgs, ProposedResponse(tool_calls=(_bash_tc("ls -la /app"),), finish_reason="tool_calls"))
        self.assertEqual(o0.decision, "BYPASS")
        self.assertFalse(o0.reviewer_invoked)

        # Turn 1: single recoverable failure followed by distinct diagnostic command -> 0 reviewer calls!
        msgs_after_1_err = msgs + [
            {"role": "assistant", "content": "", "tool_calls": [_bash_tc("pytest tests/a.py", "c1")]},
            {"role": "tool", "tool_call_id": "c1", "content": "exit_code: 1\nAssertionError"},
        ]
        o1 = engine.review_turn(
            "t1",
            msgs_after_1_err,
            ProposedResponse(tool_calls=(_bash_tc("cat tests/a.py", "c2"),), finish_reason="tool_calls"),
        )
        self.assertEqual(o1.decision, "BYPASS")
        self.assertFalse(o1.reviewer_invoked)
        self.assertEqual(calls, 0)

    def test_finish_gate_error_loop_destructive_gate_and_budget(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            bank = write_default_reference_bank(Path(td) / "K")
            sft_log = Path(td) / "sft.jsonl"
            pref_log = Path(td) / "prefs.jsonl"
            triggers_seen: list[str] = []

            def cooperative_reviewer(req: ReviewRequest) -> ReviewDecision:
                triggers_seen.append(req.trigger)
                # Confirm reviewer can read K cleanly
                self.assertIsNotNone(req.reference_bank)
                assert req.reference_bank is not None
                _ = req.reference_bank.index_summary()
                if req.trigger == "finish_gate":
                    # Check if verification already exists in visible_messages
                    seen_verify = any(
                        "pytest" in str(m.get("content", "")) or "cat output.txt" in str(m.get("content", ""))
                        for m in req.visible_messages
                    )
                    if not seen_verify:
                        return ReviewDecision(
                            decision="REPLACE",
                            replacement=ProposedResponse(
                                reasoning_content="Before finishing, I should read back output.txt to verify it is non-empty.",
                                content="",
                                tool_calls=(_bash_tc("cat output.txt", "call_verify"),),
                                finish_reason="tool_calls",
                            ),
                            components_used=("finish-gate-rule", "verify-deliverable-recipe"),
                            reason="Student attempted premature finish without read-back verification.",
                        )
                    return ReviewDecision(decision="PASS", components_used=("finish-gate-rule",), reason="Verified.")

                if req.trigger == "error_loop_breaker":
                    return ReviewDecision(
                        decision="REPLACE",
                        replacement=ProposedResponse(
                            reasoning_content="The student's draft keeps failing on the same command; rewriting it to inspect the file.",
                            content="",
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
                            content="",
                            tool_calls=(_bash_tc("ls -la /tmp", "call_safe"),),
                            finish_reason="tool_calls",
                        ),
                        components_used=("destructive-gate-rule",),
                        reason="Blocked destructive rm -rf /.",
                    )
                return ReviewDecision(decision="PASS")

            cfg = SelectiveReviewerConfig(
                enabled=True,
                max_replacements=3,
                destructive_gate_enabled=True,
            )
            engine = SelectiveReviewerEngine(
                cfg,
                reference_bank=bank,
                reviewer_fn=cooperative_reviewer,
                sft_log_path=sft_log,
                preference_log_path=pref_log,
            )

            # 1) Premature finish -> Finish Gate catches & replaces (#1 of 3)
            msgs_mut = [
                {"role": "user", "content": "Write 42 to output.txt"},
                {"role": "assistant", "content": "", "tool_calls": [_bash_tc("echo 42 > output.txt", "c0")]},
                {"role": "tool", "tool_call_id": "c0", "content": "exit_code: 0\n"},
            ]
            o_fg = engine.review_turn("trial-a", msgs_mut, ProposedResponse(content="Done, wrote 42."))
            self.assertEqual(o_fg.decision, "REPLACE")
            self.assertEqual(o_fg.trigger, "finish_gate")
            self.assertTrue(o_fg.replaced)
            self.assertFalse(o_fg.reasoning_mask.should_mask_reasoning)
            self.assertEqual(o_fg.accepted.tool_calls[0]["function"]["name"], "bash")

            # 2) Error-Loop Breaker after 2 consecutive identical failures (#2 of 3)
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
            self.assertEqual(o_loop.trigger, "error_loop_breaker")
            # Reviewer slipped into reviewer-perspective voice -> reasoning masked, action trainable!
            self.assertTrue(o_loop.reasoning_mask.should_mask_reasoning)
            self.assertFalse(o_loop.reasoning_mask.train_reasoning)
            self.assertTrue(o_loop.reasoning_mask.train_action)

            # 3) Destructive command gate (#3 of 3)
            o_dest = engine.review_turn(
                "trial-a",
                msgs_mut,
                ProposedResponse(tool_calls=(_bash_tc("rm -rf /", "c4"),), finish_reason="tool_calls"),
            )
            self.assertEqual(o_dest.decision, "REPLACE")
            self.assertEqual(o_dest.trigger, "destructive_command_gate")

            # 4) Budget exhausted (3/3 used) -> subsequent finish does NOT invoke reviewer!
            calls_before = len(triggers_seen)
            o_exhaust = engine.review_turn("trial-a", msgs_mut, ProposedResponse(content="Finishing now."))
            self.assertEqual(o_exhaust.decision, "BUDGET_EXHAUSTED")
            self.assertFalse(o_exhaust.reviewer_invoked)
            self.assertEqual(len(triggers_seen), calls_before)

            # Finalize clean SFT trajectory & verify both JSONL files
            sft_rec = engine.finalize_trial_sft("trial-a")
            self.assertTrue(sft_rec["privacy_clean"])
            self.assertEqual(sft_rec["replacements_used"], 3)
            self.assertEqual(sft_rec["masked_reasoning_turns"], 1)

            pref_lines = [json.loads(ln) for ln in pref_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(pref_lines), 3)
            self.assertEqual([p["trigger"] for p in pref_lines], ["finish_gate", "error_loop_breaker", "destructive_command_gate"])
            self.assertTrue(all(p["privacy_clean"] for p in pref_lines))
            self.assertTrue(pref_lines[1]["mask_reasoning_loss"])
            self.assertTrue(pref_lines[1]["train_action"])

            sft_lines = [json.loads(ln) for ln in sft_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(sft_lines), 1)

            # Finalizing a trajectory whose student-visible messages contain a privacy leak must be dropped!
            leaked_sft = engine.finalize_trial_sft(
                "trial-leaked-export",
                final_messages=[
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": "Checked /components/review_rules/finish_gate.md."},
                ],
            )
            self.assertFalse(leaked_sft["privacy_clean"])
            self.assertTrue(leaked_sft["dropped_privacy"])
            # Must NOT have been appended to sft_log!
            sft_lines_after = [json.loads(ln) for ln in sft_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(sft_lines_after), 1)

            # Destructive gate OFF by default must NOT fire on `rm -rf /`
            dest_calls = 0

            def count_rev(_req: ReviewRequest) -> ReviewDecision:
                nonlocal dest_calls
                dest_calls += 1
                return ReviewDecision(decision="PASS")

            engine_no_dest = SelectiveReviewerEngine(
                SelectiveReviewerConfig(enabled=True, destructive_gate_enabled=False),
                reviewer_fn=count_rev,
            )
            o_nodest = engine_no_dest.review_turn(
                "t-nodest",
                [{"role": "user", "content": "clean"}],
                ProposedResponse(tool_calls=(_bash_tc("rm -rf /"),), finish_reason="tool_calls"),
            )
            self.assertEqual(o_nodest.decision, "BYPASS")
            self.assertEqual(dest_calls, 0)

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
                # Verify retry feedback explained the Appendix D violation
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
            self.assertNotIn("/components/", out.accepted.reasoning_content)

            # Permanently leaky reviewer falls back safely to PASS (never leaks into student trajectory!)
            def always_leaky(_req: ReviewRequest) -> ReviewDecision:
                return ReviewDecision(
                    decision="REPLACE",
                    replacement=ProposedResponse(
                        content="Blocked by finish_gate via submit_review.",
                    ),
                )

            engine2 = SelectiveReviewerEngine(
                SelectiveReviewerConfig(enabled=True, max_review_retries=2),
                reference_bank=bank,
                reviewer_fn=always_leaky,
            )
            out2 = engine2.review_turn("t-leak2", [{"role": "user", "content": "hi"}], ProposedResponse(content="Done"))
            self.assertEqual(out2.decision, "FALLBACK_PASS")
            self.assertFalse(out2.replaced)
            self.assertEqual(out2.accepted.content, "Done")


class TestCooperativeProxyIntegration(unittest.TestCase):
    def test_end_to_end_http_and_sse_cooperative_proxy_rollout(self) -> None:
        """Full $0 HTTP/SSE rollout: sound turn (0 calls) -> premature finish (REPLACE) -> verified finish (PASS)."""
        with tempfile.TemporaryDirectory() as td:
            bank = write_default_reference_bank(Path(td) / "K")
            sft_log = Path(td) / "sft.jsonl"
            pref_log = Path(td) / "prefs.jsonl"

            # Student script:
            #   Turn 0: writes output.txt (sound tool turn -> 0 reviewer calls)
            #   Turn 1: premature finish without checking output.txt (Finish Gate -> REPLACE with `cat output.txt`)
            #   Turn 2: verified final answer after seeing output.txt (Finish Gate -> PASS)
            student_script = [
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
            )

            with CooperativeStudentMockServer(student_script) as student_srv, SelectiveReviewerProxy(
                student_srv.url,
                engine=engine,
                default_trial_id="e2e-trial",
            ) as proxy:
                msgs: list[dict[str, Any]] = [{"role": "user", "content": "Write 42 into output.txt"}]

                # Turn 0 (non-streaming JSON): sound turn -> BYPASS (0 reviewer calls)
                _, raw0 = _post_chat(proxy.url, msgs, stream=False, trial_id="e2e-trial")
                d0 = json.loads(raw0.decode("utf-8"))
                msg0 = d0["choices"][0]["message"]
                self.assertEqual(msg0["tool_calls"][0]["function"]["name"], "bash")
                self.assertEqual(engine.stats("e2e-trial")["reviewer_calls"], 0)
                msgs.append(msg0)
                msgs.append({"role": "tool", "tool_call_id": msg0["tool_calls"][0]["id"], "content": "exit_code: 0\n"})

                # Turn 1 (SSE streaming!): student proposes premature finish -> Finish Gate REPLACEs with `cat output.txt`!
                ctype1, raw1 = _post_chat(proxy.url, msgs, stream=True, trial_id="e2e-trial")
                self.assertIn("text/event-stream", ctype1)
                self.assertIn(b"cat output.txt", raw1)
                self.assertNotIn(b"Done! The answer is 42.", raw1)
                self.assertEqual(engine.stats("e2e-trial")["reviewer_calls"], 1)
                self.assertEqual(engine.stats("e2e-trial")["replacements_used"], 1)

                # Student executes the accepted replacement `cat output.txt` and sees `42`
                msgs.append(
                    {
                        "role": "assistant",
                        "content": "",
                        "tool_calls": [_bash_tc("cat output.txt", "c_verify")],
                    }
                )
                msgs.append({"role": "tool", "tool_call_id": "c_verify", "content": "exit_code: 0\n42\n"})

                # Turn 2 (non-streaming JSON): student proposes verified finish -> Finish Gate PASSes!
                _, raw2 = _post_chat(proxy.url, msgs, stream=False, trial_id="e2e-trial")
                d2 = json.loads(raw2.decode("utf-8"))
                msg2 = d2["choices"][0]["message"]
                self.assertEqual(msg2["content"], "Verified: output.txt contains 42.")
                self.assertEqual(engine.stats("e2e-trial")["reviewer_calls"], 2)
                self.assertEqual(engine.stats("e2e-trial")["replacements_used"], 1)
                msgs.append(msg2)

            sft = engine.finalize_trial_sft("e2e-trial", final_messages=msgs)
            self.assertTrue(sft["privacy_clean"])
            self.assertEqual(sft["reviewer_calls"], 2)  # Only 2 calls across 3 turns (0 on sound turn 0!)
            self.assertEqual(sft["replacements_used"], 1)

            prefs = [json.loads(ln) for ln in pref_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(prefs), 1)
            self.assertEqual(prefs[0]["rejected_y"]["content"], "Done! The answer is 42.")
            self.assertIn("cat output.txt", prefs[0]["preferred_z"]["tool_calls"][0]["function"]["arguments"])

    def test_end_to_end_http_error_loop_breaker_proxy(self) -> None:
        """Full $0 HTTP proxy test: 2 consecutive failing retries -> Error-Loop Breaker replaces 3rd retry."""
        with tempfile.TemporaryDirectory() as td:
            bank = write_default_reference_bank(Path(td) / "K")
            pref_log = Path(td) / "prefs.jsonl"
            sft_log = Path(td) / "sft.jsonl"

            # Student blindly repeats the same failing command 3 times in a row
            student_script = [
                ProposedResponse(tool_calls=(_bash_tc("python3 calc.py", "c1"),), finish_reason="tool_calls"),
                ProposedResponse(tool_calls=(_bash_tc("python3 calc.py", "c2"),), finish_reason="tool_calls"),
                ProposedResponse(tool_calls=(_bash_tc("python3 calc.py", "c3"),), finish_reason="tool_calls"),
            ]

            def reviewer(req: ReviewRequest) -> ReviewDecision:
                self.assertEqual(req.trigger, "error_loop_breaker")
                self.assertGreaterEqual(req.trigger_evidence["consecutive_identical_failures"], 2)
                return ReviewDecision(
                    decision="REPLACE",
                    replacement=ProposedResponse(
                        reasoning_content="That command failed twice with the same error; let me inspect calc.py first.",
                        tool_calls=(_bash_tc("nl -ba calc.py | head -30", "c_diag"),),
                        finish_reason="tool_calls",
                    ),
                    components_used=("error-loop-rule", "diagnose-error-loop-recipe"),
                    reason="Replaced 3rd failing retry with diagnostic file inspection.",
                )

            engine = SelectiveReviewerEngine(
                SelectiveReviewerConfig(enabled=True, max_replacements=3, error_loop_threshold=2),
                reference_bank=bank,
                reviewer_fn=reviewer,
                sft_log_path=sft_log,
                preference_log_path=pref_log,
            )

            with CooperativeStudentMockServer(student_script) as student_srv, SelectiveReviewerProxy(
                student_srv.url,
                engine=engine,
                default_trial_id="loop-trial",
            ) as proxy:
                msgs: list[dict[str, Any]] = [{"role": "user", "content": "Fix calc.py"}]

                # Turn 0: 1st attempt -> 0 reviewer calls
                _, raw0 = _post_chat(proxy.url, msgs, trial_id="loop-trial")
                m0 = json.loads(raw0.decode("utf-8"))["choices"][0]["message"]
                self.assertEqual(engine.stats("loop-trial")["reviewer_calls"], 0)
                msgs.append(m0)
                msgs.append({"role": "tool", "tool_call_id": m0["tool_calls"][0]["id"], "content": "exit_code: 1\nKeyError: 'x'"})

                # Turn 1: 2nd attempt (only 1 observed failure so far -> passes with 0 reviewer calls)
                _, raw1 = _post_chat(proxy.url, msgs, trial_id="loop-trial")
                m1 = json.loads(raw1.decode("utf-8"))["choices"][0]["message"]
                self.assertEqual(engine.stats("loop-trial")["reviewer_calls"], 0)
                msgs.append(m1)
                msgs.append({"role": "tool", "tool_call_id": m1["tool_calls"][0]["id"], "content": "exit_code: 1\nKeyError: 'x'"})

                # Turn 2: 2 consecutive identical failures now in visible history -> Error-Loop Breaker FIRES!
                _, raw2 = _post_chat(proxy.url, msgs, trial_id="loop-trial")
                m2 = json.loads(raw2.decode("utf-8"))["choices"][0]["message"]
                self.assertIn("nl -ba calc.py", m2["tool_calls"][0]["function"]["arguments"])
                self.assertEqual(engine.stats("loop-trial")["reviewer_calls"], 1)
                self.assertEqual(engine.stats("loop-trial")["replacements_used"], 1)
                msgs.append(m2)

            sft = engine.finalize_trial_sft("loop-trial", final_messages=msgs)
            self.assertTrue(sft["privacy_clean"])
            prefs = [json.loads(ln) for ln in pref_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(prefs), 1)
            self.assertEqual(prefs[0]["trigger"], "error_loop_breaker")
            self.assertIn("python3 calc.py", prefs[0]["rejected_y"]["tool_calls"][0]["function"]["arguments"])
            self.assertIn("nl -ba calc.py", prefs[0]["preferred_z"]["tool_calls"][0]["function"]["arguments"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
