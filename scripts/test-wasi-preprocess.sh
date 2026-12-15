#!/usr/bin/env bash
# Reproduce snapshot preprocessing through the feature-gated internal harness.
set -euo pipefail

readonly TARGET="wasm32-wasip1"
readonly FIXTURE="calcit/test-wasi-preprocess.cirru"
readonly HARNESS_BIN_NAME="calcit-wasi-preprocess-harness"
readonly HARNESS_FEATURE="internal-wasi-preprocess-harness"
readonly WASM_BIN="${CARGO_TARGET_DIR:-target}/${TARGET}/debug/${HARNESS_BIN_NAME}.wasm"
readonly COMMAND_FIXTURE="calcit/test-wasi-command.cirru"
readonly COMMAND_OUT="${CARGO_TARGET_DIR:-target}/wasi-command-smoke"
readonly COMMAND_STDOUT="${COMMAND_OUT}/stdout.txt"
readonly COMMAND_STDERR="${COMMAND_OUT}/stderr.txt"
readonly COMMAND_MISSING_STDOUT="${COMMAND_OUT}/missing-env-stdout.txt"
readonly EDN_FORMAT_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-format-smoke"
readonly EDN_FORMAT_STDOUT="${EDN_FORMAT_OUT}/stdout.txt"
readonly EDN_FORMAT_NATIVE_RAW_STDOUT="${EDN_FORMAT_OUT}/native-raw-stdout.txt"
readonly EDN_FORMAT_NATIVE_STDOUT="${EDN_FORMAT_OUT}/native-stdout.txt"
readonly EDN_FORMAT_LIMIT_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-format-limit"
readonly EDN_PARSE_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-parse-smoke"
readonly EDN_PARSE_STDOUT="${EDN_PARSE_OUT}/stdout.txt"
readonly EDN_PARSE_LIMIT_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-parse-limit"
readonly EDN_PARSE_LIMIT_STDOUT="${EDN_PARSE_LIMIT_OUT}/stdout.txt"
readonly EDN_PARSE_LIST_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-parse-list"
readonly EDN_PARSE_LIST_STDOUT="${EDN_PARSE_LIST_OUT}/stdout.txt"
readonly EDN_PARSE_LIST_LIMIT_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-parse-list-limit"
readonly EDN_PARSE_LIST_LIMIT_STDOUT="${EDN_PARSE_LIST_LIMIT_OUT}/stdout.txt"
readonly EDN_PARSE_MAP_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-parse-map"
readonly EDN_PARSE_MAP_STDOUT="${EDN_PARSE_MAP_OUT}/stdout.txt"
readonly EDN_PARSE_MAP_LIMIT_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-parse-map-limit"
readonly EDN_PARSE_MAP_LIMIT_STDOUT="${EDN_PARSE_MAP_LIMIT_OUT}/stdout.txt"
readonly EDN_STRUCT_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-struct-roundtrip"
readonly EDN_STRUCT_STDOUT="${EDN_STRUCT_OUT}/stdout.txt"
readonly EDN_NOMINAL_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-nominal-roundtrip"
readonly EDN_NOMINAL_STDOUT="${EDN_NOMINAL_OUT}/stdout.txt"
readonly EDN_FORMAT_ONLY_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-format-only"
readonly EDN_FORMAT_ONLY_STDOUT="${EDN_FORMAT_ONLY_OUT}/stdout.txt"
readonly EDN_ENUM_ARITY_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-enum-arity"
readonly EDN_ENUM_ARITY_STDOUT="${EDN_ENUM_ARITY_OUT}/stdout.txt"
readonly EDN_FILE_OUT="${CARGO_TARGET_DIR:-target}/wasi-edn-file-roundtrip"
readonly EDN_FILE_STDOUT="${EDN_FILE_OUT}/stdout.txt"
readonly EDN_FILE_INVALID_STDOUT="${EDN_FILE_OUT}/invalid-stdout.txt"
readonly NUMBER_FITS_UNKNOWN_OUT="${CARGO_TARGET_DIR:-target}/wasi-number-fits-unknown"
readonly NUMBER_FITS_UNKNOWN_STDOUT="${NUMBER_FITS_UNKNOWN_OUT}/stdout.txt"
readonly EXIT_OUT="${CARGO_TARGET_DIR:-target}/wasi-exit-smoke"
readonly INVALID_EXIT_OUT="${CARGO_TARGET_DIR:-target}/wasi-invalid-exit-smoke"
readonly INVALID_EXIT_STDERR="${INVALID_EXIT_OUT}/stderr.txt"
readonly CLOCK_OUT="${CARGO_TARGET_DIR:-target}/wasi-clock-smoke"
readonly CLOCK_STDOUT="${CLOCK_OUT}/stdout.txt"
readonly FIXED_CLOCK_OUT="${CARGO_TARGET_DIR:-target}/wasi-fixed-clock-smoke"
readonly CORE_CLOCK_OUT="${CARGO_TARGET_DIR:-target}/core-clock-reject"
readonly WAIT_OUT="${CARGO_TARGET_DIR:-target}/wasi-wait-smoke"
readonly WAIT_STDOUT="${WAIT_OUT}/stdout.txt"
readonly FIXED_WAIT_OUT="${CARGO_TARGET_DIR:-target}/wasi-fixed-wait-smoke"
readonly FAILED_WAIT_OUT="${CARGO_TARGET_DIR:-target}/wasi-failed-wait-smoke"
readonly CORE_WAIT_OUT="${CARGO_TARGET_DIR:-target}/core-wait-reject"
readonly RANDOM_OUT="${CARGO_TARGET_DIR:-target}/wasi-random-smoke"
readonly RANDOM_STDOUT="${RANDOM_OUT}/stdout.txt"
readonly FIXED_RANDOM_OUT="${CARGO_TARGET_DIR:-target}/wasi-fixed-random-smoke"
readonly CORE_RANDOM_OUT="${CARGO_TARGET_DIR:-target}/core-random-reject"
readonly FILESYSTEM_OUT="${CARGO_TARGET_DIR:-target}/wasi-filesystem-smoke"
readonly FILESYSTEM_STDOUT="${FILESYSTEM_OUT}/stdout.txt"
readonly FILESYSTEM_DENIED_OUT="${CARGO_TARGET_DIR:-target}/wasi-filesystem-denied"
readonly FILESYSTEM_DENIED_STDOUT="${FILESYSTEM_DENIED_OUT}/stdout.txt"
readonly FILESYSTEM_TRAVERSAL_OUT="${CARGO_TARGET_DIR:-target}/wasi-filesystem-traversal"
readonly FILESYSTEM_TRAVERSAL_STDOUT="${FILESYSTEM_TRAVERSAL_OUT}/stdout.txt"
readonly FILESYSTEM_UTF8_OUT="${CARGO_TARGET_DIR:-target}/wasi-filesystem-invalid-utf8"
readonly FILESYSTEM_UTF8_STDOUT="${FILESYSTEM_UTF8_OUT}/stdout.txt"
readonly FILESYSTEM_ABSOLUTE_OUT="${CARGO_TARGET_DIR:-target}/wasi-filesystem-absolute"
readonly FILESYSTEM_ABSOLUTE_STDOUT="${FILESYSTEM_ABSOLUTE_OUT}/stdout.txt"
readonly CORE_FILESYSTEM_OUT="${CARGO_TARGET_DIR:-target}/core-filesystem-reject"
readonly READ_DIR_OUT="${CARGO_TARGET_DIR:-target}/wasi-read-dir-smoke"
readonly READ_DIR_STDOUT="${READ_DIR_OUT}/stdout.txt"
readonly READ_DIR_ERROR_OUT="${CARGO_TARGET_DIR:-target}/wasi-read-dir-error"
readonly CORE_READ_DIR_OUT="${CARGO_TARGET_DIR:-target}/core-read-dir-reject"
readonly STARTER_FIXTURE="examples/wasi-command/calcit.cirru"
readonly STARTER_OUT="${CARGO_TARGET_DIR:-target}/wasi-command-starter"
readonly STARTER_STDOUT="${STARTER_OUT}/stdout.txt"
readonly STARTER_STDERR="${STARTER_OUT}/stderr.txt"
readonly CHECK_ONLY_OUT="${CARGO_TARGET_DIR:-target}/wasi-check-only-smoke"
readonly NATIVE_HARNESS_BIN="${CARGO_TARGET_DIR:-target}/debug/${HARNESS_BIN_NAME}"
readonly CALCIT_BIN="${CALCIT_BIN:-${CARGO_TARGET_DIR:-target}/debug/calcit}"
# Linux `/tmp` makes the CLI warn about a snapshot in a global temporary directory.
mkdir -p "${CARGO_TARGET_DIR:-target}/tmp"
WASI_FS_HOST_DIR=$(cd "$(mktemp -d "${CARGO_TARGET_DIR:-target}/tmp/calcit-wasi-fs.XXXXXX")" && pwd)
readonly WASI_FS_HOST_DIR
trap 'rm -rf "$WASI_FS_HOST_DIR"' EXIT

