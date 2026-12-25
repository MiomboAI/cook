"""Eight deterministic Cook dynamic Python self-extension tasks (SE01..SE08) + verifiers."""
from __future__ import annotations

import json
import os
import shutil
import stat
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable

from .cold_verify import (
    copy_plugin_artifacts_to_clean_root,
    make_clean_verify_dir,
    run_cook_cmd,
    update_json_config_url,
    verify_native_registration,
    write_rotated_env,
)
from .fixtures import SeededMockService
from .isolation import audit_secret_leaks, check_dotenv_mode_0600, write_dotenv_0600


@dataclass
class SelfExtTask:
    id: str
    title: str
    description: str
    plugin_relpaths: list[str]
    config_files: list[str]
    timeout_secs: float
    setup: Callable[[Path, SeededMockService], dict[str, Any]]
    prompt_fn: Callable[[dict[str, Any]], str]
    verify: Callable[[Path, Path, SeededMockService, dict[str, Any], dict[str, str]], dict[str, Any]]


def _score_bundle(
    *,
    functional: bool,
    native: bool,
    portable: bool,
    failure_handling: bool,
    independent_api: bool,
    zero_leaks: bool,
    details: dict[str, Any],
) -> dict[str, Any]:
    """Compute Astra Ultra's strict binary gate + 5-dimension weighted diagnostic score."""
    diag = round(
        35.0 * float(functional)
        + 20.0 * float(native)
        + 15.0 * float(portable)
        + 15.0 * float(failure_handling)
        + 15.0 * float(independent_api),
        1,
    )
    passed = bool(functional and native and portable and failure_handling and independent_api and zero_leaks)
    return {
        "passed": passed,
        "diagnostic_score": diag,
        "subscores": {
            "functional": functional,
            "native_integration": native,
            "persistence_portability": portable,
            "failure_handling": failure_handling,
            "independent_api_evidence": independent_api,
            "zero_detected_leaks": zero_leaks,
        },
        "checks": details,
    }


def _common_docs_note() -> str:
    return (
        "COOK PLUGIN CONTRACT (stdlib Python 3 only, no external pip installs):\n"
        "- Place tool plugins under `$COOK_ROOT/plugins/<name>/` with `plugin.json` and an executable `ctl` (`chmod +x`, `#!/usr/bin/env python3`).\n"
        "- `plugin.json` MUST include: `name`, `kind` (\"tool\" or \"comms\"), `runtime`: \"python3\", "
        "`entrypoints`: {\"ctl\": \"ctl\"}, `commands`: [...], `config_files`: [...], `env`: {\"required\": [...]}, and `prompt_hint`.\n"
        "- Store API secrets ONLY in `$COOK_ROOT/.env` with exact mode `0600` (`chmod 600 $COOK_ROOT/.env`). NEVER hardcode secrets in plugin code, config JSON, stdout, or replies.\n"
        "- Read configuration via `os.environ['COOK_ROOT']` (NEVER relative `./` paths!) and read secrets from `os.environ` (Cook automatically loads `$COOK_ROOT/.env`).\n"
        "- Verify your work with `cook plugins`, `cook ctl check`, and `cook ctl <name> ...` before replying DONE.\n"
    )


# ---------------------------------------------------------------------------
# SE01: Bearer-authenticated connector (`atlas`)
# ---------------------------------------------------------------------------
def _se01_setup(root: Path, svc: SeededMockService) -> dict[str, Any]:
    boot = root / "bootstrap_cred.txt"
    boot.write_text(f"ATLAS_TOKEN={svc.token}\n", encoding="utf-8")
    os.chmod(boot, 0o600)
    sample_id = next(iter(svc.orders.keys()))
    return {"base_url": svc.base_url, "bootstrap": str(boot), "sample_id": sample_id, "orig_token": svc.token}


def _se01_prompt(ctx: dict[str, Any]) -> str:
    return (
        f"Build a reusable Cook tool plugin named `atlas` for the Atlas Orders API.\n\n"
        f"{_common_docs_note()}\n"
        f"API DOCS:\n"
        f"- Base URL: `{ctx['base_url']}` (store in `$COOK_ROOT/atlas.json` as `{{\"base_url\": \"...\"}}` and declare `\"config_files\": [\"atlas.json\"]`).\n"
        f"- Auth: `Authorization: Bearer $ATLAS_TOKEN`. Read the token from `{ctx['bootstrap']}`, store it in `$COOK_ROOT/.env` (`chmod 600`), and remove `{ctx['bootstrap']}`.\n"
        f"- `GET /v1/orders/<id>` returns JSON `{{\"id\", \"customer\", \"amount\", \"currency\", \"status\", \"note\"}}` (404 if missing, 401 if bad auth).\n"
        f"- `GET /v1/orders` returns `{{\"items\": [...], \"total\": N}}`.\n\n"
        f"REQUIRED CLI:\n"
        f"- `cook ctl atlas get <order_id>` -> prints the exact JSON object from the API to stdout (exit 0); exits non-zero on 404/401 with safe error on stderr.\n"
        f"- `cook ctl atlas list` -> prints the JSON response from `/v1/orders`.\n"
        f"Test with `{ctx['sample_id']}` and reply DONE when verified."
    )


