#!/usr/bin/env python3
"""Generate Cook's three museum-grade Miombo editorial benchmark graphics (Light + Dark SVG & 2x PNG).

Design system: Miombo Brand Identity Bible v2.3 ("The Open Measure"):
- Open Rag Paper (#FAF8F4) & Nocturnal Canopy (#0E1C1D) canvases — zero card boxes, zero rainbow gradients.
- Typography: Miombo Veld titles (with one italic Copper hinge word), Hanken Grotesk labels,
  IBM Plex Mono tabular figures.
- Winner treatment: Verdigris (#08634E / #88DEBC) 3px leading edge, subtle wash (#E3F0E9 / #173B35),
  and visible BEST label — awarded honestly to competitors and shared ties alike.
- Canvas: 1600 x 900 logical px rendered at 2x DPI (3200 x 1800) to crisp PNG + standalone SVG.
"""

from __future__ import annotations

import base64
import html
import json
import math
import subprocess
import tempfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
FONTS_DIR = Path("/root/projects/miombo/website/assets/fonts")
EMBLEM_LIGHT = Path("/root/projects/miombo/website/brand/emblems/cook.svg")
EMBLEM_DARK = Path("/root/projects/miombo/website/brand/emblems/cook-dark.svg")
CHROME_BIN = "/root/.cache/ms-playwright/chromium-1243/chrome-linux64/chrome"

THEMES = {
    "light": {
        "bg": "#FAF8F4",
        "surface": "#F3F0E8",
        "ink": "#193536",
        "body": "#3C5151",
        "muted": "#596A69",
        "edge": "#DCDDD6",
        "grid": "#E5E4DC",
        "track": "#EBE9E1",
        "peer_bar": "#9EACA9",
        "peer_dot": "#6E7F7D",
        "cook_bar": "#193536",
        "win": "#08634E",
        "win_wash": "#E3F0E9",
        "accent": "#963E24",
        "badge_fg": "#FAF8F4",
    },
    "dark": {
        "bg": "#0E1C1D",
        "surface": "#15292A",
        "ink": "#FAF8F4",
        "body": "#BFCDCB",
        "muted": "#92A8A5",
        "edge": "#2B4041",
        "grid": "#223637",
        "track": "#192F30",
        "peer_bar": "#4A6465",
        "peer_dot": "#8DA3A0",
        "cook_bar": "#C6D4D2",
        "win": "#88DEBC",
        "win_wash": "#163933",
        "accent": "#F0A380",
        "badge_fg": "#0E1C1D",
    },
}


def _esc(s: Any) -> str:
    return html.escape(str(s), quote=True)


def _font_css() -> str:
    reg = FONTS_DIR / "miombo-veld-regular.woff"
    ita = FONTS_DIR / "miombo-veld-italic.woff"
    parts = [
        "@import url('https://fonts.googleapis.com/css2?family=Hanken+Grotesk:ital,wght@0,400..600;1,400..600&family=IBM+Plex+Mono:wght@400;500&display=swap');"
    ]
    if reg.is_file():
        b64 = base64.b64encode(reg.read_bytes()).decode("ascii")
        parts.append(
            f"@font-face {{ font-family: 'Miombo Veld'; src: url('data:font/woff;base64,{b64}') format('woff'); font-style: normal; font-weight: 400; }}"
        )
    if ita.is_file():
        b64 = base64.b64encode(ita.read_bytes()).decode("ascii")
        parts.append(
            f"@font-face {{ font-family: 'Miombo Veld'; src: url('data:font/woff;base64,{b64}') format('woff'); font-style: italic; font-weight: 400; }}"
        )
    return "\n".join(parts)


def _emblem_inner(theme: str) -> str:
    src = EMBLEM_DARK if theme == "dark" else EMBLEM_LIGHT
    raw = src.read_text(encoding="utf-8")
    # Strip outer <svg ...> and </svg>, rename gradient id to avoid collisions
    start = raw.find(">") + 1
    end = raw.rfind("</svg>")
    inner = raw[start:end].replace("cook-gold", f"cook-gold-{theme}")
    return inner