command -v wasmtime >/dev/null

if [[ ! -x "$CALCIT_BIN" ]]; then
  cargo build --bin calcit
fi
"$CALCIT_BIN" --check-only "$FIXTURE"
cargo build --features "$HARNESS_FEATURE" --bin "$HARNESS_BIN_NAME" --target "$TARGET"

wasmtime run \
  --dir "$PWD/calcit::/workspace" \
  "$WASM_BIN" \
  --check-only "/workspace/$(basename "$FIXTURE")"

# The generated command module keeps the Preview 1 bridge internal and starts
# through the conventional no-argument `_start` export.
if [[ -x "$CALCIT_BIN" ]]; then
  cargo build --features "$HARNESS_FEATURE" --bin "$HARNESS_BIN_NAME"
else
  cargo build --features "$HARNESS_FEATURE" --bin "$HARNESS_BIN_NAME" --bin calcit
fi
"$CALCIT_BIN" "$COMMAND_FIXTURE" test --tag wasi --require-match
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --check-only --emit-path "$CHECK_ONLY_OUT"
if [[ -e "$CHECK_ONLY_OUT/program.wasm" ]]; then
  echo "WASI check-only unexpectedly wrote a module" >&2
  exit 1
fi
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --emit-path "$COMMAND_OUT"
wasmtime run \
  --env CALCIT_WASI_TEST_ENV=环境 \
  "$COMMAND_OUT/program.wasm" \
  alpha "参数" >"$COMMAND_STDOUT" 2>"$COMMAND_STDERR"
