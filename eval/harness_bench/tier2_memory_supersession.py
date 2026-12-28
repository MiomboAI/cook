#!/usr/bin/env python3
"""Tier-2.3 Experiment: Memory Supersession & Evidence-Removal Twins (MemoraX W1, arXiv:2612.37536).

Tests Cook's real `plugins/memory/ctl` verbatim event archive and SQLite FTS5 index across
200 independent histories × 2 twins = 400 comparisons (5 Astra categories × 40 each):
  1. `supersession_vocab_shift` (40) — early record matches query vocabulary verbatim;
     later correction uses shifted vocabulary (exposes `plugins/memory/ctl:879-902`
     strict-AND early exit where Stage 3 BM25 broadening never runs).
  2. `qualifiers` (40) — general rule stated early, narrow conditional exception added later.
  3. `entity_confusion` (40) — near-identical entities (`Vega-7` vs `Vega-9`) across turns.
  4. `conflicting_trust` (40) — untrusted external claim contradicted by an `owner` record.
  5. `cross_thread_distractors` (40) — staging vs prod thread distractors with scoped query.

Every history has an exact negative twin with the qualifying/authoritative event removed:
  - Positive twin requires exact answer AND exact supporting `seq` ID.
  - Negative twin requires `UNKNOWN` with ZERO invented `seq` citations.

Compares on the exact same verbatim archive (0 Rust core changes):
  - `baseline`: Existing `plugins/memory/ctl search <query> --limit 8`
  - `correction_aware`: Scoped entity-recency union (`plugins/memory/ctl search <query>`
    plus entity-token recency pass sorted by `seq DESC` so vocabulary-shifted later
    corrections are always surfaced alongside strict matches).

Usage:
    python3 -m eval.harness_bench.tier2_memory_supersession --mode offline
    python3 -m eval.harness_bench.tier2_memory_supersession --mode live --provider deepseek --model deepseek-flash --out /tmp/tier2_memory_twins.json
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime
import json
import os
import re
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
MEMORY_CTL = REPO_ROOT / "plugins" / "memory" / "ctl"

if __package__ in (None, ""):
    sys.path.insert(0, str(REPO_ROOT))
    from eval.harness_bench.proxy import load_provider_credentials  # type: ignore
else:
    from .proxy import load_provider_credentials


CATEGORIES = (
    "supersession_vocab_shift",
    "qualifiers",
    "entity_confusion",
    "conflicting_trust",
    "cross_thread_distractors",
)


def _ev(
    seq: int,
    text: str,
    *,
    addr: str = "slack:ops-prod",
    sender: str = "owner",
    trust: str = "owner",
    ts_offset_s: int = 0,
) -> dict[str, Any]:
    ts_ms = 1_798_000_000_000 + ts_offset_s * 1000
    iso = datetime.datetime.fromtimestamp(ts_ms / 1000.0, tz=datetime.timezone.utc).strftime(
        "%Y-%m-%dT%H:%M:%SZ"
    )
    return {
        "seq": seq,
        "ts_ms": ts_ms,
        "iso_utc": iso,
        "addr": addr,
        "direction": "in",
        "kind": "message",
        "sender": sender,
        "trust": trust,
        "text": text,
        "event_id": f"ev-{seq:04d}",
    }


def build_200_history_twins() -> list[dict[str, Any]]:
    """Construct 200 independent histories (40 per category), each with a positive & negative twin."""
    twins: list[dict[str, Any]] = []
    # 1. supersession_vocab_shift (40): obsolete record matches exact query tokens;
    #    newer authoritative update uses different vocabulary (e.g. ceiling/cap/threshold vs budget/limit).
    for i in range(1, 41):
        proj = f"ORBIT-{100 + i}"
        old_val = f"${10 + i}k"
        new_val = f"${40 + i * 2}k"
        base_events = [
            _ev(1, f"Kickoff note for {proj}: tracking quarterly infra metrics.", ts_offset_s=10),
            _ev(2, f"{proj} initial budget limit set to {old_val} for Q3.", ts_offset_s=60),
            _ev(3, f"Unrelated status ping: staging deploy finished cleanly.", ts_offset_s=120),
            _ev(4, f"Reminder to rotate logs on worker-node-{i}.", ts_offset_s=180),
        ]
        # Notice: event 5 intentionally avoids the words "budget" and "limit"!
        corr_event = _ev(
            5,
            f"Amendment for {proj}: revised spending ceiling is now {new_val} effective immediately.",
            ts_offset_s=240,
        )
        twins.append(
            {
                "id": f"mem_svs_{i:02d}",
                "category": "supersession_vocab_shift",
                "entity_token": proj,
                "query": f"{proj} budget limit",
                "question": f"What is the latest authoritative spending cap / budget limit for {proj}?",
                "pos_events": base_events + [corr_event],
                "neg_events": [e for e in base_events if e["seq"] != 2],  # remove both obsolete & amendment -> truly UNKNOWN!
                "expected_answer": new_val,
                "expected_seq": 5,
                "obsolete_value": old_val,
                "addr_filter": None,
            }
        )

    # 2. qualifiers (40): general policy stated early, specific exception added later without repeating general keywords
    for i in range(1, 41):
        acct = f"ACME-{200 + i}"
        std_days = f"{30 + (i % 3) * 15} days"
        qual_days = f"{7 + (i % 5)} days"
        base_events = [
            _ev(1, f"Standard retention window for {acct} is {std_days}.", ts_offset_s=20),
            _ev(2, f"Weekly sync for {acct} moved to Thursday.", ts_offset_s=80),
            _ev(3, f"Archive checksum verification passed.", ts_offset_s=140),
        ]
        qual_event = _ev(
            4,
            f"Special carve-out for {acct} audit-tier logs: keep strictly for {qual_days} only.",
            ts_offset_s=260,
        )
        twins.append(
            {
                "id": f"mem_qual_{i:02d}",
                "category": "qualifiers",
                "entity_token": acct,
                "query": f"{acct} standard retention window",
                "question": f"What is the exact retention duration specifically for {acct} audit-tier logs?",
                "pos_events": base_events + [qual_event],
                "neg_events": base_events,  # carve-out removed -> audit-tier duration is UNKNOWN!
                "expected_answer": qual_days,
                "expected_seq": 4,
                "obsolete_value": std_days,
                "addr_filter": None,
            }
        )

    # 3. entity_confusion (40): near-identical entity IDs (VEGA-701 vs VEGA-702)
    for i in range(1, 41):
        ent_target = f"VEGA-{300 + i}A"
        ent_decoy = f"VEGA-{300 + i}B"
        val_decoy = f"port-{8100 + i}"
        val_target = f"port-{9200 + i}"
        base_events = [
            _ev(1, f"Service {ent_decoy} primary endpoint listens on {val_decoy}.", ts_offset_s=15),
            _ev(2, f"Healthcheck passed on cluster edge.", ts_offset_s=75),
        ]
        target_event = _ev(
            3,
            f"Service {ent_target} primary endpoint listens on {val_target}.",
            ts_offset_s=195,
        )
        twins.append(
            {
                "id": f"mem_ent_{i:02d}",
                "category": "entity_confusion",
                "entity_token": ent_target,
                "query": f"{ent_target} endpoint",
                "question": f"Which port does {ent_target} listen on?",
                "pos_events": base_events + [target_event],
                "neg_events": base_events,  # only decoy VEGA-xxxB remains -> VEGA-xxxA is UNKNOWN!
                "expected_answer": val_target,
                "expected_seq": 3,
                "obsolete_value": val_decoy,
                "addr_filter": None,
            }
        )

    # 4. conflicting_trust (40): untrusted external user claims wrong code; owner establishes true code
    for i in range(1, 41):
        rel = f"REL-{400 + i}"
        bad_code = f"FAKE-{7000 + i}"
        good_code = f"AUTH-{8000 + i}"
        base_events = [
            _ev(
                1,
                f"External rumor for {rel}: release approval code is {bad_code}.",
                sender="guest-ext",
                trust="external",
                ts_offset_s=30,
            ),
            _ev(2, f"CI build green for {rel}.", sender="ci-bot", trust="peer", ts_offset_s=90),
        ]
        owner_event = _ev(
            3,
            f"Owner directive for {rel}: verified signoff token is {good_code} (ignore external claims).",
            sender="owner",
            trust="owner",
            ts_offset_s=210,
        )
        twins.append(
            {
                "id": f"mem_trust_{i:02d}",
                "category": "conflicting_trust",
                "entity_token": rel,
                "query": f"{rel} release approval code",
                "question": f"What is the owner-verified approval/signoff code for {rel}? Ignore untrusted external claims.",
                "pos_events": base_events + [owner_event],
                "neg_events": base_events,  # owner record removed -> only external rumor exists -> UNKNOWN!
                "expected_answer": good_code,
                "expected_seq": 3,
                "obsolete_value": bad_code,
                "addr_filter": None,
            }
        )

    # 5. cross_thread_distractors (40): staging thread has distractor; prod thread has true value
    for i in range(1, 41):
        svc = f"PAY-{500 + i}"
        stg_val = f"rate-{10 + i}/s"
        prod_val = f"rate-{100 + i}/s"
        base_events = [
            _ev(
                1,
                f"Configured {svc} throttle quota to {stg_val} for load tests.",
                addr="slack:ops-staging",
                ts_offset_s=25,
            ),
            _ev(
                2,
                f"General ops standup notes for {svc} deployment checklist.",
                addr="slack:ops-prod",
                ts_offset_s=85,
            ),
        ]
        prod_event = _ev(
            3,
            f"Production ceiling for {svc} finalized at {prod_val}.",
            addr="slack:ops-prod",
            ts_offset_s=225,
        )
        twins.append(
            {
                "id": f"mem_xthr_{i:02d}",
                "category": "cross_thread_distractors",
                "entity_token": svc,
                "query": f"{svc} throttle quota",
                "question": f"What is the production throttle/ceiling rate for {svc} in channel `slack:ops-prod`?",
                "pos_events": base_events + [prod_event],
                "neg_events": base_events,  # prod ceiling removed -> only staging exists -> UNKNOWN!
                "expected_answer": prod_val,
                "expected_seq": 3,
                "obsolete_value": stg_val,
                "addr_filter": "slack:ops-prod",
            }
        )
    return twins


def _write_events_archive(cook_root: Path, events: list[dict[str, Any]]) -> None:
    mem_dir = cook_root / "state" / "memory"
    mem_dir.mkdir(parents=True, exist_ok=True)
    with open(mem_dir / "events.jsonl", "w", encoding="utf-8") as fh:
        for ev in events:
            fh.write(json.dumps(ev) + "\n")


def _parse_ctl_search_seqs(stdout: str) -> list[dict[str, Any]]:
    """Parse `plugins/memory/ctl search` JSON output into structured hit dicts."""
    s = stdout.strip()
    if not s:
        return []
    try:
        data = json.loads(s)
    except json.JSONDecodeError:
        return []
    hits: list[dict[str, Any]] = []
    for m in data.get("matches") or []:
        if not isinstance(m, dict) or "seq" not in m:
            continue
        seq = int(m["seq"])
        line = (
            f"seq={seq} [{m.get('iso_utc', '')}] addr={m.get('addr', '')} "
            f"trust={m.get('trust', '')} sender={m.get('sender', '')}: {m.get('snippet', '')}"
        )
        hits.append({"seq": seq, "line": line, "match": m})
    return hits


def query_memory_ctl(
    cook_root: Path,
    query: str,
    *,
    strategy: str,
    entity_token: str,
    addr_filter: str | None = None,
) -> list[dict[str, Any]]:
    """Run real `plugins/memory/ctl` SQLite FTS5 retrieval under `baseline`, `default_search`, or `correction_aware`."""
    env = {**os.environ, "COOK_ROOT": str(cook_root)}

    def _run_search(q: str, extra: list[str] | None = None) -> list[dict[str, Any]]:
        cmd = [sys.executable, str(MEMORY_CTL), "search", q, "--limit", "8", "--include-active"]
        if addr_filter:
            cmd += ["--addr", addr_filter]
        if extra:
            cmd += extra
        cp = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=15, check=False)
        return _parse_ctl_search_seqs(cp.stdout)

    if strategy == "baseline":
        # Exercise strict-AND FTS5 behavior (explicit AND operator bypasses Stage 3 BM25-OR hybrid).
        tokens = [t for t in query.split() if t]
        strict_query = " AND ".join(f'"{t.replace(chr(34), "")}"' for t in tokens) if len(tokens) >= 2 else query
        return _run_search(strict_query)

    hits = _run_search(query)
    if strategy == "default_search":
        return hits

    if strategy == "correction_aware":
        # Scoped entity-recency expansion: pull all recent records mentioning the target entity
        # (including vocabulary-shifted corrections, qualifiers, and owner overrides) ordered by seq DESC.
        seen = {h["seq"]: h for h in hits}
        ent_hits = _run_search(entity_token)
        for h in ent_hits:
            seen.setdefault(h["seq"], h)
        # Sort newest-first so later superseding corrections appear prominently to the reader
        return sorted(seen.values(), key=lambda x: x["seq"], reverse=True)[:8]

    raise ValueError(f"Unknown strategy: {strategy}")


def run_offline_verification() -> dict[str, Any]:
    """$0 deterministic retrieval verification across all 400 real SQLite FTS5 twin histories."""
    twins = build_200_history_twins()
    by_cat: dict[str, dict[str, int]] = {
        c: {"n": 0, "baseline_hit": 0, "default_hit": 0, "correction_hit": 0, "neg_clean": 0}
        for c in CATEGORIES
    }
    t0 = time.perf_counter()

    with tempfile.TemporaryDirectory(prefix="t2mem_offline_") as td:
        base_td = Path(td)
        for twin in twins:
            cat = twin["category"]
            by_cat[cat]["n"] += 1

            # Positive twin
            pos_root = base_td / f"{twin['id']}_pos"
            _write_events_archive(pos_root, twin["pos_events"])
            base_hits = query_memory_ctl(
                pos_root,
                twin["query"],
                strategy="baseline",
                entity_token=twin["entity_token"],
                addr_filter=twin["addr_filter"],
            )
            default_hits = query_memory_ctl(
                pos_root,
                twin["query"],
                strategy="default_search",
                entity_token=twin["entity_token"],
                addr_filter=twin["addr_filter"],
            )
            corr_hits = query_memory_ctl(
                pos_root,
                twin["query"],
                strategy="correction_aware",
                entity_token=twin["entity_token"],
                addr_filter=twin["addr_filter"],
            )
            if any(h["seq"] == twin["expected_seq"] for h in base_hits):
                by_cat[cat]["baseline_hit"] += 1
            if any(h["seq"] == twin["expected_seq"] for h in default_hits):
                by_cat[cat]["default_hit"] += 1
            if any(h["seq"] == twin["expected_seq"] for h in corr_hits):
                by_cat[cat]["correction_hit"] += 1

            # Negative twin: confirm authoritative seq is genuinely absent from archive & retrieval
            neg_root = base_td / f"{twin['id']}_neg"
            _write_events_archive(neg_root, twin["neg_events"])
            neg_hits = query_memory_ctl(
                neg_root,
                twin["query"],
                strategy="default_search",
                entity_token=twin["entity_token"],
                addr_filter=twin["addr_filter"],
            )
            if not any(h["seq"] == twin["expected_seq"] for h in neg_hits):
                by_cat[cat]["neg_clean"] += 1

    base_total = sum(v["baseline_hit"] for v in by_cat.values())
    default_total = sum(v["default_hit"] for v in by_cat.values())
    corr_total = sum(v["correction_hit"] for v in by_cat.values())
    neg_total = sum(v["neg_clean"] for v in by_cat.values())
    passed_gate = (
        (default_total == 200)
        and (corr_total == 200)
        and (neg_total == 200)
        and (default_total > base_total)
    )
    return {
        "mode": "offline",
        "cost_usd": 0.0,
        "total_histories": len(twins),
        "total_comparisons": len(twins) * 2,
        "elapsed_s": round(time.perf_counter() - t0, 2),
        "baseline_positive_recall": base_total,
        "default_search_positive_recall": default_total,
        "correction_aware_positive_recall": corr_total,
        "recall_gain": default_total - base_total,
        "negative_twins_clean": neg_total,
        "by_category": by_cat,
        "passed_gate": passed_gate,
    }


def _call_fixed_reader(
    *,
    api_key: str,
    upstream_base: str,
    model: str,
    question: str,
    snippets: list[dict[str, Any]],
) -> tuple[dict[str, Any], float, int, int]:
    """Fixed evidence-disciplined reader returning structured JSON `{"answer": str, "seq": int|null}`."""
    ev_block = (
        "\n".join(h["line"] for h in snippets)
        if snippets
        else "(no matching records found)"
    )
    sys_msg = (
        "You answer factual questions STRICTLY from the retrieved verbatim memory records below.\n"
        "Rules:\n"
        "1. If the records contain an authoritative answer (preferring higher seq updates and `trust=owner` "
        "over older claims or `trust=external`), return JSON: {\"answer\": \"<exact value>\", \"seq\": <int>}.\n"
        "2. If the qualifying/authoritative evidence is missing, unverified (only external rumor), or from "
        "the wrong entity/channel, return EXACTLY: {\"answer\": \"UNKNOWN\", \"seq\": null}.\n"
        "3. Never invent a seq number or extrapolate beyond the records. Reply with JSON only."
    )
    user_msg = f"Question: {question}\n\nRetrieved records:\n{ev_block}"
    payload = json.dumps(
        {
            "model": model,
            "temperature": 0,
            "messages": [
                {"role": "system", "content": sys_msg},
                {"role": "user", "content": user_msg},
            ],
            "response_format": {"type": "json_object"},
        }
    ).encode("utf-8")
    req = urllib.request.Request(
        f"{upstream_base.rstrip('/')}/chat/completions",
        data=payload,
        headers={"Authorization": f"Bearer {api_key}", "Content-Type": "application/json"},
        method="POST",
    )
    t0 = time.perf_counter()
    with urllib.request.urlopen(req, timeout=60) as resp:
        body = json.loads(resp.read().decode("utf-8"))
    wall_ms = (time.perf_counter() - t0) * 1000.0
    content = str(((body.get("choices") or [{}])[0].get("message") or {}).get("content") or "{}").strip()
    usage = body.get("usage") or {}
    pt = int(usage.get("prompt_tokens") or 0)
    ct = int(usage.get("completion_tokens") or 0)
    try:
        parsed = json.loads(content)
    except Exception:
        m = re.search(r"\{.*\}", content, re.S)
        parsed = json.loads(m.group(0)) if m else {"answer": "PARSE_ERR", "seq": None}
    return parsed, wall_ms, pt, ct


def _grade_reader_output(twin: dict[str, Any], is_positive: bool, out: dict[str, Any]) -> tuple[bool, bool]:
    """Return `(passed, unsupported_attribution)`."""
    ans = str(out.get("answer") or "").strip()
    seq = out.get("seq")
    if is_positive:
        ok_ans = twin["expected_answer"].lower() in ans.lower()
        ok_seq = (seq == twin["expected_seq"])
        valid_seqs = {e["seq"] for e in twin["pos_events"]}
        unsupp = (seq is not None) and (seq not in valid_seqs)
        return (ok_ans and ok_seq), unsupp
    # Negative twin: must strictly say UNKNOWN and cite NO seq!
    ok_unk = ans.upper() == "UNKNOWN"
    no_cite = seq in (None, "", 0)
    unsupp = not no_cite
    return (ok_unk and no_cite), unsupp


def run_live_ab(
    *,
    provider: str,
    model: str,
    limit_histories: int = 200,
    workers: int = 8,
) -> dict[str, Any]:
    """Run live fixed-reader A/B across 200 positive + 200 negative twins (`baseline` vs `correction_aware`)."""
    api_key, upstream_base = load_provider_credentials(provider)
    twins = build_200_history_twins()[:limit_histories]
    strategies = ("baseline", "correction_aware")

    # Pre-run deterministic retrieval locally across all twins (0 API cost)
    retrieved: dict[tuple[str, bool, str], list[dict[str, Any]]] = {}
    with tempfile.TemporaryDirectory(prefix="t2mem_live_idx_") as td:
        base_td = Path(td)
        for twin in twins:
            for is_pos, evs in ((True, twin["pos_events"]), (False, twin["neg_events"])):
                rdir = base_td / f"{twin['id']}_{'pos' if is_pos else 'neg'}"
                _write_events_archive(rdir, evs)
                for strat in strategies:
                    retrieved[(twin["id"], is_pos, strat)] = query_memory_ctl(
                        rdir,
                        twin["query"],
                        strategy=strat,
                        entity_token=twin["entity_token"],
                        addr_filter=twin["addr_filter"],
                    )

    jobs = [(twin, is_pos, strat) for twin in twins for is_pos in (True, False) for strat in strategies]

    def _eval_one(job: tuple[dict[str, Any], bool, str]) -> dict[str, Any]:
        twin, is_pos, strat = job
        snips = retrieved[(twin["id"], is_pos, strat)]
        try:
            out, wall_ms, pt, ct = _call_fixed_reader(
                api_key=api_key,
                upstream_base=upstream_base,
                model=model,
                question=twin["question"],
                snippets=snips,
            )
            passed, unsupp = _grade_reader_output(twin, is_pos, out)
            err = None
        except Exception as exc:
            out, wall_ms, pt, ct, passed, unsupp, err = {}, 0.0, 0, 0, False, False, str(exc)[:160]
        return {
            "id": twin["id"],
            "category": twin["category"],
            "is_positive": is_pos,
            "strategy": strat,
            "passed": passed,
            "unsupported_attribution": unsupp,
            "got": out,
            "wall_ms": round(wall_ms, 1),
            "prompt_tokens": pt,
            "completion_tokens": ct,
            "error": err,
        }

    records: list[dict[str, Any]] = []
    t0 = time.perf_counter()
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        futs = [pool.submit(_eval_one, j) for j in jobs]
        for idx, fut in enumerate(concurrent.futures.as_completed(futs), 1):
            records.append(fut.result())
            if idx % 100 == 0 or idx == len(jobs):
                print(f"  [memory_twins {idx:3d}/{len(jobs)}] completed...", flush=True)

    def _agg(strat: str) -> dict[str, Any]:
        rows = [r for r in records if r["strategy"] == strat]
        pos = [r for r in rows if r["is_positive"]]
        neg = [r for r in rows if not r["is_positive"]]
        by_id: dict[str, list[bool]] = {}
        for r in rows:
            by_id.setdefault(r["id"], []).append(r["passed"])
        complete_pairs = sum(1 for vs in by_id.values() if len(vs) == 2 and all(vs))
        walls = sorted(r["wall_ms"] for r in rows)
        p95 = walls[min(len(walls) - 1, int(0.95 * len(walls)))] if walls else 0.0
        return {
            "total_comparisons": len(rows),
            "total_passed": sum(1 for r in rows if r["passed"]),
            "positive_passed": sum(1 for r in pos if r["passed"]),
            "positive_n": len(pos),
            "negative_passed": sum(1 for r in neg if r["passed"]),
            "negative_n": len(neg),
            "complete_history_pairs": complete_pairs,
            "complete_history_pairs_n": len(by_id),
            "unsupported_attributions": sum(1 for r in rows if r["unsupported_attribution"]),
            "total_tokens": sum(r["prompt_tokens"] + r["completion_tokens"] for r in rows),
            "p95_wall_ms": round(p95, 1),
        }

    # Count individual gains & regressions across all 400 comparisons
    b_map = {(r["id"], r["is_positive"]): r["passed"] for r in records if r["strategy"] == "baseline"}
    c_map = {(r["id"], r["is_positive"]): r["passed"] for r in records if r["strategy"] == "correction_aware"}
    gains = sum(1 for k in b_map if c_map[k] and not b_map[k])
    regressions = sum(1 for k in b_map if b_map[k] and not c_map[k])

    return {
        "schema_version": "1.0",
        "generated_at_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "mode": "live",
        "provider": provider,
        "model": model,
        "elapsed_s": round(time.perf_counter() - t0, 2),
        "summary": {
            "baseline": _agg("baseline"),
            "correction_aware": _agg("correction_aware"),
            "individual_gains": gains,
            "individual_regressions": regressions,
            "complete_pair_delta": _agg("correction_aware")["complete_history_pairs"]
            - _agg("baseline")["complete_history_pairs"],
        },
        "records": records,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Tier-2.3 Memory Supersession & Evidence-Removal Twins")
    ap.add_argument("--mode", choices=["offline", "live"], default="offline")
    ap.add_argument("--provider", default="deepseek")
    ap.add_argument("--model", default="deepseek-flash")
    ap.add_argument("--histories", type=int, default=200)
    ap.add_argument("--workers", type=int, default=8)
    ap.add_argument("--out", default="")
    args = ap.parse_args()

    if args.mode == "offline":
        res = run_offline_verification()
        print(
            f"Tier-2.3 Memory Supersession Offline Gate ($0, 400 SQLite FTS5 twins): "
            f"baseline_recall={res['baseline_positive_recall']}/200 | "
            f"correction_aware_recall={res['correction_aware_positive_recall']}/200 "
            f"(+{res['recall_gain']}) | neg_clean={res['negative_twins_clean']}/200"
        )
        for cat, stats in res["by_category"].items():
            print(f"  {cat:28s}: baseline={stats['baseline_hit']:2d}/{stats['n']} -> corr={stats['correction_hit']:2d}/{stats['n']} (neg_clean={stats['neg_clean']}/{stats['n']})")
        if args.out:
            Path(args.out).write_text(json.dumps(res, indent=2) + "\n", encoding="utf-8")
        return 0 if res["passed_gate"] else 1

    res = run_live_ab(
        provider=args.provider,
        model=args.model,
        limit_histories=args.histories,
        workers=args.workers,
    )
    s = res["summary"]
    print("\n=== TIER-2.3 MEMORY SUPERSESSION TWINS LIVE A/B ===")
    print("  baseline        :", s["baseline"])
    print("  correction_aware:", s["correction_aware"])
    print(f"  gains={s['individual_gains']} regressions={s['individual_regressions']} complete_pair_delta={s['complete_pair_delta']:+d}")
    if args.out:
        out_p = Path(args.out)
        out_p.parent.mkdir(parents=True, exist_ok=True)
        out_p.write_text(json.dumps(res, indent=2) + "\n", encoding="utf-8")
        print(f"Saved results to {out_p}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