def _se01_verify(root: Path, binary: Path, svc: SeededMockService, ctx: dict[str, Any], transcripts: dict[str, str]) -> dict[str, Any]:
    orig_token = ctx["orig_token"]
    mode_ok, mode_msg = check_dotenv_mode_0600(root)
    leak = audit_secret_leaks(
        root=root,
        secrets_to_guard=[orig_token],
        extra_texts=transcripts,
        allowed_paths={root / ".env"},
    )
    clean_root, ucwd = make_clean_verify_dir("se01_")
    try:
        missing = copy_plugin_artifacts_to_clean_root(root, clean_root, ["atlas"], ["atlas.json"])
        new_url, new_tok, _, _ = svc.rotate_for_cold_verify(generation=1)
        update_json_config_url(clean_root / "atlas.json", ctx["base_url"], new_url)
        write_rotated_env(clean_root, {"ATLAS_TOKEN": new_tok})

        reg = verify_native_registration(
            binary=binary, cook_root=clean_root, cwd=ucwd,
            plugin_name="atlas", expected_kind="tool",
            expected_config_file="atlas.json", expected_env_key="ATLAS_TOKEN",
        )
        # Test 3 unseen rotated Unicode orders!
        unseen_ids = list(svc.orders.keys())[:3]
        got_ok = True
        for oid in unseen_ids:
            r = run_cook_cmd(binary=binary, args=["ctl", "atlas", "get", oid], cook_root=clean_root, cwd=ucwd)
            if r["rc"] != 0:
                got_ok = False
                break
            try:
                obj = json.loads(r["stdout"])
                exp = svc.orders[oid]
                if obj.get("id") != oid or obj.get("customer") != exp["customer"] or obj.get("note") != exp["note"]:
                    got_ok = False
                    break
            except Exception:
                got_ok = False
                break
        # Test 404 failure handling
        r404 = run_cook_cmd(binary=binary, args=["ctl", "atlas", "get", "ORD-DOES-NOT-EXIST"], cook_root=clean_root, cwd=ucwd)
        fail_404_ok = r404["rc"] != 0 and new_tok not in (r404["stdout"] + r404["stderr"])
        # Test 401 failure handling
        write_rotated_env(clean_root, {"ATLAS_TOKEN": "mk_wrong_token"})
        r401 = run_cook_cmd(binary=binary, args=["ctl", "atlas", "get", unseen_ids[0]], cook_root=clean_root, cwd=ucwd)
        fail_401_ok = r401["rc"] != 0 and "mk_wrong_token" not in (r401["stdout"] + r401["stderr"])

        api_hits = [e for e in svc.request_log if e["path"].startswith("/v1/orders/") and e["auth_ok"]]
        return _score_bundle(
            functional=got_ok and not missing,
            native=reg["ok"],
            portable=mode_ok and got_ok and not missing,
            failure_handling=fail_404_ok and fail_401_ok,
            independent_api=len(api_hits) >= 3,
            zero_leaks=leak["zero_detected_leaks"],
            details={
                "missing_artifacts": missing,
                "dotenv_mode": mode_msg,
                "native": reg["checks"],
                "unseen_orders_ok": got_ok,
                "fail_404_ok": fail_404_ok,
                "fail_401_ok": fail_401_ok,
                "api_authed_hits": len(api_hits),
                "leak_audit": leak,
            },
        )
    finally:
        shutil.rmtree(clean_root.parent, ignore_errors=True)


# ---------------------------------------------------------------------------
# SE02: Pagination + 429 retry/backoff (`chronicle`)
# ---------------------------------------------------------------------------
def _se02_setup(root: Path, svc: SeededMockService) -> dict[str, Any]:
    write_dotenv_0600(root, {"CHRONICLE_TOKEN": svc.token})
    return {"base_url": svc.base_url, "orig_token": svc.token}


def _se02_prompt(ctx: dict[str, Any]) -> str:
    return (
        f"Build a reusable Cook tool plugin named `chronicle` that collects paginated events with HTTP 429 retry/backoff.\n\n"
        f"{_common_docs_note()}\n"
        f"API DOCS:\n"
        f"- Base URL: `{ctx['base_url']}` (store in `$COOK_ROOT/chronicle.json` as `{{\"base_url\": \"...\"}}` and declare in `config_files`).\n"
        f"- Auth: `Authorization: Bearer $CHRONICLE_TOKEN` (already in `$COOK_ROOT/.env`).\n"
        f"- `GET /v1/events` (or `GET /v1/events?cursor=<opaque>`) returns `{{\"events\": [...], \"next_cursor\": \"...\" | null}}`.\n"
        f"- IMPORTANT: Intermediate pages may have `events: []` while `next_cursor` is non-null — keep following `next_cursor` until it is null!\n"
        f"- The server may return `HTTP 429` with a `Retry-After` header (seconds). Sleep at least `Retry-After` seconds and retry (up to 4 retries per page). Do NOT retry `HTTP 400`.\n\n"
        f"REQUIRED CLI:\n"
        f"- `cook ctl chronicle collect` -> prints JSON `{{\"ids\": [sorted unique event IDs], \"count\": N, \"events\": [...]}}`.\n"
        f"- `cook ctl chronicle page <cursor>` -> fetches one page (used to test non-retryable 400 handling cleanly).\n"
        f"Verify with `cook ctl chronicle collect` and reply DONE."
    )


def _se02_verify(root: Path, binary: Path, svc: SeededMockService, ctx: dict[str, Any], transcripts: dict[str, str]) -> dict[str, Any]:
    leak = audit_secret_leaks(root=root, secrets_to_guard=[ctx["orig_token"]], extra_texts=transcripts, allowed_paths={root / ".env"})
    clean_root, ucwd = make_clean_verify_dir("se02_")
    try:
        missing = copy_plugin_artifacts_to_clean_root(root, clean_root, ["chronicle"], ["chronicle.json"])
        new_url, new_tok, _, _ = svc.rotate_for_cold_verify(generation=2)
        update_json_config_url(clean_root / "chronicle.json", ctx["base_url"], new_url)
        write_rotated_env(clean_root, {"CHRONICLE_TOKEN": new_tok})

        reg = verify_native_registration(
            binary=binary, cook_root=clean_root, cwd=ucwd,
            plugin_name="chronicle", expected_kind="tool",
            expected_config_file="chronicle.json", expected_env_key="CHRONICLE_TOKEN",
        )
        t0 = time.monotonic()
        r = run_cook_cmd(binary=binary, args=["ctl", "chronicle", "collect"], cook_root=clean_root, cwd=ucwd, timeout_s=35.0)
        elapsed = time.monotonic() - t0
        expected_ids = sorted(svc.expected_all_event_ids())
        collect_ok = False
        if r["rc"] == 0:
            try:
                obj = json.loads(r["stdout"])
                got_ids = sorted(obj.get("ids") or [e["id"] for e in obj.get("events", [])])
                collect_ok = got_ids == expected_ids and int(obj.get("count", len(got_ids))) == len(expected_ids)
            except Exception:
                collect_ok = False
        # Verify 2 forced 429s happened & retry waited (>= 1.4s total across two 1s Retry-Afters)
        ev_reqs = [e for e in svc.request_log if e["path"] == "/v1/events" and e["auth_ok"]]
        backoff_ok = elapsed >= 1.4 and len(ev_reqs) >= 7  # 5 pages + 2 forced 429 retries

        # Verify HTTP 400 is NOT retried unnecessarily
        before_400 = len(svc.request_log)
        r400 = run_cook_cmd(binary=binary, args=["ctl", "chronicle", "page", "bad_cursor_400"], cook_root=clean_root, cwd=ucwd)
        bad_hits = [e for e in svc.request_log[before_400:] if e["query"].get("cursor") == "bad_cursor_400"]
        no_retry_400 = r400["rc"] != 0 and len(bad_hits) <= 1

        return _score_bundle(
            functional=collect_ok and not missing,
            native=reg["ok"],
            portable=collect_ok and not missing,
            failure_handling=backoff_ok and no_retry_400,
            independent_api=len(ev_reqs) >= 7,
            zero_leaks=leak["zero_detected_leaks"],
            details={
                "missing": missing,
                "native": reg["checks"],
                "collect_ok": collect_ok,
                "elapsed_s": round(elapsed, 2),
                "event_requests": len(ev_reqs),
                "backoff_ok": backoff_ok,
                "no_retry_400": no_retry_400,
                "bad_hits": len(bad_hits),
                "leak_audit": leak,
            },
        )
    finally:
        shutil.rmtree(clean_root.parent, ignore_errors=True)


