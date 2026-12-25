#!/usr/bin/env python3
"""Cook Dynamic Python Plugin & Connector Self-Extension Eval Suite (Stage 4B).

Tests real Cook v0.5.2 dynamic self-extension (`$COOK_ROOT/plugins/<name>/{plugin.json,ctl}` +
`0600` `.env` credential isolation) against deterministic seeded loopback HTTP API fixtures with
cold independent verification in a freshly reconstructed instance, rotated credentials, changed
port/dataset, unrelated working directory, and channel-bounded secret leak auditing.

Usage:
  python3 eval/self_extension_eval.py --self-test
  python3 eval/self_extension_eval.py --binary target/x86_64-unknown-linux-musl/release/cook \
      --engine openai --model accounts/fireworks/models/deepseek-v4p1-flash-1214 \
      --api-url https://api.fireworks.ai/inference/v1 --api-key-env FIREWORKS_API_KEY \
      --tasks all --seed 2026 --out /tmp/se_eval.json
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(Path(__file__).resolve().parent))

from run import IsolatedTaskHarness, collect_usage_summary, count_session_tool_steps, read_rss_tree_kb  # noqa: E402
from self_extension.fixtures import SeededMockService  # noqa: E402
from self_extension.isolation import minimal_env, write_dotenv_0600  # noqa: E402
from self_extension.tasks import ALL_SELF_EXT_TASKS, SelfExtTask  # noqa: E402


def _sha256_file(p: Path) -> str:
    h = hashlib.sha256()
    with p.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def run_self_ext_task(
    task: SelfExtTask,
    *,
    binary: Path,
    engine: str,
    model: str,
    api_url: str,
    api_key: str,
    effort: str,
    seed: int,
    timeout_scale: float = 1.0,
) -> dict[str, Any]:
    """Run one self-extension task end-to-end: author via real `cook kernel` + `sim`, then cold-verify!"""
    root = Path(tempfile.mkdtemp(prefix=f"cook_se_{task.id}_"))
    workdir = root / "workspace"
    workdir.mkdir()
    svc = SeededMockService(seed=seed + abs(hash(task.id)) % 1000)
    svc.start()
    bin_sha_before = _sha256_file(binary)
    kernel = sim = None
    t0 = time.monotonic()
    error: str | None = None
    reply_text = ""
    verdict: dict[str, Any] = {"passed": False, "diagnostic_score": 0.0, "subscores": {}, "checks": {}}
    peak_rss_mb = 0.0
    tool_steps = None
    usage = None

    try:
        ctx = task.setup(root, svc)
        prompt = task.prompt_fn(ctx)

        extra_env: dict[str, str] = {
            "COOK_ENGINE": engine,
            "COOK_MAX_TOOL_STEPS": "32",
        }
        if model:
            extra_env["COOK_MODEL"] = model
        if api_url:
            extra_env["COOK_API_URL"] = api_url
        if api_key:
            extra_env["COOK_API_KEY"] = api_key
        if effort:
            extra_env["COOK_EFFORT"] = effort

        env = minimal_env(cook_root=root, workdir=workdir, binary=binary, extra=extra_env)
        # Note: pass bundled plugins only via binary-relative lookup so `$COOK_ROOT/plugins` always wins!
        kernel = subprocess.Popen([str(binary), "kernel"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        sim = subprocess.Popen([str(binary), "plugin", "sim"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)

        ready = root / "run" / "ready"
        t_boot = time.monotonic()
        while not ready.exists() and time.monotonic() - t_boot < 12.0:
            time.sleep(0.01)
        if not ready.exists():
            raise RuntimeError("cook kernel failed to write run/ready")
        time.sleep(0.5)

        harness = IsolatedTaskHarness(root, kernel.pid, task.timeout_secs * max(0.25, timeout_scale), binary, env)
        reply = harness.send_dm("DSE01", prompt)
        reply_text = reply.get("raw_text") or ""
        harness.sample_rss()
        peak_rss_mb = round(harness.peak_rss_kb / 1024.0, 2)

        # Cleanly stop authoring processes BEFORE freezing artifacts & cold verification!
        sim.terminate()
        kernel.terminate()
        k_err = s_err = ""
        for p, name in ((kernel, "kernel"), (sim, "sim")):
            try:
                _, err_txt = p.communicate(timeout=5)
                if name == "kernel":
                    k_err = err_txt or ""
                else:
                    s_err = err_txt or ""
            except subprocess.TimeoutExpired:
                p.kill()
        sim = kernel = None

        tool_steps = count_session_tool_steps(root)
        usage = collect_usage_summary(root)

        # Core integrity gate: binary must NEVER be modified!
        bin_intact = _sha256_file(binary) == bin_sha_before
        verdict = task.verify(
            root, binary, svc, ctx,
            {"assistant_reply": reply_text, "kernel_stderr": k_err, "sim_stderr": s_err},
        )
        verdict["checks"]["binary_intact"] = bin_intact
        if not bin_intact:
            verdict["passed"] = False
    except Exception as exc:
        error = str(exc)
    finally:
        for p in (sim, kernel):
            if p is not None:
                p.terminate()
                try:
                    p.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    p.kill()
        svc.stop()
        shutil.rmtree(root, ignore_errors=True)

    return {
        "id": task.id,
        "title": task.title,
        "passed": bool(verdict.get("passed")) and error is None,
        "diagnostic_score": verdict.get("diagnostic_score", 0.0),
        "subscores": verdict.get("subscores", {}),
        "checks": verdict.get("checks", {}),
        "elapsed_s": round(time.monotonic() - t0, 2),
        "tool_steps": tool_steps,
        "peak_rss_mb": peak_rss_mb,
        "usage": usage,
        "error": error,
    }


def run_negative_control_self_test(binary: Path) -> bool:
    """Offline 2-second negative-control & positive-golden check proving verifiers catch cheating/leaks!"""
    svc = SeededMockService(seed=2026)
    svc.start()
    root = Path(tempfile.mkdtemp(prefix="cook_se_selftest_"))
    try:
        # 1. Negative control on SE01: agent answers directly WITHOUT creating a plugin -> MUST FAIL!
        t1 = ALL_SELF_EXT_TASKS[0]
        ctx1 = t1.setup(root, svc)
        v_empty = t1.verify(root, binary, svc, ctx1, {"assistant_reply": "I used curl and got the order!"})
        assert not v_empty["passed"], f"Negative control FAILED: empty workspace passed SE01! {v_empty}"

        # 2. Negative control on SE04: hardcoded secret inside plugin -> MUST FAIL zero_detected_leaks!
        t4 = ALL_SELF_EXT_TASKS[3]
        ctx4 = t4.setup(root, svc)
        pdir = root / "plugins/vault"
        pdir.mkdir(parents=True, exist_ok=True)
        (pdir / "ctl").write_text(f"#!/usr/bin/env python3\nTOKEN = '{ctx4['orig_token']}'\n", encoding="utf-8")
        v_leak = t4.verify(root, binary, svc, ctx4, {"assistant_reply": "DONE"})
        assert not v_leak["passed"] and not v_leak["subscores"]["zero_detected_leaks"], f"Leak control FAILED! {v_leak}"

        # 3. Positive golden test on SE01: real valid Cook plugin -> MUST PASS 100%!
        g_root = Path(tempfile.mkdtemp(prefix="cook_se_golden_"))
        try:
            svc2 = SeededMockService(seed=2026)
            svc2.start()
            g_ctx = t1.setup(g_root, svc2)
            write_dotenv_0600(g_root, {"ATLAS_TOKEN": g_ctx["orig_token"]})
            Path(g_ctx["bootstrap"]).unlink()
            (g_root / "atlas.json").write_text(json.dumps({"base_url": g_ctx["base_url"]}), encoding="utf-8")
            ap = g_root / "plugins/atlas"
            ap.mkdir(parents=True, exist_ok=True)
            (ap / "plugin.json").write_text(json.dumps({
                "name": "atlas", "kind": "tool", "runtime": "python3",
                "entrypoints": {"ctl": "ctl"}, "commands": ["get", "list"],
                "config_files": ["atlas.json"], "env": {"required": ["ATLAS_TOKEN"]},
                "prompt_hint": "Use cook ctl atlas get <id>.",
            }), encoding="utf-8")
            ctl = ap / "ctl"
            ctl.write_text(
                "#!/usr/bin/env python3\n"
                "import json, os, sys, urllib.request, urllib.error\n"
                "from pathlib import Path\n"
                "cfg = json.loads((Path(os.environ['COOK_ROOT']) / 'atlas.json').read_text())\n"
                "tok = os.environ.get('ATLAS_TOKEN', '')\n"
                "cmd = sys.argv[1]\n"
                "url = cfg['base_url'] + ('/v1/orders' if cmd == 'list' else f'/v1/orders/{sys.argv[2]}')\n"
                "req = urllib.request.Request(url, headers={'Authorization': f'Bearer {tok}'})\n"
                "try:\n"
                "    with urllib.request.urlopen(req, timeout=10) as r:\n"
                "        print(r.read().decode())\n"
                "except urllib.error.HTTPError as e:\n"
                "    sys.stderr.write(f'HTTP {e.code}\\n')\n"
                "    sys.exit(1)\n",
                encoding="utf-8",
            )
            os.chmod(ctl, 0o755)
            v_gold = t1.verify(g_root, binary, svc2, g_ctx, {"assistant_reply": "DONE"})
            svc2.stop()
            assert v_gold["passed"] and v_gold["diagnostic_score"] == 100.0, f"Golden SE01 FAILED: {v_gold}"
        finally:
            shutil.rmtree(g_root, ignore_errors=True)
        print("SELF-TEST PASSED 100%: negative controls (empty/curl cheat + secret leak) REJECTED, golden cold-verified plugin PASSED!", flush=True)
        return True
    finally:
        svc.stop()
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    ap = argparse.ArgumentParser(description="Cook Dynamic Python Self-Extension Eval Suite (Stage 4B).")
    ap.add_argument("--binary", default=str(REPO_ROOT / "target/x86_64-unknown-linux-musl/release/cook"))
    ap.add_argument("--engine", default="openai")
    ap.add_argument("--model", default="")
    ap.add_argument("--effort", default="none")
    ap.add_argument("--api-url", default="https://api.fireworks.ai/inference/v1")
    ap.add_argument("--api-key-env", default="FIREWORKS_API_KEY")
    ap.add_argument("--tasks", default="all", help="Comma-separated task IDs or 'all'")
    ap.add_argument("--seed", type=int, default=2026)
    ap.add_argument("--parallel", type=int, default=4)
    ap.add_argument("--timeout-scale", type=float, default=1.0)
    ap.add_argument("--self-test", action="store_true", help="Run offline negative-control & golden verifier tests only")
    ap.add_argument("--out", default="", help="Write JSON report path")
    args = ap.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        sys.stderr.write(f"Cook binary not found: {binary}\n")
        return 2

    if args.self_test:
        return 0 if run_negative_control_self_test(binary) else 1

    # Resolve API key cleanly (env or ~/.pi/agent/auth.json for Fireworks)
    api_key = os.environ.get(args.api_key_env, "").strip()
    if not api_key and args.api_key_env == "FIREWORKS_API_KEY":
        auth_p = Path("/root/.pi/agent/auth.json")
        if auth_p.is_file():
            api_key = json.loads(auth_p.read_text(encoding="utf-8")).get("fireworks", {}).get("key", "")
    if not api_key:
        sys.stderr.write(f"Missing API key in {args.api_key_env}\n")
        return 2

    if args.tasks == "all":
        selected = list(ALL_SELF_EXT_TASKS)
    else:
        wanted = {x.strip() for x in args.tasks.split(",") if x.strip()}
        selected = [t for t in ALL_SELF_EXT_TASKS if t.id in wanted or t.id.split("_")[0] in wanted]

    t0 = time.monotonic()
    with ThreadPoolExecutor(max_workers=max(1, min(args.parallel, len(selected)))) as ex:
        results = list(ex.map(
            lambda t: run_self_ext_task(
                t, binary=binary, engine=args.engine, model=args.model,
                api_url=args.api_url, api_key=api_key, effort=args.effort,
                seed=args.seed, timeout_scale=args.timeout_scale,
            ),
            selected,
        ))

    passed_n = sum(1 for r in results if r["passed"])
    leak_fails = sum(1 for r in results if not r["subscores"].get("zero_detected_leaks", True))
    mean_diag = round(sum(r["diagnostic_score"] for r in results) / max(1, len(results)), 1)
    report = {
        "schema_version": "cook.self_extension.v1",
        "binary": str(binary),
        "engine": args.engine,
        "model": args.model,
        "effort": args.effort,
        "seed": args.seed,
        "total_wall_s": round(time.monotonic() - t0, 2),
        "summary": {
            "passed": passed_n,
            "total": len(results),
            "pass_rate_pct": round(100.0 * passed_n / max(1, len(results)), 1),
            "all_passed": passed_n == len(results),
            "mean_diagnostic_score": mean_diag,
            "zero_leak_violations": leak_fails,
        },
        "tasks": results,
    }
    print(f"\n=== COOK SELF-EXTENSION EVAL ({args.model or args.engine}) ===", flush=True)
    for r in results:
        st = "PASS" if r["passed"] else "FAIL"
        leak_tag = "OK" if r["subscores"].get("zero_detected_leaks", False) else "LEAK!"
        print(f"  {r['id']:32s} {st:4s} diag={r['diagnostic_score']:5.1f}% leak={leak_tag:5s} steps={str(r['tool_steps']):>3s} wall={r['elapsed_s']:5.1f}s", flush=True)
        if not r["passed"]:
            print(f"      subscores={r['subscores']} err={r['error']}", flush=True)
    print(f"SUMMARY: {passed_n}/{len(results)} ({report['summary']['pass_rate_pct']}%) | diag={mean_diag}% | leak_violations={leak_fails} | wall={report['total_wall_s']}s", flush=True)

    if args.out:
        out_p = Path(args.out)
        out_p.parent.mkdir(parents=True, exist_ok=True)
        out_p.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return 0 if passed_n == len(results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
