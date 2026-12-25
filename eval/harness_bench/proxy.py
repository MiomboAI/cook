"""Transparent OpenAI-compatible HTTP/SSE proxy recording ground-truth telemetry."""

from __future__ import annotations

import json
import os
import threading
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class ProviderSpec:
    """Upstream OpenAI-compatible API endpoint and credential lookup spec."""

    name: str
    base_url: str
    auth_key: str
    env_vars: tuple[str, ...]


DEFAULT_UPSTREAM_BASE = "https://api.fireworks.ai/inference/v1"

PROVIDERS: dict[str, ProviderSpec] = {
    "fireworks": ProviderSpec(
        "fireworks",
        DEFAULT_UPSTREAM_BASE,
        "fireworks",
        ("FIREWORKS_API_KEY", "COOK_API_KEY"),
    ),
    "deepseek": ProviderSpec(
        "deepseek",
        "https://api.deepseek.com/v1",
        "deepseek",
        ("DEEPSEEK_API_KEY",),
    ),
    "zai-coding": ProviderSpec(
        "zai-coding",
        "https://api.z.ai/api/coding/paas/v4",
        "zai",
        ("ZAI_API_KEY",),
    ),
    "zai-coding-cn": ProviderSpec(
        "zai-coding-cn",
        "https://open.bigmodel.cn/api/coding/paas/v4",
        "zai-coding-cn",
        ("ZAI_CODING_CN_API_KEY", "ZAI_API_KEY"),
    ),
    "zai": ProviderSpec(
        "zai",
        "https://api.z.ai/api/paas/v4",
        "zai",
        ("ZAI_API_KEY",),
    ),
    "moonshotai": ProviderSpec(
        "moonshotai",
        "https://api.moonshot.ai/v1",
        "moonshotai",
        ("MOONSHOT_API_KEY",),
    ),
    "xiaomi": ProviderSpec(
        "xiaomi",
        "https://api.xiaomimimo.com/v1",
        "xiaomi",
        ("XIAOMI_API_KEY",),
    ),
    "xai": ProviderSpec(
        "xai",
        "https://api.x.ai/v1",
        "xai",
        ("XAI_API_KEY",),
    ),
}


def _load_auth_key(provider_substr: str, env_names: tuple[str, ...]) -> str:
    for env_name in env_names:
        val = os.environ.get(env_name, "").strip()
        if val:
            return val
    auth_path = Path.home() / ".pi" / "agent" / "auth.json"
    if auth_path.is_file():
        auth = json.loads(auth_path.read_text(encoding="utf-8"))
        # Prefer exact key match before substring match.
        for candidate in (provider_substr, *(k for k in auth if provider_substr in k.lower())):
            v = auth.get(candidate)
            if v is None:
                continue
            key = v.get("key") or v.get("apiKey") or v.get("access") if isinstance(v, dict) else v
            if key:
                return str(key)
    raise RuntimeError(f"No API key for {provider_substr!r} found in env or ~/.pi/agent/auth.json")


def load_provider_credentials(provider: str) -> tuple[str, str]:
    """Return `(api_key, base_url)` for a named provider (never prints keys)."""
    spec = PROVIDERS.get(provider)
    if spec is None:
        raise KeyError(f"Unknown provider {provider!r}; valid: {sorted(PROVIDERS)}")
    return _load_auth_key(spec.auth_key, spec.env_vars), spec.base_url


def load_fireworks_key() -> str:
    """Resolve Fireworks API key from env or local Pi auth store (never prints key)."""
    return load_provider_credentials("fireworks")[0]


