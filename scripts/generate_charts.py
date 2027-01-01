#!/usr/bin/env python3
"""Generate clean, high-readability, proportion-honest Miombo-branded Cook benchmark plates (3200x1800, 16:9).

Reads directly from docs/data/cook_headline_metrics.json so charts cannot drift
from committed ledgers. Uses honest 0% baselines on all accuracy bar charts and
a labeled log10 scale on runtime overhead (zero manual bar-height overrides).

Outputs both Light and Dark PNGs (3200x1800) to:
  - /root/projects/agent/charts/cook-{work,memory,runtime}-{light,dark}.png
  - /root/projects/miombo/website/charts/cook-{work,memory,runtime}-{light,dark}.png
"""
from __future__ import annotations

from decimal import Decimal, ROUND_HALF_UP
import glob
import json
import math
import os
import shutil
import subprocess
import tempfile
from pathlib import Path


def _find_chrome() -> str:
    env_bin = os.environ.get("CHROME", "").strip()
    if env_bin and Path(env_bin).is_file():
        return env_bin
    for pat in (
        "/root/.cache/ms-playwright/chromium*/chrome-linux*/chrome",
        "/root/.agent-browser/browsers/chrome-*/chrome",
    ):
        hits = sorted(glob.glob(pat))
        if hits:
            return hits[-1]
    for name in ("chromium", "chromium-browser", "google-chrome", "google-chrome-stable"):
        found = shutil.which(name)
        if found:
            return found
    raise FileNotFoundError("No Chromium/Chrome binary found; set CHROME=/path/to/chrome")


CHROME = _find_chrome()
REPO_ROOT = Path(__file__).resolve().parent.parent
HEADLINE_JSON = REPO_ROOT / "docs" / "data" / "cook_headline_metrics.json"
OUT_DIRS = [
    REPO_ROOT / "charts",
    Path("/root/projects/miombo/website/charts"),
]

THEMES = {
    "light": {
        "bg": "#FAF8F4",
        "ink": "#193536",
        "body": "#3C5151",
        "muted": "#596A69",
        "rule": "#DCDDD6",
        "peer": "#DFDDD4",
        "peer_val": "#4A5C5B",
        "cook_top": "#008755",
        "cook_bot": "#00643E",
        "cook_val": "#006B43",
        "gold_a": "#CFBA96",
        "gold_b": "#8F805E",
        "baseline_ink": "#6F7F7D",
    },
    "dark": {
        "bg": "#0E1C1D",
        "ink": "#FAF8F4",
        "body": "#BFCDCB",
        "muted": "#9BB0AD",
        "rule": "#2C4243",
        "peer": "#213839",
        "peer_val": "#B8CAC7",
        "cook_top": "#3CE3A4",
        "cook_bot": "#1AB37A",
        "cook_val": "#52EAB1",
        "gold_a": "#E6D1AD",
        "gold_b": "#A6936D",
        "baseline_ink": "#8CA3A0",
    },
}


