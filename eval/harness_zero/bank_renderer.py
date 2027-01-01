#!/usr/bin/env python3
"""Deterministic atomic 3-artifact renderer for evolving Harness-Zero banks.

Materializes three strictly separated artifacts from a single validated `EvolvingHarnessBank`:
  1. `student/`  — Student-visible Markdown vault (`memory.md`, deterministic bare-wikilink
                   `index.md`, and per-topic notes). Contains ONLY active student-eligible
                   clauses (`memory_clause`, `skill_rule`, `action_recipe`). NEVER contains
                   `review_rule`, pruned/superseded files, or private attribution metadata.
  2. `reviewer/` — Private reviewer reference bank `K` (`index.json` + `components/<id>.md`)
                   directly loadable by `SelectiveReviewerEngine` via `ReferenceBank`.
  3. `evidence/` — Private provenance, attribution, contradiction, and archive ledger
                   (`ledger.json` + `archive/<id>.md`) preserving full traceability for
                   active, pruned, and superseded clauses outside the student workspace.

All file writes use atomic temp-file + `os.replace` so concurrent readers never observe
partial or inconsistent artifacts.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import uuid
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from eval.harness_zero.dream_evolve import BankClause, EvolvingHarnessBank

STUDENT_ELIGIBLE_KINDS: frozenset[str] = frozenset({"memory_clause", "skill_rule", "action_recipe"})
REVIEWER_ONLY_KINDS: frozenset[str] = frozenset({"review_rule"})

_KIND_TO_REVIEWER_K: dict[str, str] = {
    "review_rule": "review_guidance",
    "action_recipe": "action_recipe",
    "skill_rule": "domain_prompt",
    "memory_clause": "failure_patterns",
}

_DEFAULT_TRIGGERS_BY_KIND: dict[str, tuple[str, ...]] = {
    "review_rule": ("finish_gate", "error_loop_breaker"),
    "action_recipe": ("finish_gate", "error_loop_breaker"),
    "skill_rule": ("all",),
    "memory_clause": ("all",),
}

_SLUG_RE = re.compile(r"[^a-z0-9_-]+")
_WIKILINK_RE = re.compile(r"\[\[([^\]]+)\]\]")


def slugify_topic(topic: str) -> str:
    """Convert a clause topic name into a deterministic, filesystem-safe directory slug."""
    raw = _SLUG_RE.sub("-", (topic or "general").strip().lower()).strip("-_")
    return raw or "general"


def atomic_write_text(path: Path, content: str) -> None:
    """Atomically write UTF-8 text to `path` via sibling temp file + `os.replace`."""
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = path.parent / f".{path.name}.tmp.{os.getpid()}.{uuid.uuid4().hex[:8]}"
    try:
        with tmp_path.open("w", encoding="utf-8") as fh:
            fh.write(content)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp_path, path)
    finally:
        if tmp_path.exists():
            try:
                tmp_path.unlink()
            except OSError:
                pass


def _cleanup_stale_files(root: Path, expected_rel_paths: set[Path]) -> None:
    """Remove stale files and empty directories under `root` not in `expected_rel_paths`."""
    if not root.is_dir():
        return
    for item in sorted(root.rglob("*"), reverse=True):
        if item.is_file():
            rel = item.relative_to(root)
            if rel not in expected_rel_paths and not item.name.startswith("."):
                item.unlink(missing_ok=True)
        elif item.is_dir():
            try:
                next(item.iterdir())
            except StopIteration:
                item.rmdir()


def _clause_summary(clause: BankClause) -> str:
    text = re.sub(r"\s+", " ", clause.text.strip())
    return text[:160]


def _clause_keywords(clause: BankClause) -> list[str]:
    toks = re.findall(r"[a-z][a-z0-9_-]{3,}", f"{clause.topic} {clause.id}".lower())
    seen: list[str] = []
    for t in toks:
        if t not in seen:
            seen.append(t)
    return seen[:8]


def render_student_memory_md(bank: EvolvingHarnessBank) -> str:
    """Render student-visible `memory.md` containing ONLY active student-eligible clauses."""
    student_clauses = [
        cl for cl in bank.active_clauses() if cl.kind in STUDENT_ELIGIBLE_KINDS
    ]
    by_topic: dict[str, list[BankClause]] = {}
    for cl in student_clauses:
        by_topic.setdefault(cl.topic or "General", []).append(cl)

    lines = [f"# Shared Domain Memory: {bank.domain}", ""]
    if not student_clauses:
        lines.append("_No active student-visible clauses._")
        lines.append("")
        return "\n".join(lines)

    for topic in sorted(by_topic):
        lines.append(f"## {topic}")
        for cl in sorted(by_topic[topic], key=lambda c: c.id):
            lines.append(f"- **{cl.id}**: {cl.text}")
        lines.append("")
    return "\n".join(lines).rstrip() + "\n"


def _compute_student_sha256(bank: EvolvingHarnessBank) -> str:
    h = hashlib.sha256()
    for cl in bank.active_clauses():
        if cl.kind not in STUDENT_ELIGIBLE_KINDS:
            continue
        payload = json.dumps(
            {"id": cl.id, "kind": cl.kind, "topic": cl.topic, "text": cl.text},
            sort_keys=True,
            ensure_ascii=False,
        )
        h.update(payload.encode("utf-8"))
        h.update(b"\n")
    return h.hexdigest()


def render_bank_artifacts(
    bank: EvolvingHarnessBank,
    bank_dir: Path | str,
    *,
    contradictions_log: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Deterministically materialize all 3 strictly separated artifacts with atomic writes."""
    root = Path(bank_dir)
    student_dir = root / "student"
    reviewer_dir = root / "reviewer"
    evidence_dir = root / "evidence"
    student_dir.mkdir(parents=True, exist_ok=True)
    reviewer_dir.mkdir(parents=True, exist_ok=True)
    evidence_dir.mkdir(parents=True, exist_ok=True)

    active = bank.active_clauses()
    student_active = [cl for cl in active if cl.kind in STUDENT_ELIGIBLE_KINDS]
    reviewer_only_active = [cl for cl in active if cl.kind not in STUDENT_ELIGIBLE_KINDS]
    pruned = bank.pruned_clauses()
    superseded = [cl for cl in bank.all_clauses() if cl.status == "superseded"]

    # ------------------------------------------------------------------
    # Artifact 1: Student-visible Markdown vault (`student/`)
    # ------------------------------------------------------------------
    student_expected: set[Path] = set()
    by_slug: dict[str, list[BankClause]] = {}
    for cl in student_active:
        by_slug.setdefault(slugify_topic(cl.topic), []).append(cl)

    # Render clean student/memory.md
    atomic_write_text(student_dir / "memory.md", render_student_memory_md(bank))
    student_expected.add(Path("memory.md"))

    # Render per-topic note files and deterministic bare-wikilink category indexes
    root_cat_links: list[str] = []
    root_note_links: list[str] = []
    for slug in sorted(by_slug):
        clauses_in_cat = sorted(by_slug[slug], key=lambda c: c.id)
        cat_links: list[str] = []
        for cl in clauses_in_cat:
            note_rel = Path(slug) / f"{cl.id}.md"
            note_body = (
                f"---\n"
                f"id: {cl.id}\n"
                f"kind: {cl.kind}\n"
                f"topic: {cl.topic}\n"
                f"---\n\n"
                f"# {cl.id}\n\n"
                f"{cl.text}\n"
            )
            atomic_write_text(student_dir / note_rel, note_body)
            student_expected.add(note_rel)
            link_target = f"{slug}/{cl.id}"
            cat_links.append(link_target)
            root_note_links.append(link_target)

        cat_index_rel = Path(slug) / "index.md"
        cat_index_lines = [f"# {slug}", ""] + [f"- [[{lnk}]]" for lnk in cat_links] + [""]
        atomic_write_text(student_dir / cat_index_rel, "\n".join(cat_index_lines))
        student_expected.add(cat_index_rel)
        root_cat_links.append(f"{slug}/index")

    # Root deterministic bare-wikilink student/index.md (zero duplicates, zero review_rule, zero pruned)
    index_lines = [f"# Vault Index: {bank.domain}", ""]
    if root_cat_links:
        index_lines.append("## Categories")
        for lnk in root_cat_links:
            index_lines.append(f"- [[{lnk}]]")
        index_lines.append("")
    if root_note_links:
        index_lines.append("## Notes")
        for lnk in root_note_links:
            index_lines.append(f"- [[{lnk}]]")
        index_lines.append("")
    if not root_cat_links and not root_note_links:
        index_lines.append("_No active student notes._")
        index_lines.append("")
    atomic_write_text(student_dir / "index.md", "\n".join(index_lines))
    student_expected.add(Path("index.md"))
    _cleanup_stale_files(student_dir, student_expected)

    # ------------------------------------------------------------------
    # Artifact 2: Private reviewer reference bank K (`reviewer/`)
    # Directly loadable by `SelectiveReviewerEngine` via `ReferenceBank`!
    # ------------------------------------------------------------------
    reviewer_expected: set[Path] = set()
    bank_sha = bank.compute_sha256()
    k_entries: list[dict[str, Any]] = []

    for cl in active:
        rel_comp = Path("components") / f"{cl.id}.md"
        comp_body = (
            f"# {cl.id}\n\n"
            f"- Kind: {cl.kind}\n"
            f"- Topic: {cl.topic}\n\n"
            f"{cl.text}\n"
        )
        atomic_write_text(reviewer_dir / rel_comp, comp_body)
        reviewer_expected.add(rel_comp)
        triggers = list(cl.triggers) if cl.triggers else list(_DEFAULT_TRIGGERS_BY_KIND.get(cl.kind, ("all",)))
        k_entries.append(
            {
                "id": cl.id,
                "kind": _KIND_TO_REVIEWER_K.get(cl.kind, "review_guidance"),
                "path": f"components/{cl.id}.md",
                "summary": _clause_summary(cl),
                "triggers": triggers,
                "keywords": _clause_keywords(cl),
            }
        )

    reviewer_index = {
        "version": "cook-zero-k-v2",
        "domain": bank.domain,
        "bank_sha256": bank_sha,
        "components": k_entries,
    }
    atomic_write_text(reviewer_dir / "index.json", json.dumps(reviewer_index, indent=2) + "\n")
    reviewer_expected.add(Path("index.json"))
    _cleanup_stale_files(reviewer_dir, reviewer_expected)

    # ------------------------------------------------------------------
    # Artifact 3: Private evidence & provenance ledger (`evidence/`)
    # ------------------------------------------------------------------
    evidence_expected: set[Path] = set()
    clause_records: dict[str, dict[str, Any]] = {}
    for cl in bank.all_clauses():
        archive_rel = Path("archive") / f"{cl.id}.md"
        status_label = cl.status if cl.status else ("active" if cl.manifest_enabled else "pruned")
        archive_body = (
            f"---\n"
            f"id: {cl.id}\n"
            f"kind: {cl.kind}\n"
            f"topic: {cl.topic}\n"
            f"status: {status_label}\n"
            f"manifest_enabled: {str(cl.manifest_enabled).lower()}\n"
            f"added_round: {cl.added_round}\n"
            f"updated_round: {cl.updated_round}\n"
            f"pruned_round: {cl.pruned_round}\n"
            f"positive_attribution_rounds: {cl.positive_attribution_rounds}\n"
            f"consecutive_zero_benefit_rounds: {cl.consecutive_zero_benefit_rounds}\n"
            f"source_trajectory_ids: {cl.source_trajectory_ids}\n"
            f"authoritative_override: {str(cl.authoritative_override).lower()}\n"
            f"contradicted_by: {cl.contradicted_by}\n"
            f"supersedes: {cl.supersedes}\n"
            f"---\n\n"
            f"{cl.text}\n"
        )
        atomic_write_text(evidence_dir / archive_rel, archive_body)
        evidence_expected.add(archive_rel)

        clause_records[cl.id] = {
            "id": cl.id,
            "kind": cl.kind,
            "topic": cl.topic,
            "text": cl.text,
            "status": status_label,
            "manifest_enabled": cl.manifest_enabled,
            "added_round": cl.added_round,
            "updated_round": cl.updated_round,
            "rewrite_count": cl.rewrite_count,
            "pruned_round": cl.pruned_round,
            "positive_attribution_rounds": list(cl.positive_attribution_rounds),
            "consecutive_zero_benefit_rounds": cl.consecutive_zero_benefit_rounds,
            "evidence_tasks": list(cl.evidence_tasks),
            "source_trajectory_ids": list(cl.source_trajectory_ids),
            "independent_trajectory_count": len(set(cl.source_trajectory_ids)),
            "authoritative_override": cl.authoritative_override,
            "contradicted_by": list(cl.contradicted_by),
            "supersedes": list(cl.supersedes),
            "triggers": list(cl.triggers),
            "archive_file": f"archive/{cl.id}.md",
        }

    student_sha = _compute_student_sha256(bank)
    ledger = {
        "schema_version": "2.0",
        "domain": bank.domain,
        "bank_sha256": bank_sha,
        "student_vault_sha256": student_sha,
        "enabled_ids": [cl.id for cl in active],
        "student_eligible_enabled_ids": [cl.id for cl in student_active],
        "reviewer_only_enabled_ids": [cl.id for cl in reviewer_only_active],
        "pruned_ids": [cl.id for cl in pruned if cl.status != "superseded"],
        "superseded_ids": [cl.id for cl in superseded],
        "clauses": clause_records,
        "contradictions": list(contradictions_log or []),
    }
    atomic_write_text(evidence_dir / "ledger.json", json.dumps(ledger, indent=2) + "\n")
    evidence_expected.add(Path("ledger.json"))
    _cleanup_stale_files(evidence_dir, evidence_expected)

    # Top-level reconciliation manifest pointing cleanly to the 3 separate artifact roots
    manifest = {
        "schema_version": "2.0",
        "domain": bank.domain,
        "bank_sha256": bank_sha,
        "student_vault_sha256": student_sha,
        "artifacts": {
            "student_vault": "student",
            "student_memory": "student/memory.md",
            "student_index": "student/index.md",
            "reviewer_bank": "reviewer",
            "reviewer_index": "reviewer/index.json",
            "evidence_ledger": "evidence/ledger.json",
        },
        "enabled": {
            kind: [cl.id for cl in active if cl.kind == kind]
            for kind in sorted(STUDENT_ELIGIBLE_KINDS | REVIEWER_ONLY_KINDS)
        },
        "enabled_ids": [cl.id for cl in active],
        "student_enabled_ids": [cl.id for cl in student_active],
        "reviewer_only_enabled_ids": [cl.id for cl in reviewer_only_active],
        "pruned_ids": [cl.id for cl in pruned if cl.status != "superseded"],
        "superseded_ids": [cl.id for cl in superseded],
        "files": {cl.id: f"evidence/archive/{cl.id}.md" for cl in bank.all_clauses()},
    }
    atomic_write_text(root / "manifest.json", json.dumps(manifest, indent=2) + "\n")
    return manifest