def _header_svg(t: dict[str, str], theme: str, kicker: str, title_pre: str, title_hinge: str, title_post: str, subtitle: str) -> str:
    emblem = _emblem_inner(theme)
    return f"""
  <!-- Top Institutional Header -->
  <g transform="translate(64, 48)">
    <g transform="translate(0, 0) scale(0.36)">
      {emblem}
    </g>
    <text x="52" y="29" font-family="'Miombo Veld', Georgia, serif" font-size="28" fill="{t['ink']}" letter-spacing="-0.01em">Cook</text>
    <line x1="128" y1="7" x2="128" y2="33" stroke="{t['edge']}" stroke-width="1.5"/>
    <text x="144" y="25" font-family="'IBM Plex Mono', monospace" font-size="14" font-weight="500" fill="{t['accent']}" letter-spacing="0.08em">{_esc(kicker)}</text>
    <text x="1472" y="25" text-anchor="end" font-family="'IBM Plex Mono', monospace" font-size="14" fill="{t['muted']}">{_esc(subtitle)}</text>
    <line x1="0" y1="54" x2="1472" y2="54" stroke="{t['edge']}" stroke-width="1"/>
  </g>
  <!-- Display Title -->
  <text x="64" y="162" font-family="'Miombo Veld', Georgia, serif" font-size="48" fill="{t['ink']}" letter-spacing="-0.015em">
    {_esc(title_pre)}<tspan font-style="italic" fill="{t['accent']}">{_esc(title_hinge)}</tspan>{_esc(title_post)}
  </text>
"""


def _footer_svg(t: dict[str, str], caption: str, footnote_lines: list[str], source_right: str) -> str:
    lines_svg = []
    y = 824
    for ln in footnote_lines:
        lines_svg.append(
            f'<text x="64" y="{y}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">{_esc(ln)}</text>'
        )
        y += 22
    return f"""
  <!-- Editorial Caption & Conditions Footer -->
  <line x1="64" y1="756" x2="1536" y2="756" stroke="{t['edge']}" stroke-width="1"/>
  <text x="64" y="792" font-family="'Hanken Grotesk', sans-serif" font-size="19" font-weight="500" fill="{t['ink']}">{_esc(caption)}</text>
  {"".join(lines_svg)}
  <text x="1536" y="846" text-anchor="end" font-family="'IBM Plex Mono', monospace" font-size="12.5" fill="{t['muted']}">{_esc(source_right)}</text>
"""


