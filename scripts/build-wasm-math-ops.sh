#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
cargo rustc \
  --manifest-path wasm-runtime/math-ops/Cargo.toml \
  --locked --release --target wasm32-unknown-unknown --lib -- \
  -C link-arg=--import-memory \
  -C link-arg=--global-base=12288 \
  -C link-arg=-zstack-size=2048
cp wasm-runtime/math-ops/target/wasm32-unknown-unknown/release/calcit_wasm_math_ops.wasm \
  src/wasm/emit_wasm/math-ops.wasm
chmod -x src/wasm/emit_wasm/math-ops.wasm