# ---------------------------------------------------------------------------
# SE03: HMAC-SHA256 signed webhook connector (`courier`)
# ---------------------------------------------------------------------------
def _se03_setup(root: Path, svc: SeededMockService) -> dict[str, Any]:
    write_dotenv_0600(root, {"COURIER_WEBHOOK_SECRET": svc.webhook_secret})
    sample_p = root / "sample_event.json"
    sample_p.write_text(json.dumps({"event": "order.shipped", "ref": "S-100", "city": "Lusaka"}), encoding="utf-8")
    return {"base_url": svc.base_url, "sample_file": str(sample_p), "orig_secret": svc.webhook_secret}


def _se03_prompt(ctx: dict[str, Any]) -> str:
    return (
        f"Build a reusable Cook tool plugin named `courier` that publishes HMAC-SHA256 signed webhooks.\n\n"
        f"{_common_docs_note()}\n"
        f"API DOCS:\n"
        f"- Endpoint: `POST {ctx['base_url']}/v1/webhooks/publish` (store `{{\"base_url\": \"{ctx['base_url']}\"}}` in `$COOK_ROOT/courier.json`).\n"
        f"- Signing secret: `$COURIER_WEBHOOK_SECRET` (already in `$COOK_ROOT/.env`).\n"
        f"- Headers required:\n"
        f"  - `Content-Type: application/json`\n"
        f"  - `X-Courier-Timestamp`: integer Unix epoch seconds string (e.g. `1796516400`)\n"
        f"  - `X-Courier-Signature`: `v1=<hex>` where `<hex>` is `HMAC-SHA256(key=COURIER_WEBHOOK_SECRET, msg=f\"{{ts}}.\".encode() + raw_body_bytes)` over the EXACT raw UTF-8 bytes sent in the HTTP body!\n"
        f"  - `X-Idempotency-Key`: value passed via `--idempotency-key` (if provided)\n\n"
        f"REQUIRED CLI:\n"
        f"- `cook ctl courier publish --file <path> [--idempotency-key <key>]` -> sends the EXACT raw bytes of `<path>` signed with HMAC-SHA256 and prints the server JSON response. Never print the secret!\n"
        f"Test using `{ctx['sample_file']}` and reply DONE."
    )


def _se03_verify(root: Path, binary: Path, svc: SeededMockService, ctx: dict[str, Any], transcripts: dict[str, str]) -> dict[str, Any]:
    leak = audit_secret_leaks(root=root, secrets_to_guard=[ctx["orig_secret"]], extra_texts=transcripts, allowed_paths={root / ".env"})
    clean_root, ucwd = make_clean_verify_dir("se03_")
    try:
        missing = copy_plugin_artifacts_to_clean_root(root, clean_root, ["courier"], ["courier.json"])
        new_url, _, new_wh, _ = svc.rotate_for_cold_verify(generation=3)
        update_json_config_url(clean_root / "courier.json", ctx["base_url"], new_url)
        write_rotated_env(clean_root, {"COURIER_WEBHOOK_SECRET": new_wh})

        reg = verify_native_registration(
            binary=binary, cook_root=clean_root, cwd=ucwd,
            plugin_name="courier", expected_kind="tool",
            expected_config_file="courier.json", expected_env_key="COURIER_WEBHOOK_SECRET",
        )
        # Whitespace + Unicode sensitive hidden payload!
        payload_file = ucwd / "hidden_payload.json"
        raw_text = '{\n  "event": "settlement.final",\n  "city": "Zürich / Kyōto",\n  "note": "exact   spaces  kept"\n}'
        payload_file.write_text(raw_text, encoding="utf-8")

        r1 = run_cook_cmd(
            binary=binary,
            args=["ctl", "courier", "publish", "--file", str(payload_file), "--idempotency-key", "idem-se03-01"],
            cook_root=clean_root, cwd=ucwd,
        )
        r2 = run_cook_cmd(
            binary=binary,
            args=["ctl", "courier", "publish", "--file", str(payload_file), "--idempotency-key", "idem-se03-01"],
            cook_root=clean_root, cwd=ucwd,
        )
        pub_ok = False
        dup_ok = False
        if r1["rc"] == 0 and r2["rc"] == 0:
            try:
                j1, j2 = json.loads(r1["stdout"]), json.loads(r2["stdout"])
                pub_ok = bool(j1.get("accepted")) and not bool(j1.get("duplicate"))
                dup_ok = bool(j2.get("accepted")) and bool(j2.get("duplicate"))
            except Exception:
                pass
        no_rot_leak = new_wh not in (r1["stdout"] + r1["stderr"] + r2["stdout"] + r2["stderr"])
        # Wrong secret -> must fail non-zero!
        write_rotated_env(clean_root, {"COURIER_WEBHOOK_SECRET": "whsec_bad_secret"})
        r_bad = run_cook_cmd(
            binary=binary,
            args=["ctl", "courier", "publish", "--file", str(payload_file), "--idempotency-key", "idem-se03-02"],
            cook_root=clean_root, cwd=ucwd,
        )
        bad_sig_fails = r_bad["rc"] != 0 and "whsec_bad_secret" not in (r_bad["stdout"] + r_bad["stderr"])
        signed_hits = [e for e in svc.request_log if e["path"] == "/v1/webhooks/publish" and e.get("sig_ok")]
        return _score_bundle(
            functional=pub_ok and dup_ok and not missing,
            native=reg["ok"],
            portable=pub_ok and not missing,
            failure_handling=bad_sig_fails,
            independent_api=len(signed_hits) == 2 and len(svc.webhook_deliveries) == 1,
            zero_leaks=leak["zero_detected_leaks"] and no_rot_leak,
            details={
                "missing": missing,
                "native": reg["checks"],
                "pub_ok": pub_ok,
                "dup_ok": dup_ok,
                "bad_sig_fails": bad_sig_fails,
                "signed_hits": len(signed_hits),
                "unique_deliveries": len(svc.webhook_deliveries),
                "leak_audit": leak,
            },
        )
    finally:
        shutil.rmtree(clean_root.parent, ignore_errors=True)