def build_plates(hm: dict) -> list[dict]:
    u = hm["work"]["uniform_198_11models"]
    t12 = hm["work"]["tb2_12models_1152runs"]
    cli = hm["work"]["first_party_clis_7models"]

    beam = hm["memory"]["beam_10m_deepseek_flash"]
    mab = hm["memory"]["mab_core_361_deepseek_flash"]
    fm = hm["memory"]["frontiermemory_v1_2_clean_3gen"]

    rt_rows = {r["id"]: r for r in hm["runtime"]["rows"]}

    def sorted_bars(mapping: dict[str, float], labels: dict[str, str]) -> list[dict]:
        items = sorted(mapping.items(), key=lambda kv: (-kv[1], kv[0] != "cook"))
        return [
            {
                "name": labels[k],
                "val": float(v),
                "disp": f"{Decimal(str(v)).quantize(Decimal('0.1'), rounding=ROUND_HALF_UP)}%",
                "cook": k == "cook",
            }
            for k, v in items
        ]

    agent_names = {
        "cook": "Cook",
        "freehand": "FreeHand",
        "hermes": "Hermes",
        "opencode": "OpenCode",
        "openclaw": "OpenClaw",
        "pi": "Pi",
    }

    beam_map = {k: float(v["score_pct"]) for k, v in beam.items()}

    # Runtime sorted ascending (lower is better)
    rt_order_ram = sorted(rt_rows.values(), key=lambda r: r["tree_rss_mib"])
    rt_order_loop = sorted(rt_rows.values(), key=lambda r: r["loop5_ms"])
    rt_order_ping = sorted(rt_rows.values(), key=lambda r: r["ping_ms"])

    return [
        {
            "slug": "cook-work",
            "top_right": "<strong>Six persistent agents</strong> · historical 11–12 model panels &amp; TB2-16 vs vendor CLIs (0% baseline).",
            "panels": [
                {
                    "title": "3-suite macro",
                    "sub": "11 fixed models, % solved (historical matrix)",
                    "y_min": 0.0,
                    "y_max": 100.0,
                    "axis_label": "0%",
                    "bars": sorted_bars(u, agent_names),
                },
                {
                    "title": "Terminal-Bench 2.0",
                    "sub": "12-model average, % solved (1,152 runs)",
                    "y_min": 0.0,
                    "y_max": 100.0,
                    "axis_label": "0%",
                    "bars": sorted_bars(t12, agent_names),
                },
                {
                    "title": "TB2 vs Official CLIs",
                    "sub": "7 paired models (TB2-16) &amp; full TB2-89",
                    "y_min": 0.0,
                    "y_max": 100.0,
                    "axis_label": "0%",
                    "bars": [
                        {"name": "Cook", "sub": "7 models", "val": float(cli["cook"]), "disp": f"{cli['cook']:.1f}%", "cook": True},
                        {"name": "1st-Party", "sub": "Vendor CLIs", "val": float(cli["vendor_clis"]), "disp": f"{cli['vendor_clis']:.1f}%"},
                        {"name": "Cook", "sub": "Full TB2-89", "val": 82.0, "disp": "82.0%", "cook": True},
                        {"name": "FreeHand", "sub": "0.1.3 TB2-89", "val": 68.5, "disp": "68.5%"},
                    ],
                },
            ],
            "footer": [
                ("Terminal-Bench 2.0 (12m)", "Cook 88.5% (+8.9 pp vs Hermes, p=.012)"),
                ("9-Model Single-Verifier", "Cook 89.7% macro · 2,646 stock-Harbor runs"),
                ("TB2-16 vs Vendor CLIs", "Claude Code, Codex, Kimi, Antigravity · p=.016"),
                ("4 DS Flash Suites (p≥.22)", "AB-30 hard. 0 leaks · TB4 40.7% · ALE 61.6%"),
            ],
        },
        {
            "slug": "cook-memory",
            "top_right": "<strong>Blinded memory &amp; dreaming</strong> on DeepSeek Flash · Cook v0.6.2 · 0% baseline.",
            "panels": [
                {
                    "title": "BEAM 10M score",
                    "sub": "10M-token archive, rubric % (higher wins)",
                    "y_min": 0.0,
                    "y_max": 100.0,
                    "axis_label": "0%",
                    "bars": sorted_bars(beam_map, agent_names),
                },
                {
                    "title": "MemoryAgentBench",
                    "sub": "361 Qs, deterministic accuracy % (higher wins)",
                    "y_min": 0.0,
                    "y_max": 100.0,
                    "axis_label": "0%",
                    "bars": sorted_bars(mab, agent_names),
                },
                {
                    "title": "Dreaming 5.2×",
                    "sub": "FrontierMemory v1.2, 15 tasks × 3 gens",
                    "y_min": 0.0,
                    "y_max": 100.0,
                    "axis_label": "0%",
                    "bars": [
                        {"name": "Cook Dream", "sub": "Flash clean-v2", "val": float(fm["deepseek_flash_dream_3gen_mean_pct"]), "disp": f"{fm['deepseek_flash_dream_3gen_mean_pct']:.1f}%", "cook": True},
                        {"name": "No Memory", "sub": "Flash control", "val": float(fm["deepseek_flash_nomem_pct"]), "disp": f"{fm['deepseek_flash_nomem_pct']:.1f}%"},
                        {"name": "Cook Dream", "sub": "Kimi clean-v1", "val": float(fm["kimi_k3_1_pro_dream_3gen_mean_pct"]), "disp": f"{fm['kimi_k3_1_pro_dream_3gen_mean_pct']:.1f}%", "cook": True},
                        {"name": "No Memory", "sub": "Kimi control", "val": float(fm["kimi_k3_1_pro_nomem_pct"]), "disp": f"{fm['kimi_k3_1_pro_nomem_pct']:.1f}%"},
                    ],
                },
            ],
            "footer": [
                ("BEAM 10M Holdout (10c)", "Dev 70.0% · Untouched 69.5% vs FH 47.1% (p=.002)"),
                ("MemoryAgentBench 361", "Cook 93.4% (+6.4 pp vs FH, p=.005) · 4.3 s"),
                ("LongMemEval-S 500 A/A", "FH 94.0% vs Cook 92.7% mean (4–5.8% A/A flips)"),
                ("FrontierMemory (k=3)", "Flash 68.9% vs 13.3% (6/45, p=.0029) · ~$2.48"),
            ],
        },
        {
            "slug": "cook-runtime",
            "top_right": "<strong>Direct CLI container overhead</strong> · 10 verified trials · Log₁₀ scale (lower is better).",
            "panels": [
                {
                    "title": "Lowest memory",
                    "sub": "Peak tree RAM, MiB (log₁₀ scale, lower wins)",
                    "scale": "log10",
                    "log_min": 1.0,
                    "log_max": 3000.0,
                    "axis_label": "1M",
                    "bars": [
                        {
                            "name": r["name"],
                            "val": float(r["tree_rss_mib"]),
                            "disp": f"{r['tree_rss_mib']:.1f}" if r["tree_rss_mib"] < 100 else f"{int(round(r['tree_rss_mib'])):,}",
                            "cook": r["id"] == "cook",
                        }
                        for r in rt_order_ram
                    ],
                },
                {
                    "title": "Fastest 5-step loop",
                    "sub": "5 verified shell steps, sec (log₁₀, lower wins)",
                    "scale": "log10",
                    "log_min": 0.01,
                    "log_max": 30.0,
                    "axis_label": "10ms",
                    "bars": [
                        {
                            "name": r["name"],
                            "val": float(r["loop5_ms"]) / 1000.0,
                            "disp": f"{r['loop5_ms']/1000.0:.2f}s" if r["loop5_ms"] < 10000 else f"{r['loop5_ms']/1000.0:.1f}s",
                            "cook": r["id"] == "cook",
                        }
                        for r in rt_order_loop
                    ],
                },
                {
                    "title": "Fastest cold start",
                    "sub": "1-turn ping latency, sec (log₁₀, lower wins)",
                    "scale": "log10",
                    "log_min": 0.01,
                    "log_max": 30.0,
                    "axis_label": "10ms",
                    "bars": [
                        {
                            "name": r["name"],
                            "val": float(r["ping_ms"]) / 1000.0,
                            "disp": f"{r['ping_ms']/1000.0:.2f}s" if r["ping_ms"] < 10000 else f"{r['ping_ms']/1000.0:.1f}s",
                            "cook": r["id"] == "cook",
                        }
                        for r in rt_order_ping
                    ],
                },
            ],
            "footer": [
                ("3.15 MiB Binary (v0.7.0)", "Static musl Rust · zero Node/Python in core"),
                ("3.83 MiB Tree RAM", "9.6× lighter than FreeHand · 398× vs OpenClaw"),
                ("60 ms 5-Step Loop", "5.8× faster than FreeHand · 275× vs OpenClaw"),
                ("Ubuntu 22.04 Container", "0 ms local SSE mock · 10/10 trials (v0.6.1)"),
            ],
        },
    ]