def reconcile_bank_artifacts(bank_dir: Path | str) -> tuple[bool, list[str]]:
    """Validate structural integrity & strict separation across all 3 rendered artifacts."""
    from eval.harness_zero.selective_reviewer import ReferenceBank

    root = Path(bank_dir)
    errors: list[str] = []

    manifest_path = root / "manifest.json"
    if not manifest_path.is_file():
        return False, ["manifest.json missing"]
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))

    student_dir = root / "student"
    reviewer_dir = root / "reviewer"
    evidence_dir = root / "evidence"
    ledger_path = evidence_dir / "ledger.json"

    if not (student_dir / "memory.md").is_file():
        errors.append("student/memory.md missing")
    if not (student_dir / "index.md").is_file():
        errors.append("student/index.md missing")
    if not (reviewer_dir / "index.json").is_file():
        errors.append("reviewer/index.json missing")
    if not ledger_path.is_file():
        errors.append("evidence/ledger.json missing")
    if errors:
        return False, errors

    ledger = json.loads(ledger_path.read_text(encoding="utf-8"))
    enabled_ids = set(manifest.get("enabled_ids") or [])
    student_enabled_ids = set(manifest.get("student_enabled_ids") or [])
    reviewer_only_ids = set(manifest.get("reviewer_only_enabled_ids") or [])
    pruned_ids = set(manifest.get("pruned_ids") or [])
    superseded_ids = set(manifest.get("superseded_ids") or [])

    if enabled_ids & (pruned_ids | superseded_ids):
        errors.append(f"Overlap between enabled and inactive IDs: {sorted(enabled_ids & (pruned_ids | superseded_ids))}")
    if manifest.get("bank_sha256") != ledger.get("bank_sha256"):
        errors.append("manifest bank_sha256 disagrees with evidence/ledger.json")

    # 1. Verify student vault separation: zero duplicates, zero review_rule, zero pruned/superseded
    index_text = (student_dir / "index.md").read_text(encoding="utf-8")
    memory_text = (student_dir / "memory.md").read_text(encoding="utf-8")
    wikilinks = _WIKILINK_RE.findall(index_text)
    if len(wikilinks) != len(set(wikilinks)):
        errors.append("Duplicate wikilinks detected in student/index.md")

    forbidden_student_ids = reviewer_only_ids | pruned_ids | superseded_ids
    student_note_files = [
        p for p in student_dir.rglob("*.md") if p.name not in ("memory.md", "index.md")
    ]
    student_file_ids = {p.stem for p in student_note_files}
    leaked_files = student_file_ids & forbidden_student_ids
    if leaked_files:
        errors.append(f"Forbidden reviewer/inactive files present in student vault: {sorted(leaked_files)}")
    if student_file_ids != student_enabled_ids:
        errors.append(
            f"Student vault note files mismatch active student clauses: files={sorted(student_file_ids)} expected={sorted(student_enabled_ids)}"
        )
    for fid in sorted(forbidden_student_ids):
        if re.search(rf"\b{re.escape(fid)}\b", index_text) or re.search(rf"\b{re.escape(fid)}\b", memory_text):
            errors.append(f"Forbidden clause ID {fid!r} leaked into student vault markdown")

    # 2. Verify private reviewer reference bank K loads directly into ReferenceBank
    try:
        ref_bank = ReferenceBank(reviewer_dir)
        k_ids = {e.id for e in ref_bank.entries}
        if k_ids != enabled_ids:
            errors.append(f"reviewer/index.json IDs {sorted(k_ids)} != enabled_ids {sorted(enabled_ids)}")
        for entry in ref_bank.entries:
            _ = ref_bank.read_component(entry.id)
    except Exception as exc:
        errors.append(f"reviewer ReferenceBank failed to load: {exc}")

    # 3. Verify evidence ledger & archived files for ALL clauses
    all_expected = enabled_ids | pruned_ids | superseded_ids
    ledger_clauses = ledger.get("clauses") or {}
    for cid in sorted(all_expected):
        if cid not in ledger_clauses:
            errors.append(f"Missing clause {cid!r} in evidence/ledger.json")
            continue
        arch = evidence_dir / str(ledger_clauses[cid].get("archive_file") or "")
        if not arch.is_file():
            errors.append(f"Missing archive file for {cid!r}: {arch}")

    return len(errors) == 0, errors
