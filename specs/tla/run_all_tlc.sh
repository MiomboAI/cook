#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TLA2TOOLS_JAR="${TLA2TOOLS_JAR:-/root/.gemini/antigravity-cli/brain/15260865-92c4-4c61-b4c1-5cbd2edfbea9/scratch/tools/tla2tools.jar}"
JAVA_BIN="${JAVA_BIN:-/usr/bin/java}"
WORKERS="${TLC_WORKERS:-2}"

if [[ ! -f "$TLA2TOOLS_JAR" ]]; then
    echo "ERROR: tla2tools.jar not found at $TLA2TOOLS_JAR" >&2
    exit 1
fi

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/cook-tlc.XXXXXX")"
trap 'rm -rf "$TMP_ROOT"' EXIT

MODELS=(
    "DeliveryAndSilence"
    "Layer0Promotion"
    "RecurringTimer"
    "RallyProtocol"
)

extract_stats() {
    local log="$1"
    local line
    line="$(grep -E 'states generated, .* distinct states found' "$log" | tail -n 1 || true)"
    if [[ -n "$line" ]]; then
        echo "$line"
    else
        echo "(stats unavailable)"
    fi
}

echo "=== Running Cook & Rally TLA+ Model Checks (workers=${WORKERS}) ==="
echo ""

for model in "${MODELS[@]}"; do
    tla="${SCRIPT_DIR}/${model}.tla"
    clean_cfg="${SCRIPT_DIR}/${model}.cfg"
    buggy_cfg="${SCRIPT_DIR}/${model}_Buggy.cfg"

    clean_meta="${TMP_ROOT}/${model}_clean_meta"
    clean_log="${TMP_ROOT}/${model}_clean.log"
    mkdir -p "$clean_meta"

    echo "--- [CLEAN] ${model} (${model}.cfg) ---"
    if ! "$JAVA_BIN" -XX:+UseParallelGC -cp "$TLA2TOOLS_JAR" tlc2.TLC \
        -workers "$WORKERS" -deadlock -cleanup -noGenerateSpecTE -metadir "$clean_meta" \
        -config "$clean_cfg" "$tla" >"$clean_log" 2>&1; then
        echo "FAIL: Clean model ${model} failed!" >&2
        cat "$clean_log" >&2
        exit 1
    fi
    if ! grep -q "Model checking completed. No error has been found." "$clean_log"; then
        echo "FAIL: Clean model ${model} did not report clean completion!" >&2
        cat "$clean_log" >&2
        exit 1
    fi
    echo "  PASS (0 violations): $(extract_stats "$clean_log")"

    buggy_meta="${TMP_ROOT}/${model}_buggy_meta"
    buggy_log="${TMP_ROOT}/${model}_buggy.log"
    mkdir -p "$buggy_meta"

    echo "--- [BUGGY PROBE] ${model} (${model}_Buggy.cfg) ---"
    set +e
    "$JAVA_BIN" -XX:+UseParallelGC -cp "$TLA2TOOLS_JAR" tlc2.TLC \
        -workers "$WORKERS" -deadlock -cleanup -noGenerateSpecTE -metadir "$buggy_meta" \
        -config "$buggy_cfg" "$tla" >"$buggy_log" 2>&1
    rc=$?
    set -e
    if [[ "$rc" -eq 0 ]]; then
        echo "FAIL: Buggy model ${model}_Buggy unexpectedly passed with 0 violations!" >&2
        cat "$buggy_log" >&2
        exit 1
    fi
    violated="$(grep -E '^Error: Invariant .* is violated\.' "$buggy_log" | head -n 1 || true)"
    if [[ -z "$violated" ]]; then
        echo "FAIL: Buggy model ${model}_Buggy errored for non-invariant reason (rc=${rc})!" >&2
        cat "$buggy_log" >&2
        exit 1
    fi
    echo "  CAUGHT: ${violated}"
    echo "  Stats:  $(extract_stats "$buggy_log")"
    echo ""
done

echo "=== ALL 4 CLEAN MODELS PASSED (0 VIOLATIONS) AND ALL 4 BUGGY PROBES CAUGHT ==="