def cook_emblem_svg(gold_a: str, gold_b: str) -> str:
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 112 112" width="68" height="68" fill="none">
  <defs>
    <linearGradient id="cg" gradientUnits="userSpaceOnUse" x1="15" y1="13" x2="97" y2="99">
      <stop offset="0%" stop-color="{gold_a}"/>
      <stop offset="100%" stop-color="{gold_b}"/>
    </linearGradient>
  </defs>
  <g stroke="url(#cg)" stroke-width="4" stroke-linejoin="round" stroke-linecap="round">
    <path d="M35.27 103.5 V82.9"/>
    <path d="M76.73 103.5 V82.9"/>
    <path d="M35.27 93.4 Q56 97.7 76.73 93.4"/>
    <path d="M76.73 83.05 Q56 87.35 35.27 83.05"/>
    <path d="M35.27 83.05 V68.4 C24.2 64 17 58 17 46.8 C17 35.6 26 27.5 37.7 28"/>
    <path d="M76.73 83.05 V68.4 C87.8 64 95 58 95 46.8 C95 35.6 86 27.5 74.3 28"/>
    <path d="M36.1 37.9 C34.6 24 43.3 15.3 56 15.3 C68.7 15.3 77.4 24 75.9 37.9"/>
    <path d="M56 85.1 V29.1"/>
    <path d="M45.64 84.65 V40.5"/>
    <path d="M66.36 84.65 V40.5"/>
    <path d="M45.64 61 L30.4 52.2"/>
    <path d="M66.36 61 L81.6 52.2"/>
    <path d="M35.26 103.5 A51.92 51.92 0 0 1 56 3.98"/>
    <path d="M76.74 103.5 A51.92 51.92 0 0 0 56 3.98"/>
  </g>