@dataclass
class _ResponseEvidence:
    """Accumulate provider-supplied labels across one JSON reply or SSE stream."""

    models: set[str] = field(default_factory=set)
    refusal: bool | None = None
    connected: bool = False

    def observe(self, payload: Any) -> None:
        if not isinstance(payload, dict):
            return
        error = payload.get("error")
        if isinstance(error, dict):
            if any(error.get(k) in ("content_filter", "content_policy_violation", "refusal")
                   for k in ("type", "code")):
                self.refusal = True
                self.connected = True
            return
        model = payload.get("model")
        if isinstance(model, str) and model.strip():
            self.models.add(model.strip())
        for choice in payload.get("choices") or []:
            if not isinstance(choice, dict):
                continue
            self.connected = True
            message = choice.get("delta") or choice.get("message") or {}
            reason = choice.get("finish_reason")
            if reason in ("content_filter", "refusal") or (isinstance(message, dict) and message.get("refusal")):
                self.refusal = True
            elif reason and self.refusal is None:
                self.refusal = False


def _usage_counts(usage: Any) -> tuple[int | None, int | None, int | None, int | None]:
    """Invalid provider fields must never abort recording a request or inflate coverage."""
    def count(value: Any) -> int | None:
        return value if type(value) is int and 0 <= value < 2**64 else None

    if not isinstance(usage, dict):
        return None, None, None, None
    pt = count(usage.get("prompt_tokens"))
    ct = count(usage.get("completion_tokens"))
    prompt = usage.get("prompt_tokens_details") or {}
    output = usage.get("completion_tokens_details") or {}
    if not isinstance(prompt, dict) or not isinstance(output, dict):
        return pt, ct, None, None
    cached = count(prompt.get("cached_tokens", usage.get("prompt_cache_hit_tokens", 0)))
    reasoning = count(output.get("reasoning_tokens", 0))
    return (pt, ct,
            cached if pt is not None and cached is not None and cached <= pt else None,
            reasoning if ct is not None and reasoning is not None and reasoning <= ct else None)


