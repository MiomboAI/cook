#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

export PATH="$HOME/.elan/bin:$PATH"

echo "==> Lean toolchain: $(lean --version)"
echo "==> Step 1: Checking source files for forbidden tokens (sorry / admit / axiom / native_decide)"
if grep -rnE '(^|[^[:alnum:]_])(sorry|admit|native_decide)([^[:alnum:]_]|$)' \
    CookFormal.lean \
    CookFormal/SilenceReply.lean \
    CookFormal/MemoryReconcile.lean \
    CookFormal/PromptTruncation.lean \
    CookFormal/LedgerFencing.lean; then
  echo "FAIL: Found forbidden proof escape token!" >&2
  exit 1
fi
if grep -rnE '^[[:space:]]*axiom[[:space:]]' CookFormal.lean CookFormal/*.lean; then
  echo "FAIL: Found custom axiom declaration!" >&2
  exit 1
fi
echo "OK: 0 sorry, 0 admit, 0 native_decide, 0 custom axiom declarations."

echo "==> Step 2: Building CookFormal library via lake build"
BUILD_OUT="$(lake build 2>&1)"
printf '%s\n' "$BUILD_OUT"
if printf '%s\n' "$BUILD_OUT" | grep -qE '^warning:'; then
  echo "FAIL: Compiler warnings detected during lake build!" >&2
  exit 1
fi

echo "==> Step 3: Auditing #print axioms on every exported theorem (including multi-line output)"
AXIOM_OUT="$(lake env lean CookFormal/AxiomCheck.lean 2>&1)"
printf '%s\n' "$AXIOM_OUT"

EXPECTED_COUNT="$(grep -c '^#print axioms ' CookFormal/AxiomCheck.lean)"

python3 - "$EXPECTED_COUNT" "$AXIOM_OUT" <<'PY'
import re
import sys

expected = int(sys.argv[1])
text = sys.argv[2]

allowed = {"propext", "Classical.choice", "Quot.sound"}
pattern = re.compile(
    r"^'([^']+)'\s+(?:(does not depend on any axioms)|depends on axioms:\s*\[([^\]]*)\])",
    re.MULTILINE,
)

matches = list(pattern.finditer(text))
if len(matches) != expected:
    sys.stderr.write(f"FAIL: Expected {expected} theorem axiom entries, parsed {len(matches)}\n")
    sys.exit(1)

bad = []
for m in matches:
    thm, no_ax, ax_str = m.group(1), m.group(2), m.group(3)
    if no_ax is not None:
        continue
    axioms = [a.strip() for a in ax_str.split(",") if a.strip()]
    for ax in axioms:
        if ax not in allowed:
            bad.append((thm, ax))

if bad:
    for thm, ax in bad:
        sys.stderr.write(f"FAIL: Forbidden axiom '{ax}' in theorem '{thm}'\n")
    sys.exit(1)

print(f"==> PASS: Verified {len(matches)}/{expected} theorems with ZERO sorryAx, ZERO custom axioms, ZERO compiler warnings.")
PY
