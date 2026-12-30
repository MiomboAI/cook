#!/usr/bin/env python3
"""Generate clean, high-readability, Miombo-branded Cook benchmark plates (3200x1800, 16:9).

Follows FreeHand's ultra-clean 3-panel bar-chart density while honoring Miombo's
Brand Bible (Daylight Rag Paper #FAF8F4, Nocturnal Canopy #0E1C1D, Cook Green
#007549 / #2FD192 highlight, quiet mineral peer bars, readable Hanken Grotesk
+ Newsreader typography, explicit axis baselines, zero fine-print clutter).

Outputs both Light and Dark PNGs (3200x1800) to:
  - /root/projects/agent/charts/cook-{work,memory,runtime}-{light,dark}.png
  - /root/projects/miombo/website/charts/cook-{work,memory,runtime}-{light,dark}.png
"""
from __future__ import annotations

import glob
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
OUT_DIRS = [
    Path("/root/projects/agent/charts"),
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

PLATES = [
    {
        "slug": "cook-work",
        "top_right": "<strong>Six persistent agents</strong> across 11–12 fixed models &amp; official vendor CLIs.",
        "panels": [
            {
                "title": "Best overall",
                "sub": "3-suite macro, % solved (11 models)",
                "y_min": 50.0,
                "y_max": 98.0,
                "axis_label": "50%",
                "bars": [
                    {"name": "Cook", "val": 90.2, "disp": "90.2%", "cook": True},
                    {"name": "FreeHand", "val": 84.2, "disp": "84.2%"},
                    {"name": "Hermes", "val": 83.8, "disp": "83.8%"},
                    {"name": "OpenCode", "val": 83.7, "disp": "83.7%"},
                    {"name": "OpenClaw", "val": 80.7, "disp": "80.7%"},
                    {"name": "Pi", "val": 77.0, "disp": "77.0%"},
                ],
            },
            {
                "title": "Terminal-Bench 2.0",
                "sub": "12-model average, % solved (1,152 runs)",
                "y_min": 50.0,
                "y_max": 98.0,
                "axis_label": "50%",
                "bars": [
                    {"name": "Cook", "val": 88.5, "disp": "88.5%", "cook": True},
                    {"name": "Hermes", "val": 79.7, "disp": "79.7%"},
                    {"name": "OpenClaw", "val": 78.6, "disp": "78.6%"},
                    {"name": "Pi", "val": 78.1, "disp": "78.1%"},
                    {"name": "OpenCode", "val": 77.1, "disp": "77.1%"},
                    {"name": "FreeHand", "val": 68.8, "disp": "68.8%"},
                ],
            },
            {
                "title": "vs Official CLIs",
                "sub": "7 paired models &amp; full 89-task TB2",
                "y_min": 50.0,
                "y_max": 98.0,
                "axis_label": "50%",
                "bars": [
                    {"name": "Cook", "sub": "7 models", "val": 86.6, "disp": "86.6%", "cook": True},
                    {"name": "1st-Party", "sub": "Vendor CLIs", "val": 77.7, "disp": "77.7%"},
                    {"name": "Cook", "sub": "Full TB2-89", "val": 82.0, "disp": "82.0%", "cook": True},
                    {"name": "FreeHand", "sub": "Full TB2-89", "val": 68.5, "disp": "68.5%"},
                ],
            },
        ],
        "footer": [
            ("Terminal-Bench 2.0", "12 models × 6 agents · Cook #1 at 88.5% (+8.8 pp)"),
            ("CRUST-18 & Compile-15", "11 models × 6 agents · 198/198 cells verified"),
            ("Official 1st-Party CLIs", "Claude Code, Codex, Kimi & Antigravity · 3W–4T–0L"),
            ("FreeHand 5-Suite (DS Flash)", "TB4 (40.7% #1), ALE-71 (61.6% #1) &amp; AB 1.5 (96.7% #1 tie)"),
        ],
    },
    {
        "slug": "cook-memory",
        "top_right": "<strong>Blinded memory &amp; dreaming</strong> on DeepSeek Flash · Cook v0.6.2 · $0 ingest tokens.",
        "panels": [
            {
                "title": "BEAM 10M score",
                "sub": "10M-token archive, rubric % (higher wins)",
                "y_min": 35.0,
                "y_max": 78.0,
                "axis_label": "35%",
                "bars": [
                    {"name": "Cook", "val": 70.0, "disp": "70.0%", "cook": True},
                    {"name": "Pi", "val": 67.1, "disp": "67.1%"},
                    {"name": "Hermes", "val": 64.8, "disp": "64.8%"},
                    {"name": "OpenClaw", "val": 60.5, "disp": "60.5%"},
                    {"name": "OpenCode", "val": 59.1, "disp": "59.1%"},
                    {"name": "FreeHand", "val": 52.2, "disp": "52.2%"},
                ],
            },
            {
                "title": "MemoryAgentBench",
                "sub": "361 Qs, blinded 6-agent accuracy % (higher wins)",
                "y_min": 80.0,
                "y_max": 96.0,
                "axis_label": "80%",
                "bars": [
                    {"name": "Cook", "val": 93.4, "disp": "93.4%", "cook": True},
                    {"name": "Hermes", "val": 90.3, "disp": "90.3%"},
                    {"name": "OpenClaw", "val": 88.9, "disp": "88.9%"},
                    {"name": "Pi", "val": 88.1, "disp": "88.1%"},
                    {"name": "FreeHand", "val": 87.0, "disp": "87.0%"},
                    {"name": "OpenCode", "val": 85.6, "disp": "85.6%"},
                ],
            },
            {
                "title": "Dreaming 5.2×",
                "sub": "FrontierMemory v1.2, strict pass % (3-gen avg)",
                "y_min": 0.0,
                "y_max": 80.0,
                "axis_label": "0%",
                "bars": [
                    {"name": "Cook Dream", "sub": "DeepSeek Flash", "val": 68.9, "disp": "68.9%", "cook": True},
                    {"name": "No Memory", "sub": "DeepSeek Flash", "val": 13.3, "disp": "13.3%"},
                    {"name": "Cook Dream", "sub": "Kimi K3.1", "val": 24.4, "disp": "24.4%", "cook": True},
                    {"name": "No Memory", "sub": "Kimi K3.1", "val": 6.7, "disp": "6.7%"},
                ],
            },
        ],
        "footer": [
            ("BEAM 10M Tokens", "Cook #1 at 70.0% (+17.8 pp vs FreeHand) &amp; fastest (19.6s)"),
            ("MemoryAgentBench 361", "6/6 blinded · Cook #1 at 93.4% (+6.4 pp) &amp; fastest (4.3s)"),
            ("LongMemEval Sub100", "6/6 blinded · Cook #1 at 96.0% · 4-suite mean 85.7% (#1)"),
            ("FrontierMemory v1.2", "800 trajectories → markdown dream · 5.2× control (68.9%)"),
        ],
    },
    {
        "slug": "cook-runtime",
        "top_right": "<strong>Direct CLI container overhead</strong> · 10 nonce-verified trials · Lower is better.",
        "panels": [
            {
                "title": "Lowest memory",
                "sub": "Peak process-tree RAM, MiB (lower wins)",
                "y_min": 0.0,
                "y_max": 1760.0,
                "axis_label": "0",
                "min_bar_pct": 1.3,
                "bars": [
                    {"name": "Cook", "val": 3.83, "disp": "3.8", "cook": True, "pct_override": 1.3},
                    {"name": "FreeHand", "val": 36.7, "disp": "36.7", "pct_override": 2.9},
                    {"name": "Pi", "val": 131.0, "disp": "131"},
                    {"name": "Hermes", "val": 316.0, "disp": "316"},
                    {"name": "OpenCode", "val": 657.0, "disp": "657"},
                    {"name": "OpenClaw", "val": 1526.0, "disp": "1,526"},
                ],
            },
            {
                "title": "Fastest 5-step loop",
                "sub": "5 verified shell steps, seconds (lower wins)",
                "y_min": 0.0,
                "y_max": 19.0,
                "axis_label": "0s",
                "min_bar_pct": 1.3,
                "bars": [
                    {"name": "Cook", "val": 0.06, "disp": "0.06s", "cook": True, "pct_override": 1.3},
                    {"name": "FreeHand", "val": 0.346, "disp": "0.35s", "pct_override": 2.8},
                    {"name": "Pi", "val": 0.705, "disp": "0.71s", "pct_override": 4.4},
                    {"name": "OpenCode", "val": 4.36, "disp": "4.36s"},
                    {"name": "Hermes", "val": 8.17, "disp": "8.17s"},
                    {"name": "OpenClaw", "val": 16.52, "disp": "16.5s"},
                ],
            },
            {
                "title": "Fastest cold start",
                "sub": "1-turn ping latency, seconds (lower wins)",
                "y_min": 0.0,
                "y_max": 18.6,
                "axis_label": "0s",
                "min_bar_pct": 1.3,
                "bars": [
                    {"name": "Cook", "val": 0.024, "disp": "0.02s", "cook": True, "pct_override": 1.3},
                    {"name": "FreeHand", "val": 0.196, "disp": "0.20s", "pct_override": 2.7},
                    {"name": "Pi", "val": 0.516, "disp": "0.52s", "pct_override": 4.1},
                    {"name": "OpenCode", "val": 3.20, "disp": "3.20s"},
                    {"name": "Hermes", "val": 7.03, "disp": "7.03s"},
                    {"name": "OpenClaw", "val": 16.19, "disp": "16.2s"},
                ],
            },
        ],
        "footer": [
            ("3.16 MiB Rust Binary", "Static musl · zero Node/Python runtime in core"),
            ("3.83 MiB Tree RAM", "9.6× lighter than FreeHand · 398× vs OpenClaw"),
            ("60 ms 5-Step Loop", "5.8× faster than FreeHand · 275× vs OpenClaw"),
            ("Ubuntu 22.04 Container", "0 ms local SSE mock · 10/10 nonce-verified trials"),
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


def render_html(plate: dict, theme_name: str) -> str:
    th = THEMES[theme_name]
    panels_html = []
    for pan in plate["panels"]:
        y_min = pan["y_min"]
        y_max = pan["y_max"]
        min_bar_pct = pan.get("min_bar_pct", 6.0)
        bars_html = []
        n_bars = len(pan["bars"])
        for b in pan["bars"]:
            pct = b.get("pct_override")
            if pct is None:
                pct = ((b["val"] - y_min) / (y_max - y_min)) * 100.0
                pct = max(min_bar_pct, min(92.0, pct))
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
    font-size: 33px;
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
    font-size: 74px;
    font-weight: 700;
    letter-spacing: -0.032em;
    line-height: 1.04;
    color: {th["ink"]};
  }}
  .panel-sub {{
    margin-top: 18px;
    font-size: 30px;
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
    left: -68px;
    bottom: 84px;
    font-family: "IBM Plex Mono", monospace;
    font-size: 24px;
    color: {th["baseline_ink"]};
    text-align: right;
    width: 56px;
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
    font-size: 31px;
    font-weight: 700;
    color: {th["ink"]};
    letter-spacing: -0.015em;
  }}
  .foot-sub {{
    margin-top: 8px;
    font-size: 24px;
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
    for d in OUT_DIRS:
        d.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="cook-charts-") as td:
        tdir = Path(td)
        for plate in PLATES:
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