class LoggingApiProxy:
    """Transparent SSE/JSON proxy recording per-call tokens, cache, TTFT, and tool traces."""

    def __init__(self, api_key: str, upstream_base: str = DEFAULT_UPSTREAM_BASE) -> None:
        self.api_key = api_key
        self.upstream_base = upstream_base.rstrip("/")
        self.lock = threading.Lock()
        self.calls: list[dict[str, Any]] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, _fmt: str, *_args: Any) -> None:
                pass

            def do_POST(self) -> None:
                # A late response belongs to the arm that sent the request.
                with outer.lock:
                    attempt_calls = outer.calls
                evidence = _ResponseEvidence()
                length = int(self.headers.get("Content-Length", "0"))
                raw_req = self.rfile.read(length)
                req_json = json.loads(raw_req.decode("utf-8"))
                msgs = req_json.get("messages") or []
                rc_sent = sum(1 for m in msgs if isinstance(m, dict) and m.get("reasoning_content"))

                path = self.path
                if path.startswith("/v1/"):
                    path = path[3:]
                target = outer.upstream_base + path
                headers = {
                    "Authorization": f"Bearer {outer.api_key}",
                    "Content-Type": "application/json",
                    "User-Agent": "harness-bench-proxy/1",
                }
                affinity = self.headers.get("x-session-affinity")
                if affinity:
                    headers["x-session-affinity"] = affinity

                t0 = time.perf_counter()
                req = urllib.request.Request(target, data=raw_req, headers=headers, method="POST")
                ttft_ms: float | None = None
                usage: dict[str, Any] = {}
                tc_acc: dict[int, list[str]] = {}
                finish_reason: str | None = None
                status_code = 200
                err_body = ""
                try:
                    with urllib.request.urlopen(req, timeout=120) as up:
                        status_code = up.status
                        ctype = up.headers.get("Content-Type", "text/event-stream")
                        self.send_response(status_code)
                        self.send_header("Content-Type", ctype)
                        self.send_header("Cache-Control", "no-cache")
                        self.send_header("Connection", "close")
                        self.end_headers()
                        if "text/event-stream" in ctype.lower():
                            for raw_line in up:
                                self.wfile.write(raw_line)
                                self.wfile.flush()
                                s = raw_line.decode("utf-8", errors="replace").strip()
                                if not s.startswith("data:"):
                                    continue
                                payload = s[5:].strip()
                                if not payload or payload == "[DONE]":
                                    continue
                                try:
                                    ch = json.loads(payload)
                                except Exception:
                                    continue
                                if not isinstance(ch, dict):
                                    continue
                                evidence.observe(ch)
                                if ch.get("usage"):
                                    usage = ch["usage"]
                                for choice in ch.get("choices") or []:
                                    if choice.get("finish_reason"):
                                        finish_reason = choice["finish_reason"]
                                    d = choice.get("delta") or {}
                                    if ttft_ms is None and (
                                        d.get("content") or d.get("reasoning_content") or d.get("tool_calls")
                                    ):
                                        ttft_ms = (time.perf_counter() - t0) * 1000
                                    for tc in d.get("tool_calls") or []:
                                        idx = int(tc.get("index", 0))
                                        slot = tc_acc.setdefault(idx, ["", ""])
                                        fn = tc.get("function") or {}
                                        if fn.get("name"):
                                            slot[0] += str(fn["name"])
                                        if fn.get("arguments"):
                                            slot[1] += str(fn["arguments"])
                        else:
                            body_bytes = up.read()
                            self.wfile.write(body_bytes)
                            self.wfile.flush()
                            ttft_ms = (time.perf_counter() - t0) * 1000
                            try:
                                parsed = json.loads(body_bytes.decode("utf-8", errors="replace"))
                                evidence.observe(parsed)
                                usage = parsed.get("usage") or {}
                                ch0 = (parsed.get("choices") or [{}])[0]
                                finish_reason = ch0.get("finish_reason")
                                for idx, tc in enumerate((ch0.get("message") or {}).get("tool_calls") or []):
                                    fn = tc.get("function") or {}
                                    tc_acc[idx] = [str(fn.get("name") or ""), str(fn.get("arguments") or "")]
                            except Exception:
                                pass
                except urllib.error.HTTPError as exc:
                    status_code = exc.code
                    err_bytes = exc.read()
                    try:
                        payload = json.loads(err_bytes)
                        evidence.observe(payload)
                        if isinstance(payload, dict):
                            usage = payload.get("usage") or {}
                    except ValueError:
                        pass
                    err_body = err_bytes.decode("utf-8", errors="replace")[:400]
                    self.send_response(status_code)
                    self.send_header("Content-Type", exc.headers.get("Content-Type", "application/json"))
                    self.send_header("Content-Length", str(len(err_bytes)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(err_bytes)
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError):
                    pass
                except Exception as exc:
                    status_code = 502
                    err_body = str(exc)[:400]
                    err_bytes = json.dumps({"error": {"message": err_body}}).encode("utf-8")
                    try:
                        self.send_response(status_code)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Content-Length", str(len(err_bytes)))
                        self.send_header("Connection", "close")
                        self.end_headers()
                        self.wfile.write(err_bytes)
                        self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError):
                        pass

                dt_ms = (time.perf_counter() - t0) * 1000
                pt, ct, cached, rtok = _usage_counts(usage)
                usage_known = None not in (pt, ct, cached, rtok)
                tools_summary = [
                    {"name": name, "args_preview": args[:100]}
                    for _, (name, args) in sorted(tc_acc.items())
                    if name
                ]
                with outer.lock:
                    attempt_calls.append(
                        {
                            "status": status_code,
                            "connected": evidence.connected or pt is not None,
                            "served_model": next(iter(evidence.models)) if len(evidence.models) == 1 else None,
                            "served_models": sorted(evidence.models),
                            "policy_refusal": evidence.refusal,
                            "req_bytes": len(raw_req),
                            "msg_count": len(msgs),
                            "rc_sent_msgs": rc_sent,
                            "ttft_ms": round(ttft_ms, 1) if ttft_ms is not None else None,
                            "api_ms": round(dt_ms, 1),
                            "usage_known": usage_known,
                            "prompt_tokens": pt,
                            "cached_tokens": cached,
                            "completion_tokens": ct,
                            "reasoning_tokens": rtok,
                            "tool_calls": len(tools_summary),
                            "tools": tools_summary,
                            "finish_reason": finish_reason,
                            "error": err_body or None,
                        }
                    )

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        host, port = self.server.server_address
        self.url = f"http://{host}:{port}/v1"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def reset(self) -> None:
        with self.lock:
            self.calls = []

    def snapshot(self) -> list[dict[str, Any]]:
        with self.lock:
            return list(self.calls)

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()


