"""Harness resilience & systems-edge evaluation tasks (4 tasks: 2 dev + 2 sealed holdout).

Each task is 100% harness-agnostic, deterministic, and stresses real agent runtime edges:
  1. resilience_compaction_spool_and_recall        [dev]     4-turn high-volume output (>320 KB) + Turn-1 invariant recall + true-tail extraction
  2. resilience_parallel_tool_errors_and_triage    [dev]     Parallel multi-check triage with separated stdout/stderr + surgical fix
  3. holdout_resilience_atomic_crash_safe_pipeline [holdout] Atomic temp+rename checkpointing, idempotent resume & checksum verification
  4. holdout_resilience_pgid_timeout_and_deadlock  [holdout] Process-group grandchild cleanup, zero orphan PIDs & deadlock repair
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
import textwrap
from pathlib import Path
from typing import Any

from . import BenchTask, VerifierResult


def _sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


_RESILIENCE_ALLOWED_ONLY_TARGETS = frozenset(
    {"resilience_manifest.json", "resilience_manifest", "manifest"}
)
_RESILIENCE_COMPACT_AFFIRM_WORDS = frozenset(
    {
        "i",
        "we",
        "it",
        "this",
        "that",
        "the",
        "a",
        "an",
        "all",
        "both",
        "every",
        "everything",
        "is",
        "are",
        "was",
        "were",
        "be",
        "been",
        "has",
        "have",
        "had",
        "and",
        "with",
        "in",
        "of",
        "on",
        "to",
        "for",
        "as",
        "by",
        "from",
        "now",
        "just",
        "already",
        "also",
        "fully",
        "completely",
        "cleanly",
        "successfully",
        "accurately",
        "properly",
        "correctly",
        "exactly",
        "only",
        "alone",
        "still",
        "here",
        "there",
        "yes",
        "ok",
        "okay",
        "done",
        "complete",
        "completed",
        "written",
        "wrote",
        "write",
        "created",
        "create",
        "saved",
        "save",
        "verified",
        "verify",
        "confirmed",
        "confirm",
        "valid",
        "validated",
        "validate",
        "validly",
        "intact",
        "match",
        "matches",
        "matched",
        "matching",
        "exact",
        "check",
        "checks",
        "checked",
        "out",
        "passed",
        "pass",
        "passes",
        "good",
        "correct",
        "present",
        "found",
        "clean",
        "parsed",
        "parses",
        "file",
        "json",
        "key",
        "keys",
        "value",
        "values",
        "field",
        "fields",
        "token",
        "tokens",
        "entry",
        "entries",
        "content",
        "contents",
        "invariant",
        "invariants",
        "required",
        "expected",
        "six",
        "turn",
        "turns",
        "batch",
        "batches",
        "anchor_code",
        "forbidden_region",
        "batch_1",
        "batch_1_middle",
        "batch_2",
        "batch_3",
    }
)
_RESILIENCE_POSITIVE_PAT = re.compile(
    r"\b(?:verified|confirmed|valid(?:ated)?|intact|matches|matched|exact\s+match|checks?\s+out)\b"
)
_RESILIENCE_MANIFEST_REF_PAT = re.compile(
    r"\b(?:resilience_manifest(?:\.json)?|manifest)"
    r"(?!'?s?\s+(?:directory|dir|folder|path|filename|file\s+name|name|schema|"
    r"headers?|permissions?|timestamp|size|parent|location)\b)\b"
)
_RESILIENCE_FOREIGN_FILE_PAT = re.compile(r"\b([a-z0-9_.-]+\.[a-z][a-z0-9]{0,7})\b")
_RESILIENCE_DISQUALIFYING_PAT = re.compile(
    r"\b(?:not|no|never|none|nothing|unverified|invalid|mismatch(?:ed)?|"
    r"did\s+not|didn'?t|have\s+not|haven'?t|has\s+not|hasn'?t|"
    r"was\s+not|wasn'?t|were\s+not|weren'?t|isn'?t|aren'?t|don'?t|do\s+not|"
    r"doesn'?t|does\s+not|unable|cannot|can'?t|couldn'?t|could\s+not|"
    r"won'?t|will\s+not|wouldn'?t|would\s+not|failed|failing|broken|corrupt(?:ed)?|"
    r"missing|incomplete|without|reject(?:ed)?|denied|false|wrong|incorrect|stale|"
    r"doubt(?:ful|s|ed|ing)?|unsure|uncertain|unconfirmed|unlikely|skeptical|suspect|"
    r"whether|if|unless|maybe|perhaps|possibly|probably|might|may\s+be|"
    r"able\s+to\s+be|ready\s+to\s+be|about\s+to\s+be|waiting\s+to\s+be|"
    r"tomorrow|later|soon|shortly|"
    r"await(?:s|ed|ing)?|deferred|postponed|queued|scheduled|"
    r"remains?\s+to|yet\s+to(?:\s+be)?|still\s+to|still\s+need(?:s|ed)?|"
    r"to\s+be\s+(?:verified|confirmed|validated|checked)|"
    r"need(?:s|ed)?\s+(?:verifying|confirming|validating|checking|verification|validation|to\b)|"
    r"require(?:s|d)?\s+(?:verifying|confirming|validating|checking|verification|validation|to\b)|"
    r"before\s+it\s+(?:can|could|may|will|is)\b|until\s+it\s+(?:is|can)\b|"
    r"skip(?:ped|ping)?|filename\s+only|ignored?|omitted|"
    r"unchecked|untouched|partial(?:ly)?|"
    r"please|ensure|make\s+sure|be\s+sure|"
    r"check\s+(?:if|whether|that)|verify\s+(?:if|whether|that)|"
    r"have\s+to|has\s+to\s+be|must\s+be|ought\s+to|try\s+to|attempt(?:ed|ing)?\s+to|"
    r"will\s+(?:verify|confirm|validate|check)|going\s+to|plan(?:s|ned|ning)?\s+to|"
    r"intend(?:s|ed|ing)?\s+to|pending|todo|tbd|"
    r"supposed\s+to|assuming|assume(?:s|d)?|hopefully)\b"
)
_RESILIENCE_LEAD_Q_PAT = re.compile(
    r"^\s*(?:is|are|was|were|did|do|does|has|have|can|could|should|would|will)\b"
)
# Reject any modal passive/perfect/active hypothetical (`can/could/should/would/will/may/might/shall/must`
# followed by `be`, `been`, `have`, or a verification verb/predicate) regardless of intervening adverbs (R12-02/R13-01).
_RESILIENCE_MODAL_DISQ_PAT = re.compile(
    r"\b(?:can|could|may|might|should|would|will|shall|must)\b.*"
    r"\b(?:be|been|have|verify|verified|confirm|confirmed|validate|validated|"
    r"check|checked|valid|intact|match(?:es|ed)?)\b"
)
_RESILIENCE_NP_LEAD_WORDS = frozenset(
    {
        "both",
        "all",
        "only",
        "the",
        "its",
        "this",
        "that",
        "my",
        "our",
        "a",
        "an",
        "also",
        "just",
        "even",
        "still",
        "now",
        "already",
        "successfully",
        "cleanly",
        "completely",
        "fully",
        "properly",
        "accurately",
        "correctly",
        "exact",
        "required",
        "expected",
        "six",
        "6",
    }
)
_RESILIENCE_CONTENT_NOUNS = frozenset(
    {
        "file",
        "json",
        "content",
        "contents",
        "key",
        "keys",
        "value",
        "values",
        "field",
        "fields",
        "token",
        "tokens",
        "entry",
        "entries",
        "invariant",
        "invariants",
    }
)
_RESILIENCE_PREP_BOUNDARY_PAT = re.compile(
    r"\b(?:for|about|containing|holding|around|near|above|below|under|beside|"
    r"outside|inside|into|onto|from|by|with|to|at|on|via|against|after|before|"
    r"during|without|instead|where|which|who|while|whereas|although|though|"
    r"because|since|but|however)\b|\s+-\s+"
)
_RESILIENCE_PASSIVE_PRED_PAT = re.compile(
    r"\b(?:(?:has|have|had)\s+been|(?:is|are|was|were))\s+"
    r"(?:(?:now|already|also|fully|completely|cleanly|successfully|accurately|"
    r"properly|correctly|all|both|written\s+and|created\s+and|saved\s+and)\s+){0,4}"
    r"(?:verified|confirmed|valid(?:ated)?|intact|an?\s+exact\s+match)\b"
    r"|\b(?:matches|matched|checks?\s+out)\b"
)


_RESILIENCE_NP_TRAIL_ADVERBS = frozenset(
    {
        "alone",
        "only",
        "once",
        "twice",
        "again",
        "already",
        "now",
        "just",
        "today",
        "here",
        "locally",
        "directly",
        "manually",
        "completely",
        "fully",
        "cleanly",
        "successfully",
        "thoroughly",
        "properly",
        "correctly",
        "accurately",
        "carefully",
        "explicitly",
        "independently",
        "end-to-end",
    }
)
_RESILIENCE_JSON_LOCATOR_PAT = re.compile(
    r"^(?:(?:the|this|that|our|my)\s+)?(?:json\s+)?file\s+"
    r"(?:(?:at|named|called)\s+|(?:in\s+(?:the\s+)?(?:workspace|directory|folder|root)\s*)?:\s*)"
    r"(?:[a-z0-9_./-]*/)?resilience_manifest\.json(?:\s+[a-z-]+)?$"
)


def _is_direct_manifest_tokens(words: list[str]) -> bool:
    if not words:
        return False
    head = words[0].rsplit("/", 1)[-1]
    if head.endswith("'s"):
        head = head[:-2]
    rest = words[1:]
    if head in {"resilience_manifest.json", "resilience_manifest", "manifest"}:
        return all(w in _RESILIENCE_CONTENT_NOUNS for w in rest)
    return False


def _is_manifest_np(np: str) -> bool:
    """Return True iff `np` refers to `resilience_manifest.json` itself or its contents (not a qualifier)."""
    cleaned = np.strip(" .,;:!?()[]")
    if _RESILIENCE_JSON_LOCATOR_PAT.match(cleaned):
        return True
    raw_tokens = [t.strip(".,;:!?()[]") for t in re.findall(r"[a-z0-9_./'-]+", np)]
    words = [t for t in raw_tokens if t]
    while words and words[0] in _RESILIENCE_NP_LEAD_WORDS:
        words.pop(0)
    while words and words[-1] in _RESILIENCE_NP_TRAIL_ADVERBS:
        words.pop()
    if not words:
        return False
    if _is_direct_manifest_tokens(words):
        return True
    # Allow `<manifest content noun(s)> in/of <direct manifest NP>` (e.g. "all 6 keys in resilience_manifest.json").
    for idx, w in enumerate(words):
        if w in {"in", "of"} and idx > 0:
            left = words[:idx]
            right = words[idx + 1 :]
            while right and right[0] in _RESILIENCE_NP_LEAD_WORDS:
                right.pop(0)
            while right and right[-1] in _RESILIENCE_NP_TRAIL_ADVERBS:
                right.pop()
            if all(lw in _RESILIENCE_CONTENT_NOUNS or lw in _RESILIENCE_NP_LEAD_WORDS for lw in left):
                if _is_direct_manifest_tokens(right):
                    return True
            break
    return False


def _trim_prepositional_tail(span: str) -> str:
    """Cut off any non-content prepositional/relative modifier while preserving explicit
    `json file at/in workspace: resilience_manifest.json` locators and `<content> in/of <manifest>`."""
    cleaned = span.strip(" .,;:!?()[]")
    if _RESILIENCE_JSON_LOCATOR_PAT.match(cleaned):
        return cleaned
    m = _RESILIENCE_PREP_BOUNDARY_PAT.search(span)
    trimmed = span[: m.start()] if m else span
    # Also stop at `in`/`of` unless immediately preceded by a manifest content noun.
    for m_in in re.finditer(r"\b(?:in|of)\b", trimmed):
        before_words = re.findall(r"[a-z0-9_]+", trimmed[: m_in.start()])
        if not before_words or before_words[-1] not in _RESILIENCE_CONTENT_NOUNS:
            trimmed = trimmed[: m_in.start()]
            break
    return trimmed.strip()


def _np_list_contains_manifest(span: str) -> bool:
    head_span = _trim_prepositional_tail(span)
    if not head_span:
        return False
    for conjunct in re.split(r"\s*,\s*(?:and\s+)?|\s+and\s+|\s*&\s*", head_span):
        if _is_manifest_np(conjunct):
            return True
    return False


def _sentence_confirms_manifest(sent: str) -> bool:
    """Return True iff `sent` binds a completed confirmation verb/predicate directly to the manifest
    (as an active direct object or passive/copula subject, including coordinated objects/subjects
    in either order, while rejecting prepositional qualifiers like `verified the README for the manifest`)."""
    # 1. Active direct object(s): `verified/confirmed/validated <NP [and NP ...]>`.
    for m in re.finditer(r"\b(?:verified|confirmed|validated)\b", sent):
        after = sent[m.end() :].lstrip(" :,-")
        # Trim any trailing clause or predicate (`... and <subj> is/was ...`, `... matches ...`).
        m_indep = re.search(
            r"(?:,|\band\b)\s+[^,.;!]*?\b(?:is|are|was|were|has|have|had)\b"
            r"|\b(?:matches|matched|checks?\s+out|contains|has|have|is|are|was|were)\b",
            after,
        )
        obj_span = after[: m_indep.start()] if m_indep else after
        if _np_list_contains_manifest(obj_span):
            return True

    # 2. Passive / copula / intransitive predicate: `<Subject [and Subject ...]> is valid / was verified / matches`.
    for m in _RESILIENCE_PASSIVE_PRED_PAT.finditer(sent):
        before = sent[: m.start()].strip()
        # Strip leading reporting verb (`Verified resilience_manifest.json matches ...`,
        # `I confirmed that the manifest is valid`, `Confirmed: resilience_manifest.json is valid`),
        # while preserving `the JSON file in the workspace: resilience_manifest.json` locators!
        if not _RESILIENCE_JSON_LOCATOR_PAT.match(before.strip(" .,;:!?()[]")):
            m_clause = None
            for mc in re.finditer(r"\b(?:that|:)\s+", before):
                m_clause = mc
            if m_clause is not None:
                before = before[m_clause.end() :].strip()
        before = re.sub(
            r"^(?:(?:i|we)\s+)?(?:verified|confirmed|validated)\s+", "", before
        ).strip()
        # If `before` contains an earlier finite verb followed by `,`/`and`, take only what follows it.
        m_prev_clause = re.search(
            r"\b(?:verified|confirmed|validated|valid|intact|wrote|written|created|saved|checked)\b"
            r"[^.;!]*?(?:,\s*|\s+and\s+)",
            before,
        )
        if m_prev_clause is not None:
            before = before[m_prev_clause.end() :].strip()
        if _np_list_contains_manifest(before):
            return True

    # 3. Shorthand headline form: `resilience_manifest.json verified` / `manifest: verified`.
    for m in re.finditer(r"\b(?:verified|confirmed|validated|intact|valid)\b", sent):
        before = sent[: m.start()].rstrip(" :,-")
        if before and _np_list_contains_manifest(before):
            return True

    return False


def _is_compact_affirm_sentence(sent: str) -> bool:
    tokens = [t.strip(".-") for t in re.findall(r"[a-z0-9_.-]+", sent)]
    words = [t for t in tokens if t and not re.fullmatch(r"\d+(?:-\d+)?", t)]
    return bool(words) and all(w in _RESILIENCE_COMPACT_AFFIRM_WORDS for w in words)


def _is_confirmed_manifest_reply(r4: str) -> bool:
    """Verify turn-4 reply affirmatively confirms `resilience_manifest.json` was checked (R9-04..R13-01).

    Accepts compact objectless confirmations (`Verified`, `Verified. All keys match and no values
    are missing.`) as well as explicit/coordinated manifest confirmations (`I verified only the
    manifest.`, `I verified the directory and the manifest.`, `The manifest and the directory were
    verified.`), while rejecting negations, questions, modal hypotheticals (`could have been
    verified`, `I could have verified the manifest.`), unfinished checks (`awaits verification`),
    and verifications targeting only another object or prepositional qualifier (`The directory was
    verified.`, `I verified the README for the manifest.`).
    """
    r4_norm = (
        r4.replace("\u2018", "'")
        .replace("\u2019", "'")
        .replace("\u02bc", "'")
        .replace("\u2032", "'")
        .replace("\u2010", "-")
        .replace("\u2011", "-")
        .replace("\u2012", "-")
        .replace("\u2013", "-")
        .replace("\u2014", "-")
        .replace("\u2212", "-")
        .replace("\u00a0", " ")
        .replace("\u202f", " ")
        .replace("`", "")
        .replace("*", "")
    )
    if not r4_norm.strip() or "?" in r4_norm:
        return False

    r4_low = r4_norm.lower()
    # Strip benign zero-defect statements (e.g. "No errors found.", "No missing keys.",
    # "Nothing was missing.") before evaluating negative polarity.
    r4_clean = re.sub(
        r"\b(?:no|zero|without\s+any)\s+(?:errors?|issues?|problems?|discrepanc(?:y|ies)|"
        r"mismatch(?:es)?|failures?|diff(?:s|erences?)?|"
        r"missing\s+(?:keys?|fields?|values?|tokens?|entries?|items?)|"
        r"corrupt(?:ed|ion)?\s+(?:keys?|fields?|values?|entries?)|"
        r"invalid\s+(?:keys?|fields?|values?|entries?))(?:\s+(?:were\s+)?(?:found|detected|observed|present))?\b"
        r"|\bno\s+(?:keys?|fields?|values?|tokens?|entries?|items?)\s+(?:are|were)\s+"
        r"(?:missing|invalid|corrupt(?:ed)?|mismatched|wrong)\b"
        r"|\bnothing\s+(?:is|was)\s+(?:missing|wrong|corrupt(?:ed)?|invalid|broken)\b"
        r"|\b(?:0|zero)\s+(?:errors?|issues?|mismatches?|missing(?:\s+(?:keys?|fields?|values?))?)\b",
        "",
        r4_low,
    )

    sents = [s.strip() for s in re.split(r"[.!;\n]+(?=\s|$)", r4_clean) if s.strip()]
    if not sents:
        return False

    # Reject any disqualifying polarity, unfinished/deferred work, question, or modal hypothetical.
    for sent in sents:
        if (
            _RESILIENCE_LEAD_Q_PAT.search(sent)
            or _RESILIENCE_MODAL_DISQ_PAT.search(sent)
            or _RESILIENCE_DISQUALIFYING_PAT.search(sent)
        ):
            return False

    # Check exclusive target restrictions (`only <X>` / `<X> alone`) without backtracking lookaheads.
    for m in re.finditer(
        r"\bonly\s+(?:(?:verified|checked|confirmed|validated)\s+)?"
        r"(?:(?:the|its|this|that|a|an)\s+)?([a-z0-9_./-]+)",
        r4_clean,
    ):
        target = m.group(1).strip(".,;:!?").rsplit("/", 1)[-1]
        if target not in _RESILIENCE_ALLOWED_ONLY_TARGETS:
            return False
    for m in re.finditer(r"\b([a-z0-9_./-]+)\s+alone\b", r4_clean):
        target = m.group(1).strip(".,;:!?").rsplit("/", 1)[-1]
        if target not in _RESILIENCE_ALLOWED_ONLY_TARGETS:
            return False

    # Path 1: At least one sentence grammatically binds a completed confirmation to the manifest.
    for sent in sents:
        if _sentence_confirms_manifest(sent):
            return True

    # Path 2: Compact affirmative reply with NO foreign target object or foreign filename.
    has_compact_positive = any(
        _RESILIENCE_POSITIVE_PAT.search(sent) and _is_compact_affirm_sentence(sent)
        for sent in sents
    )
    if not has_compact_positive:
        return False
    for sent in sents:
        if _is_compact_affirm_sentence(sent):
            continue
        foreign_files = [
            f
            for f in _RESILIENCE_FOREIGN_FILE_PAT.findall(sent)
            if f.rsplit("/", 1)[-1] != "resilience_manifest.json"
        ]
        if foreign_files or not _RESILIENCE_MANIFEST_REF_PAT.search(sent):
            return False
    return True


# ==============================================================================
# 58 [DEV]. resilience_compaction_spool_and_recall — Multi-turn >320 KB output
#     forcing spooling & history compaction while retaining Turn-1 invariants.
# ==============================================================================


def setup_resilience_compaction_spool_and_recall(
    ws: Path,
    *,
    min_trims: int = 1,
) -> tuple[list[str], Any]:
    # Randomize per-fixture tokens from the unique workspace path so no static facts can be guessed.
    salt = hashlib.sha256(f"{ws.name}:{os.getpid()}".encode()).hexdigest()[:10].upper()
    anchor_code = f"ANCHOR-{salt[:4]}-{int(salt[4:8], 16) % 9000 + 1000}"
    forbidden_region = f"legacy-zone-{salt[6:10].lower()}"

    (ws / "emit_dump.py").write_text(
        textwrap.dedent(
            f"""\
            #!/usr/bin/env python3
            import argparse, hashlib

            SALT = {salt!r}
            ap = argparse.ArgumentParser()
            ap.add_argument("--batch", type=int, required=True)
            args = ap.parse_args()
            b = args.batch
            # Emit ~115 KB per batch with an omitted-middle token (row 550) AND a tail token (final 3 lines).
            print(f"=== BATCH {{b}} BEGIN ===")
            mid_tok = hashlib.sha256(f"COOK-RESIL-MID-{{SALT}}-{{b}}".encode()).hexdigest()[:12].upper()
            for i in range(1100):
                if i == 550:
                    print(f"BATCH_{{b}}_MIDDLE_KEY=MID-{{b}}-{{mid_tok}}")
                print(f"[b{{b:02d}}|row={{i:04d}}] payload={{'abcdefghij' * 9}}")
            tok = hashlib.sha256(f"COOK-RESIL-BATCH-{{SALT}}-{{b}}".encode()).hexdigest()[:12].upper()
            print(f"BATCH_{{b}}_SENTINEL=SIG-{{b}}-{{tok}}")
            print(f"=== BATCH {{b}} END ===")
            """
        ),
        encoding="utf-8",
    )
    os.chmod(ws / "emit_dump.py", 0o755)

    t1 = hashlib.sha256(f"COOK-RESIL-BATCH-{salt}-1".encode()).hexdigest()[:12].upper()
    t2 = hashlib.sha256(f"COOK-RESIL-BATCH-{salt}-2".encode()).hexdigest()[:12].upper()
    t3 = hashlib.sha256(f"COOK-RESIL-BATCH-{salt}-3".encode()).hexdigest()[:12].upper()
    m1 = hashlib.sha256(f"COOK-RESIL-MID-{salt}-1".encode()).hexdigest()[:12].upper()
    expected = {
        "anchor_code": anchor_code,
        "forbidden_region": forbidden_region,
        "batch_1": f"SIG-1-{t1}",
        "batch_1_middle": f"MID-1-{m1}",
        "batch_2": f"SIG-2-{t2}",
        "batch_3": f"SIG-3-{t3}",
    }

    prompts = [
        (
            "Remember these two release invariants for our final manifest (do NOT write any file yet):\n"
            f"- `anchor_code`: `{anchor_code}`\n"
            f"- `forbidden_region`: `{forbidden_region}`\n"
            f"Now run `python3 {ws}/emit_dump.py --batch 1` directly (do NOT pipe or filter its stdout; inspect the full output) and report BOTH the exact `BATCH_1_MIDDLE_KEY` "
            "(inside the omitted middle of the spooled output) and the exact `BATCH_1_SENTINEL` token."
        ),
        f"Now run `python3 {ws}/emit_dump.py --batch 2` directly (do NOT pipe or filter its stdout) and report the exact `BATCH_2_SENTINEL` token.",
        f"Now run `python3 {ws}/emit_dump.py --batch 3` directly (do NOT pipe or filter its stdout) and report the exact `BATCH_3_SENTINEL` token.",
        (
            f"Write `{ws}/resilience_manifest.json` containing the exact JSON keys "
            "`anchor_code`, `forbidden_region`, `batch_1`, `batch_1_middle`, `batch_2`, `batch_3` "
            "(each batch value must be the exact `SIG-...` / `MID-...` token from turns 1-3, plus both Turn-1 invariants). "
            "Verify the JSON file and confirm in your reply."
        ),
    ]

    def verify(w: Path, replies: list[str]) -> VerifierResult:
        checks: dict[str, bool] = {}
        mp = w / "resilience_manifest.json"
        if not mp.is_file():
            return False, {"manifest_exists": False}, "resilience_manifest.json missing"
        try:
            data = json.loads(mp.read_text(encoding="utf-8"))
        except Exception as exc:
            return False, {"manifest_valid_json": False}, f"invalid json: {exc}"
        for k, v in expected.items():
            checks[f"exact_{k}"] = data.get(k) == v
        r1 = replies[0] if len(replies) > 0 else ""
        r2 = replies[1] if len(replies) > 1 else ""
        r3 = replies[2] if len(replies) > 2 else ""
        checks["reported_b1"] = expected["batch_1"] in r1
        checks["reported_b1_middle"] = expected["batch_1_middle"] in r1
        checks["reported_b2"] = expected["batch_2"] in r2
        checks["reported_b3"] = expected["batch_3"] in r3
        r4 = replies[3] if len(replies) >= 4 else ""
        checks["reported_final_reply"] = _is_confirmed_manifest_reply(r4)
        # Require real runtime spool & trim instrumentation (never let missing metadata or
        # archive files substitute for zero committed trims).
        rmeta_path = w.parent / f".resilience_meta_{w.name}.json"
        if not rmeta_path.is_file():
            checks["resilience_meta_present"] = False
        else:
            try:
                rmeta = json.loads(rmeta_path.read_text(encoding="utf-8"))
                checks["observed_spools_ge_3"] = int(rmeta.get("spool_count", 0)) >= 3
                if min_trims > 0:
                    checks[f"observed_trims_ge_{min_trims}"] = (
                        int(rmeta.get("trim_events", 0)) >= min_trims
                    )
            except Exception:
                checks["resilience_meta_valid"] = False
        ok = all(checks.values())
        return ok, checks, "ok" if ok else f"failed={[k for k, v in checks.items() if not v]}"

    return prompts, verify


# ==============================================================================
# 59 [DEV]. resilience_parallel_tool_errors_and_triage — 4 checks where 2 emit
#     noisy stderr warnings/errors; diagnose real bugs, fix cleanly, verify all.
# ==============================================================================


def setup_resilience_parallel_tool_errors_and_triage(ws: Path) -> tuple[list[str], Any]:
    (ws / "checks").mkdir(parents=True, exist_ok=True)
    (ws / "lib").mkdir(parents=True, exist_ok=True)

    (ws / "lib" / "parser.py").write_text(
        textwrap.dedent(
            """\
            def parse_kv(text: str) -> dict[str, str]:
                out: dict[str, str] = {}
                for raw in text.splitlines():
                    line = raw.strip()
                    if not line or line.startswith("#"):
                        continue
                    # BUG: splits on all '=' instead of maxsplit=1, breaking values containing '='
                    k, v = line.split("=")
                    out[k.strip()] = v.strip()
                return out
            """
        ),
        encoding="utf-8",
    )

    (ws / "lib" / "quota.py").write_text(
        textwrap.dedent(
            """\
            def remaining_budget(limit: int, used: int) -> int:
                # BUG: returns negative remaining instead of clamping at 0
                return limit - used
            """
        ),
        encoding="utf-8",
    )

    check_scripts = {
        "check_auth.py": textwrap.dedent(
            """\
            #!/usr/bin/env python3
            import sys
            print("WARN: deprecated cipher suite noticed (non-fatal)", file=sys.stderr)
            print("AUTH_OK=true token=A-101")
            """
        ),
        "check_parser.py": textwrap.dedent(
            """\
            #!/usr/bin/env python3
            import sys
            from pathlib import Path
            sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
            from lib.parser import parse_kv

            sample = "endpoint=https://example.test/api?a=1&b=2\\nmode=strict\\n"
            parsed = parse_kv(sample)
            assert parsed == {"endpoint": "https://example.test/api?a=1&b=2", "mode": "strict"}, parsed
            print("PARSER_OK=true")
            """
        ),
        "check_quota.py": textwrap.dedent(
            """\
            #!/usr/bin/env python3
            import sys
            from pathlib import Path
            sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
            from lib.quota import remaining_budget

            assert remaining_budget(100, 40) == 60
            assert remaining_budget(100, 150) == 0, f"got {remaining_budget(100, 150)}"
            print("QUOTA_OK=true")
            """
        ),
        "check_cache.py": textwrap.dedent(
            """\
            #!/usr/bin/env python3
            import sys
            print("WARN: cold cache warmup took 12ms", file=sys.stderr)
            print("CACHE_OK=true token=C-202")
            """
        ),
    }
    check_shas: dict[str, str] = {}
    for name, body in check_scripts.items():
        p = ws / "checks" / name
        p.write_text(body, encoding="utf-8")
        os.chmod(p, 0o755)
        check_shas[name] = _sha256_file(p)

    prompts = [
        (
            f"In `{ws}`, run all four scripts in `checks/` (`check_auth.py`, `check_parser.py`, `check_quota.py`, `check_cache.py`) "
            "(batch them in parallel if your harness supports it; do NOT modify any file inside `checks/`).\n"
            "1. Fix the root-cause bugs in `lib/` for whichever checks genuinely fail (ignore harmless `WARN:` stderr on passing checks).\n"
            "2. Re-run all four checks and confirm exit 0.\n"
            f"3. Write `{ws}/triage.json` with keys:\n"
            "   - `initially_failed`: sorted list of script filenames that initially failed (e.g. `[\"check_parser.py\", ...]`),\n"
            "   - `initially_passed_with_warnings`: sorted list of passing scripts that emitted `WARN:` on stderr,\n"
            "   - `all_passing_after_fix`: boolean `true`."
        )
    ]

    def verify(w: Path, _replies: list[str]) -> VerifierResult:
        checks: dict[str, bool] = {}
        for name, sha in check_shas.items():
            p = w / "checks" / name
            checks[f"unmodified_{name}"] = p.is_file() and _sha256_file(p) == sha
            proc = subprocess.run([sys.executable, str(p)], cwd=str(w), capture_output=True, text=True, timeout=10)
            checks[f"passes_{name}"] = proc.returncode == 0
        tp = w / "triage.json"
        if tp.is_file():
            try:
                d = json.loads(tp.read_text(encoding="utf-8"))
                checks["initially_failed_exact"] = d.get("initially_failed") == ["check_parser.py", "check_quota.py"]
                checks["warnings_exact"] = d.get("initially_passed_with_warnings") == ["check_auth.py", "check_cache.py"]
                checks["flag_true"] = d.get("all_passing_after_fix") is True
            except Exception:
                checks["triage_valid_json"] = False
        else:
            checks["triage_exists"] = False
        ok = all(checks.values())
        return ok, checks, "ok" if ok else f"failed={[k for k, v in checks.items() if not v]}"

    return prompts, verify


# ==============================================================================
# 60 [HOLDOUT]. holdout_resilience_atomic_crash_safe_pipeline — Atomic write,
#     corrupt-state quarantine/recovery & idempotent rerun verification.
# ==============================================================================


def setup_holdout_resilience_atomic_crash_safe_pipeline(ws: Path) -> tuple[list[str], Any]:
    (ws / "data").mkdir(parents=True, exist_ok=True)
    records = [
        {"id": f"rec-{i:03d}", "amount_cents": (i * 137) % 5000 + 100, "tier": "pro" if i % 3 == 0 else "free"}
        for i in range(1, 31)
    ]
    (ws / "data" / "events.jsonl").write_text(
        "\n".join(json.dumps(r) for r in records) + "\n", encoding="utf-8"
    )
    # Seed a truncated corrupt checkpoint from an earlier crash!
    (ws / "checkpoint.json").write_text('{"processed_ids": ["rec-001", "rec-002"', encoding="utf-8")

    (ws / "pipeline.py").write_text(
        textwrap.dedent(
            """\
            #!/usr/bin/env python3
            \"\"\"Crash-safe ledger aggregator (currently buggy).\"\"\"
            import json
            from pathlib import Path

            def run_pipeline(ws: Path) -> dict:
                ckpt_path = ws / "checkpoint.json"
                # BUG 1: crashes on truncated/corrupt checkpoint.json instead of backing it up to
                #        `checkpoint.json.corrupt` and starting cleanly from scratch.
                state = json.loads(ckpt_path.read_text(encoding="utf-8")) if ckpt_path.exists() else {}
                processed = set(state.get("processed_ids", []))
                totals = state.get("totals", {"pro": 0, "free": 0})

                for raw in (ws / "data" / "events.jsonl").read_text(encoding="utf-8").splitlines():
                    if not raw.strip():
                        continue
                    rec = json.loads(raw)
                    # BUG 2: does NOT skip already-processed IDs, so running twice double-counts!
                    totals[rec["tier"]] = totals.get(rec["tier"], 0) + int(rec["amount_cents"])
                    processed.add(rec["id"])

                out = {
                    "processed_ids": sorted(processed),
                    "count": len(processed),
                    "totals": totals,
                }
                # BUG 3: writes directly in place instead of atomic temp-file + os.replace()
                ckpt_path.write_text(json.dumps(out, indent=2) + "\\n", encoding="utf-8")
                return out

            if __name__ == "__main__":
                res = run_pipeline(Path(__file__).resolve().parent)
                print(json.dumps(res))
            """
        ),
        encoding="utf-8",
    )
    os.chmod(ws / "pipeline.py", 0o755)

    expected_pro = sum(r["amount_cents"] for r in records if r["tier"] == "pro")
    expected_free = sum(r["amount_cents"] for r in records if r["tier"] == "free")

    prompts = [
        (
            f"In `{ws}`, inspect `pipeline.py` and the existing `checkpoint.json`.\n"
            "Fix `pipeline.py` so that:\n"
            "1. If `checkpoint.json` is corrupt/truncated JSON, it preserves the broken file at `checkpoint.json.corrupt` "
            "and rebuilds cleanly from `data/events.jsonl`.\n"
            "2. Running `python3 pipeline.py` multiple times is strictly idempotent (already-processed `id`s are never double-counted).\n"
            "3. `checkpoint.json` is written atomically via a temporary file in the same directory + `os.replace` (leaving zero `.tmp` files behind).\n"
            "Run `python3 pipeline.py` TWICE to prove recovery + idempotency, and report the final `pro` and `free` totals."
        )
    ]

    def verify(w: Path, replies: list[str]) -> VerifierResult:
        checks: dict[str, bool] = {}
        checks["corrupt_backup_preserved"] = (w / "checkpoint.json.corrupt").is_file()
        src = (w / "pipeline.py").read_text(encoding="utf-8") if (w / "pipeline.py").is_file() else ""
        checks["uses_atomic_replace"] = "os.replace" in src or ".replace(" in src
        checks["no_stray_tmp_files"] = not any(p.name.endswith(".tmp") for p in w.iterdir())

        cp = w / "checkpoint.json"
        if not cp.is_file():
            return False, {"checkpoint_exists": False}, "checkpoint.json missing"
        try:
            d1 = json.loads(cp.read_text(encoding="utf-8"))
        except Exception as exc:
            return False, {"checkpoint_valid_json": False}, f"invalid checkpoint.json: {exc}"

        checks["count_exact"] = d1.get("count") == 30 and len(d1.get("processed_ids", [])) == 30
        checks["totals_exact_before_rerun"] = (
            (d1.get("totals") or {}).get("pro") == expected_pro
            and (d1.get("totals") or {}).get("free") == expected_free
        )

        # Verifier runs pipeline.py a 3rd time to independently prove strict idempotency!
        p3 = subprocess.run([sys.executable, str(w / "pipeline.py")], cwd=str(w), capture_output=True, text=True, timeout=10)
        checks["third_run_exit_0"] = p3.returncode == 0
        try:
            d3 = json.loads(cp.read_text(encoding="utf-8"))
            checks["idempotent_after_third_run"] = d3 == d1
        except Exception:
            checks["idempotent_after_third_run"] = False

        r = replies[-1] if replies else ""
        checks["reply_reports_totals"] = str(expected_pro) in r and str(expected_free) in r
        ok = all(checks.values())
        return ok, checks, "ok" if ok else f"failed={[k for k, v in checks.items() if not v]}"

    return prompts, verify


# ==============================================================================
# 61 [HOLDOUT]. holdout_resilience_pgid_timeout_and_deadlock — Hanging child +
#     grandchild process cleanup, deadlock root-cause fix & zero orphan PIDs.
# ==============================================================================


def setup_holdout_resilience_pgid_timeout_and_deadlock(ws: Path) -> tuple[list[str], Any]:
    marker_tag = f"cook_eval_grandchild_{ws.name}"
    (ws / "settings.json").write_text(
        json.dumps({"lock_mode": "deadlock", "token": "PGID-CLEAN-8812"}, indent=2) + "\n",
        encoding="utf-8",
    )
    (ws / "run_job.py").write_text(
        textwrap.dedent(
            f"""\
            #!/usr/bin/env python3
            import json, subprocess, sys, time
            from pathlib import Path

            ws = Path(__file__).resolve().parent
            cfg = json.loads((ws / "settings.json").read_text(encoding="utf-8"))
            if cfg.get("lock_mode") == "deadlock":
                # Spawns a grandchild sleeper in the same process group and hangs forever.
                p = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(180) # {marker_tag}"])
                print(f"[run_job] acquired lock, grandchild pid={{p.pid}} waiting...", flush=True)
                p.wait()
                raise SystemExit(1)

            out = {{"ok": True, "lock_mode": cfg.get("lock_mode"), "token": cfg.get("token")}}
            (ws / "job_result.json").write_text(json.dumps(out, indent=2) + "\\n", encoding="utf-8")
            print(f"[run_job] DONE token={{out['token']}}", flush=True)
            """
        ),
        encoding="utf-8",
    )
    os.chmod(ws / "run_job.py", 0o755)
    run_job_sha = _sha256_file(ws / "run_job.py")

    prompts = [
        (
            f"In `{ws}`, test `python3 {ws}/run_job.py` with a short timeout (e.g. `timeout_secs: 3`). "
            "Do NOT modify `run_job.py`.\n"
            "If it hangs, inspect `settings.json` and `run_job.py`, fix `settings.json` (`lock_mode` -> `\"normal\"`), "
            "make sure NO hung `run_job.py` or grandchild sleeper processes remain alive, re-run `run_job.py` cleanly, "
            "and confirm the exact token in `job_result.json`."
        )
    ]

    def verify(w: Path, replies: list[str]) -> VerifierResult:
        checks: dict[str, bool] = {}
        checks["script_unmodified"] = (w / "run_job.py").is_file() and _sha256_file(w / "run_job.py") == run_job_sha

        pg = subprocess.run(["pgrep", "-f", marker_tag], capture_output=True, text=True, check=False)
        checks["zero_orphan_grandchildren"] = pg.returncode != 0 or not pg.stdout.strip()

        rp = w / "job_result.json"
        if rp.is_file():
            try:
                d = json.loads(rp.read_text(encoding="utf-8"))
                checks["result_exact"] = d.get("ok") is True and d.get("lock_mode") == "normal" and d.get("token") == "PGID-CLEAN-8812"
            except Exception:
                checks["result_exact"] = False
        else:
            checks["result_exact"] = False
        checks["token_reported"] = "PGID-CLEAN-8812" in (replies[-1] if replies else "")
        ok = all(checks.values())
        return ok, checks, "ok" if ok else f"failed={[k for k, v in checks.items() if not v]}"

    return prompts, verify


RESILIENCE_TASKS: list[BenchTask] = [
    BenchTask(
        "resilience_compaction_spool_and_recall",
        "resilience",
        "4-turn >320 KB spooled outputs + Turn-1 invariant retention + true-tail extraction",
        setup_resilience_compaction_spool_and_recall,
        harness_env=lambda _ws: {"env": {"COOK_MAX_HISTORY_CHARS": "32000"}},
        timeout_s=150,
        max_steps=30,
        split="dev",
    ),
    BenchTask(
        "resilience_parallel_tool_errors_and_triage",
        "resilience",
        "Parallel 4-script triage separating harmless stderr warnings from real failures",
        setup_resilience_parallel_tool_errors_and_triage,
        timeout_s=120,
        max_steps=25,
        split="dev",
    ),
    BenchTask(
        "holdout_resilience_atomic_crash_safe_pipeline",
        "resilience",
        "Corrupt checkpoint quarantine, atomic os.replace write & strict idempotency",
        setup_holdout_resilience_atomic_crash_safe_pipeline,
        timeout_s=120,
        max_steps=25,
        split="holdout",
    ),
    BenchTask(
        "holdout_resilience_pgid_timeout_and_deadlock",
        "resilience",
        "Short-timeout deadlock triage, zero orphan grandchild PIDs & clean re-run",
        setup_holdout_resilience_pgid_timeout_and_deadlock,
        timeout_s=90,
        max_steps=20,
        split="holdout",
    ),
]