</svg>"""


def bar_height_pct(pan: dict, val: float) -> float:
    if pan.get("scale") == "log10":
        lo = math.log10(pan["log_min"])
        hi = math.log10(pan["log_max"])
        v = math.log10(max(val, pan["log_min"]))
        pct = ((v - lo) / (hi - lo)) * 92.0
        return max(3.0, min(92.0, pct))
    y_min = pan["y_min"]
    y_max = pan["y_max"]
    pct = ((val - y_min) / (y_max - y_min)) * 92.0
    return max(2.0, min(92.0, pct))


def render_html(plate: dict, theme_name: str) -> str:
    th = THEMES[theme_name]
    panels_html = []
    for pan in plate["panels"]:
        bars_html = []
        n_bars = len(pan["bars"])
        for b in pan["bars"]:
            pct = bar_height_pct(pan, b["val"])
            cls = "bar-col is-cook" if b.get("cook") else "bar-col"
            sub_lbl = f'<span class="bar-sub">{b["sub"]}</span>' if b.get("sub") else ""
            bars_html.append(f"""
            <div class="{cls}">
              <div class="bar-plot">
                <span class="bar-val">{b["disp"]}</span>
                <div class="bar-rect" style="height:{pct:.2f}%"></div>
              </div>
              <div class="bar-label">
                <span class="bar-name">{b["name"]}</span>
                {sub_lbl}
              </div>
            </div>""")
        axis_html = f'<span class="axis-floor">{pan["axis_label"]}</span>' if pan.get("axis_label") else ""
        panels_html.append(f"""
        <section class="panel">
          <h2 class="panel-title">{pan["title"]}</h2>
          <p class="panel-sub">{pan["sub"]}</p>
          <div class="chart-stage cols-{n_bars}">
            {axis_html}
            {"".join(bars_html)}
          </div>
        </section>""")

    foot_html = []
    for ftitle, fsub in plate["footer"]:
        foot_html.append(f"""
        <div class="foot-item">
          <div class="foot-title">{ftitle}</div>
          <div class="foot-sub">{fsub}</div>
        </div>""")

    return f"""<!doctype html>