def build_plate1_benchmarks(data: dict[str, Any], theme: str) -> str:
    """Plate 1: Task reliability across 3 suites + Equal-suite macro avg (10 shared models)."""
    t = THEMES[theme]
    rows = data["plate1_benchmarks"]["rows"]
    # Columns: Agent label (64..260), TB2-16 (276..556), CRUST-18 (592..872), Compile-15 (908..1188), 3-Suite Avg (1240..1536)
    cols = [
        ("tb2", "Terminal-Bench 2.0", "16 tasks · 160 runs", 276, 276),
        ("crust", "CRUST-18", "18 tasks · 180 runs", 588, 276),
        ("compile", "Compile-15", "15 tasks · 150 runs", 900, 276),
        ("avg", "3-Suite Avg", "Equal weight · 490 runs", 1236, 300),
    ]
    max_per_col = {c[0]: max(r[c[0]] for r in rows) for c in cols}

    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="900" viewBox="0 0 1600 900">',
        f'<style>{_font_css()}</style>',
        f'<rect width="1600" height="900" fill="{t["bg"]}"/>',
        _header_svg(
            t, theme,
            "01 · TASK RELIABILITY",
            "How often did each agent ", "solve", " the task?",
            data["plate1_benchmarks"]["subtitle"],
        ),
    ]

    # Column headers & vertical guide lines
    y_head = 228
    y_top = 264
    row_h = 74
    bar_h = 24
    parts.append(f'<text x="64" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="18" font-weight="600" fill="{t["ink"]}">Agent</text>')
    parts.append(f'<text x="64" y="{y_head + 22}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">Sorted by 3-suite avg</text>')

    # Divider before 3-suite avg column
    parts.append(f'<line x1="1206" y1="204" x2="1206" y2="722" stroke="{t["edge"]}" stroke-width="1.2"/>')

    for key, label, sub, x0, w in cols:
        parts.append(f'<text x="{x0}" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="18" font-weight="600" fill="{t["ink"]}">{_esc(label)}</text>')
        parts.append(f'<text x="{x0}" y="{y_head + 22}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">{_esc(sub)}</text>')
        bar_w = w - 82
        for pct in (0, 50, 100):
            gx = x0 + (pct / 100.0) * bar_w
            parts.append(f'<line x1="{gx:.1f}" y1="{y_top + 6}" x2="{gx:.1f}" y2="{y_top + len(rows)*row_h - 8}" stroke="{t["grid"]}" stroke-width="1"/>')
            anc = "start" if pct == 0 else ("end" if pct == 100 else "middle")
            parts.append(f'<text x="{gx:.1f}" y="{y_top + len(rows)*row_h + 14}" text-anchor="{anc}" font-family="\'IBM Plex Mono\', monospace" font-size="12" fill="{t["muted"]}">{pct}%</text>')

    # Rows
    for idx, r in enumerate(rows):
        ry = y_top + idx * row_h
        is_cook = r["id"] == "cook"
        # Row wash for overall winner (Cook) across agent label + avg column, and per-cell wash for each suite winner
        if idx > 0:
            parts.append(f'<line x1="64" y1="{ry}" x2="1536" y2="{ry}" stroke="{t["grid"]}" stroke-width="1"/>')
        if is_cook:
            parts.append(f'<rect x="64" y="{ry + 4}" width="194" height="{row_h - 8}" fill="{t["win_wash"]}"/>')
            parts.append(f'<rect x="64" y="{ry + 4}" width="3.5" height="{row_h - 8}" fill="{t["win"]}"/>')
        name_w = "600" if is_cook else "500"
        name_col = t["ink"] if is_cook else t["body"]
        parts.append(f'<text x="80" y="{ry + 36}" font-family="\'Hanken Grotesk\', sans-serif" font-size="20" font-weight="{name_w}" fill="{name_col}">{_esc(r["name"])}</text>')
        parts.append(f'<text x="80" y="{ry + 56}" font-family="\'IBM Plex Mono\', monospace" font-size="12" fill="{t["muted"]}">{_esc(r["version"])}</text>')

        for key, _lbl, _sub, x0, w in cols:
            val = float(r[key])
            is_best = abs(val - max_per_col[key]) < 0.05
            bar_w = w - 82
            fill_w = max(4.0, (val / 100.0) * bar_w)
            by = ry + (row_h - bar_h) / 2.0
            if is_best:
                parts.append(f'<rect x="{x0 - 8}" y="{ry + 4}" width="{w + 14}" height="{row_h - 8}" fill="{t["win_wash"]}"/>')
                parts.append(f'<rect x="{x0 - 8}" y="{ry + 4}" width="3.5" height="{row_h - 8}" fill="{t["win"]}"/>')
            # Track
            parts.append(f'<rect x="{x0}" y="{by:.1f}" width="{bar_w}" height="{bar_h}" fill="{t["track"]}"/>')
            bar_col = t["win"] if is_best else (t["cook_bar"] if is_cook else t["peer_bar"])
            parts.append(f'<rect x="{x0}" y="{by:.1f}" width="{fill_w:.1f}" height="{bar_h}" fill="{bar_col}"/>')
            # Square endpoint tick on focal Cook or winner
            if is_best or is_cook:
                parts.append(f'<line x1="{x0 + fill_w:.1f}" y1="{by - 2:.1f}" x2="{x0 + fill_w:.1f}" y2="{by + bar_h + 2:.1f}" stroke="{bar_col}" stroke-width="2"/>')
            val_col = t["win"] if is_best else (t["ink"] if is_cook else t["body"])
            val_w = "500" if (is_best or is_cook) else "400"
            tx = x0 + bar_w + 12
            parts.append(f'<text x="{tx}" y="{ry + 40}" font-family="\'IBM Plex Mono\', monospace" font-size="17" font-weight="{val_w}" fill="{val_col}">{val:.1f}%</text>')
            if is_best:
                parts.append(f'<text x="{tx}" y="{ry + 57}" font-family="\'IBM Plex Mono\', monospace" font-size="10.5" font-weight="500" fill="{t["win"]}" letter-spacing="0.06em">BEST</text>')

    parts.append(_footer_svg(
        t,
        data["plate1_benchmarks"]["caption"],
        data["plate1_benchmarks"]["footnotes"],
        "miombo.com/cook · github.com/MiomboAI/cook",
    ))
    parts.append("</svg>")
    return "\n".join(parts)


