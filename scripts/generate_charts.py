#!/usr/bin/env python3
"""Generate Cook's three Miombo editorial benchmark plates (Light + Dark SVG & 2x PNG).

Order matches README and miombo.com/cook/ (zero interleaved text between the three plates):
  01 · cook-work-{light,dark}.{svg,png}     — FreeHand README five work suites
  02 · cook-memory-{light,dark}.{svg,png}   — FrontierMemory v1.2 dreaming + 4 verbatim recall suites
  03 · cook-runtime-{light,dark}.{svg,png}  — 6-agent nonce-verified container runtime overhead (log10 dot + IQR)

Design system: Miombo Brand Identity Bible v2.3 ("The Open Measure"):
- Open Rag Paper (#FAF8F4) & Nocturnal Canopy (#0E1C1D) canvases — zero drop shadows, zero gradients.
- Typography: Miombo Veld titles (one italic Copper hinge word), Hanken Grotesk labels, IBM Plex Mono tabular figures.
- Locked canonical agent order: Cook, FreeHand, Pi, Hermes, OpenCode, OpenClaw (never re-sorted to hide losses).
- Canvas: 1600 x 940 logical px rendered at 2x DPI (3200 x 1880) via headless Chromium.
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

CANONICAL_ORDER = ["cook", "freehand", "pi", "hermes", "opencode", "openclaw"]

W = 1600
H = 940

THEMES = {
    "light": {
        "bg": "#FAF8F4",
        "surface": "#F3F0E8",
        "ink": "#193536",
        "body": "#364B4B",
        "muted": "#586A69",
        "edge": "#DCDDD6",
        "grid": "#E6E5DD",
        "track": "#ECEAE2",
        "peer_bar": "#99A8A5",
        "peer_dot": "#637573",
        "iqr_peer": "#BAC6C3",
        "cook_bar": "#193536",
        "win": "#08634E",
        "win_wash": "#E3F0E9",
        "iqr_win": "#74B8A5",
        "accent": "#963E24",
        "warn": "#92400E",
        "warn_wash": "#FBF1E3",
        "pill_neutral": "#EFECE4",
    },
    "dark": {
        "bg": "#0E1C1D",
        "surface": "#15292A",
        "ink": "#FAF8F4",
        "body": "#C5D3D1",
        "muted": "#8FA6A3",
        "edge": "#2B4041",
        "grid": "#203435",
        "track": "#192F30",
        "peer_bar": "#4D6869",
        "peer_dot": "#95ABA8",
        "iqr_peer": "#3B5556",
        "cook_bar": "#C6D4D2",
        "win": "#88DEBC",
        "win_wash": "#153832",
        "iqr_win": "#39886F",
        "accent": "#F0A380",
        "warn": "#F6C177",
        "warn_wash": "#2D2518",
        "pill_neutral": "#1A3031",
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
    start = raw.find(">") + 1
    end = raw.rfind("</svg>")
    return raw[start:end].replace("cook-gold", f"cook-gold-{theme}")


def _header_svg(
    t: dict[str, str],
    theme: str,
    kicker: str,
    title_pre: str,
    title_hinge: str,
    title_post: str,
    subtitle: str,
) -> str:
    emblem = _emblem_inner(theme)
    return f"""
  <!-- Top Institutional Header -->
  <g transform="translate(64, 44)">
    <g transform="translate(0, 0) scale(0.36)">
      {emblem}
    </g>
    <text x="52" y="29" font-family="'Miombo Veld', Georgia, serif" font-size="28" fill="{t['ink']}" letter-spacing="-0.01em">Cook</text>
    <line x1="128" y1="7" x2="128" y2="33" stroke="{t['edge']}" stroke-width="1.5"/>
    <text x="144" y="25" font-family="'IBM Plex Mono', monospace" font-size="14" font-weight="500" fill="{t['accent']}" letter-spacing="0.08em">{_esc(kicker)}</text>
    <text x="1472" y="25" text-anchor="end" font-family="'IBM Plex Mono', monospace" font-size="13.5" fill="{t['muted']}">{_esc(subtitle)}</text>
    <line x1="0" y1="52" x2="1472" y2="52" stroke="{t['edge']}" stroke-width="1"/>
  </g>
  <!-- Display Title -->
  <text x="64" y="156" font-family="'Miombo Veld', Georgia, serif" font-size="46" fill="{t['ink']}" letter-spacing="-0.015em">
    {_esc(title_pre)}<tspan font-style="italic" fill="{t['accent']}">{_esc(title_hinge)}</tspan>{_esc(title_post)}
  </text>
