#!/bin/sh
# Install the Cook static release binary with SHA-256 verification.
#
#   curl -LsSf https://raw.githubusercontent.com/MiomboAI/cook/main/install.sh | sh
#
# Optional environment variables:
#   COOK_VERSION   Release tag to install (default: v0.7.1)
#   COOK_BIN_DIR   Destination directory  (default: $HOME/.local/bin)
#
# For full agent-assisted setup (Slack, Board UI, always-on systemd/LaunchAgent,
# and coding CLI subscription workers), hand INSTALL.md to any coding agent:
#   "Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md and set up Cook for me."
set -eu

VERSION="${COOK_VERSION:-v0.7.1}"
BIN_DIR="${COOK_BIN_DIR:-${HOME}/.local/bin}"
BASE_URL="https://github.com/MiomboAI/cook/releases/download/${VERSION}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "${OS}:${ARCH}" in
  Darwin:arm64|Darwin:aarch64)
    ASSET="cook-${VERSION}-aarch64-apple-darwin"
    ;;
  Linux:x86_64|Linux:amd64)
    ASSET="cook-${VERSION}-x86_64-unknown-linux-musl"
    ;;
  *)
    echo "No prebuilt binary for ${OS}/${ARCH}." >&2
    echo "Build from source instead (requires Rust 1.91+):" >&2
    echo "  git clone https://github.com/MiomboAI/cook.git && cd cook && cargo build --release" >&2
    exit 1
    ;;
esac

fetch() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$1" -o "$2"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$2" "$1"
  else
    echo "error: curl or wget is required to download Cook" >&2
    exit 1
  fi
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    echo "error: sha256sum or shasum is required to verify download integrity" >&2
    exit 1
  fi
}

TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

echo "Downloading Cook ${VERSION} (${ASSET})..."
fetch "${BASE_URL}/${ASSET}" "${TMPDIR}/cook"
fetch "${BASE_URL}/SHA256SUMS.txt" "${TMPDIR}/SHA256SUMS.txt"

EXPECTED="$(awk -v a="$ASSET" '{sub(/^\*/, "", $2); if ($2 == a) print $1}' "${TMPDIR}/SHA256SUMS.txt")"
if [ -z "$EXPECTED" ]; then
  echo "error: ${ASSET} not found in SHA256SUMS.txt" >&2
  exit 1
fi

ACTUAL="$(sha256_file "${TMPDIR}/cook")"
if [ "$EXPECTED" != "$ACTUAL" ]; then
  echo "error: SHA-256 mismatch for ${ASSET} (expected ${EXPECTED}, got ${ACTUAL})" >&2
  exit 1
fi

chmod 755 "${TMPDIR}/cook"
"${TMPDIR}/cook" selftest >/dev/null

mkdir -p "$BIN_DIR"
mv "${TMPDIR}/cook" "${BIN_DIR}/cook"

echo "Installed $("${BIN_DIR}/cook" --version) to ${BIN_DIR}/cook (SHA-256 verified, selftest OK)."
case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *)
    echo "Add ${BIN_DIR} to your PATH:"
    echo "  export PATH=\"${BIN_DIR}:\$PATH\""
    ;;
esac
echo ""
echo "Next — hand INSTALL.md to Antigravity, Claude Code, or Codex to wire your signed-in CLI:"
echo "  Read https://raw.githubusercontent.com/MiomboAI/cook/main/INSTALL.md and set up Cook with this signed-in CLI and my subscription."
