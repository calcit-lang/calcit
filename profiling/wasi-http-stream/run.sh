#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
mkdir "$out/components"
calcit wasm --boundary component --emit-path "$out"
wasm-tools component embed transform.wit "$out/program.wasm" -o "$out/business-core.wasm"
wasm-tools component new "$out/business-core.wasm" -o "$out/components/routing.wasm"
cargo build --locked --release --target wasm32-unknown-unknown --target-dir "$out/target"
wasm-tools component embed transform-import.wit "$out/target/wasm32-unknown-unknown/release/p3_echo.wasm" -o "$out/http-core.wasm"
wasm-tools component new "$out/http-core.wasm" -o "$out/http.wasm"
wasm-tools compose "$out/http.wasm" -p "$out/components" -o "$out/service.wasm"
# Fixed seconds and fractional seconds catch swapped fields and rounding regressions.
python3 - "$out/components/routing.wasm" <<'PYTHON'
import subprocess
import sys
for args, expected in [("1796130822,123456789", 1796130822123), ("-1,999999999", -1)]:
    output = subprocess.check_output(["wasmtime", "run", "--invoke", f"epoch-millis({args})", sys.argv[1]])
    assert float(output) == expected, (args, output)
PYTHON
python3 verify.py "$out/service.wasm"
