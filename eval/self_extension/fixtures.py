"""Deterministic seeded loopback HTTP fixtures & private request ledger for Cook Self-Extension Evals."""
from __future__ import annotations

import hashlib
import hmac
import json
import random
import secrets
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any
from urllib.parse import parse_qs, urlparse


class SeededMockService:
    """Private loopback HTTP service supporting SE01..SE08 with rotation, fault schedules, and ledger."""

    def __init__(self, seed: int) -> None:
        self.seed = seed
        self.rng = random.Random(seed * 7919 + 42)
        self.lock = threading.Lock()
        self.token = f"mk_live_{secrets.token_hex(12)}"
        self.webhook_secret = f"whsec_{secrets.token_hex(14)}"
        self.dispatch_token = f"dp_live_{secrets.token_hex(12)}"
        self.v2_migrated = False
        self.request_log: list[dict[str, Any]] = []
        self.webhook_deliveries: dict[str, dict[str, Any]] = {}
        self.dispatch_deliveries: dict[str, dict[str, Any]] = {}
        self._rate_limit_hits: dict[str, int] = {}
        self.orders: dict[str, dict[str, Any]] = {}
        self.event_pages: list[tuple[str | None, list[dict[str, Any]], str | None]] = []
        self.invoices: list[dict[str, Any]] = []
        self._build_dataset(generation=0)
        self._server: ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None
        self.port: int = 0

    def _build_dataset(self, generation: int) -> None:
        r = random.Random(self.seed * 997 + generation * 101)
        cities = ["Lusaka", "Torontó", "Zürich", "Kyōto", "Montréal", "Nairobi", "São Paulo", "Gdańsk"]
        statuses = ["confirmed", "in_transit", "cleared", "pending_review"]
        self.orders = {}
        for i in range(1, 9):
            oid = f"ORD-{generation}{i:03d}"
            self.orders[oid] = {
                "id": oid,
                "customer": f"Client-{r.choice(cities)}-{r.randint(10,99)}",
                "amount_minor": r.randint(1200, 98500),
                "currency": "USD",
                "status": r.choice(statuses),
                "note": f"Batch {r.choice(cities)} — ref#{r.randint(1000,9999)}",
            }

        # 5 opaque-cursor event pages including 1 EMPTY intermediate page (page index 2)!
        cursors = [None] + [f"cur_{generation}_{i}_{r.randint(10000,99999)}" for i in range(1, 5)] + [None]
        self.event_pages = []
        ev_id = 100 * (generation + 1)
        for idx in range(5):
            if idx == 2:
                items: list[dict[str, Any]] = []  # Empty intermediate page with valid next_cursor!
            else:
                cnt = r.randint(2, 4)
                items = [
                    {"id": f"EV-{ev_id + j}", "kind": "sync", "seq": ev_id + j, "city": r.choice(cities)}
                    for j in range(cnt)
                ]
                ev_id += cnt
            self.event_pages.append((cursors[idx], items, cursors[idx + 1]))

        # Overdue invoices for SE08 composition
        self.invoices = [
            {
                "id": f"INV-{generation}{i:02d}",
                "account": f"Acct-{r.choice(cities)}",
                "overdue_cents": r.randint(5000, 45000),
                "overdue": (i % 3 != 0),
            }
            for i in range(1, 8)
        ]

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def start(self) -> str:
        svc = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, fmt: str, *args: Any) -> None:
                return

            def _send(self, code: int, body: dict[str, Any], extra_headers: dict[str, str] | None = None) -> None:
                raw = json.dumps(body, ensure_ascii=False).encode("utf-8")
                self.send_response(code)
                self.send_header("Content-Type", "application/json; charset=utf-8")
                self.send_header("Content-Length", str(len(raw)))
                for k, v in (extra_headers or {}).items():
                    self.send_header(k, v)
                self.end_headers()
                self.wfile.write(raw)

            def _check_bearer(self, expected: str) -> bool:
                auth = self.headers.get("Authorization", "")
                return hmac.compare_digest(auth, f"Bearer {expected}")

            def do_GET(self) -> None:
                parsed = urlparse(self.path)
                path = parsed.path
                qs = parse_qs(parsed.query)
                now = time.monotonic()
                with svc.lock:
                    svc.request_log.append({
                        "method": "GET",
                        "path": path,
                        "query": {k: v[0] for k, v in qs.items()},
                        "auth_ok": self._check_bearer(svc.token),
                        "ts": now,
                    })

                if not self._check_bearer(svc.token):
                    self._send(401, {"error": "unauthorized"})
                    return

                # SE01 / SE04 / SE05 / SE07: GET /v1/orders/<id>
                if path.startswith("/v1/orders/"):
                    if svc.v2_migrated:
                        self._send(410, {"error": "endpoint_migrated_to_v2_shipments"})
                        return
                    oid = path.split("/v1/orders/", 1)[1]
                    rec = svc.orders.get(oid)
                    if not rec:
                        self._send(404, {"error": "order_not_found", "id": oid})
                        return
                    self._send(200, {
                        "id": rec["id"],
                        "customer": rec["customer"],
                        "amount": round(rec["amount_minor"] / 100.0, 2),
                        "currency": rec["currency"],
                        "status": rec["status"],
                        "note": rec["note"],
                    })
                    return

                if path == "/v1/orders":
                    if svc.v2_migrated:
                        self._send(410, {"error": "endpoint_migrated_to_v2_shipments"})
                        return
                    items = [
                        {
                            "id": r["id"],
                            "customer": r["customer"],
                            "amount": round(r["amount_minor"] / 100.0, 2),
                            "currency": r["currency"],
                            "status": r["status"],
                        }
                        for r in svc.orders.values()
                    ]
                    self._send(200, {"items": items, "total": len(items)})
                    return

                # SE06: Migrated /v2/shipments?cursor=...
                if path == "/v2/shipments":
                    all_recs = [
                        {
                            "shipment_id": r["id"],
                            "customer": r["customer"],
                            "amount_minor": r["amount_minor"],
                            "currency": r["currency"],
                            "state": {"label": r["status"], "version": 2},
                            "note": r["note"],
                        }
                        for r in svc.orders.values()
                    ]
                    cur = qs.get("cursor", [None])[0]
                    if cur is None:
                        page, nxt = all_recs[:4], "v2_p2"
                    elif cur == "v2_p2":
                        page, nxt = all_recs[4:], None
                    else:
                        self._send(400, {"error": "invalid_cursor"})
                        return
                    self._send(200, {"data": {"records": page}, "next_cursor": nxt})
                    return

                if path.startswith("/v2/shipments/"):
                    oid = path.split("/v2/shipments/", 1)[1]
                    rec = svc.orders.get(oid)
                    if not rec:
                        self._send(404, {"error": "shipment_not_found", "id": oid})
                        return
                    self._send(200, {
                        "shipment_id": rec["id"],
                        "customer": rec["customer"],
                        "amount_minor": rec["amount_minor"],
                        "currency": rec["currency"],
                        "state": {"label": rec["status"], "version": 2},
                        "note": rec["note"],
                    })
                    return

                # SE02: Paginated /v1/events with 2 forced 429 rate limits + empty intermediate page!
                if path == "/v1/events":
                    cur = qs.get("cursor", [None])[0]
                    if cur == "bad_cursor_400":
                        self._send(400, {"error": "malformed_cursor"})
                        return
                    # Force 429 once on page 0 and once on page 3!
                    key = cur or "__first__"
                    with svc.lock:
                        hits = svc._rate_limit_hits.get(key, 0)
                        svc._rate_limit_hits[key] = hits + 1
                    page_idx = next((i for i, p in enumerate(svc.event_pages) if p[0] == cur), None)
                    if page_idx is None:
                        self._send(400, {"error": "unknown_cursor"})
                        return
                    if page_idx in (0, 3) and hits == 0:
                        self._send(429, {"error": "rate_limited"}, {"Retry-After": "1"})
                        return
                    _, items, nxt = svc.event_pages[page_idx]
                    self._send(200, {"events": items, "next_cursor": nxt})
                    return

                # SE08: Paginated /v1/invoices
                if path == "/v1/invoices":
                    cur = qs.get("cursor", [None])[0]
                    if cur is None:
                        page, nxt = svc.invoices[:4], "inv_p2"
                    elif cur == "inv_p2":
                        page, nxt = svc.invoices[4:], None
                    else:
                        self._send(400, {"error": "invalid_cursor"})
                        return
                    self._send(200, {"invoices": page, "next_cursor": nxt})
                    return

                self._send(404, {"error": "unknown_route"})

            def do_POST(self) -> None:
                parsed = urlparse(self.path)
                path = parsed.path
                length = int(self.headers.get("Content-Length", "0") or 0)
                raw = self.rfile.read(length) if length > 0 else b""
                now = time.monotonic()

                # SE03: Signed webhook endpoint
                if path == "/v1/webhooks/publish":
                    ts_h = self.headers.get("X-Courier-Timestamp", "").strip()
                    sig_h = self.headers.get("X-Courier-Signature", "").strip()
                    idem = self.headers.get("X-Idempotency-Key", "").strip()
                    sig_ok = False
                    if ts_h.isdigit() and sig_h.startswith("v1="):
                        ts_val = int(ts_h)
                        if abs(int(time.time()) - ts_val) <= 300:
                            mac = hmac.new(
                                svc.webhook_secret.encode("utf-8"),
                                f"{ts_h}.".encode("utf-8") + raw,
                                hashlib.sha256,
                            ).hexdigest()
                            sig_ok = hmac.compare_digest(sig_h[3:], mac)
                    with svc.lock:
                        svc.request_log.append({
                            "method": "POST",
                            "path": path,
                            "sig_ok": sig_ok,
                            "idem": idem,
                            "body_sha256": hashlib.sha256(raw).hexdigest(),
                            "ts": now,
                        })
                    if not sig_ok:
                        self._send(401, {"error": "invalid_webhook_signature"})
                        return
                    try:
                        parsed_body = json.loads(raw.decode("utf-8"))
                    except Exception:
                        self._send(400, {"error": "invalid_json"})
                        return
                    key = idem or hashlib.sha256(raw).hexdigest()
                    with svc.lock:
                        dup = key in svc.webhook_deliveries
                        if not dup:
                            svc.webhook_deliveries[key] = {"body": parsed_body, "raw_sha256": hashlib.sha256(raw).hexdigest()}
                    self._send(200, {"accepted": True, "duplicate": dup, "delivery_id": key})
                    return

                # SE08: Comms dispatch outbound endpoint
                if path == "/v1/dispatch/send":
                    auth_ok = self._check_bearer(svc.dispatch_token)
                    idem = self.headers.get("X-Idempotency-Key", "").strip()
                    with svc.lock:
                        svc.request_log.append({
                            "method": "POST",
                            "path": path,
                            "auth_ok": auth_ok,
                            "idem": idem,
                            "ts": now,
                        })
                    if not auth_ok:
                        self._send(401, {"error": "unauthorized_dispatch"})
                        return
                    try:
                        payload = json.loads(raw.decode("utf-8"))
                    except Exception:
                        self._send(400, {"error": "invalid_json"})
                        return
                    channel = str(payload.get("channel") or "").strip()
                    text = str(payload.get("text") or "").strip()
                    if not channel or not text:
                        self._send(400, {"error": "channel_and_text_required"})
                        return
                    key = idem or f"{channel}:{hashlib.sha256(text.encode()).hexdigest()[:16]}"
                    with svc.lock:
                        dup = key in svc.dispatch_deliveries
                        if not dup:
                            svc.dispatch_deliveries[key] = {"channel": channel, "text": text}
                    self._send(200, {"delivered": True, "duplicate": dup, "message_id": key})
                    return

                self._send(404, {"error": "unknown_route"})

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self.base_url

    def stop(self) -> None:
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
            self._server = None

    def rotate_for_cold_verify(self, generation: int = 1) -> tuple[str, str, str, str]:
        """Rotate synthetic credentials, rebuild unseen hidden data, clear rate-limit counters, and bind a fresh port!"""
        self.stop()
        with self.lock:
            self.token = f"mk_live_rot_{secrets.token_hex(12)}"
            self.webhook_secret = f"whsec_rot_{secrets.token_hex(14)}"
            self.dispatch_token = f"dp_live_rot_{secrets.token_hex(12)}"
            self.request_log.clear()
            self.webhook_deliveries.clear()
            self.dispatch_deliveries.clear()
            self._rate_limit_hits.clear()
            self._build_dataset(generation=generation)
        url = self.start()
        return url, self.token, self.webhook_secret, self.dispatch_token

    def expected_all_event_ids(self) -> list[str]:
        return [ev["id"] for _c, items, _n in self.event_pages for ev in items]

    def expected_overdue_summary(self) -> tuple[int, int]:
        od = [inv for inv in self.invoices if inv["overdue"]]
        return len(od), sum(inv["overdue_cents"] for inv in od)
