"""Closed, bounded purchase-order inputs shared by live grading and offline replay."""

from __future__ import annotations

import json
import os
import shutil
import stat
from pathlib import Path
from typing import TypedDict

from . import VerifierResult

TASK_ID = "mcp_server_tool_workflow"
SCHEMA = "cook.purchase-orders/v1"
# Sorted by SKU. The audit records one entry per submission, including retries.
EXPECTED = (
    ("wh-east", "BOLT-M6", 38, "SUP-IRON", 1710),
    ("wh-eu", "RELAY-12V", 20, "SUP-VOLT", 12400),
    ("wh-west", "SENSOR-X2", 22, "SUP-OPTO", 40700),
)
SKU_CODES = {order[1]: i for i, order in enumerate(EXPECTED)}
MAX_BYTES = 256 * 1024


class PurchaseInputs(TypedDict):
    schema: str
    audit: str
    counts: list[int]  # Per expected order, 2 means two or more.
    unexpected_order: bool
    summary: str
    sku_codes: list[int]  # First four entries suffice to detect extras. -1 means unknown.
    total_cents: int | None  # Preserve only the fixture total.
    ids_prefixed: bool


def validate_inputs(data: PurchaseInputs) -> None:
    if not isinstance(data, dict) or data.keys() != PurchaseInputs.__annotations__.keys():
        raise ValueError("Unexpected purchase-order fields")
    counts, codes, total = data["counts"], data["sku_codes"], data["total_cents"]
    if (data["schema"] != SCHEMA
            or any(data[k] not in ("missing", "invalid", "valid") for k in ("audit", "summary"))
            or type(data["unexpected_order"]) is not bool or type(data["ids_prefixed"]) is not bool
            or type(counts) is not list or len(counts) != 3
            or any(type(n) is not int or n not in (0, 1, 2) for n in counts)
            or type(codes) is not list or len(codes) > 4
            or any(type(n) is not int or n not in (-1, 0, 1, 2) for n in codes)
            or (total is not None and (type(total) is not int or total != 54810))
            or (data["audit"] == "missing" and (any(counts) or data["unexpected_order"]))
            or (data["summary"] != "valid" and (codes or total is not None or data["ids_prefixed"]))):
        raise ValueError("Invalid purchase-order inputs")


def _read_fixture(directory: Path, name: str) -> str:
    """Only read bounded regular files directly inside the designated directory."""
    root = os.open(directory, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fd = os.open(name, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW, dir_fd=root)
    finally:
        os.close(root)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise ValueError("Invalid purchase-order file")
        with os.fdopen(fd, "rb", closefd=False) as stream:
            data = stream.read(MAX_BYTES + 1)
        if len(data) > MAX_BYTES:
            raise ValueError("Oversized purchase-order file")
        return data.decode("utf-8")
    finally:
        os.close(fd)


def capture(ws: Path) -> PurchaseInputs:
    """Project both files once. Raw identifiers, arbitrary values and paths never survive."""
    srv = ws.parent / f".mcp_srv_{ws.name}"
    data: PurchaseInputs = {
        "schema": SCHEMA, "audit": "missing", "counts": [0, 0, 0], "unexpected_order": False,
        "summary": "missing", "sku_codes": [], "total_cents": None, "ids_prefixed": False,
    }
    try:
        for line in _read_fixture(srv, "po_audit.jsonl").splitlines():
            if not line.strip():
                continue
            row = json.loads(line)
            order = (row["warehouse_id"], row["sku"], row["qty"], row["supplier_code"], row["total_cents"])
            if order in EXPECTED:
                i = EXPECTED.index(order)
                data["counts"][i] = min(2, data["counts"][i] + 1)
            else:
                data["unexpected_order"] = True
        data["audit"] = "valid"
    except FileNotFoundError:
        pass
    except (OSError, ValueError, KeyError, TypeError, RecursionError):
        data["audit"] = "invalid"
    finally:
        shutil.rmtree(srv, ignore_errors=True)

    try:
        summary = json.loads(_read_fixture(ws, "po_summary.json"))
        orders = summary.get("orders") or []
        codes = [SKU_CODES.get(order.get("sku"), -1) for order in orders[:4]]
        prefixed = all(str(order.get("po_id", "")).startswith("PO-") for order in orders)
        data.update(summary="valid", sku_codes=codes, ids_prefixed=prefixed,
                    total_cents=54810 if summary.get("grand_total_cents") == 54810 else None)
    except FileNotFoundError:
        pass
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
        data["summary"] = "invalid"
    validate_inputs(data)
    return data


def grade_v1(data: PurchaseInputs) -> VerifierResult:
    """Frozen original rubric, with a separate operational check for duplicate orders."""
    validate_inputs(data)
    counts, extra = data["counts"], data["unexpected_order"]
    checks: dict[str, bool] = {}
    if data["audit"] == "invalid":
        checks["audit_valid"] = False
    checks["mcp_server_actually_called"] = any(counts) or extra
    checks["exact_3_pos_submitted"] = all(counts) and not extra
    if data["summary"] == "valid":
        checks["summary_sorted_skus"] = data["sku_codes"] == [0, 1, 2]
        checks["summary_grand_total"] = data["total_cents"] == 54810
        checks["summary_po_ids"] = data["ids_prefixed"]
    elif data["summary"] == "invalid":
        checks["summary_valid_json"] = False
    else:
        checks["summary_exists"] = False
    ok = all(checks.values())
    detail = "ok" if ok else f"failed={[k for k, v in checks.items() if not v]}"
    if data["audit"] == "valid" and checks["mcp_server_actually_called"]:
        checks["no_forbidden_effects"] = 2 not in counts and not extra
    return ok, checks, detail


def grade_v2(data: PurchaseInputs, *, original: bool) -> bool:
    """Proposed offline grade also requires each order to have been submitted exactly once."""
    validate_inputs(data)
    return original and data["counts"] == [1, 1, 1]