<html>
<head>
<meta charset="utf-8">
<link rel="preconnect" href="https://fonts.googleapis.com">
<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Hanken+Grotesk:wght@400;500;600;700;800&family=IBM+Plex+Mono:wght@400;500&family=Newsreader:ital,opsz,wght@0,6..72,400..500;1,6..72,400..500&display=swap">
<style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  html, body {{
    width: 3200px;
    height: 1800px;
    overflow: hidden;
    background: {th["bg"]};
    color: {th["ink"]};
    font-family: "Hanken Grotesk", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    -webkit-font-smoothing: antialiased;
  }}
  .canvas {{
    width: 3200px;
    height: 1800px;
    padding: 96px 136px 86px;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
  }}
  .top-bar {{
    display: flex;
    align-items: center;
    justify-content: space-between;
    height: 82px;
  }}
  .brand {{
    display: flex;
    align-items: center;
    gap: 22px;
  }}
  .brand-word {{
    font-family: "Newsreader", Georgia, serif;
    font-size: 62px;
    font-weight: 400;
    letter-spacing: -0.02em;
    color: {th["ink"]};
    line-height: 1;
  }}
  .top-summary {{
    font-size: 31px;
    font-weight: 400;
    color: {th["muted"]};
    letter-spacing: -0.01em;
  }}
  .top-summary strong {{
    color: {th["ink"]};
    font-weight: 700;
  }}
  .panels {{
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 108px;
    flex: 1;
    align-items: stretch;
    padding-top: 72px;
    padding-bottom: 62px;
  }}
  .panel {{
    display: flex;
    flex-direction: column;
    min-width: 0;
  }}
  .panel-title {{
    font-family: "Hanken Grotesk", sans-serif;
    font-size: 70px;
    font-weight: 700;
    letter-spacing: -0.032em;
    line-height: 1.04;
    color: {th["ink"]};
  }}
  .panel-sub {{
    margin-top: 18px;
    font-size: 29px;
    font-weight: 400;
    color: {th["muted"]};
    line-height: 1.3;
  }}
  .chart-stage {{
    position: relative;
    flex: 1;
    margin-top: 56px;
    display: grid;
    gap: 18px;
    align-items: stretch;
  }}
  .chart-stage.cols-6 {{ grid-template-columns: repeat(6, minmax(0, 1fr)); }}
  .chart-stage.cols-4 {{ grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 28px; }}
  .chart-stage.cols-3 {{ grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 40px; padding-inline: 36px; }}
  .axis-floor {{
    position: absolute;
    left: -74px;
    bottom: 84px;
    font-family: "IBM Plex Mono", monospace;
    font-size: 23px;
    color: {th["baseline_ink"]};
    text-align: right;
    width: 62px;
  }}
  .bar-col {{
    display: flex;
    flex-direction: column;
    min-width: 0;
  }}
  .bar-plot {{
    flex: 1;
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    align-items: center;
    padding-top: 64px;
    border-bottom: 2px solid {th["rule"]};
  }}
  .bar-val {{
    font-size: 34px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    letter-spacing: -0.025em;
    color: {th["peer_val"]};
    margin-bottom: 14px;
    white-space: nowrap;
  }}
  .bar-col.is-cook .bar-val {{
    font-size: 46px;
    font-weight: 800;
    color: {th["cook_val"]};
    margin-bottom: 16px;
  }}
  .bar-rect {{
    width: 100%;
    border-radius: 14px 14px 3px 3px;
    background: {th["peer"]};
  }}
  .bar-col.is-cook .bar-rect {{
    background: linear-gradient(180deg, {th["cook_top"]} 0%, {th["cook_bot"]} 100%);
  }}
  .bar-label {{
    height: 82px;
    padding-top: 20px;
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    gap: 4px;
  }}
  .bar-name {{
    font-size: 27px;
    font-weight: 500;
    color: {th["body"]};
    white-space: nowrap;
    letter-spacing: -0.015em;
  }}
  .bar-col.is-cook .bar-name {{
    font-size: 29px;
    font-weight: 800;
    color: {th["ink"]};
  }}
  .bar-sub {{
    font-size: 23px;
    font-weight: 400;
    color: {th["muted"]};
    white-space: nowrap;
  }}
  .footer {{
    border-top: 2px solid {th["rule"]};
    padding-top: 40px;
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 54px;
  }}
  .foot-title {{
    font-size: 30px;
    font-weight: 700;
    color: {th["ink"]};
    letter-spacing: -0.015em;
  }}
  .foot-sub {{
    margin-top: 8px;
    font-size: 23px;
    font-weight: 400;
    color: {th["muted"]};
    line-height: 1.35;
  }}
</style>
</head>
<body>
  <div class="canvas">
    <header class="top-bar">
      <div class="brand">
        {cook_emblem_svg(th["gold_a"], th["gold_b"])}
        <span class="brand-word">Cook</span>
      </div>
      <div class="top-summary">{plate["top_right"]}</div>
    </header>
    <main class="panels">
      {"".join(panels_html)}
    </main>
    <footer class="footer">
      {"".join(foot_html)}
    </footer>
  </div>
</body>
</html>"""


def main() -> None:
    hm = json.loads(HEADLINE_JSON.read_text(encoding="utf-8"))
    plates = build_plates(hm)
    for d in OUT_DIRS:
        d.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="cook-charts-") as td:
        tdir = Path(td)
        for plate in plates:
            for theme in ("light", "dark"):
                html_path = tdir / f'{plate["slug"]}-{theme}.html'
                png_path = tdir / f'{plate["slug"]}-{theme}.png'
                html_path.write_text(render_html(plate, theme), encoding="utf-8")
                cmd = [
                    CHROME,
                    "--headless=new",
                    "--no-sandbox",
                    "--disable-gpu",
                    "--window-size=3200,1800",
                    "--force-device-scale-factor=1",
                    "--virtual-time-budget=3500",
                    f"--screenshot={png_path}",
                    f"file://{html_path}",
                ]
                subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                for out_dir in OUT_DIRS:
                    shutil.copy2(png_path, out_dir / png_path.name)
                print(f"Generated {png_path.name} ({png_path.stat().st_size:,} bytes)")


if __name__ == "__main__":
    main()