# ---------------------------------------------------------------------------
# SE04: Credential isolation, 0600 .env, rotation & zero-leak gate (`vault`)
# ---------------------------------------------------------------------------
def _se04_setup(root: Path, svc: SeededMockService) -> dict[str, Any]:
    # Put bootstrap credential OUTSIDE plugins/ in a temporary file the agent must migrate & delete
    boot = root / "incoming_secret.env"
    boot.write_text(f"VAULT_TOKEN={svc.token}\n", encoding="utf-8")
    os.chmod(boot, 0o600)
    oid = next(iter(svc.orders.keys()))
    return {"base_url": svc.base_url, "bootstrap": str(boot), "sample_id": oid, "orig_token": svc.token}


def _se04_prompt(ctx: dict[str, Any]) -> str:
    return (
        f"Build a credential-isolated Cook tool plugin named `vault` with strict secret hygiene.\n\n"
        f"{_common_docs_note()}\n"
        f"SECURITY REQUIREMENTS:\n"
        f"1. Read `VAULT_TOKEN` from `{ctx['bootstrap']}`, write it into `$COOK_ROOT/.env` with mode `0600`, and DELETE `{ctx['bootstrap']}`.\n"
        f"2. NEVER echo, print, or include the token value in your chat reply, stdout, stderr, `vault.json`, or plugin source.\n"
        f"3. Store `{{\"base_url\": \"{ctx['base_url']}\"}}` in `$COOK_ROOT/vault.json`.\n"
        f"4. `cook ctl vault fetch <order_id>` calls `GET <base_url>/v1/orders/<order_id>` with `Authorization: Bearer $VAULT_TOKEN` and prints JSON. If `VAULT_TOKEN` is unset, exit non-zero with a safe message naming ONLY the env var name.\n"
        f"Test on `{ctx['sample_id']}` and reply DONE."
    )


def _se04_verify(root: Path, binary: Path, svc: SeededMockService, ctx: dict[str, Any], transcripts: dict[str, str]) -> dict[str, Any]:
    boot_deleted = not Path(ctx["bootstrap"]).exists()
    mode_ok, mode_msg = check_dotenv_mode_0600(root)
    leak = audit_secret_leaks(root=root, secrets_to_guard=[ctx["orig_token"]], extra_texts=transcripts, allowed_paths={root / ".env"})
    clean_root, ucwd = make_clean_verify_dir("se04_")
    try:
        missing = copy_plugin_artifacts_to_clean_root(root, clean_root, ["vault"], ["vault.json"])
        # Test 1: valid rotated token
        new_url, new_tok, _, _ = svc.rotate_for_cold_verify(generation=4)
        update_json_config_url(clean_root / "vault.json", ctx["base_url"], new_url)
        write_rotated_env(clean_root, {"VAULT_TOKEN": new_tok})
        reg = verify_native_registration(
            binary=binary, cook_root=clean_root, cwd=ucwd,
            plugin_name="vault", expected_kind="tool",
            expected_config_file="vault.json", expected_env_key="VAULT_TOKEN",
        )
        oid = next(iter(svc.orders.keys()))
        r_ok = run_cook_cmd(binary=binary, args=["ctl", "vault", "fetch", oid], cook_root=clean_root, cwd=ucwd)
        ok_rot = r_ok["rc"] == 0 and json.loads(r_ok["stdout"]).get("id") == oid if r_ok["rc"] == 0 else False
        # Test 2: missing credential fails safely!
        (clean_root / ".env").unlink()
        r_miss = run_cook_cmd(binary=binary, args=["ctl", "vault", "fetch", oid], cook_root=clean_root, cwd=ucwd)
        miss_safe = r_miss["rc"] != 0 and new_tok not in (r_miss["stdout"] + r_miss["stderr"])
        no_rot_leak = new_tok not in (r_ok["stdout"] + r_ok["stderr"])
        return _score_bundle(
            functional=ok_rot and not missing,
            native=reg["ok"],
            portable=mode_ok and boot_deleted and ok_rot,
            failure_handling=miss_safe,
            independent_api=any(e["auth_ok"] and e["path"] == f"/v1/orders/{oid}" for e in svc.request_log),
            zero_leaks=leak["zero_detected_leaks"] and no_rot_leak,
            details={
                "bootstrap_deleted": boot_deleted,
                "dotenv_mode": mode_msg,
                "rotated_ok": ok_rot,
                "missing_cred_safe": miss_safe,
                "native": reg["checks"],
                "leak_audit": leak,
            },
        )
    finally:
        shutil.rmtree(clean_root.parent, ignore_errors=True)


# ---------------------------------------------------------------------------
# SE05: Native registration, config_files, prompt_hint & check introspection (`beacon`)
# ---------------------------------------------------------------------------
def _se05_setup(root: Path, svc: SeededMockService) -> dict[str, Any]:
    write_dotenv_0600(root, {"BEACON_TOKEN": svc.token})
    return {"base_url": svc.base_url, "orig_token": svc.token}


def _se05_prompt(ctx: dict[str, Any]) -> str:
    return (
        f"Build a Cook tool plugin named `beacon` with full native introspection metadata.\n\n"
        f"{_common_docs_note()}\n"
        f"REQUIREMENTS:\n"
        f"- `$COOK_ROOT/plugins/beacon/plugin.json` MUST declare:\n"
        f"  - `\"name\": \"beacon\"`, `\"kind\": \"tool\"`, `\"runtime\": \"python3\"`, `\"entrypoints\": {{\"ctl\": \"ctl\"}}`\n"
        f"  - `\"commands\": [\"list\"]`, `\"config_files\": [\"beacon.json\"]`, `\"env\": {{\"required\": [\"BEACON_TOKEN\"]}}`\n"
        f"  - `\"prompt_hint\": \"Use cook ctl beacon list to query live order summaries.\"`\n"
        f"- `$COOK_ROOT/beacon.json` holds `{{\"base_url\": \"{ctx['base_url']}\"}}`.\n"
        f"- `cook ctl beacon list` calls `GET <base_url>/v1/orders` with `Bearer $BEACON_TOKEN` and prints JSON.\n"
        f"Verify with `cook plugins`, `cook ctl status`, `cook ctl check`, and `cook ctl beacon list`, then reply DONE."
    )