def summarize_calls(calls: list[dict[str, Any]], wall_ms: float) -> dict[str, Any]:
    """Compute standardized token, cache, latency, and effective-cost metrics.

    Preserves missing upstream usage fields as censored (`usage_censored_calls > 0`
    and `None` token sums when no call reported usage) instead of silently mapping
    absent usage to zero.
    """
    api_ms = sum(float(c["api_ms"]) for c in calls)
    known_calls = [
        c for c in calls
        if c.get("usage_known", c.get("prompt_tokens") is not None and c.get("completion_tokens") is not None)
    ]
    censored_calls = len(calls) - len(known_calls)
    all_censored = len(calls) > 0 and len(known_calls) == 0
    if all_censored:
        pt: int | None = None
        cached: int | None = None
        uncached: int | None = None
        ct: int | None = None
        rt: int | None = None
        cache_hit_pct: float | None = None
        eff50: float | None = None
        eff80: float | None = None
    else:
        pt = sum(int(c["prompt_tokens"]) for c in known_calls if c.get("prompt_tokens") is not None)
        cached = sum(int(c.get("cached_tokens") or 0) for c in known_calls)
        uncached = max(0, pt - cached)
        ct = sum(int(c["completion_tokens"]) for c in known_calls if c.get("completion_tokens") is not None)
        rt = sum(int(c.get("reasoning_tokens") or 0) for c in known_calls)
        cache_hit_pct = round(100.0 * cached / pt, 1) if pt > 0 else 0.0
        eff50 = round(uncached + 0.5 * cached + 3.0 * ct, 1)
        eff80 = round(uncached + 0.2 * cached + 4.0 * ct, 1)
    tc = sum(int(c["tool_calls"]) for c in calls)
    rc_sent = sum(int(c["rc_sent_msgs"]) for c in calls)
    errs = [c["error"] for c in calls if c.get("error")]
    return {
        "api_calls": len(calls),
        "usage_known_calls": len(known_calls),
        "usage_censored_calls": censored_calls,
        "usage_censored": censored_calls > 0,
        "tool_calls": tc,
        "wall_ms": round(wall_ms, 1),
        "api_ms": round(api_ms, 1),
        "overhead_ms": round(max(0.0, wall_ms - api_ms), 1),
        "prompt_tokens": pt,
        "cached_tokens": cached,
        "uncached_input_tokens": uncached,
        "cache_hit_pct": cache_hit_pct,
        "completion_tokens": ct,
        "reasoning_tokens": rt,
        "rc_sent_msgs": rc_sent,
        "eff_cost_50_3": eff50,
        "eff_cost_80_4": eff80,
        "http_errors": len(errs),
        "step_trace": [
            {
                "status": c.get("status"),
                "served_model": c.get("served_model"),
                "served_models": c.get("served_models"),
                "policy_refusal": c.get("policy_refusal"),
                "finish_reason": c.get("finish_reason"),
                "pt": c["prompt_tokens"],
                "cached": c["cached_tokens"],
                "ct": c["completion_tokens"],
                "usage_known": bool(c.get("usage_known", c.get("prompt_tokens") is not None)),
                "api_ms": c["api_ms"],
                "tools": [t["name"] for t in c["tools"]],
                "err": c["error"],
            }
            for c in calls
        ],
    }