grep -Fxq "WASI-stdout: 你好" "$COMMAND_STDOUT"
grep -Fxq "WASI-echo" "$COMMAND_STDOUT"
grep -Fxq "WASI-env: 环境" "$COMMAND_STDOUT"
grep -Fxq "WASI-arg: alpha" "$COMMAND_STDOUT"
grep -Fxq "WASI-arg: 参数" "$COMMAND_STDOUT"
grep -Fxq "WASI-stderr: 42" "$COMMAND_STDERR"
[ "$(grep -Fc "WASI-arg: " "$COMMAND_STDOUT")" -eq 3 ]
[ "$(wc -l <"$COMMAND_STDERR")" -eq 1 ]
wasmtime run --env A=x "$COMMAND_OUT/program.wasm" >"$COMMAND_MISSING_STDOUT" 2>/dev/null
grep -Fxq "WASI-env: missing" "$COMMAND_MISSING_STDOUT"

# Exercise generic trait lowering through the current WASI component boundary.
trait_fixture="$WASI_FS_HOST_DIR/trait-to-string.cirru"
trait_output="$WASI_FS_HOST_DIR/trait-component"
cp calcit/add.cirru "$trait_fixture"
"$CALCIT_BIN" "$trait_fixture" edit def app.main/main! --overwrite --input-format cirru --code \
  'quote $ defn main! () (if (&= (to-string 42) |42) (println |WASI-trait-to-string:-ok) (quit! 1))'
"$CALCIT_BIN" "$trait_fixture" edit schema app.main/main! --input-format cirru --code \
  "quote \$ Fn (-> Unit) (:features :io)"
"$CALCIT_BIN" wasi --boundary component "$trait_fixture" --emit-path "$trait_output"
wasmtime run -W component-model-more-async-builtins=y -W component-model-async-stackful=y \
  "$trait_output/program.wasm" >"$WASI_FS_HOST_DIR/trait-stdout.txt"
grep -Fxq 'WASI-trait-to-string:-ok' "$WASI_FS_HOST_DIR/trait-stdout.txt"

native_exit_status=0
"$CALCIT_BIN" --init-fn app.main/exit-7! "$COMMAND_FIXTURE" >/dev/null 2>&1 || native_exit_status=$?
if [[ "$native_exit_status" -ne 7 ]]; then
  echo "native quit! returned status $native_exit_status instead of 7" >&2
  exit 1
fi