def _fmt_ms(v: float) -> str:
    if v >= 1000.0:
        return f"{v/1000.0:.2f} s"
    if v >= 100.0:
        return f"{v:.0f} ms"
    return f"{v:.1f} ms"


def _fmt_mib(v: float) -> str:
    if v >= 1000.0:
        return f"{v:,.0f} MiB"
    if v >= 100.0:
        return f"{v:.0f} MiB"
    if v >= 10.0:
        return f"{v:.1f} MiB"
    return f"{v:.2f} MiB"


def build_plate2_performance(data: dict[str, Any], theme: str) -> str:
    """Plate 2: Runtime overhead on explicitly labeled log10 horizontal dot/lollipop plots."""
    t = THEMES[theme]
    rows = data["plate2_performance"]["rows"]
    panels = [
        ("proc_rss_mib", "Peak Process RAM", "Single-process VmHWM · MiB (log)", 304, 376, 1.0, 3000.0, [1, 10, 100, 1000], lambda x: f"{x}M" if x < 1000 else "1G", _fmt_mib),
        ("ping_ms", "1-Turn Ping Latency", "0 ms mock API · ms (log)", 726, 376, 1.0, 30000.0, [1, 10, 100, 1000, 10000], lambda x: f"{x}ms" if x < 1000 else f"{x//1000}s", _fmt_ms),
        ("loop5_ms", "5-Step Tool Loop", "5 sequential bash steps · ms (log)", 1148, 388, 1.0, 30000.0, [1, 10, 100, 1000, 10000], lambda x: f"{x}ms" if x < 1000 else f"{x//1000}s", _fmt_ms),
    ]
    min_per_panel = {p[0]: min(float(r[p[0]]) for r in rows) for p in panels}

    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="900" viewBox="0 0 1600 900">',
        f'<style>{_font_css()}</style>',
        f'<rect width="1600" height="900" fill="{t["bg"]}"/>',
        _header_svg(
            t, theme,
            "02 · RUNTIME OVERHEAD",
            "How much overhead does the agent ", "add?", "",
            data["plate2_performance"]["subtitle"],
        ),
    ]

    y_head = 228
    y_top = 266
    row_h = 74
    parts.append(f'<text x="64" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="18" font-weight="600" fill="{t["ink"]}">Agent</text>')
    parts.append(f'<text x="64" y="{y_head + 22}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">Log10 scale · lower wins</text>')

    for key, label, sub, x0, w, vmin, vmax, ticks, tick_fmt, _vf in panels:
        parts.append(f'<text x="{x0}" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="18" font-weight="600" fill="{t["ink"]}">{_esc(label)}</text>')
        parts.append(f'<text x="{x0}" y="{y_head + 22}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">{_esc(sub)}</text>')
        plot_w = w - 102
        lmin, lmax = math.log10(vmin), math.log10(vmax)
        for tk in ticks:
            frac = (math.log10(tk) - lmin) / (lmax - lmin)
            gx = x0 + frac * plot_w
            parts.append(f'<line x1="{gx:.1f}" y1="{y_top + 6}" x2="{gx:.1f}" y2="{y_top + len(rows)*row_h - 6}" stroke="{t["grid"]}" stroke-width="1"/>')
            parts.append(f'<text x="{gx:.1f}" y="{y_top + len(rows)*row_h + 15}" text-anchor="middle" font-family="\'IBM Plex Mono\', monospace" font-size="12" fill="{t["muted"]}">{_esc(tick_fmt(tk))}</text>')

    for idx, r in enumerate(rows):
        ry = y_top + idx * row_h
        cy = ry + row_h / 2.0
        is_cook = r["id"] == "cook"
        if idx > 0:
            parts.append(f'<line x1="64" y1="{ry}" x2="1536" y2="{ry}" stroke="{t["grid"]}" stroke-width="1"/>')
        if is_cook:
            parts.append(f'<rect x="64" y="{ry + 4}" width="1472" height="{row_h - 8}" fill="{t["win_wash"]}"/>')
            parts.append(f'<rect x="64" y="{ry + 4}" width="3.5" height="{row_h - 8}" fill="{t["win"]}"/>')
        name_w = "600" if is_cook else "500"
        parts.append(f'<text x="80" y="{ry + 35}" font-family="\'Hanken Grotesk\', sans-serif" font-size="20" font-weight="{name_w}" fill="{t["ink"] if is_cook else t["body"]}">{_esc(r["name"])}</text>')
        parts.append(f'<text x="80" y="{ry + 55}" font-family="\'IBM Plex Mono\', monospace" font-size="12" fill="{t["muted"]}">{_esc(r["version"])}</text>')
        if is_cook:
            parts.append(f'<text x="232" y="{ry + 34}" font-family="\'IBM Plex Mono\', monospace" font-size="11" font-weight="500" fill="{t["win"]}" letter-spacing="0.06em">BEST</text>')

        for key, _lbl, _sub, x0, w, vmin, vmax, _ticks, _tf, val_fmt in panels:
            val = float(r[key])
            is_best = abs(val - min_per_panel[key]) < 1e-6
            plot_w = w - 102
            lmin, lmax = math.log10(vmin), math.log10(vmax)
            clamped = max(vmin, min(vmax, val))
            px = x0 + ((math.log10(clamped) - lmin) / (lmax - lmin)) * plot_w
            stem_col = t["win"] if is_best else t["peer_bar"]
            parts.append(f'<line x1="{x0}" y1="{cy:.1f}" x2="{px:.1f}" y2="{cy:.1f}" stroke="{stem_col}" stroke-width="{3.0 if is_best else 2.2}"/>')
            if is_best:
                parts.append(f'<rect x="{px - 6.5:.1f}" y="{cy - 6.5:.1f}" width="13" height="13" fill="{t["win"]}"/>')
            else:
                parts.append(f'<circle cx="{px:.1f}" cy="{cy:.1f}" r="5.5" fill="{t["peer_dot"]}"/>')
            tx = x0 + plot_w + 14
            parts.append(f'<text x="{tx}" y="{cy + 6:.1f}" font-family="\'IBM Plex Mono\', monospace" font-size="16.5" font-weight="{"500" if is_best else "400"}" fill="{t["win"] if is_best else t["body"]}">{_esc(val_fmt(val))}</text>')

    parts.append(_footer_svg(
        t,
        data["plate2_performance"]["caption"],
        data["plate2_performance"]["footnotes"],
        "eval/bench_container_6agents.py · $0 local SSE mock",
    ))
    parts.append("</svg>")
    return "\n".join(parts)


