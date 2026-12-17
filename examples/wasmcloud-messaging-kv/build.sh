#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

CALCIT_BIN="${CALCIT_BIN:-calcit}"
WASM_TOOLS_BIN="${WASM_TOOLS_BIN:-wasm-tools}"

mkdir -p build

echo "[1/5] Feature-policy (:dynamic/:global-state/:trap) & type check (all defs)"
"$CALCIT_BIN" calcit.cirru --check-only --all-defs

echo "[2/5] Native :unit tests"
"$CALCIT_BIN" calcit.cirru test --tag unit --require-match

echo "[3/5] Emit Component core WASM module"
"$CALCIT_BIN" calcit.cirru wasm --boundary component --output build/core.wasm

echo "[4/5] Embed WIT world (messaging-kv) & package WASI Component"
"$WASM_TOOLS_BIN" component embed wit --world messaging-kv build/core.wasm -o build/embedded.wasm
"$WASM_TOOLS_BIN" component new build/embedded.wasm -o build/component.wasm

echo "[5/5] Validate Component & inspect WIT"
"$WASM_TOOLS_BIN" validate --features all build/component.wasm
"$WASM_TOOLS_BIN" component wit build/component.wasm

echo "Built build/component.wasm successfully."