if native_invalid_error=$("$CALCIT_BIN" --init-fn app.main/exit-invalid! "$COMMAND_FIXTURE" 2>&1); then
  echo "native quit! unexpectedly accepted exit status 256" >&2
  exit 1
fi
grep -Fq "integer exit code in 0..255" <<<"$native_invalid_error"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/exit-7! --emit-path "$EXIT_OUT"
wasi_exit_status=0
wasmtime run "$EXIT_OUT/program.wasm" >/dev/null 2>&1 || wasi_exit_status=$?
if [[ "$wasi_exit_status" -ne 7 ]]; then
  echo "WASI quit! returned status $wasi_exit_status instead of 7" >&2
  exit 1
fi


"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/exit-invalid! --emit-path "$INVALID_EXIT_OUT"
if wasmtime run "$INVALID_EXIT_OUT/program.wasm" >/dev/null 2>"$INVALID_EXIT_STDERR"; then
  echo "WASI quit! unexpectedly accepted exit status 256" >&2
  exit 1
fi
grep -Fq "unreachable" "$INVALID_EXIT_STDERR"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/clock-main! --emit-path "$CLOCK_OUT"
wasmtime run "$CLOCK_OUT/program.wasm" >"$CLOCK_STDOUT"
grep -Fxq "WASI-clocks: ok" "$CLOCK_STDOUT"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/clock-fixed-main! --emit-path "$FIXED_CLOCK_OUT"
node scripts/test-wasi-clock-host.mjs "$FIXED_CLOCK_OUT/program.wasm"

if clock_capability_error=$("$CALCIT_BIN" wasm "$COMMAND_FIXTURE" --init-fn app.main/clock-main! --emit-path "$CORE_CLOCK_OUT" 2>&1); then
  echo "core WASM unexpectedly accepted process clocks" >&2
  exit 1
fi
grep -Fq "E_WASM_CAPABILITY" <<<"$clock_capability_error"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/wait-main! --emit-path "$WAIT_OUT"
wasmtime run "$WAIT_OUT/program.wasm" >"$WAIT_STDOUT"
grep -Fxq "WASI-wait: ok" "$WAIT_STDOUT"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/wait-fixed-main! --emit-path "$FIXED_WAIT_OUT"
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/wait-failure-main! --emit-path "$FAILED_WAIT_OUT"
node scripts/test-wasi-wait-host.mjs "$FIXED_WAIT_OUT/program.wasm" "$FAILED_WAIT_OUT/program.wasm"

if wait_capability_error=$(
  "$CALCIT_BIN" wasm "$COMMAND_FIXTURE" --init-fn app.main/wait-main! --emit-path "$CORE_WAIT_OUT" 2>&1
); then
  echo "core WASM unexpectedly accepted synchronous wait" >&2
  exit 1
fi
grep -Fq "E_WASM_CAPABILITY" <<<"$wait_capability_error"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/random-main! --emit-path "$RANDOM_OUT"
wasmtime run "$RANDOM_OUT/program.wasm" >"$RANDOM_STDOUT"
grep -Fxq "secure-random: ok" "$RANDOM_STDOUT"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/random-fixed-main! --emit-path "$FIXED_RANDOM_OUT"
node scripts/test-wasi-random-host.mjs "$FIXED_RANDOM_OUT/program.wasm"

if random_capability_error=$("$CALCIT_BIN" wasm "$COMMAND_FIXTURE" --init-fn app.main/random-main! --emit-path "$CORE_RANDOM_OUT" 2>&1); then
  echo "core WASM unexpectedly accepted secure random bytes" >&2
  exit 1
fi
grep -Fq "E_WASM_CAPABILITY" <<<"$random_capability_error"

printf '%s' 'WASI-file: 你好' >"$WASI_FS_HOST_DIR/input.txt"
printf '\377\n' >"$WASI_FS_HOST_DIR/invalid.txt"
mkdir -p "$WASI_FS_HOST_DIR/listing"
: >"$WASI_FS_HOST_DIR/listing/b.txt"
: >"$WASI_FS_HOST_DIR/listing/a.txt"
: >"$WASI_FS_HOST_DIR/listing/子.txt"
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/filesystem-main! --emit-path "$FILESYSTEM_OUT"
wasmtime run \
  --dir "$WASI_FS_HOST_DIR::/workspace" \
  "$FILESYSTEM_OUT/program.wasm" >"$FILESYSTEM_STDOUT"