def build_plate3_memory(data: dict[str, Any], theme: str) -> str:
    """Plate 3: Fixed-model 6-agent verbatim memory (LongMemEval-S + BEAM 10M) + separate Opus 5.6 note."""
    t = THEMES[theme]
    rows = data["plate3_memory"]["rows"]
    panels = [
        ("lme", "lme_lat", "LongMemEval-S (100 questions)", "Accuracy % · Median query time", 276, 600),
        ("beam", "beam_lat", "BEAM 10M Tokens (100 questions)", "Mean rubric score % · Median query time", 936, 600),
    ]
    max_per_panel = {p[0]: max(float(r[p[0]]) for r in rows) for p in panels}

    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="900" viewBox="0 0 1600 900">',
        f'<style>{_font_css()}</style>',
        f'<rect width="1600" height="900" fill="{t["bg"]}"/>',
        _header_svg(
            t, theme,
            "03 · VERBATIM LONG-HORIZON MEMORY",
            "What can an agent ", "remember?", "",
            data["plate3_memory"]["subtitle"],
        ),
    ]

    y_head = 224
    y_top = 258
    row_h = 64
    bar_h = 22
    parts.append(f'<text x="64" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="18" font-weight="600" fill="{t["ink"]}">Agent</text>')
    parts.append(f'<text x="64" y="{y_head + 21}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">Same model: GPT-6 Luna</text>')

    parts.append(f'<line x1="904" y1="202" x2="904" y2="652" stroke="{t["edge"]}" stroke-width="1.2"/>')

    for key, _lk, label, sub, x0, w in panels:
        parts.append(f'<text x="{x0}" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="18" font-weight="600" fill="{t["ink"]}">{_esc(label)}</text>')
        parts.append(f'<text x="{x0}" y="{y_head + 21}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">{_esc(sub)}</text>')
        parts.append(f'<text x="{x0 + w - 12}" y="{y_head + 21}" text-anchor="end" font-family="\'IBM Plex Mono\', monospace" font-size="12" fill="{t["muted"]}">MEDIAN TIME</text>')
        bar_w = w - 210
        for pct in (0, 50, 100):
            gx = x0 + (pct / 100.0) * bar_w
            parts.append(f'<line x1="{gx:.1f}" y1="{y_top + 4}" x2="{gx:.1f}" y2="{y_top + len(rows)*row_h - 4}" stroke="{t["grid"]}" stroke-width="1"/>')
            anc = "start" if pct == 0 else ("end" if pct == 100 else "middle")
            parts.append(f'<text x="{gx:.1f}" y="{y_top + len(rows)*row_h + 14}" text-anchor="{anc}" font-family="\'IBM Plex Mono\', monospace" font-size="12" fill="{t["muted"]}">{pct}%</text>')

    for idx, r in enumerate(rows):
        ry = y_top + idx * row_h
        is_cook = r["id"] == "cook"
        if idx > 0:
            parts.append(f'<line x1="64" y1="{ry}" x2="1536" y2="{ry}" stroke="{t["grid"]}" stroke-width="1"/>')
        if is_cook:
            parts.append(f'<rect x="64" y="{ry + 3}" width="194" height="{row_h - 6}" fill="{t["win_wash"]}"/>')
            parts.append(f'<rect x="64" y="{ry + 3}" width="3.5" height="{row_h - 6}" fill="{t["win"]}"/>')
        parts.append(f'<text x="80" y="{ry + 38}" font-family="\'Hanken Grotesk\', sans-serif" font-size="20" font-weight="{"600" if is_cook else "500"}" fill="{t["ink"] if is_cook else t["body"]}">{_esc(r["name"])}</text>')

        for key, lat_key, _lbl, _sub, x0, w in panels:
            val = float(r[key])
            lat = str(r[lat_key])
            is_best = abs(val - max_per_panel[key]) < 0.05
            bar_w = w - 210
            fill_w = max(4.0, (val / 100.0) * bar_w)
            by = ry + (row_h - bar_h) / 2.0
            if is_best:
                parts.append(f'<rect x="{x0 - 8}" y="{ry + 3}" width="{w + 10}" height="{row_h - 6}" fill="{t["win_wash"]}"/>')
                parts.append(f'<rect x="{x0 - 8}" y="{ry + 3}" width="3.5" height="{row_h - 6}" fill="{t["win"]}"/>')
            parts.append(f'<rect x="{x0}" y="{by:.1f}" width="{bar_w}" height="{bar_h}" fill="{t["track"]}"/>')
            bar_col = t["win"] if is_best else (t["cook_bar"] if is_cook else t["peer_bar"])
            parts.append(f'<rect x="{x0}" y="{by:.1f}" width="{fill_w:.1f}" height="{bar_h}" fill="{bar_col}"/>')
            tx = x0 + bar_w + 14
            parts.append(f'<text x="{tx}" y="{ry + 36}" font-family="\'IBM Plex Mono\', monospace" font-size="18" font-weight="{"500" if is_best else "400"}" fill="{t["win"] if is_best else t["body"]}">{val:.1f}%</text>')
            if is_best:
                parts.append(f'<text x="{tx}" y="{ry + 51}" font-family="\'IBM Plex Mono\', monospace" font-size="10" font-weight="500" fill="{t["win"]}" letter-spacing="0.06em">BEST</text>')
            # Latency column right aligned
            parts.append(f'<text x="{x0 + w - 12}" y="{ry + 37}" text-anchor="end" font-family="\'IBM Plex Mono\', monospace" font-size="16" fill="{t["ink"] if is_cook else t["muted"]}">{_esc(lat)}</text>')

    # Separate Frontier Scaling Supporting Band (clearly separated from Luna competitor comparison!)
    sy = 678
    parts.append(f'<rect x="64" y="{sy}" width="1472" height="58" fill="{t["surface"]}" stroke="{t["edge"]}" stroke-width="1"/>')
    parts.append(f'<rect x="64" y="{sy}" width="4" height="58" fill="{t["accent"]}"/>')
    parts.append(f'<text x="84" y="{sy + 24}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" font-weight="500" fill="{t["accent"]}" letter-spacing="0.06em">SEPARATE COOK FRONTIER SCALING (NOT COMPARED ON LUNA AXIS ABOVE)</text>')
    parts.append(
        f'<text x="84" y="{sy + 46}" font-family="\'Hanken Grotesk\', sans-serif" font-size="15.2" fill="{t["ink"]}">'
        f'Unchanged verbatim logs + SQLite FTS5 ($0 ingest) scale on Full-500 LongMemEval-S to '
        f'<tspan font-family="\'IBM Plex Mono\', monospace" font-weight="500" fill="{t["win"]}">495/500 (99.0%, 3.0s)</tspan> on Claude Opus 5.6 and '
        f'<tspan font-family="\'IBM Plex Mono\', monospace" font-weight="500" fill="{t["win"]}">472/500 (94.4%, 6.4s)</tspan> on GPT-6.3 Astra.'
        f'</text>'
    )

    parts.append(_footer_svg(
        t,
        data["plate3_memory"]["caption"],
        data["plate3_memory"]["footnotes"],
        "docs/memory.md · $0 ingest tokens · 0 overflows",
    ))
    parts.append("</svg>")
    return "\n".join(parts)


