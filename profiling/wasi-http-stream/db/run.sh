#!/usr/bin/env bash
set -euo pipefail
bindgen="$(cd "${1:?pass a calcit-bindgen checkout with the P3 database runner}" && pwd)"
cd "$(dirname "$0")"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
mkdir -p "$out"/{components,wit/deps,host/tests}
cp world.wit "$out/wit"
cp "$bindgen/src/wasi_db_wit/db.wit" "$bindgen"/src/wasi_http_wit/*.wit "$out/wit/deps/"
# Use the production WIT shipped by the adapter's locked wasip3 dependency.
cargo metadata --locked --format-version 1 --manifest-path ../Cargo.toml > "$out/guest-metadata.json"
python3 - "$out/guest-metadata.json" "$out/wit/deps/random-p3.wit" <<'PYTHON'
import json
from pathlib import Path
import shutil
import sys

(pack,) = [p for p in json.loads(Path(sys.argv[1]).read_text())["packages"] if p["name"] == "wasip3"]
shutil.copyfile(Path(pack["manifest_path"]).parent / "wit/deps/random.wit", sys.argv[2])
PYTHON
calcit ffi export --boundary component > "$out/interface.cirru"
cargo run --quiet --locked --manifest-path "$bindgen/Cargo.toml" --bin calcit-bindgen -- \
  validate "$out/interface.cirru" --wit "$out/wit"
calcit wasm --boundary component --emit-path "$out"
wasm-tools component embed "$out/wit" "$out/program.wasm" -o "$out/business-core.wasm"
wasm-tools component new "$out/business-core.wasm" -o "$out/components/routing.wasm"
cargo rustc --features upstream --manifest-path ../Cargo.toml --locked --release --target wasm32-unknown-unknown --target-dir "$out/guest" -- -C link-arg=--max-memory=1835008
wasm-tools component embed ../transform-import.wit "$out/guest/wasm32-unknown-unknown/release/p3_echo.wasm" -o "$out/http-core.wasm"
wasm-tools component new "$out/http-core.wasm" -o "$out/http.wasm"
wasm-tools compose "$out/http.wasm" -p "$out/components" -o "$out/service.wasm"

# Use the selected host checkout and its dependency resolutions in an isolated test crate.
ln -s "$bindgen" "$out/host/bindgen"
cp "$bindgen/Cargo.lock" "$out/host/"
cp verify.rs "$out/host/tests/business.rs"
cat > "$out/host/Cargo.toml" <<'TOML'
[package]
name = "calcit-stream-db-acceptance"
version = "0.0.0"
edition = "2024"
[dev-dependencies]
calcit-bindgen = { path = "bindgen", features = ["wasmtime-db"] }
wasmtime = { version = "=48.0.7", default-features = false, features = ["component-model", "component-model-async", "cranelift", "runtime", "std"] }
http = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
TOML
CALCIT_HTTP_ADAPTER="$out/http-core.wasm" CALCIT_STREAM_DB_COMPONENT="$out/service.wasm" cargo test --manifest-path "$out/host/Cargo.toml" --test business -- --nocapture