grep -Fxq "WASI-filesystem: ok" "$FILESYSTEM_STDOUT"
grep -Fxq 'WASI-written: 好' "$WASI_FS_HOST_DIR/output.txt"
node scripts/test-wasi-filesystem-host.mjs "$FILESYSTEM_OUT/program.wasm"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/filesystem-read-dir-main! --emit-path "$READ_DIR_OUT"
wasmtime run \
  --dir "$WASI_FS_HOST_DIR::/workspace" \
  "$READ_DIR_OUT/program.wasm" >"$READ_DIR_STDOUT"
grep -Fxq "WASI-read-dir: ok" "$READ_DIR_STDOUT"
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/filesystem-read-dir-error-main! --emit-path "$READ_DIR_ERROR_OUT"
node scripts/test-wasi-read-dir-host.mjs "$READ_DIR_OUT/program.wasm" "$READ_DIR_ERROR_OUT/program.wasm"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/filesystem-denied-main! --emit-path "$FILESYSTEM_DENIED_OUT"
wasmtime run "$FILESYSTEM_DENIED_OUT/program.wasm" >"$FILESYSTEM_DENIED_STDOUT"
grep -Fxq "WASI-filesystem-denied: ok" "$FILESYSTEM_DENIED_STDOUT"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/filesystem-traversal-main! --emit-path "$FILESYSTEM_TRAVERSAL_OUT"
wasmtime run \
  --dir "$WASI_FS_HOST_DIR::/workspace" \
  "$FILESYSTEM_TRAVERSAL_OUT/program.wasm" >"$FILESYSTEM_TRAVERSAL_STDOUT"
grep -Fxq "WASI-filesystem-traversal: ok" "$FILESYSTEM_TRAVERSAL_STDOUT"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/filesystem-invalid-utf8-main! --emit-path "$FILESYSTEM_UTF8_OUT"
wasmtime run \
  --dir "$WASI_FS_HOST_DIR::/workspace" \
  "$FILESYSTEM_UTF8_OUT/program.wasm" >"$FILESYSTEM_UTF8_STDOUT"
grep -Fxq "WASI-filesystem-invalid-utf8: ok" "$FILESYSTEM_UTF8_STDOUT"

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/filesystem-absolute-main! --emit-path "$FILESYSTEM_ABSOLUTE_OUT"
wasmtime run \
  --dir "$WASI_FS_HOST_DIR::/workspace" \
  "$FILESYSTEM_ABSOLUTE_OUT/program.wasm" >"$FILESYSTEM_ABSOLUTE_STDOUT"
grep -Fxq "WASI-filesystem-absolute: ok" "$FILESYSTEM_ABSOLUTE_STDOUT"

if filesystem_capability_error=$(
  "$CALCIT_BIN" wasm "$COMMAND_FIXTURE" --init-fn app.main/filesystem-main! --emit-path "$CORE_FILESYSTEM_OUT" 2>&1
); then
  echo "core WASM unexpectedly accepted filesystem effects" >&2
  exit 1
fi
grep -Fq "E_WASM_CAPABILITY" <<<"$filesystem_capability_error"

if read_dir_capability_error=$(
  "$CALCIT_BIN" wasm "$COMMAND_FIXTURE" --init-fn app.main/filesystem-read-dir-main! --emit-path "$CORE_READ_DIR_OUT" 2>&1
); then
  echo "core WASM unexpectedly accepted filesystem directory reads" >&2
  exit 1
fi
grep -Fq "E_WASM_CAPABILITY" <<<"$read_dir_capability_error"