"""


def _footer_svg(t: dict[str, str], caption: str, footnote_lines: list[str], source_right: str) -> str:
    lines_svg = []
    y = 852
    for ln in footnote_lines[:2]:
        lines_svg.append(
            f'<text x="64" y="{y}" font-family="\'IBM Plex Mono\', monospace" font-size="13" fill="{t["muted"]}">{_esc(ln)}</text>'
        )
        y += 23
    return f"""
  <!-- Editorial Caption & Conditions Footer -->
  <line x1="64" y1="784" x2="1536" y2="784" stroke="{t['edge']}" stroke-width="1"/>
  <text x="64" y="820" font-family="'Hanken Grotesk', sans-serif" font-size="19" font-weight="500" fill="{t['ink']}">{_esc(caption)}</text>
  {"".join(lines_svg)}
  <text x="1536" y="875" text-anchor="end" font-family="'IBM Plex Mono', monospace" font-size="13" fill="{t['muted']}">{_esc(source_right)}</text>
"""


def build_plate1_work(data: dict[str, Any], theme: str) -> str:
    """Plate 1: FreeHand README five work suites (status plan or verified 6-agent scores)."""
    t = THEMES[theme]
    blk = data["work"]
    suites = blk["suites"]
    has_any_scores = any(isinstance(s.get("scores"), dict) and len(s["scores"]) > 0 for s in suites)

    title_pre, title_hinge, title_post = (
        ("Work scores across ", "five", " benchmarks.")
        if has_any_scores
        else ("Five ", "work", " benchmarks.")
    )

    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}">',
        f"<style>{_font_css()}</style>",
        f'<rect width="{W}" height="{H}" fill="{t["bg"]}"/>',
        _header_svg(
            t,
            theme,
            "01 · FREEHAND README WORK SUITES",
            title_pre,
            title_hinge,
            title_post,
            blk["subtitle"],
        ),
    ]

    if not has_any_scores:
        # Clean 5-row public comparison plan — honest scope counts, never empty bars.
        y_head = 224
        y_top = 264
        row_h = 96

        parts.append(f'<text x="64" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="17" font-weight="600" fill="{t["ink"]}">Benchmark suite</text>')
        parts.append(f'<text x="480" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="17" font-weight="600" fill="{t["ink"]}">Public scope</text>')
        parts.append(f'<text x="724" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="17" font-weight="600" fill="{t["ink"]}">Historical FreeHand</text>')
        parts.append(f'<text x="984" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="17" font-weight="600" fill="{t["ink"]}">Primary metric</text>')
        parts.append(f'<text x="1160" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="17" font-weight="600" fill="{t["ink"]}">6-agent verification</text>')
        parts.append(f'<line x1="64" y1="{y_head + 18}" x2="1536" y2="{y_head + 18}" stroke="{t["edge"]}" stroke-width="1.2"/>')

        for idx, s in enumerate(suites):
            ry = y_top + idx * row_h
            if idx > 0:
                parts.append(f'<line x1="64" y1="{ry}" x2="1536" y2="{ry}" stroke="{t["grid"]}" stroke-width="1"/>')
            parts.append(f'<text x="64" y="{ry + 40}" font-family="\'Hanken Grotesk\', sans-serif" font-size="21" font-weight="600" fill="{t["ink"]}">{_esc(s["name"])}</text>')
            parts.append(f'<text x="64" y="{ry + 65}" font-family="\'IBM Plex Mono\', monospace" font-size="13.5" fill="{t["muted"]}">{_esc(s["domain"])}</text>')

            parts.append(f'<text x="480" y="{ry + 40}" font-family="\'IBM Plex Mono\', monospace" font-size="19" font-weight="500" fill="{t["ink"]}">{_esc(s["public_scope"])}</text>')
            parts.append(f'<text x="480" y="{ry + 65}" font-family="\'IBM Plex Mono\', monospace" font-size="13" fill="{t["muted"]}">{_esc(s["public_note"])}</text>')

            parts.append(f'<text x="724" y="{ry + 40}" font-family="\'IBM Plex Mono\', monospace" font-size="18" fill="{t["body"]}">{_esc(s["historical_scope"])}</text>')
            parts.append(f'<text x="724" y="{ry + 65}" font-family="\'IBM Plex Mono\', monospace" font-size="13" fill="{t["muted"]}">arXiv:2612.02442v2</text>')

            parts.append(f'<text x="984" y="{ry + 44}" font-family="\'Hanken Grotesk\', sans-serif" font-size="17" fill="{t["body"]}">{_esc(s["metric"])}</text>')

            st_kind = s.get("status_kind", "queued")
            if st_kind == "running":
                pill_bg, pill_fg, edge_col = t["win_wash"], t["win"], t["win"]
            elif st_kind == "blocked":
                pill_bg, pill_fg, edge_col = t["warn_wash"], t["warn"], t["warn"]
            else:
                pill_bg, pill_fg, edge_col = t["pill_neutral"], t["body"], t["edge"]
            parts.append(f'<rect x="1160" y="{ry + 20}" width="376" height="52" fill="{pill_bg}"/>')
            parts.append(f'<rect x="1160" y="{ry + 20}" width="3.5" height="52" fill="{edge_col}"/>')
            parts.append(f'<text x="1176" y="{ry + 43}" font-family="\'IBM Plex Mono\', monospace" font-size="14" font-weight="500" fill="{pill_fg}">{_esc(s["status_label"])}</text>')
            parts.append(f'<text x="1176" y="{ry + 62}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">{_esc(s["status_detail"])}</text>')
    else:
        # 6-column locked-order score grid with 0-100 scale dot tracks (squares for Cook, circles for peers)
        peer_labels = [
            ("cook", "Cook", blk.get("versions", {}).get("cook", "v0.6.1")),
            ("freehand", "FreeHand", blk.get("versions", {}).get("freehand", "0.2.0")),
            ("pi", "Pi", blk.get("versions", {}).get("pi", "1.12.0")),
            ("hermes", "Hermes", blk.get("versions", {}).get("hermes", "v1.1.1")),
            ("opencode", "OpenCode", blk.get("versions", {}).get("opencode", "1.19.6")),
            ("openclaw", "OpenClaw", blk.get("versions", {}).get("openclaw", "2026.12")),
        ]
        y_head = 222
        y_top = 266
        row_h = 96
        col_x0 = 436
        col_w = 183

        parts.append(f'<text x="64" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="17" font-weight="600" fill="{t["ink"]}">Benchmark suite</text>')
        parts.append(f'<text x="64" y="{y_head + 21}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">0–100% scale · higher wins</text>')
        for ci, (aid, aname, aver) in enumerate(peer_labels):
            cx = col_x0 + ci * col_w
            is_c = aid == "cook"
            parts.append(f'<text x="{cx + 8}" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="17.5" font-weight="{"600" if is_c else "500"}" fill="{t["win"] if is_c else t["ink"]}">{_esc(aname)}</text>')
            parts.append(f'<text x="{cx + 8}" y="{y_head + 21}" font-family="\'IBM Plex Mono\', monospace" font-size="12" fill="{t["muted"]}">{_esc(aver)}</text>')

        parts.append(f'<line x1="64" y1="{y_head + 34}" x2="1536" y2="{y_head + 34}" stroke="{t["edge"]}" stroke-width="1.2"/>')

        for idx, s in enumerate(suites):
            ry = y_top + idx * row_h
            if idx > 0:
                parts.append(f'<line x1="64" y1="{ry}" x2="1536" y2="{ry}" stroke="{t["grid"]}" stroke-width="1"/>')
            parts.append(f'<text x="64" y="{ry + 38}" font-family="\'Hanken Grotesk\', sans-serif" font-size="20" font-weight="600" fill="{t["ink"]}">{_esc(s["name"])}</text>')
            parts.append(f'<text x="64" y="{ry + 62}" font-family="\'IBM Plex Mono\', monospace" font-size="13" fill="{t["muted"]}">{_esc(s["public_scope"])} · {_esc(s["metric"])}</text>')

            sc = s.get("scores") or {}
            if not sc:
                parts.append(f'<rect x="{col_x0}" y="{ry + 24}" width="{col_w * 6 - 10}" height="44" fill="{t["pill_neutral"]}"/>')
                parts.append(f'<text x="{col_x0 + 18}" y="{ry + 51}" font-family="\'IBM Plex Mono\', monospace" font-size="14" fill="{t["muted"]}">—  {_esc(s["status_label"])}: {_esc(s["status_detail"])}</text>')
            else:
                vals = [float(sc[k]) for k in CANONICAL_ORDER if k in sc and sc[k] is not None]
                vmax = max(vals) if vals else -1.0
                for ci, (aid, _aname, _aver) in enumerate(peer_labels):
                    cx = col_x0 + ci * col_w
                    v = sc.get(aid)
                    if v is None:
                        parts.append(f'<text x="{cx + 8}" y="{ry + 48}" font-family="\'IBM Plex Mono\', monospace" font-size="17" fill="{t["muted"]}">—</text>')
                        continue
                    vf = float(v)
                    is_best = abs(vf - vmax) < 0.05
                    is_c = aid == "cook"
                    if is_best:
                        parts.append(f'<rect x="{cx}" y="{ry + 8}" width="{col_w - 10}" height="{row_h - 16}" fill="{t["win_wash"]}"/>')
                        parts.append(f'<rect x="{cx}" y="{ry + 8}" width="3" height="{row_h - 16}" fill="{t["win"]}"/>')
                    parts.append(f'<text x="{cx + 12}" y="{ry + 40}" font-family="\'IBM Plex Mono\', monospace" font-size="21" font-weight="{"500" if (is_best or is_c) else "400"}" fill="{t["win"] if is_best else (t["ink"] if is_c else t["body"])}">{vf:.1f}%</text>')
                    # Thin 0-100 scale track
                    tx0, tw, ty = cx + 12, col_w - 34, ry + 64
                    parts.append(f'<line x1="{tx0}" y1="{ty}" x2="{tx0 + tw}" y2="{ty}" stroke="{t["edge"]}" stroke-width="2"/>')
                    px = tx0 + max(0.0, min(100.0, vf)) / 100.0 * tw
                    if is_c:
                        parts.append(f'<rect x="{px - 5:.1f}" y="{ty - 5:.1f}" width="10" height="10" fill="{t["win"] if is_best else t["ink"]}"/>')
                    else:
                        parts.append(f'<circle cx="{px:.1f}" cy="{ty}" r="4.5" fill="{t["win"] if is_best else t["peer_dot"]}"/>')

    parts.append(
        _footer_svg(
            t,
            blk["caption"],
            blk["footnotes"],
            "docs/benchmarks.md · 6 persistent agents",
        )
    )
    parts.append("</svg>")
    return "\n".join(parts)


def build_plate2_memory(data: dict[str, Any], theme: str) -> str:
    """Plate 2: FrontierMemory v1.2 dreaming (top band) + 4 verbatim recall suites (bottom band)."""
    t = THEMES[theme]
    blk = data["memory"]
    dream = blk["frontier_memory"]
    recall = blk["recall_rows"]

    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}">',
        f"<style>{_font_css()}</style>",
        f'<rect width="{W}" height="{H}" fill="{t["bg"]}"/>',
        _header_svg(
            t,
            theme,
            "02 · DREAMING & VERBATIM MEMORY",
            "Learning from ",
            "past",
            " work.",
            blk["subtitle"],
        ),
    ]

    # --- TOP BAND: FrontierMemory v1.2 (Dreaming) ---
    parts.append(f'<text x="64" y="206" font-family="\'IBM Plex Mono\', monospace" font-size="13.5" font-weight="500" fill="{t["accent"]}" letter-spacing="0.07em">FRONTIERMEMORY v1.2 · CONTINUAL LEARNING (DREAMING · 800 TRAJECTORIES → 15 TASKS)</text>')
    parts.append(f'<text x="1536" y="206" text-anchor="end" font-family="\'IBM Plex Mono\', monospace" font-size="13" fill="{t["warn"]}">{_esc(dream["caveat_short"])}</text>')

    bar_x0 = 420
    bar_w = 720
    dy0 = 228
    d_row_h = 56
    # Grid lines 0, 25, 50, 75, 100%
    for pct in (0, 25, 50, 75, 100):
        gx = bar_x0 + (pct / 100.0) * bar_w
        parts.append(f'<line x1="{gx:.1f}" y1="{dy0}" x2="{gx:.1f}" y2="{dy0 + len(dream["bars"]) * d_row_h}" stroke="{t["grid"]}" stroke-width="1"/>')
        anc = "start" if pct == 0 else ("end" if pct == 100 else "middle")
        parts.append(f'<text x="{gx:.1f}" y="{dy0 + len(dream["bars"]) * d_row_h + 17}" text-anchor="{anc}" font-family="\'IBM Plex Mono\', monospace" font-size="12" fill="{t["muted"]}">{pct}%</text>')

    for idx, b in enumerate(dream["bars"]):
        ry = dy0 + idx * d_row_h
        is_hi = bool(b.get("highlight"))
        if is_hi:
            parts.append(f'<rect x="64" y="{ry + 4}" width="1472" height="{d_row_h - 8}" fill="{t["win_wash"]}"/>')
            parts.append(f'<rect x="64" y="{ry + 4}" width="3.5" height="{d_row_h - 8}" fill="{t["win"]}"/>')
        parts.append(f'<text x="80" y="{ry + 27}" font-family="\'Hanken Grotesk\', sans-serif" font-size="18.5" font-weight="{"600" if is_hi else "500"}" fill="{t["ink"] if is_hi else t["body"]}">{_esc(b["label"])}</text>')
        parts.append(f'<text x="80" y="{ry + 46}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">{_esc(b["sub"])}</text>')

        pct = float(b["pct"])
        bw = max(4.0, (pct / 100.0) * bar_w)
        by = ry + 16
        bh = 24
        parts.append(f'<rect x="{bar_x0}" y="{by}" width="{bar_w}" height="{bh}" fill="{t["track"]}"/>')
        col = t["win"] if is_hi else t["peer_bar"]
        parts.append(f'<rect x="{bar_x0}" y="{by}" width="{bw:.1f}" height="{bh}" fill="{col}"/>')
        if is_hi:
            parts.append(f'<line x1="{bar_x0 + bw:.1f}" y1="{by - 2}" x2="{bar_x0 + bw:.1f}" y2="{by + bh + 2}" stroke="{col}" stroke-width="2.2"/>')

        parts.append(f'<text x="{bar_x0 + bar_w + 20}" y="{ry + 33}" font-family="\'IBM Plex Mono\', monospace" font-size="20" font-weight="{"500" if is_hi else "400"}" fill="{t["win"] if is_hi else t["ink"]}">{_esc(b["count"])}</text>')
        parts.append(f'<text x="{bar_x0 + bar_w + 114}" y="{ry + 33}" font-family="\'IBM Plex Mono\', monospace" font-size="17" fill="{t["win"] if is_hi else t["body"]}">({pct:.1f}%)</text>')
        parts.append(f'<text x="1522" y="{ry + 33}" text-anchor="end" font-family="\'IBM Plex Mono\', monospace" font-size="13" fill="{t["muted"]}">{_esc(b["right_note"])}</text>')

    # Embedded caveat strip for Dream
    parts.append(f'<rect x="64" y="421" width="1472" height="32" fill="{t["warn_wash"]}"/>')
    parts.append(f'<rect x="64" y="421" width="3.5" height="32" fill="{t["warn"]}"/>')
    parts.append(f'<text x="80" y="442" font-family="\'IBM Plex Mono\', monospace" font-size="12.8" fill="{t["warn"]}">{_esc(dream["caveat_detail"])}</text>')

    # --- DIVIDER & BOTTOM BAND: Four Verbatim Recall Benchmarks ---
    parts.append(f'<line x1="64" y1="474" x2="1536" y2="474" stroke="{t["edge"]}" stroke-width="1.2"/>')
    parts.append(f'<text x="64" y="502" font-family="\'IBM Plex Mono\', monospace" font-size="13.5" font-weight="500" fill="{t["accent"]}" letter-spacing="0.07em">VERBATIM ARCHIVE RECALL · $0 INGEST MODEL CALLS (events.jsonl + SQLITE FTS5)</text>')
    parts.append(f'<text x="1536" y="502" text-anchor="end" font-family="\'IBM Plex Mono\', monospace" font-size="13" fill="{t["muted"]}">4 public recall families · audited for blinding</text>')

    rh_y = 532
    parts.append(f'<text x="64" y="{rh_y}" font-family="\'Hanken Grotesk\', sans-serif" font-size="16" font-weight="600" fill="{t["ink"]}">Dataset &amp; scope</text>')
    parts.append(f'<text x="414" y="{rh_y}" font-family="\'Hanken Grotesk\', sans-serif" font-size="16" font-weight="600" fill="{t["ink"]}">Metric</text>')
    parts.append(f'<text x="580" y="{rh_y}" font-family="\'Hanken Grotesk\', sans-serif" font-size="16" font-weight="600" fill="{t["ink"]}">Cook ($0 ingest)</text>')
    parts.append(f'<text x="820" y="{rh_y}" font-family="\'Hanken Grotesk\', sans-serif" font-size="16" font-weight="600" fill="{t["ink"]}">Peers / baselines &amp; verification status</text>')
    parts.append(f'<line x1="64" y1="{rh_y + 12}" x2="1536" y2="{rh_y + 12}" stroke="{t["edge"]}" stroke-width="1"/>')

    r_top = 550
    r_h = 56
    for idx, r in enumerate(recall):
        ry = r_top + idx * r_h
        if idx > 0:
            parts.append(f'<line x1="64" y1="{ry}" x2="1536" y2="{ry}" stroke="{t["grid"]}" stroke-width="1"/>')
        kind = r.get("kind", "neutral")
        if kind == "lead":
            parts.append(f'<rect x="64" y="{ry + 3}" width="738" height="{r_h - 6}" fill="{t["win_wash"]}"/>')
            parts.append(f'<rect x="64" y="{ry + 3}" width="3.5" height="{r_h - 6}" fill="{t["win"]}"/>')
            val_col = t["win"]
        elif kind == "rerun":
            parts.append(f'<rect x="572" y="{ry + 7}" width="224" height="{r_h - 14}" fill="{t["warn_wash"]}"/>')
            val_col = t["warn"]
        else:
            val_col = t["ink"]

        parts.append(f'<text x="78" y="{ry + 25}" font-family="\'Hanken Grotesk\', sans-serif" font-size="18" font-weight="600" fill="{t["ink"]}">{_esc(r["name"])}</text>')
        parts.append(f'<text x="78" y="{ry + 45}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">{_esc(r["scope"])}</text>')
        parts.append(f'<text x="414" y="{ry + 34}" font-family="\'Hanken Grotesk\', sans-serif" font-size="15.5" fill="{t["body"]}">{_esc(r["metric"])}</text>')
        parts.append(f'<text x="580" y="{ry + 34}" font-family="\'IBM Plex Mono\', monospace" font-size="17" font-weight="500" fill="{val_col}">{_esc(r["cook_val"])}</text>')
        parts.append(f'<text x="820" y="{ry + 25}" font-family="\'Hanken Grotesk\', sans-serif" font-size="15.5" fill="{t["body"]}">{_esc(r["peer_line1"])}</text>')
        parts.append(f'<text x="820" y="{ry + 45}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">{_esc(r["peer_line2"])}</text>')

    parts.append(
        _footer_svg(
            t,
            blk["caption"],
            blk["footnotes"],
            "docs/memory.md · FrontierMemory + 4 recall suites",
        )
    )
    parts.append("</svg>")
    return "\n".join(parts)


def _fmt_ms(v: float) -> str:
    if v >= 1000.0:
        return f"{v / 1000.0:.2f} s"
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


def build_plate3_runtime(data: dict[str, Any], theme: str) -> str:
    """Plate 3: 6-agent nonce-verified runtime overhead on 4 log10 dot+IQR panels."""
    t = THEMES[theme]
    blk = data["runtime"]
    rows = blk["rows"]

    # 4 log10 panels across x=292..1536 (each 296px wide, 20px gap)
    panels = [
        ("ping_ms", "ping_iqr", "1-Turn Ping", "ms · log10 (IQR)", 292, 296, 10.0, 100000.0, [10, 100, 1000, 10000], lambda x: f"{x}ms" if x < 1000 else f"{x // 1000}s", _fmt_ms),
        ("loop5_ms", "loop5_iqr", "5-Step Tool Loop", "ms · log10 (IQR)", 608, 296, 10.0, 100000.0, [10, 100, 1000, 10000], lambda x: f"{x}ms" if x < 1000 else f"{x // 1000}s", _fmt_ms),
        ("proc_rss_mib", "proc_rss_iqr", "Single Peak RAM", "VmHWM MiB · log10", 924, 296, 1.0, 10000.0, [1, 10, 100, 1000], lambda x: f"{x}M" if x < 1000 else "1G", _fmt_mib),
        ("tree_rss_mib", "tree_rss_iqr", "Tree Peak RAM", "All procs MiB · log10", 1240, 296, 1.0, 10000.0, [1, 10, 100, 1000], lambda x: f"{x}M" if x < 1000 else "1G", _fmt_mib),
    ]
    min_per_panel = {p[0]: min(float(r[p[0]]) for r in rows) for p in panels}

    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}">',
        f"<style>{_font_css()}</style>",
        f'<rect width="{W}" height="{H}" fill="{t["bg"]}"/>',
        _header_svg(
            t,
            theme,
            "03 · RUNTIME OVERHEAD",
            "How much overhead does the agent ",
            "add?",
            "",
            blk["subtitle"],
        ),
    ]

    y_head = 224
    y_top = 266
    row_h = 78

    parts.append(f'<text x="64" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="18" font-weight="600" fill="{t["ink"]}">Agent</text>')
    parts.append(f'<text x="64" y="{y_head + 21}" font-family="\'IBM Plex Mono\', monospace" font-size="12.5" fill="{t["muted"]}">Fixed order · lower wins</text>')

    for key, _iqr_k, label, sub, x0, w, vmin, vmax, ticks, tick_fmt, _vf in panels:
        parts.append(f'<text x="{x0}" y="{y_head}" font-family="\'Hanken Grotesk\', sans-serif" font-size="17.5" font-weight="600" fill="{t["ink"]}">{_esc(label)}</text>')
        parts.append(f'<text x="{x0}" y="{y_head + 21}" font-family="\'IBM Plex Mono\', monospace" font-size="12" fill="{t["muted"]}">{_esc(sub)}</text>')
        plot_w = w - 100
        lmin, lmax = math.log10(vmin), math.log10(vmax)
        for tk in ticks:
            frac = (math.log10(tk) - lmin) / (lmax - lmin)
            gx = x0 + frac * plot_w
            parts.append(f'<line x1="{gx:.1f}" y1="{y_top + 6}" x2="{gx:.1f}" y2="{y_top + len(rows) * row_h - 6}" stroke="{t["grid"]}" stroke-width="1"/>')
            parts.append(f'<text x="{gx:.1f}" y="{y_top + len(rows) * row_h + 16}" text-anchor="middle" font-family="\'IBM Plex Mono\', monospace" font-size="11.5" fill="{t["muted"]}">{_esc(tick_fmt(tk))}</text>')

    for idx, r in enumerate(rows):
        ry = y_top + idx * row_h
        cy = ry + row_h / 2.0
        is_cook = r["id"] == "cook"
        if idx > 0:
            parts.append(f'<line x1="64" y1="{ry}" x2="1536" y2="{ry}" stroke="{t["grid"]}" stroke-width="1"/>')
        if is_cook:
            parts.append(f'<rect x="64" y="{ry + 4}" width="1472" height="{row_h - 8}" fill="{t["win_wash"]}"/>')
            parts.append(f'<rect x="64" y="{ry + 4}" width="3.5" height="{row_h - 8}" fill="{t["win"]}"/>')
        parts.append(f'<text x="80" y="{ry + 36}" font-family="\'Hanken Grotesk\', sans-serif" font-size="20" font-weight="{"600" if is_cook else "500"}" fill="{t["ink"] if is_cook else t["body"]}">{_esc(r["name"])}</text>')
        parts.append(f'<text x="80" y="{ry + 57}" font-family="\'IBM Plex Mono\', monospace" font-size="12" fill="{t["muted"]}">{_esc(r["version"])}</text>')

        for key, iqr_key, _lbl, _sub, x0, w, vmin, vmax, _ticks, _tf, val_fmt in panels:
            val = float(r[key])
            is_best = abs(val - min_per_panel[key]) < 1e-6
            plot_w = w - 100
            lmin, lmax = math.log10(vmin), math.log10(vmax)

            def _xpos(v: float) -> float:
                c = max(vmin, min(vmax, v))
                return x0 + ((math.log10(c) - lmin) / (lmax - lmin)) * plot_w

            # Subtle horizontal baseline rule for dot alignment (NOT an area bar)
            parts.append(f'<line x1="{x0}" y1="{cy:.1f}" x2="{x0 + plot_w}" y2="{cy:.1f}" stroke="{t["grid"]}" stroke-width="1"/>')

            iqr = r.get(iqr_key)
            if isinstance(iqr, list) and len(iqr) == 2:
                x1, x2 = _xpos(float(iqr[0])), _xpos(float(iqr[1]))
                parts.append(f'<line x1="{x1:.1f}" y1="{cy:.1f}" x2="{max(x2, x1 + 2.0):.1f}" y2="{cy:.1f}" stroke="{t["iqr_win"] if is_best else t["iqr_peer"]}" stroke-width="4" stroke-linecap="round"/>')

            px = _xpos(val)
            if is_cook:
                parts.append(f'<rect x="{px - 6:.1f}" y="{cy - 6:.1f}" width="12" height="12" fill="{t["win"] if is_best else t["ink"]}"/>')
            else:
                parts.append(f'<circle cx="{px:.1f}" cy="{cy:.1f}" r="5" fill="{t["win"] if is_best else t["peer_dot"]}"/>')

            tx = x0 + w - 4
            parts.append(f'<text x="{tx}" y="{cy + 5.5:.1f}" text-anchor="end" font-family="\'IBM Plex Mono\', monospace" font-size="15.5" font-weight="{"500" if is_best else "400"}" fill="{t["win"] if is_best else t["body"]}">{_esc(val_fmt(val))}</text>')

    parts.append(
        _footer_svg(
            t,
            blk["caption"],
            blk["footnotes"],
            "eval/bench_container_6agents.py · $0 local SSE mock",
        )
    )
    parts.append("</svg>")
    return "\n".join(parts)


def rasterize_svg_to_png(svg_path: Path, png_path: Path, bg_hex: str) -> None:
    with tempfile.TemporaryDirectory() as td:
        hpath = Path(td) / "render.html"
        svg_text = svg_path.read_text(encoding="utf-8")
        hpath.write_text(
            f"<!doctype html><html><head><meta charset='utf-8'><style>"
            f"html,body{{margin:0;padding:0;width:{W}px;height:{H}px;overflow:hidden;background:{bg_hex};}}"
            f"svg{{display:block;width:{W}px;height:{H}px;}}"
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
                f"--window-size={W},{H}",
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
        ("cook-work", build_plate1_work),
        ("cook-memory", build_plate2_memory),
        ("cook-runtime", build_plate3_runtime),
    ]
    for stem, builder in specs:
        for theme in ("light", "dark"):
            raw_svg = builder(data, theme)
            svg = "\n".join(line.rstrip() for line in raw_svg.splitlines()) + "\n"
            primary_svg = out_dirs[0] / f"{stem}-{theme}.svg"
            primary_png = out_dirs[0] / f"{stem}-{theme}.png"
            primary_svg.write_text(svg, encoding="utf-8")
            rasterize_svg_to_png(primary_svg, primary_png, THEMES[theme]["bg"])
            (out_dirs[1] / primary_svg.name).write_bytes(primary_svg.read_bytes())
            (out_dirs[1] / primary_png.name).write_bytes(primary_png.read_bytes())
            print(f"BUILT {stem}-{theme}.{{svg,png}} ({primary_png.stat().st_size // 1024} KB PNG)")


if __name__ == "__main__":
    main()