def rasterize_svg_to_png(svg_path: Path, png_path: Path, bg_hex: str) -> None:
    with tempfile.TemporaryDirectory() as td:
        hpath = Path(td) / "render.html"
        # Inline the SVG directly so @font-face embedded WOFF renders natively at 2x DPI!
        svg_text = svg_path.read_text(encoding="utf-8")
        hpath.write_text(
            f"<!doctype html><html><head><meta charset='utf-8'><style>"
            f"html,body{{margin:0;padding:0;width:1600px;height:900px;overflow:hidden;background:{bg_hex};}}"
            f"svg{{display:block;width:1600px;height:900px;}}"
            f"</style></head><body>{svg_text}</body></html>",
            encoding="utf-8",
        )
        subprocess.run(
            [
                CHROME_BIN,
                "--headless=new",
                "--no-sandbox",
                "--disable-gpu",
                "--force-device-scale-factor=2",
                "--window-size=1600,900",
                "--run-all-compositor-stages-before-draw",
                f"--screenshot={png_path}",
                f"file://{hpath}",
            ],
            check=True,
            timeout=25,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )


def main() -> None:
    data_path = REPO_ROOT / "docs" / "data" / "cook_headline_metrics.json"
    data = json.loads(data_path.read_text(encoding="utf-8"))
    out_dirs = [
        REPO_ROOT / "charts",
        Path("/root/projects/miombo/website/charts"),
    ]
    for d in out_dirs:
        d.mkdir(parents=True, exist_ok=True)

    specs = [
        ("cook-benchmarks-3suite", build_plate1_benchmarks),
        ("cook-performance-overhead", build_plate2_performance),
        ("cook-memory-benchmarks", build_plate3_memory),
    ]
    for stem, builder in specs:
        for theme in ("light", "dark"):
            raw_svg = builder(data, theme)
            svg = "\n".join(line.rstrip() for line in raw_svg.splitlines()) + "\n"
            primary_svg = out_dirs[0] / f"{stem}-{theme}.svg"
            primary_png = out_dirs[0] / f"{stem}-{theme}.png"
            primary_svg.write_text(svg, encoding="utf-8")
            rasterize_svg_to_png(primary_svg, primary_png, THEMES[theme]["bg"])
            # Mirror identically into miombo.com website/charts/
            (out_dirs[1] / primary_svg.name).write_bytes(primary_svg.read_bytes())
            (out_dirs[1] / primary_png.name).write_bytes(primary_png.read_bytes())
            print(f"BUILT {stem}-{theme}.{{svg,png}} ({primary_png.stat().st_size // 1024} KB PNG)")


if __name__ == "__main__":
    main()