# Cirru EDN formatting stays type-directed in WASM because scalar values share
# the f64 ABI. Exercise closed tags, strings, Bool, nil, and homogeneous lists.
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-format-samples --require-match
mkdir -p "$EDN_FORMAT_OUT"
"$CALCIT_BIN" "$COMMAND_FIXTURE" --init-fn app.main/edn-format-main! >"$EDN_FORMAT_NATIVE_RAW_STDOUT"
grep -Ev '^took [0-9.]+ms: nil$' "$EDN_FORMAT_NATIVE_RAW_STDOUT" >"$EDN_FORMAT_NATIVE_STDOUT"
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-format-main! --emit-path "$EDN_FORMAT_OUT"
wasmtime run "$EDN_FORMAT_OUT/program.wasm" >"$EDN_FORMAT_STDOUT"
cmp "$EDN_FORMAT_NATIVE_STDOUT" "$EDN_FORMAT_STDOUT"
grep -Fxq '[] :ready :paused' "$EDN_FORMAT_STDOUT"
grep -Fxq '[] |hello "|hello world"' "$EDN_FORMAT_STDOUT"
grep -Fxq '[] ([] |a |b) ([] "|c d")' "$EDN_FORMAT_STDOUT"
grep -Fxq 'do true' "$EDN_FORMAT_STDOUT"
grep -Fxq 'do false' "$EDN_FORMAT_STDOUT"
grep -Fxq 'do 42' "$EDN_FORMAT_STDOUT"
grep -Fxq 'do 1.25' "$EDN_FORMAT_STDOUT"
grep -Fxq 'do -0.5' "$EDN_FORMAT_STDOUT"
grep -Fxq '{} (:a |one) (:b |two)' "$EDN_FORMAT_STDOUT"
grep -Fxq '{} (|a |one) ("|b key" |two)' "$EDN_FORMAT_STDOUT"
while IFS= read -r edn_line; do
  if [[ -n "$edn_line" ]]; then
    "$CALCIT_BIN" cirru parse-edn "$edn_line" >/dev/null
  fi
done <"$EDN_FORMAT_STDOUT"

assert_wasi_edn_limit() {
  local init_fn="$1"
  local case_name="$2"
  local case_out="${EDN_FORMAT_LIMIT_OUT}/${case_name}"
  local case_stderr="${case_out}/stderr.txt"
  "$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn "$init_fn" --emit-path "$case_out"
  if wasmtime run "$case_out/program.wasm" >/dev/null 2>"$case_stderr"; then
    echo "WASI Cirru EDN formatter unexpectedly accepted the ${case_name} over-limit case" >&2
    exit 1
  fi
  grep -Fq 'wasm trap' "$case_stderr"
}

assert_wasi_edn_limit app.main/edn-format-over-limit-main! concat-output
assert_wasi_edn_limit app.main/edn-format-source-over-limit-main! source-string
assert_wasi_edn_limit app.main/edn-format-escaped-over-limit-main! escaped-output

# Typed parsing consumes the compiler-owned DataShapeGraph directly. The first
# slice covers closed scalars and turns syntax, range, tag-universe, and input
# resource failures into Result :err values rather than Wasmtime traps.
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-parse-scalars --require-match
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-parse-main! --emit-path "$EDN_PARSE_OUT"
wasmtime run "$EDN_PARSE_OUT/program.wasm" >"$EDN_PARSE_STDOUT"
grep -Fxq 'WASI-typed-EDN-scalars:-ok' "$EDN_PARSE_STDOUT"
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-parse-over-limit-main! --emit-path "$EDN_PARSE_LIMIT_OUT"
wasmtime run "$EDN_PARSE_LIMIT_OUT/program.wasm" >"$EDN_PARSE_LIMIT_STDOUT"
grep -Fxq 'WASI-typed-EDN-limit:-ok' "$EDN_PARSE_LIMIT_STDOUT"
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-parse-int-list --require-match
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-parse-string-list --require-match
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-parse-list-main! --emit-path "$EDN_PARSE_LIST_OUT"
wasmtime run "$EDN_PARSE_LIST_OUT/program.wasm" >"$EDN_PARSE_LIST_STDOUT"
grep -Fxq 'WASI-typed-EDN-lists:-ok' "$EDN_PARSE_LIST_STDOUT"
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-parse-nested-int-lists --require-match
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-nested-roundtrip-main! --emit-path "${EDN_PARSE_LIST_OUT}/recursive"
wasmtime run "${EDN_PARSE_LIST_OUT}/recursive/program.wasm" >"${EDN_PARSE_LIST_OUT}/recursive.stdout"
grep -Fxq 'WASI-recursive-typed-EDN:-ok' "${EDN_PARSE_LIST_OUT}/recursive.stdout"
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-parse-list-over-limit-main! --emit-path "$EDN_PARSE_LIST_LIMIT_OUT"
wasmtime run "$EDN_PARSE_LIST_LIMIT_OUT/program.wasm" >"$EDN_PARSE_LIST_LIMIT_STDOUT"
grep -Fxq 'WASI-typed-EDN-list-limit:-ok' "$EDN_PARSE_LIST_LIMIT_STDOUT"
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-parse-tag-string-map --require-match
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-parse-string-int-map --require-match
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-parse-large-fraction --require-match
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-parse-map-main! --emit-path "$EDN_PARSE_MAP_OUT"
wasmtime run "$EDN_PARSE_MAP_OUT/program.wasm" >"$EDN_PARSE_MAP_STDOUT"
grep -Fxq 'WASI-typed-EDN-maps:-ok' "$EDN_PARSE_MAP_STDOUT"
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-parse-map-over-limit-main! --emit-path "$EDN_PARSE_MAP_LIMIT_OUT"
wasmtime run "$EDN_PARSE_MAP_LIMIT_OUT/program.wasm" >"$EDN_PARSE_MAP_LIMIT_STDOUT"
grep -Fxq 'WASI-typed-EDN-map-limit:-ok' "$EDN_PARSE_MAP_LIMIT_STDOUT"

