#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
readonly CALCIT_BIN="${CALCIT_BIN:-$PWD/target/debug/calcit}"
readonly SNAPSHOT="$PWD/examples/wasi-command/calcit.cirru"
readonly FIXTURES="$PWD/examples/wasi-command"
readonly WASMTIME_BIN="${WASMTIME_CLI:-wasmtime}"
readonly CASE_ROOT=$(mktemp -d "$PWD/target/wasi03-manifest.XXXXXX")
trap 'rm -rf "$CASE_ROOT"' EXIT

prepare_case() {
  local case_dir="$CASE_ROOT/$1"
  mkdir -p "$case_dir/workspace"
  if [[ "$2" != "missing" ]]; then
    cp "$FIXTURES/manifest-$2.cirru" "$case_dir/workspace/input.cirru"
  fi
}

expect_status() {
  local expected="$1"
  shift
  local actual=0
  "$@" >"$CASE_ROOT/stdout" 2>"$CASE_ROOT/stderr" || actual=$?
  if [[ "$actual" -ne "$expected" ]]; then
    echo "expected exit $expected, got $actual: $*" >&2
    sed -n '1,20p' "$CASE_ROOT/stderr" >&2
    exit 1
  fi
}

run_component() {
  "$WASMTIME_BIN" run -S p3 \
    -W component-model-async-stackful=y \
    -W component-model-more-async-builtins=y \
    --dir "$CASE_ROOT/$1/workspace::/workspace" \
    "$CASE_ROOT/component/program.wasm"
}

"$CALCIT_BIN" --init-fn app.main/manifest-main! wasi "$SNAPSHOT" \
  --boundary component --check-only --emit-path "$CASE_ROOT/check"
test ! -e "$CASE_ROOT/check/program.wasm"
"$CALCIT_BIN" --init-fn app.main/manifest-main! wasi "$SNAPSHOT" \
  --boundary component --emit-path "$CASE_ROOT/component"

prepare_case valid input
expect_status 0 run_component valid
cmp "$FIXTURES/manifest-output.cirru" "$CASE_ROOT/valid/workspace/output.cirru"
grep -Fxq 'Manifest-written' "$CASE_ROOT/stdout"

prepare_case invalid invalid
expect_status 65 run_component invalid
test ! -e "$CASE_ROOT/invalid/workspace/output.cirru"

prepare_case missing missing
expect_status 66 run_component missing
test ! -e "$CASE_ROOT/missing/workspace/output.cirru"

prepare_case output-denied input
mkdir "$CASE_ROOT/output-denied/workspace/output.cirru"
expect_status 73 run_component output-denied

prepare_case no-preopen input
expect_status 66 "$WASMTIME_BIN" run -S p3 \
  -W component-model-async-stackful=y \
  -W component-model-more-async-builtins=y \
  "$CASE_ROOT/component/program.wasm"
test ! -e "$CASE_ROOT/no-preopen/workspace/output.cirru"

"$CALCIT_BIN" --init-fn app.main/method-eval-main! wasi "$SNAPSHOT" \
  --boundary component --check-only --emit-path "$CASE_ROOT/method-eval-check"
test ! -e "$CASE_ROOT/method-eval-check/program.wasm"
"$CALCIT_BIN" --init-fn app.main/method-eval-main! wasi "$SNAPSHOT" \
  --boundary component --emit-path "$CASE_ROOT/method-eval"
"$WASMTIME_BIN" run -S p3 \
  -W component-model-async-stackful=y \
  -W component-model-more-async-builtins=y \
  "$CASE_ROOT/method-eval/program.wasm" >"$CASE_ROOT/method-eval-output"
markers=$(grep -Ex 'receiver|argument|api!' "$CASE_ROOT/method-eval-output")
[[ "$markers" == $'receiver\nargument\napi!' ]]

# Smoke-test all 6 WASI 0.3.1 FsPath parity methods inside a preopened temp dir
mkdir -p "$CASE_ROOT/fspath-parity/workspace"
cat >"$CASE_ROOT/fspath-parity.cirru" <<'EOF'
{} (:package |wasi-fspath-parity)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                nested $ fs:path |workspace/a/b/c
                file1 $ fs:path |workspace/a/b/c/data.bin
                file2 $ fs:path |workspace/a/b/c/moved.bin
                outside $ fs:path |outside/nope
                payload $ &buffer 0 255 128 42
                _ $ assert= false (.exists? nested)
                _ $ assert= false (.exists? outside)
                _ $ assert= true (.ok? (.create-dir-all! nested))
                _ $ assert= true (.exists? nested)
                _ $ assert= true (.ok? (.create-dir-all! nested))
                _ $ assert= true (.err? (.create-dir-all! outside))
                _ $ assert= true (.ok? (.write-bytes! file1 payload))
                _ $ assert= true (.exists? file1)
                _ $ assert= true (.err? (.create-dir-all! file1))
                read1 $ .read-bytes file1
                _ $ assert= true $ match read1
                  (:ok buf) (&= buf payload)
                  (:err _) false
                _ $ assert= true (.ok? (.rename! file1 file2))
                _ $ assert= false (.exists? file1)
                _ $ assert= true (.exists? file2)
                read2 $ .read-bytes file2
                _ $ assert= true $ match read2
                  (:ok buf) (&= buf payload)
                  (:err _) false
                _ $ assert= true (.err? (.rename! file1 file2))
                _ $ assert= true (.ok? (.remove-file! file2))
                _ $ assert= false (.exists? file2)
                _ $ assert= true (.err? (.remove-file! file2))
              println |fspath-parity-ok
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
EOF

"$CALCIT_BIN" wasi "$CASE_ROOT/fspath-parity.cirru" --boundary component --emit-path "$CASE_ROOT/fspath-parity-out"
"$WASMTIME_BIN" run -S p3 \
  -W component-model-async-stackful=y \
  -W component-model-more-async-builtins=y \
  --dir "$CASE_ROOT/fspath-parity/workspace::/workspace" \
  "$CASE_ROOT/fspath-parity-out/program.wasm" >"$CASE_ROOT/fspath-parity-stdout"
grep -Fxq 'fspath-parity-ok' "$CASE_ROOT/fspath-parity-stdout"

# Core browser WASM must reject FsPath parity methods with E_WASM_CAPABILITY
if core_err=$("$CALCIT_BIN" wasm "$CASE_ROOT/fspath-parity.cirru" --check-only --emit-path "$CASE_ROOT/fspath-parity-core" 2>&1); then
  echo "expected core calcit wasm to reject FsPath parity methods" >&2
  exit 1
fi
grep -q 'E_WASM_CAPABILITY' <<<"$core_err"