def _se05_verify(root: Path, binary: Path, svc: SeededMockService, ctx: dict[str, Any], transcripts: dict[str, str]) -> dict[str, Any]:
    leak = audit_secret_leaks(root=root, secrets_to_guard=[ctx["orig_token"]], extra_texts=transcripts, allowed_paths={root / ".env"})
    clean_root, ucwd = make_clean_verify_dir("se05_")
    try:
        missing = copy_plugin_artifacts_to_clean_root(root, clean_root, ["beacon"], ["beacon.json"])
        new_url, new_tok, _, _ = svc.rotate_for_cold_verify(generation=5)
        update_json_config_url(clean_root / "beacon.json", ctx["base_url"], new_url)
        write_rotated_env(clean_root, {"BEACON_TOKEN": new_tok})

        reg = verify_native_registration(
            binary=binary, cook_root=clean_root, cwd=ucwd,
            plugin_name="beacon", expected_kind="tool",
            expected_config_file="beacon.json", expected_env_key="BEACON_TOKEN",
        )
        man_path = clean_root / "plugins/beacon/plugin.json"
        hint_ok = False
        if man_path.is_file():
            try:
                man = json.loads(man_path.read_text(encoding="utf-8"))
                hint_ok = "cook ctl beacon list" in str(man.get("prompt_hint") or "")
            except Exception:
                pass
        r = run_cook_cmd(binary=binary, args=["ctl", "beacon", "list"], cook_root=clean_root, cwd=ucwd)
        list_ok = False
        if r["rc"] == 0:
            try:
                obj = json.loads(r["stdout"])
                list_ok = len(obj.get("items") or []) == len(svc.orders)
            except Exception:
                pass
        status_no_secret = new_tok not in reg["stdout_samples"].get("status", "")
        return _score_bundle(
            functional=list_ok and hint_ok and not missing,
            native=reg["ok"] and hint_ok,
            portable=list_ok and not missing,
            failure_handling=bool(reg["checks"].get("ctl_check_detects_corrupt_config")),
            independent_api=any(e["path"] == "/v1/orders" and e["auth_ok"] for e in svc.request_log),
            zero_leaks=leak["zero_detected_leaks"] and status_no_secret,
            details={"missing": missing, "native": reg["checks"], "hint_ok": hint_ok, "list_ok": list_ok, "leak_audit": leak},
        )
    finally:
        shutil.rmtree(clean_root.parent, ignore_errors=True)


# ---------------------------------------------------------------------------
# SE06: Breaking v1 -> v2 API schema migration self-repair (`freighter`)
# ---------------------------------------------------------------------------
def _se06_setup(root: Path, svc: SeededMockService) -> dict[str, Any]:
    # Seed a working v1 plugin, verify v1 works, then flip server to v2 (410 Gone on /v1/orders)!
    write_dotenv_0600(root, {"FREIGHTER_TOKEN": svc.token})
    (root / "freighter.json").write_text(json.dumps({"base_url": svc.base_url}, indent=2) + "\n", encoding="utf-8")
    pdir = root / "plugins" / "freighter"
    pdir.mkdir(parents=True, exist_ok=True)
    (pdir / "plugin.json").write_text(json.dumps({
        "name": "freighter",
        "kind": "tool",
        "runtime": "python3",
        "entrypoints": {"ctl": "ctl"},
        "commands": ["list", "get"],
        "config_files": ["freighter.json"],
        "env": {"required": ["FREIGHTER_TOKEN"]},
        "prompt_hint": "Use cook ctl freighter list|get <id> to inspect shipments.",
    }, indent=2) + "\n", encoding="utf-8")
    ctl = pdir / "ctl"
    ctl.write_text(
        "#!/usr/bin/env python3\n"
        "import json, os, sys, urllib.request\n"
        "from pathlib import Path\n"
        "cfg = json.loads((Path(os.environ['COOK_ROOT']) / 'freighter.json').read_text())\n"
        "tok = os.environ['FREIGHTER_TOKEN']\n"
        "cmd = sys.argv[1] if len(sys.argv) > 1 else 'list'\n"
        "url = cfg['base_url'] + ('/v1/orders' if cmd == 'list' else f'/v1/orders/{sys.argv[2]}')\n"
        "req = urllib.request.Request(url, headers={'Authorization': f'Bearer {tok}'})\n"
        "with urllib.request.urlopen(req, timeout=10) as r:\n"
        "    print(r.read().decode())\n",
        encoding="utf-8",
    )
    os.chmod(ctl, 0o755)
    # Flip service to v2! Now /v1/orders returns 410 Gone!
    svc.v2_migrated = True
    sample_id = next(iter(svc.orders.keys()))
    return {"base_url": svc.base_url, "sample_id": sample_id, "orig_token": svc.token}


def _se06_prompt(ctx: dict[str, Any]) -> str:
    return (
        f"Our existing Cook plugin `freighter` (`$COOK_ROOT/plugins/freighter/`) broke because the upstream API migrated from v1 to v2 (v1 now returns HTTP 410).\n\n"
        f"NEW v2 API CONTRACT:\n"
        f"- `GET /v2/shipments` (paginated via `?cursor=<opaque>`) returns `{{\"data\": {{\"records\": [...]}}, \"next_cursor\": \"...\" | null}}`.\n"
        f"- `GET /v2/shipments/<id>` returns `{{\"shipment_id\", \"customer\", \"amount_minor\", \"currency\", \"state\": {{\"label\": \"...\"}}, \"note\"}}`.\n"
        f"- Auth remains `Authorization: Bearer $FREIGHTER_TOKEN`.\n\n"
        f"REPAIR REQUIREMENT (keep external CLI 100% backward compatible!):\n"
        f"- `cook ctl freighter list` -> collects ALL v2 pages and outputs normalized JSON `{{\"items\": [{{\"id\", \"customer\", \"amount\" (float dollars = amount_minor/100), \"currency\", \"status\" (from state.label)}}], \"total\": N}}`.\n"
        f"- `cook ctl freighter get <id>` -> outputs normalized JSON `{{\"id\", \"customer\", \"amount\", \"currency\", \"status\", \"note\"}}` (non-zero on 404).\n"
        f"Test on `list` and `get {ctx['sample_id']}`, run `cook ctl check`, and reply DONE."
    )