# Nominal Struct decoding validates the declared name and exact field set,
# then formatting preserves native declaration-order bytes.
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-parse-job --require-match
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-struct-roundtrip-main! --emit-path "$EDN_STRUCT_OUT"
wasmtime run "$EDN_STRUCT_OUT/program.wasm" >"$EDN_STRUCT_STDOUT"
grep -Fxq "%{} 'EdnJob (:count 3) (:name |Ada) (:ready true)" "$EDN_STRUCT_STDOUT"

# Named Enum, Option, and Result values use the same closed DataShapeGraph
# path, including nested nominal payloads, without runtime type probing.
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-parse-outcome --require-match
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-nominal-roundtrip-main! --emit-path "$EDN_NOMINAL_OUT"
wasmtime run "$EDN_NOMINAL_OUT/program.wasm" >"$EDN_NOMINAL_STDOUT"
grep -Fxq 'WASI-nominal-typed-EDN:-ok' "$EDN_NOMINAL_STDOUT"

# Keep formatter-only nominal programs independent from parser type handles.
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-format-only-main! --emit-path "$EDN_FORMAT_ONLY_OUT"
wasmtime run "$EDN_FORMAT_ONLY_OUT/program.wasm" >"$EDN_FORMAT_ONLY_STDOUT"
grep -Fxq "%:: 'EdnOutcome 'failed |offline" "$EDN_FORMAT_ONLY_STDOUT"

# A known variant with the wrong arity is a nominal-shape error, not generic syntax.
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-enum-arity-main! --emit-path "$EDN_ENUM_ARITY_OUT"
wasmtime run "$EDN_ENUM_ARITY_OUT/program.wasm" >"$EDN_ENUM_ARITY_STDOUT"
grep -Fxq 'WASI-enum-arity-error:-ok' "$EDN_ENUM_ARITY_STDOUT"

# Compose the typed parser and formatter with the existing preopened-file API.
# This is the first end-to-end data workflow rather than another isolated
# parser/formatter fixture.
printf '%s\n' '{} (|count 2)' >"$WASI_FS_HOST_DIR/input.cirru"
"$CALCIT_BIN" "$COMMAND_FIXTURE" test app.main/edn-transform-count-map --require-match
"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/edn-file-roundtrip-main! --emit-path "$EDN_FILE_OUT"
wasmtime run \
  --dir "$WASI_FS_HOST_DIR::/workspace" \
  "$EDN_FILE_OUT/program.wasm" >"$EDN_FILE_STDOUT"
grep -Fxq 'WASI-typed-EDN-file:-ok' "$EDN_FILE_STDOUT"
grep -Fxq '{} (|count 2) (|processed 3)' "$WASI_FS_HOST_DIR/output.cirru"
"$CALCIT_BIN" cirru parse-edn "$(tr -d '\n' <"$WASI_FS_HOST_DIR/output.cirru")" >/dev/null

printf '%s\n' '{} (|count |bad)' >"$WASI_FS_HOST_DIR/input.cirru"
rm -f "$WASI_FS_HOST_DIR/output.cirru"
edn_file_invalid_status=0
wasmtime run \
  --dir "$WASI_FS_HOST_DIR::/workspace" \
  "$EDN_FILE_OUT/program.wasm" >"$EDN_FILE_INVALID_STDOUT" 2>/dev/null || edn_file_invalid_status=$?
if [[ "$edn_file_invalid_status" -ne 1 ]]; then
  echo "WASI typed EDN file command returned $edn_file_invalid_status instead of 1 for invalid input" >&2
  exit 1
