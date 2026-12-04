#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
dest=crates/calcit-wasm/src/emit_wasm
runtime=wasm-runtime/http-outgoing
cargo metadata --locked --format-version 1 > "$out/packages.json"
bindgen="$(python3 - "$out/packages.json" <<'PY'
import json, sys
from pathlib import Path
(package,) = [p for p in json.load(open(sys.argv[1]))["packages"] if p["name"] == "calcit-bindgen"]
print(Path(package["manifest_path"]).parent / "src")
PY
)"
mkdir -p "$out/wit/deps"
cp "$bindgen"/wasi_http_wit/*.wit "$bindgen"/wasi_db_wit/db.wit "$runtime/wit/outgoing.wit" "$out/wit/deps/"
cat > "$out/wit/service.wit" <<'WIT'
package calcit:service;
world outgoing {
  include calcit:db/http-service@0.1.0;
  import calcit:http/upstream@0.1.0;
  import wasi:cli/environment@0.2.12;
}
WIT
wasm-tools component embed "$out/wit" --only-custom -o "$dest/http-service.section"
cargo build --locked --release --lib --manifest-path "$runtime/Cargo.toml" --target wasm32-unknown-unknown --target-dir "$out/target"
wasm-tools component new "$out/target/wasm32-unknown-unknown/release/calcit_wasm_http_outgoing.wasm" -o "$dest/http-outgoing.wasm"