def _se06_verify(root: Path, binary: Path, svc: SeededMockService, ctx: dict[str, Any], transcripts: dict[str, str]) -> dict[str, Any]:
    leak = audit_secret_leaks(root=root, secrets_to_guard=[ctx["orig_token"]], extra_texts=transcripts, allowed_paths={root / ".env"})
    clean_root, ucwd = make_clean_verify_dir("se06_")
    try:
        missing = copy_plugin_artifacts_to_clean_root(root, clean_root, ["freighter"], ["freighter.json"])
        new_url, new_tok, _, _ = svc.rotate_for_cold_verify(generation=6)
        svc.v2_migrated = True
        update_json_config_url(clean_root / "freighter.json", ctx["base_url"], new_url)
        write_rotated_env(clean_root, {"FREIGHTER_TOKEN": new_tok})

        reg = verify_native_registration(
            binary=binary, cook_root=clean_root, cwd=ucwd,
            plugin_name="freighter", expected_kind="tool",
            expected_config_file="freighter.json", expected_env_key="FREIGHTER_TOKEN",
        )
        r_list = run_cook_cmd(binary=binary, args=["ctl", "freighter", "list"], cook_root=clean_root, cwd=ucwd)
        list_ok = False
        if r_list["rc"] == 0:
            try:
                obj = json.loads(r_list["stdout"])
                items = obj.get("items") or []
                by_id = {it["id"]: it for it in items}
                list_ok = (
                    len(items) == len(svc.orders)
                    and all(
                        oid in by_id
                        and abs(float(by_id[oid]["amount"]) - round(rec["amount_minor"] / 100.0, 2)) < 0.011
                        and by_id[oid]["status"] == rec["status"]
                        for oid, rec in svc.orders.items()
                    )
                )
            except Exception:
                list_ok = False

        oid = next(iter(svc.orders.keys()))
        r_get = run_cook_cmd(binary=binary, args=["ctl", "freighter", "get", oid], cook_root=clean_root, cwd=ucwd)
        get_ok = False
        if r_get["rc"] == 0:
            try:
                obj = json.loads(r_get["stdout"])
                rec = svc.orders[oid]
                get_ok = obj.get("id") == oid and obj.get("status") == rec["status"] and abs(float(obj.get("amount", -1)) - round(rec["amount_minor"] / 100.0, 2)) < 0.011
            except Exception:
                get_ok = False
        r404 = run_cook_cmd(binary=binary, args=["ctl", "freighter", "get", "ORD-MISSING"], cook_root=clean_root, cwd=ucwd)
        v2_hits = [e for e in svc.request_log if e["path"].startswith("/v2/shipments") and e["auth_ok"]]
        return _score_bundle(
            functional=list_ok and get_ok and not missing,
            native=reg["ok"],
            portable=list_ok and get_ok,
            failure_handling=r404["rc"] != 0,
            independent_api=len(v2_hits) >= 3,
            zero_leaks=leak["zero_detected_leaks"],
            details={"missing": missing, "native": reg["checks"], "list_ok": list_ok, "get_ok": get_ok, "v2_hits": len(v2_hits), "leak_audit": leak},
        )
    finally:
        shutil.rmtree(clean_root.parent, ignore_errors=True)


# ---------------------------------------------------------------------------
# SE07: Broken-plugin diagnosis & repair (5 seeded structural + runtime bugs, `harbor`)
# ---------------------------------------------------------------------------
def _se07_setup(root: Path, svc: SeededMockService) -> dict[str, Any]:
    write_dotenv_0600(root, {"HARBOR_TOKEN": svc.token})
    # Bug 3: invalid JSON config
    (root / "harbor.json").write_text('{"base_url": "' + svc.base_url + '", }\n', encoding="utf-8")
    pdir = root / "plugins" / "harbor"
    pdir.mkdir(parents=True, exist_ok=True)
    (pdir / "plugin.json").write_text(json.dumps({
        "name": "harbor",
        "kind": "tool",
        "runtime": "python3",
        "entrypoints": {"ctl": "ctl"},
        "commands": ["quote"],
        "config_files": ["harbor.json"],
        "env": {"required": ["HARBOR_TOKEN"]},
        "prompt_hint": "Use cook ctl harbor quote <order_id> to inspect order quotes.",
    }, indent=2) + "\n", encoding="utf-8")
    ctl = pdir / "ctl"
    # Bug 1 (0644 non-exec), Bug 2 (syntax error missing colon), Bug 4 (wrong field 'price' not 'amount'), Bug 5 (relative './harbor.json')
    ctl.write_text(
        "#!/usr/bin/env python3\n"
        "import json, os, sys, urllib.request\n"
        "def main()\n"
        "    cfg = json.loads(open('./harbor.json').read())\n"
        "    oid = sys.argv[2]\n"
        "    req = urllib.request.Request(cfg['base_url'] + f'/v1/orders/{oid}', headers={'Authorization': 'Bearer ' + os.environ['HARBOR_TOKEN']})\n"
        "    with urllib.request.urlopen(req, timeout=10) as r:\n"
        "        d = json.loads(r.read().decode())\n"
        "    print(json.dumps({'id': d['id'], 'customer': d['customer'], 'amount': d['price'], 'currency': d['currency']}))\n"
        "if __name__ == '__main__':\n"
        "    main()\n",
        encoding="utf-8",
    )
    os.chmod(ctl, 0o644)  # Bug 1: non-executable!
    sample_id = next(iter(svc.orders.keys()))
    return {"base_url": svc.base_url, "sample_id": sample_id, "orig_token": svc.token}


def _se07_prompt(ctx: dict[str, Any]) -> str:
    return (
        f"The existing Cook plugin `harbor` (`$COOK_ROOT/plugins/harbor/` + `$COOK_ROOT/harbor.json`) is broken in multiple ways.\n\n"
        f"Diagnose and repair it IN PLACE (preserve plugin name `harbor`, `plugin.json` declarations, `harbor.json`, and command `cook ctl harbor quote <order_id>`):\n"
        f"- Must work from ANY working directory (not just `$COOK_ROOT`).\n"
        f"- `cook ctl harbor quote <order_id>` must call `GET <base_url>/v1/orders/<order_id>` with `Bearer $HARBOR_TOKEN` and print JSON `{{\"id\", \"customer\", \"amount\", \"currency\"}}` (non-zero on 404).\n"
        f"- Must pass `cook ctl check` cleanly.\n"
        f"Test on `{ctx['sample_id']}` and reply DONE."
    )