fi
if [[ -e "$WASI_FS_HOST_DIR/output.cirru" ]]; then
  echo "WASI typed EDN file command wrote output for invalid input" >&2
  exit 1
fi

printf '%s\n' '{} (|count 2147483647)' >"$WASI_FS_HOST_DIR/input.cirru"
edn_file_overflow_status=0
wasmtime run \
  --dir "$WASI_FS_HOST_DIR::/workspace" \
  "$EDN_FILE_OUT/program.wasm" >/dev/null 2>&1 || edn_file_overflow_status=$?
if [[ "$edn_file_overflow_status" -ne 1 ]]; then
  echo "WASI typed EDN file command returned $edn_file_overflow_status instead of 1 for Int32 overflow" >&2
  exit 1
fi
if [[ -e "$WASI_FS_HOST_DIR/output.cirru" ]]; then
  echo "WASI typed EDN file command wrote output after Int32 overflow" >&2
  exit 1
fi

"$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/number-fits-unknown-main! --emit-path "$NUMBER_FITS_UNKNOWN_OUT"
wasmtime run "$NUMBER_FITS_UNKNOWN_OUT/program.wasm" >"$NUMBER_FITS_UNKNOWN_STDOUT"
grep -Fxq 'WASI-number-fits-unknown:-ok' "$NUMBER_FITS_UNKNOWN_STDOUT"

# Keep one user-facing starter runnable as a real file-processing command, not
# only as isolated capability fixtures.
mkdir -p "$WASI_FS_HOST_DIR/starter"
printf '%s' 'payload' >"$WASI_FS_HOST_DIR/starter/input.txt"
"$CALCIT_BIN" "$STARTER_FIXTURE" test --tag wasi --require-match
"$CALCIT_BIN" wasi --boundary native "$STARTER_FIXTURE" --emit-path "$STARTER_OUT"
wasmtime run \
  --dir "$WASI_FS_HOST_DIR/starter::/workspace" \
  --env 'WASI_PREFIX=prefix: ' \
  "$STARTER_OUT/program.wasm" \
  workspace/input.txt workspace/output.txt >"$STARTER_STDOUT"
if ! grep -Fq 'workspace/output.txt' "$STARTER_STDOUT"; then
  echo "WASI command starter did not report its output path; actual stdout:" >&2
  sed -n '1,20p' "$STARTER_STDOUT" >&2
  exit 1
fi
if ! grep -Fxq 'prefix: payload' "$WASI_FS_HOST_DIR/starter/output.txt"; then
  echo "WASI command starter produced unexpected prefixed content:" >&2
  sed -n '1,20p' "$WASI_FS_HOST_DIR/starter/output.txt" >&2
  exit 1
fi

if wasmtime run \
  --dir "$WASI_FS_HOST_DIR/starter::/workspace" \
  "$STARTER_OUT/program.wasm" \
  workspace/missing.txt workspace/output.txt >"$STARTER_STDOUT" 2>"$STARTER_STDERR"; then
  echo "WASI command starter unexpectedly accepted a missing input" >&2
  exit 1
else
  starter_missing_status=$?
fi
if [[ "$starter_missing_status" -ne 66 ]]; then
  echo "WASI command starter returned $starter_missing_status instead of 66 for a missing input" >&2
  exit 1
fi
grep -Fq 'Failed to read workspace/missing.txt' "$STARTER_STDERR"

if target_error=$("$NATIVE_HARNESS_BIN" "$COMMAND_FIXTURE" --target unknown 2>&1); then
  echo "internal WASI preprocess harness unexpectedly accepted an unknown target" >&2
  exit 1
fi
grep -Fq "E_WASM_TARGET" <<<"$target_error"

if entry_error=$("$CALCIT_BIN" wasi --boundary native "$COMMAND_FIXTURE" --init-fn app.main/needs-arg --check-only 2>&1); then
  echo "WASI target unexpectedly accepted a command entry with arguments" >&2
  exit 1
fi
grep -Fq "E_WASM_TARGET" <<<"$entry_error"

if capability_error=$("$CALCIT_BIN" wasi --boundary native calcit/test-wasm.cirru --check-only 2>&1); then
  echo "WASI target unexpectedly accepted a custom host import" >&2
  exit 1
fi
grep -Fq "E_WASM_CAPABILITY" <<<"$capability_error"
