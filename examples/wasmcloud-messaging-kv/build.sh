#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

CALCIT_BIN="${CALCIT_BIN:-calcit}"
WASM_TOOLS_BIN="${WASM_TOOLS_BIN:-wasm-tools}"
WASH_BIN="${WASH_BIN:-wash}"

mkdir -p build

echo "[1/6] Feature-policy & type check (all defs)"
"$CALCIT_BIN" calcit.cirru --check-only --all-defs

echo "[2/6] Native :unit tests"
"$CALCIT_BIN" calcit.cirru test --tag unit --require-match

echo "[3/6] Emit Component core WASM module"
"$CALCIT_BIN" calcit.cirru wasm --boundary component --output build/core.wasm

echo "[4/6] Embed WIT world (messaging-kv) & package WASI Component"
"$WASM_TOOLS_BIN" component embed wit --world messaging-kv build/core.wasm -o build/embedded.wasm
"$WASM_TOOLS_BIN" component new build/embedded.wasm -o build/component.wasm

echo "[5/6] Validate Component & inspect WIT"
"$WASM_TOOLS_BIN" validate --features all build/component.wasm
"$WASM_TOOLS_BIN" component wit build/component.wasm

if command -v "$WASH_BIN" >/dev/null 2>&1; then
  echo "[6/6] Validate wadm.yaml with wash"
  "$WASH_BIN" app validate wadm.yaml
else
  echo "[6/6] Skipping wash app validate (wash not found in PATH)"
fi

echo "Built build/component.wasm successfully."
