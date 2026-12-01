#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "=== [1/4] Static Analysis (Clippy if installed, else cargo check -D warnings) ==="
if cargo clippy --version >/dev/null 2>&1; then
  cargo clippy --workspace --all-targets -- -D warnings
else
  echo "(cargo-clippy not installed on toolchain; running RUSTFLAGS='-D warnings' cargo check --workspace --all-targets)"
  RUSTFLAGS="-D warnings" cargo check --workspace --all-targets
fi

echo "=== [2/4] Cargo Test (full 14-crate workspace, warnings denied) ==="
RUSTFLAGS="-D warnings" cargo test --workspace

echo "=== [3/4] CLI Binary & Live MCP Smoke Checks ==="
cargo build -p athena-cli
ATHENA_BIN="./target/debug/athena"
"$ATHENA_BIN" --help >/dev/null
TMP_DB="$(mktemp -t athena_smoke).db"
trap 'rm -f "$TMP_DB"' EXIT
"$ATHENA_BIN" --db "$TMP_DB" status >/dev/null
CAP_OUT="$("$ATHENA_BIN" --db "$TMP_DB" mcp-call athena_orchestrator_capabilities '{}')"
echo "$CAP_OUT" | grep -q "models"
echo "MCP smoke check OK (athena_orchestrator_capabilities returned model catalog)."

echo "=== [4/4] Desktop Binary Check ==="
RUSTFLAGS="-D warnings" cargo check -p athena-app

echo "=== Athena ADE Release Check PASSED ==="
