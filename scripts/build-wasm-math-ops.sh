#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
TARGET_DIR="${CARGO_TARGET_DIR:-wasm-runtime/math-ops/target}"
cargo rustc \
  --manifest-path wasm-runtime/math-ops/Cargo.toml \
  --target-dir "$TARGET_DIR" \
  --locked --release --target wasm32-unknown-unknown --lib -- \
  -C link-arg=--import-memory \
  -C link-arg=--global-base=12288 \
  -C link-arg=-zstack-size=2048
cp "$TARGET_DIR/wasm32-unknown-unknown/release/calcit_wasm_math_ops.wasm" \
  crates/calcit-wasm/src/emit_wasm/math-ops.wasm
chmod -x crates/calcit-wasm/src/emit_wasm/math-ops.wasm
