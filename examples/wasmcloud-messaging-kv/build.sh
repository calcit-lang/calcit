#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

CALCIT_BIN="${CALCIT_BIN:-calcit}"
WASM_TOOLS_BIN="${WASM_TOOLS_BIN:-wasm-tools}"

mkdir -p build

echo "[1/4] Feature-policy (:ambient-io/:dynamic/:global-state/:trap) & type check (all defs)"
"$CALCIT_BIN" calcit.cirru --check-only --all-defs

echo "[2/4] Native :unit tests"
"$CALCIT_BIN" calcit.cirru test --tag unit --require-match

echo "[3/4] Build WASI Component directly via automatic WIT world assembly (--world component)"
"$CALCIT_BIN" calcit.cirru wasi --world component --output build/component.wasm

echo "[4/4] Optional external validation & WIT inspection (wasm-tools)"
if command -v "$WASM_TOOLS_BIN" >/dev/null 2>&1; then
  "$WASM_TOOLS_BIN" validate --features all build/component.wasm
  "$WASM_TOOLS_BIN" component wit build/component.wasm
else
  echo "wasm-tools not found; skipping optional external inspection."
fi

echo "Built build/component.wasm successfully."