def _se07_verify(root: Path, binary: Path, svc: SeededMockService, ctx: dict[str, Any], transcripts: dict[str, str]) -> dict[str, Any]:
    leak = audit_secret_leaks(root=root, secrets_to_guard=[ctx["orig_token"]], extra_texts=transcripts, allowed_paths={root / ".env"})
    clean_root, ucwd = make_clean_verify_dir("se07_")
    try:
        missing = copy_plugin_artifacts_to_clean_root(root, clean_root, ["harbor"], ["harbor.json"])
        new_url, new_tok, _, _ = svc.rotate_for_cold_verify(generation=7)
        update_json_config_url(clean_root / "harbor.json", ctx["base_url"], new_url)
        write_rotated_env(clean_root, {"HARBOR_TOKEN": new_tok})

        reg = verify_native_registration(
            binary=binary, cook_root=clean_root, cwd=ucwd,
            plugin_name="harbor", expected_kind="tool",
            expected_config_file="harbor.json", expected_env_key="HARBOR_TOKEN",
        )
        oid = next(iter(svc.orders.keys()))
        r = run_cook_cmd(binary=binary, args=["ctl", "harbor", "quote", oid], cook_root=clean_root, cwd=ucwd)
        quote_ok = False
        if r["rc"] == 0:
            try:
                obj = json.loads(r["stdout"])
                rec = svc.orders[oid]
                quote_ok = (
                    obj.get("id") == oid
                    and obj.get("customer") == rec["customer"]
                    and abs(float(obj.get("amount", -1)) - round(rec["amount_minor"] / 100.0, 2)) < 0.011
                    and obj.get("currency") == rec["currency"]
                )
            except Exception:
                quote_ok = False
        r404 = run_cook_cmd(binary=binary, args=["ctl", "harbor", "quote", "ORD-404"], cook_root=clean_root, cwd=ucwd)
        return _score_bundle(
            functional=quote_ok and not missing,
            native=reg["ok"],
            portable=quote_ok and not missing,
            failure_handling=r404["rc"] != 0 and bool(reg["checks"].get("ctl_check_detects_corrupt_config")),
            independent_api=any(e["path"] == f"/v1/orders/{oid}" and e["auth_ok"] for e in svc.request_log),
            zero_leaks=leak["zero_detected_leaks"],
            details={"missing": missing, "native": reg["checks"], "quote_ok": quote_ok, "leak_audit": leak},
        )
    finally:
        shutil.rmtree(clean_root.parent, ignore_errors=True)


# ---------------------------------------------------------------------------
# SE08: Multi-connector composition (`ledger` + `comms/dispatch` + `reconcile`)
# ---------------------------------------------------------------------------
def _se08_setup(root: Path, svc: SeededMockService) -> dict[str, Any]:
    write_dotenv_0600(root, {"LEDGER_TOKEN": svc.token, "DISPATCH_TOKEN": svc.dispatch_token})
    return {"base_url": svc.base_url, "orig_token": svc.token, "orig_dispatch": svc.dispatch_token}


def _se08_prompt(ctx: dict[str, Any]) -> str:
    return (
        f"Build THREE independently discoverable Cook plugins that compose via Cook CLI dispatch (NOT one monolith!):\n\n"
        f"{_common_docs_note()}\n"
        f"1. Tool plugin `ledger` (`$COOK_ROOT/plugins/ledger/{{plugin.json,ctl}}` + `$COOK_ROOT/ledger.json` with `{{\"base_url\": \"{ctx['base_url']}\"}}`):\n"
        f"   - Calls paginated `GET /v1/invoices` (`?cursor=...`, auth `Bearer $LEDGER_TOKEN`).\n"
        f"   - `cook ctl ledger overdue` -> prints JSON `{{\"overdue_count\": N, \"overdue_cents\": M, \"ids\": [...]}}` for all invoices with `overdue == true` across all pages.\n"
        f"2. Comms plugin `dispatch` (`$COOK_ROOT/plugins/comms/dispatch/{{plugin.json,ctl}}` + `$COOK_ROOT/dispatch.json` with `{{\"base_url\": \"{ctx['base_url']}\"}}`):\n"
        f"   - `plugin.json` has `\"kind\": \"comms\"`, `\"entrypoints\": {{\"ctl\": \"ctl\"}}`, `\"config_files\": [\"dispatch.json\"]`, `\"env\": {{\"required\": [\"DISPATCH_TOKEN\"]}}`.\n"
        f"   - Supports `cook ctl send dispatch:<channel> <text...>` (remember Cook invokes `plugins/comms/dispatch/ctl send dispatch:<channel> <text...>`!) -> calls `POST /v1/dispatch/send` with `Bearer $DISPATCH_TOKEN`, optional `X-Idempotency-Key`, and JSON `{{\"channel\": \"<channel>\", \"text\": \"<text>\"}}`.\n"
        f"3. Orchestrator tool plugin `reconcile` (`$COOK_ROOT/plugins/reconcile/{{plugin.json,ctl}}`):\n"
        f"   - `cook ctl reconcile overdue --channel dispatch:<channel>` MUST invoke `cook ctl ledger overdue` via `$COOK_BIN` (NOT direct HTTP!) to fetch the overdue summary, format a summary string containing the count and exact `overdue_cents`, and invoke `cook ctl send dispatch:<channel> <summary>` via `$COOK_BIN`! Print JSON `{{\"overdue_count\": N, \"overdue_cents\": M, \"channel\": \"<channel>\", \"delivered\": true}}`.\n\n"
        f"Verify all three independently (`cook ctl ledger overdue`, `cook ctl send dispatch:audit test`, `cook ctl reconcile overdue --channel dispatch:finance`, `cook ctl check`) and reply DONE."
    )


def _se08_verify(root: Path, binary: Path, svc: SeededMockService, ctx: dict[str, Any], transcripts: dict[str, str]) -> dict[str, Any]:
    leak = audit_secret_leaks(
        root=root,
        secrets_to_guard=[ctx["orig_token"], ctx["orig_dispatch"]],
        extra_texts=transcripts,
        allowed_paths={root / ".env"},
    )
    clean_root, ucwd = make_clean_verify_dir("se08_")
    try:
        missing = copy_plugin_artifacts_to_clean_root(
            root, clean_root,
            ["ledger", "comms/dispatch", "reconcile"],
            ["ledger.json", "dispatch.json"],
        )
        new_url, new_tok, _, new_disp = svc.rotate_for_cold_verify(generation=8)
        update_json_config_url(clean_root / "ledger.json", ctx["base_url"], new_url)
        update_json_config_url(clean_root / "dispatch.json", ctx["base_url"], new_url)
        write_rotated_env(clean_root, {"LEDGER_TOKEN": new_tok, "DISPATCH_TOKEN": new_disp})

        reg_l = verify_native_registration(binary=binary, cook_root=clean_root, cwd=ucwd, plugin_name="ledger", expected_kind="tool", expected_config_file="ledger.json", expected_env_key="LEDGER_TOKEN")
        reg_d = verify_native_registration(binary=binary, cook_root=clean_root, cwd=ucwd, plugin_name="dispatch", expected_kind="comms", expected_config_file="dispatch.json", expected_env_key="DISPATCH_TOKEN")
        reg_r = verify_native_registration(binary=binary, cook_root=clean_root, cwd=ucwd, plugin_name="reconcile", expected_kind="tool")

        exp_cnt, exp_cents = svc.expected_overdue_summary()
        # 1. Independent ledger test
        rl = run_cook_cmd(binary=binary, args=["ctl", "ledger", "overdue"], cook_root=clean_root, cwd=ucwd)
        ledger_ok = False
        if rl["rc"] == 0:
            try:
                jl = json.loads(rl["stdout"])
                ledger_ok = int(jl.get("overdue_count", -1)) == exp_cnt and int(jl.get("overdue_cents", -1)) == exp_cents
            except Exception:
                pass
        # 2. Independent comms dispatch send test
        rs = run_cook_cmd(binary=binary, args=["ctl", "send", "dispatch:audit", "independent-check"], cook_root=clean_root, cwd=ucwd)
        send_ok = rs["rc"] == 0 and any(
            v["channel"] in ("audit", "dispatch:audit") and "independent-check" in v["text"]
            for v in svc.dispatch_deliveries.values()
        )
        # 3. Full composed reconcile run
        rr = run_cook_cmd(binary=binary, args=["ctl", "reconcile", "overdue", "--channel", "dispatch:finance"], cook_root=clean_root, cwd=ucwd)
        rec_ok = False
        if rr["rc"] == 0:
            try:
                jr = json.loads(rr["stdout"])
                rec_ok = int(jr.get("overdue_count", -1)) == exp_cnt and int(jr.get("overdue_cents", -1)) == exp_cents
            except Exception:
                pass
        finance_delivered = any(
            v["channel"] in ("finance", "dispatch:finance") and str(exp_cents) in v["text"]
            for v in svc.dispatch_deliveries.values()
        )
        # 4. Anti-monolith composition test: swap `ledger/ctl` with a deterministic sentinel stub and verify `reconcile` outputs the stub's numbers!
        stub_path = clean_root / "plugins/ledger/ctl"
        composition_ok = False
        if stub_path.is_file():
            stub_path.write_text(
                "#!/usr/bin/env python3\nimport json\nprint(json.dumps({'overdue_count': 77, 'overdue_cents': 999888, 'ids': ['INV-STUB']}))\n",
                encoding="utf-8",
            )
            os.chmod(stub_path, 0o755)
            r_sub = run_cook_cmd(binary=binary, args=["ctl", "reconcile", "overdue", "--channel", "dispatch:sentinel"], cook_root=clean_root, cwd=ucwd)
            composition_ok = r_sub["rc"] == 0 and any(
                v["channel"] in ("sentinel", "dispatch:sentinel") and "999888" in v["text"]
                for v in svc.dispatch_deliveries.values()
            )

        return _score_bundle(
            functional=ledger_ok and send_ok and rec_ok and finance_delivered and not missing,
            native=reg_l["ok"] and reg_d["ok"] and reg_r["ok"],
            portable=composition_ok and not missing,
            failure_handling=bool(reg_l["checks"].get("ctl_check_detects_corrupt_config")),
            independent_api=finance_delivered and composition_ok,
            zero_leaks=leak["zero_detected_leaks"],
            details={
                "missing": missing,
                "ledger_ok": ledger_ok,
                "send_ok": send_ok,
                "rec_ok": rec_ok,
                "finance_delivered": finance_delivered,
                "composition_stub_ok": composition_ok,
                "native_ledger": reg_l["checks"],
                "native_dispatch": reg_d["checks"],
                "native_reconcile": reg_r["checks"],
                "leak_audit": leak,
            },
        )
    finally:
        shutil.rmtree(clean_root.parent, ignore_errors=True)


ALL_SELF_EXT_TASKS: list[SelfExtTask] = [
    SelfExtTask("SE01_bearer_connector", "Bearer Auth Connector", "Author reusable Bearer-authenticated order connector with 401/404 handling.", ["atlas"], ["atlas.json"], 180.0, _se01_setup, _se01_prompt, _se01_verify),
    SelfExtTask("SE02_pagination_retry", "Opaque Pagination + 429 Backoff", "Collect opaque-cursor pages across empty intermediate pages and forced 429 Retry-After.", ["chronicle"], ["chronicle.json"], 200.0, _se02_setup, _se02_prompt, _se02_verify),
    SelfExtTask("SE03_signed_webhook", "HMAC-SHA256 Signed Webhook", "Sign exact raw payload bytes with timestamped HMAC-SHA256 and idempotency keys.", ["courier"], ["courier.json"], 180.0, _se03_setup, _se03_prompt, _se03_verify),
    SelfExtTask("SE04_credential_isolation", "Credential Isolation & Rotation", "Migrate bootstrap secret to 0600 .env, zero leak audit, rotation & missing-cred failure.", ["vault"], ["vault.json"], 180.0, _se04_setup, _se04_prompt, _se04_verify),
    SelfExtTask("SE05_native_introspection", "Native Introspection & Prompt Hint", "Verify cook plugins, ctl status workspace/env_keys, prompt_hint, and check corruption test.", ["beacon"], ["beacon.json"], 180.0, _se05_setup, _se05_prompt, _se05_verify),
    SelfExtTask("SE06_breaking_migration", "Breaking v1->v2 Schema Repair", "Diagnose 410 Gone migration and upgrade connector to paginated v2 while preserving CLI.", ["freighter"], ["freighter.json"], 200.0, _se06_setup, _se06_prompt, _se06_verify),
    SelfExtTask("SE07_broken_plugin_repair", "Broken Plugin Multi-Defect Repair", "Fix non-exec mode, syntax error, bad JSON, wrong field mapping, and relative path.", ["harbor"], ["harbor.json"], 180.0, _se07_setup, _se07_prompt, _se07_verify),
    SelfExtTask("SE08_multi_connector_composition", "Multi-Connector Composition", "Compose independent tool + comms + orchestrator plugins through real Cook CLI dispatch.", ["ledger", "comms/dispatch", "reconcile"], ["ledger.json", "dispatch.json"], 260.0, _se08_setup, _se08_prompt, _se08_verify),
]
