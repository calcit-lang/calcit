//! Core runtime helper tables, direct `calcit.core`/`calcit.test` calls, and `CalcitProc` emission.

use calcit_core::calcit::{CORE_NS, CalcitProc};
use calcit_core::typed_ir::{TypedExpr, TypedExprKind, TypedLiteral};

use super::EmitContext;
use super::defs::expr_has_await_js;
use super::expr::emit_expr;
use super::mangle::js_string;
use super::nominal::{emit_enum_def_js, emit_struct_def_js, emit_trait_def_js};
use super::reachability::extract_shape_json_nominal_ids;

pub(super) fn number_convert_kind(def: &str) -> Option<&'static str> {
  match def {
    "number->int8" => Some("i8"),
    "number->int16" => Some("i16"),
    "number->int32" => Some("i32"),
    "number->int64" => Some("i64"),
    "number->isize" => Some("isize"),
    "number->uint8" => Some("u8"),
    "number->uint16" => Some("u16"),
    "number->uint32" => Some("u32"),
    "number->uint64" => Some("u64"),
    "number->usize" => Some("usize"),
    "number->float32" => Some("f32"),
    "number->float64" => Some("f64"),
    _ => None,
  }
}

pub(super) fn core_set_op_helper(def: &str) -> Option<&'static str> {
  match def {
    "include" => Some("$setInclude"),
    "exclude" => Some("$setExclude"),
    "union" => Some("$setUnion"),
    "difference" => Some("$setDiff"),
    "intersection" => Some("$setInter"),
    _ => None,
  }
}

/// Shared `calcit.core` -> JS runtime helper mapping for both first-class global
/// references and direct calls with validated arity ranges.
pub(super) fn core_runtime_helper(def: &str) -> Option<(&'static str, std::ops::RangeInclusive<usize>)> {
  use std::ops::RangeInclusive;
  const EXACT_0: RangeInclusive<usize> = 0..=0;
  const EXACT_1: RangeInclusive<usize> = 1..=1;
  const EXACT_2: RangeInclusive<usize> = 2..=2;
  const EXACT_3: RangeInclusive<usize> = 3..=3;
  const ANY: RangeInclusive<usize> = 0..=usize::MAX;
  const AT_LEAST_1: RangeInclusive<usize> = 1..=usize::MAX;
  const AT_LEAST_2: RangeInclusive<usize> = 2..=usize::MAX;
  Some(match def {
    "Some" => ("$some", EXACT_1),
    "Ok" => ("$ok", EXACT_1),
    "Err" => ("$err", EXACT_1),
    "deref" => ("$deref", EXACT_1),
    "reset!" => ("$resetRef", EXACT_2),
    "swap!" => ("$swapRef", AT_LEAST_2),
    "abs" => ("Math.abs", EXACT_1),
    "pow" => ("$pow", EXACT_2),
    "sin" => ("Math.sin", EXACT_1),
    "cos" => ("Math.cos", EXACT_1),
    "sqrt" => ("Math.sqrt", EXACT_1),
    "round" => ("$round", EXACT_1),
    "floor" => ("Math.floor", EXACT_1),
    "ceil" => ("Math.ceil", EXACT_1),
    "hash" => ("$hash", EXACT_1),
    "compare" => ("$compare", EXACT_2),
    "conj" => ("$conj", AT_LEAST_2),
    "option->js-nullish" => ("$optionToJsNullish", EXACT_1),
    "result:or-else" => ("$resultOrElse", EXACT_2),
    "js-value:as-string" => ("$jsValueAsString", EXACT_1),
    "js-value:as-number" => ("$jsValueAsNumber", EXACT_1),
    "js-value:as-bool" => ("$jsValueAsBool", EXACT_1),
    "js-value:as-object" => ("$jsValueAsObject", EXACT_1),
    "js-value:as-array" => ("$jsValueAsArray", EXACT_1),
    "js-value:as-buffer" => ("$jsValueAsBuffer", EXACT_1),
    "js-value:as-callable" => ("$jsValueAsCallable", EXACT_1),
    "js-value:nullish?" => ("$jsValueIsNullish", EXACT_1),
    "parse-cirru" => ("$parseCirru", EXACT_1),
    "try-parse-cirru" => ("$tryParseCirru", EXACT_1),
    "parse-cirru-list" => ("$parseCirruList", EXACT_1),
    "try-parse-cirru-list" => ("$tryParseCirruList", EXACT_1),
    "format-cirru-one-liner" => ("$formatCirruOneLiner", EXACT_1),
    "cirru-quote?" => ("$isCirruQuote", EXACT_1),
    "cirru-quote:to-list" => ("$cirruQuoteToListOpt", EXACT_1),
    "cirru-quote:leaf-text" => ("$cirruQuoteLeafTextOpt", EXACT_1),
    "cirru-quote:list?" => ("$cirruQuoteIsList", EXACT_1),
    "cirru-quote:leaf?" => ("$cirruQuoteIsLeaf", EXACT_1),
    "edn:parse" => ("$ednParseValue", EXACT_1),
    "json-stringify" | "json:stringify" => ("$jsonStringify", EXACT_1),
    "json-pretty" | "json:pretty" => ("$jsonPretty", EXACT_1),
    "json:parse" => ("$jsonParseValue", EXACT_1),
    "ffi:response" => ("$ffiResponse", EXACT_1),
    "ffi-response:resolve" => ("$ffiResponseResolve", EXACT_2),
    "ffi-response:reject" => ("$ffiResponseReject", EXACT_2),
    "ffi:task" => ("$ffiTask", EXACT_1),
    "ffi-task:cancel" => ("$ffiTaskCancel", EXACT_1),
    "ffi-task:cancel-with" => ("$ffiTaskCancelWith", EXACT_2),
    "contains-field?" => ("$structContainsField", EXACT_2),
    "contains-index?" => ("$containsIndex", EXACT_2),
    "map-entries" => ("$mapEntries", EXACT_1),
    "filter-map" => ("$filterMap", EXACT_2),
    "filter-map-kv" => ("$filterMapKv", EXACT_2),
    "mapcat" => ("$flatMap", EXACT_2),
    "filter-not" => ("$filterNot", EXACT_2),
    "type-of" => ("$typeOf", EXACT_1),
    "list?" => ("Array.isArray", EXACT_1),
    "struct?" => ("$isStruct", EXACT_1),
    "enum?" => ("$isEnum", EXACT_1),
    "integer?" => ("Number.isInteger", EXACT_1),
    "ref?" => ("$isRef", EXACT_1),
    "to-string" => ("$toStringTrait", EXACT_1),
    "str-spaced" => ("$strSpaced", ANY),
    "starts-with?" => ("$startsWith", EXACT_2),
    "ends-with?" => ("$endsWith", EXACT_2),
    "split" => ("$strSplit", EXACT_2),
    "split-lines" => ("$splitLines", EXACT_1),
    "replace" | "str-replace" | "&str:replace" => ("$strReplace", EXACT_3),
    "strip-prefix" => ("$stripPrefix", EXACT_2),
    "strip-suffix" => ("$stripSuffix", EXACT_2),
    "str-find-index" => ("$strFindIndexOpt", EXACT_2),
    "try-parse-float" | "&parse-float" => ("$tryParseFloat", EXACT_1),
    "parse-float" => ("$parseFloatResult", EXACT_1),
    "join" | "join-str" | "join-string" => ("$joinString", EXACT_2),
    "interpose" | "intersperse" => ("$intersperse", EXACT_2),
    "subs" => ("$strSlice", 2..=3),
    "count" => ("$count", EXACT_1),
    "empty?" => ("$isEmpty", EXACT_1),
    "empty" => ("$emptyColl", EXACT_1),
    "destruct-list" => ("$destructList", EXACT_1),
    "destruct-map" => ("$mapDestruct", EXACT_1),
    "destruct-set" => ("$setDestruct", EXACT_1),
    "destruct-str" => ("$destructStr", EXACT_1),
    "repeat" => ("$repeat", EXACT_2),
    "interleave" => ("$interleave", EXACT_2),
    "chunks" => ("$chunks", EXACT_2),
    "select-keys" => ("$selectKeys", EXACT_2),
    "unselect-keys" => ("$unselectKeys", EXACT_2),
    "&get-in" => ("$nativeGetIn", EXACT_2),
    "fold-while" => ("$foldWhile", EXACT_3),
    "foldr-shortcut" => ("$foldrShortcut", 4..=4),
    "foldl-compare" => ("$foldlCompare", EXACT_3),
    "&list:sort-by" => ("$listSortBy", EXACT_2),
    "&list:find-last" => ("$listFindLast", EXACT_2),
    "&list:find-last-index" => ("$listFindLastIndex", EXACT_2),
    "&list:last-index-of" => ("$listLastIndexOf", EXACT_2),
    "&list:filter-pair" => ("$listFilterPair", EXACT_2),
    "&list:map-pair" => ("$listMapPair", EXACT_2),
    "&map:filter-kv" => ("$mapFilterKv", EXACT_2),
    "&fn:map" => ("$fnMap", EXACT_2),
    "&fn:bind" => ("$fnBind", EXACT_2),
    "&fn:apply" => ("$fnApply", EXACT_2),
    "&fn:mappend" => ("$fnMappend", EXACT_2),
    "&list:max" | "&set:max" => ("$collMax", EXACT_1),
    "&list:min" | "&set:min" => ("$collMin", EXACT_1),
    "&seq-list-nth" => ("$nth", EXACT_2),
    "&seq-str-nth" => ("$strNth", EXACT_2),
    "&seq-str-last" => ("$strLast", EXACT_1),
    "&iter-list-any?" | "&iter-set-any?" | "&iter-map-any?" => ("$any", EXACT_2),
    "&iter-list-every?" | "&iter-set-every?" | "&iter-map-every?" => ("$every", EXACT_2),
    "&iter-list-each" | "&iter-set-each" | "&iter-map-each" => ("$each", EXACT_2),
    "first" => ("$first", EXACT_1),
    "last" => ("$last", EXACT_1),
    "rest" => ("$rest", EXACT_1),
    "reverse" => ("$listReverse", EXACT_1),
    "take" => ("$listTake", EXACT_2),
    "take-last" => ("$listTakeLast", EXACT_2),
    "drop" => ("$listDrop", EXACT_2),
    "range" => ("$range", 1..=3),
    "nth" => ("$nth", EXACT_2),
    "get" => ("$get", EXACT_2),
    "assoc" => ("$assoc", AT_LEAST_2),
    "dissoc" => ("$dissoc", AT_LEAST_2),
    "update" => ("$update", EXACT_3),
    "contains?" => ("$contains", EXACT_2),
    "includes?" => ("$includes", EXACT_2),
    "distinct-values" => ("$mapDistinctValues", EXACT_1),
    "to-pairs" => ("$toPairs", EXACT_1),
    "pairs-map" => ("$pairsMap", EXACT_1),
    "merge" | "&merge" => ("$mapMerge", AT_LEAST_1),
    "&map:map-list" | "map-list" => ("$mapMapList", EXACT_2),
    "map-list-kv" => ("$mapMapListKv", EXACT_2),
    "to-list" | "&set:to-list" => ("$toList", EXACT_1),
    "zipmap" => ("$zipmap", EXACT_2),
    "group-by" => ("$groupBy", EXACT_2),
    "frequencies" => ("$frequencies", EXACT_1),
    "buffer:to-utf8" | "buffer-to-utf8" => ("$bufferToUtf8", EXACT_1),
    "str:to-utf8-bytes" | "string-to-utf8" => ("$utf8Encode", EXACT_1),
    "&tuple:nth" => ("$tupleNth", EXACT_2),
    "&list:map" => ("$listMap", EXACT_2),
    "&list:filter" => ("$listFilter", EXACT_2),
    "&set:map" => ("$setMap", EXACT_2),
    "&set:filter" => ("$setFilter", EXACT_2),
    "&map:map" => ("$mapMap", EXACT_2),
    "&map:filter" => ("$mapFilter", EXACT_2),
    "map" => ("$map", EXACT_2),
    "filter" => ("$filter", EXACT_2),
    "map-indexed" => ("$listMapIndexed", EXACT_2),
    "zip-with" => ("$zipWith", EXACT_3),
    "fold" | "foldl" | "reduce" => ("$listFoldl", EXACT_3),
    "each" => ("$each", EXACT_2),
    "find" => ("$listFind", EXACT_2),
    "find-index" => ("$listFindIndex", EXACT_2),
    "index-of" => ("$listIndexOf", EXACT_2),
    "any?" => ("$any", EXACT_2),
    "every?" => ("$every", EXACT_2),
    "distinct" => ("$listDistinct", EXACT_1),
    "option:unwrap" => ("$optionUnwrap", EXACT_1),
    "option:unwrap-or" => ("$optionUnwrapOr", EXACT_2),
    "option:unwrap-or-else" => ("$optionUnwrapOrElse", EXACT_2),
    "option:or" => ("$optionOr", EXACT_2),
    "option:or-else" => ("$optionOrElse", EXACT_2),
    "option:filter" => ("$optionFilter", EXACT_2),
    "option:ok-or" => ("$optionOkOr", EXACT_2),
    "option:ok-or-else" => ("$optionOkOrElse", EXACT_2),
    "option:fold" => ("$optionFold", EXACT_3),
    "option:map" => ("$optionMap", EXACT_2),
    "option:and-then" => ("$optionAndThen", EXACT_2),
    "result:unwrap" => ("$resultUnwrap", EXACT_1),
    "result:unwrap-err" => ("$resultUnwrapErr", EXACT_1),
    "result:unwrap-or" => ("$resultUnwrapOr", EXACT_2),
    "result:unwrap-or-else" => ("$resultUnwrapOrElse", EXACT_2),
    "result:ok" => ("$resultOk", EXACT_1),
    "result:err" => ("$resultErr", EXACT_1),
    "result:map" => ("$resultMap", EXACT_2),
    "result:map-err" => ("$resultMapErr", EXACT_2),
    "result:and-then" => ("$resultAndThen", EXACT_2),
    "enum-definition" => ("$enumDefinition", EXACT_1),
    "struct-definition" => ("$structDefinition", EXACT_1),
    "try-struct->map" => ("$tryStructToMap", EXACT_1),
    "read-file" => ("$readFile", EXACT_1),
    "write-file" => ("$writeFile", EXACT_2),
    "read-dir" => ("$readDir", 1..=2),
    "get-args" => ("$getArgs", EXACT_0),
    "get-env" => ("$getEnv", EXACT_1),
    "quit!" => ("$quit", EXACT_1),
    "monotonic-time-ms" => ("$monotonicTimeMs", EXACT_0),
    "unix-time-ms" => ("$unixTimeMs", EXACT_0),
    "to-lispy-string" => ("$toLispyString", ANY),
    _ => return None,
  })
}

pub(super) fn emit_core_global_ref(def: &str, ctx: &mut EmitContext<'_>) -> String {
  if let Some((helper, _)) = core_runtime_helper(def) {
    return helper.to_owned();
  }
  if let Some(helper) = core_set_op_helper(def) {
    return helper.to_owned();
  }
  if let Some(kind) = number_convert_kind(def) {
    return format!("(($n) => $numberConvert($n, {}, {}))", js_string(kind), js_string(def));
  }
  match def {
    "None" => "$noneVal()".to_owned(),
    "Option" => "$coreOptionDef".to_owned(),
    "Result" => "$coreResultDef".to_owned(),
    "PathError" => "$corePathErrorDef".to_owned(),
    "JsonValue" => "$coreJsonValueDef".to_owned(),
    "EdnValue" => "$coreEdnValueDef".to_owned(),
    "Data" => "$coreDataDef".to_owned(),
    "MapDestruct" => "$coreMapDestructDef".to_owned(),
    "SetDestruct" => "$coreSetDestructDef".to_owned(),
    "StringDestruct" => "$coreStringDestructDef".to_owned(),
    "MapEntryDecision" => "$coreMapEntryDecisionDef".to_owned(),
    "ListDestruct" => "$coreListDestructDef".to_owned(),
    "JsString" => "$coreJsStringDef".to_owned(),
    "JsCallable" => "$coreJsCallableDef".to_owned(),
    "JsValue" => "$coreJsValueDef".to_owned(),
    "FsPath" => "$coreFsPathDef".to_owned(),
    "MapEntry" => "$coreMapEntryDef".to_owned(),
    "'" => "((...$xs) => $xs)".to_owned(),
    "format-cirru" => "$formatCirru".to_owned(),
    "format-cirru-edn" => "$formatCirruEdn".to_owned(),
    "edn:format" => "$ednFormatValue".to_owned(),
    "Debug" | "Eq" | "Hash" | "ToString" | "Compare" | "Len" | "Countable" | "Empty" | "Show" | "Add" | "Mappend" | "Contains"
    | "Mappable" | "Into" | "Indexable" => {
      if let Some(calcit_core::calcit::Calcit::Trait(t)) = calcit_core::program::lookup_runtime_ready(CORE_NS, def) {
        emit_trait_def_js(&t, CORE_NS, def)
      } else {
        let id = format!("calcit.core/{def}");
        format!(
          "Object.freeze({{ __kind: \"trait-def\", name: {}, shortName: {}, hasOwner: true, runtimeId: null, methods: [], cmpKey: [0, {}, {}, []] }})",
          js_string(&id),
          js_string(def),
          js_string(&id),
          js_string(def)
        )
      }
    }
    "do" => "undefined".to_owned(),
    "js-value:from" | "identity" => "$fnIdentity".to_owned(),
    "fs:path" => "(($p) => Object.freeze({ __struct: \"calcit.core/FsPath\", value: $p }))".to_owned(),
    "wait-ms" => "(($ms) => $waitMs($ms, \"wait-ms failed\"))".to_owned(),
    "secure-random-bytes" => "(($n) => $secureRandomBytes($n, \"secure-random-bytes failed\"))".to_owned(),
    "read-stdin-text" => {
      "(() => $readStdinText(\"read-stdin-text failed: host read error, invalid UTF-8, or input exceeds 4 MiB\"))".to_owned()
    }
    "try-struct-assoc" => "$tryStructAssoc".to_owned(),
    "inc" => "$fnInc".to_owned(),
    "dec" => "$fnDec".to_owned(),
    "negate" => "$fnNegate".to_owned(),
    "number?" => "(($v) => typeof $v === \"number\")".to_owned(),
    "string?" => "(($v) => typeof $v === \"string\")".to_owned(),
    "bool?" => "(($v) => typeof $v === \"boolean\")".to_owned(),
    "nil?" => "(($v) => $v === null)".to_owned(),
    "tag?" => "(($v) => typeof $v === \"symbol\")".to_owned(),
    "map?" => "(($v) => $v instanceof Map)".to_owned(),
    "set?" => "(($v) => $v instanceof Set)".to_owned(),
    "fn?" => "(($v) => typeof $v === \"function\")".to_owned(),
    "str" => "$toStr".to_owned(),
    "to-tag" => "(($s) => Symbol.for(\":\" + $turnStr($s)))".to_owned(),
    "to-symbol" => "(($s) => $sym($turnStr($s)))".to_owned(),
    "butlast" => "(($xs) => $xs.slice(0, -1))".to_owned(),
    "keys" | "&map:keys" => "(($m) => new Set($m.keys()))".to_owned(),
    "values" | "vals" | "&map:vals" => "(($m) => Array.from($m.values()))".to_owned(),
    "buffer?" => "(($v) => $v instanceof Uint8Array)".to_owned(),
    "non-nil?" => "(($v) => $v !== null)".to_owned(),
    "concat" => "((...$xs) => [].concat(...$xs))".to_owned(),
    "slice" | "&slice-list" | "&slice-string" => "$slice".to_owned(),
    "+" => "((...$xs) => $xs.reduce(($a, $b) => $a + $b, 0))".to_owned(),
    "-" => "(($x, ...$ys) => $ys.length === 0 ? -$x : $ys.reduce(($a, $b) => $a - $b, $x))".to_owned(),
    "*" => "((...$xs) => $xs.reduce(($a, $b) => $a * $b, 1))".to_owned(),
    "/" => "(($x, ...$ys) => $ys.length === 0 ? (1 / $x) : $ys.reduce(($a, $b) => $a / $b, $x))".to_owned(),
    "=" => "$eqAll".to_owned(),
    "not=" | "/=" => "(($a, $b) => !$eq($a, $b))".to_owned(),
    "<" => "$ltChain".to_owned(),
    ">" => "$gtChain".to_owned(),
    "<=" => "$leChain".to_owned(),
    ">=" => "$geChain".to_owned(),
    "&<=" => "(($a, $b) => ($a <= $b))".to_owned(),
    "&>=" => "(($a, $b) => ($a >= $b))".to_owned(),
    "&max" => "$numMax".to_owned(),
    "&min" => "$numMin".to_owned(),
    "max" => "$maxFn".to_owned(),
    "min" => "$minFn".to_owned(),
    "blank?" => "(($s) => $s.trim().length === 0)".to_owned(),
    "&map:to-list" => "(($m) => Array.from($m.entries()))".to_owned(),
    "append" => "(($xs, $item) => [...$xs, $item])".to_owned(),
    "prepend" => "(($xs, $item) => [$item, ...$xs])".to_owned(),
    "sort" => "(($xs, $cmp = $compare) => $listSort($xs, $cmp))".to_owned(),
    "option:some?" => "(($o) => $o.tag === \"some\")".to_owned(),
    "option:none?" => "(($o) => $o.tag === \"none\")".to_owned(),
    "result:ok?" => "(($r) => $r.tag === \"ok\")".to_owned(),
    "result:err?" => "(($r) => $r.tag === \"err\")".to_owned(),
    "println" | "echo" => "((...$xs) => { console.log($printableLine(...$xs)); return undefined; })".to_owned(),
    "eprintln" => "((...$xs) => { console.error($printableLine(...$xs)); return undefined; })".to_owned(),
    other => {
      if let Some(val) = calcit_core::program::lookup_runtime_ready(CORE_NS, other) {
        match val {
          calcit_core::calcit::Calcit::StructDef(s) => return emit_struct_def_js(&s, Some(CORE_NS), Some(other), true),
          calcit_core::calcit::Calcit::EnumDef(e) => return emit_enum_def_js(&e, Some(CORE_NS), Some(other), true),
          calcit_core::calcit::Calcit::Trait(t) => return emit_trait_def_js(&t, CORE_NS, other),
          calcit_core::calcit::Calcit::UnionDef(u) => {
            let id = u
              .definition_ref()
              .map(ToString::to_string)
              .unwrap_or_else(|| format!("{CORE_NS}/{other}"));
            return format!(
              "Object.freeze({{ __kind: \"union-def\", name: {}, shortName: {}, cmpKey: [{}] }})",
              js_string(&id),
              js_string(u.name.ref_str()),
              js_string(&id)
            );
          }
          _ => {}
        }
      }
      ctx.push_error(format!("unsupported `calcit.core/{other}` value reference in typed-ir JS codegen"));
      "undefined".to_owned()
    }
  }
}

pub(super) fn emit_core_call_direct(def: &str, args: &[TypedExpr], ctx: &mut EmitContext<'_>) -> String {
  let emitted: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
  match (def, emitted.as_slice()) {
    ("identity" | "js-value:from", [x]) => format!("({x})"),
    ("constantly", [x]) => format!("(($v) => () => $v)({x})"),
    ("inc", [x]) => format!("(({x}) + 1)"),
    ("dec", [x]) => format!("(({x}) - 1)"),
    ("negate", [x]) => format!("(-({x}))"),
    ("&call-spread", [callee, rest @ ..]) if !rest.is_empty() => format!("$callSpread({callee}, {})", rest.join(", ")),
    ("&method-spread", [m, rest @ ..]) if !rest.is_empty() => format!("$methodSpread({m}, {})", rest.join(", ")),
    ("&apply-proc", [p, rest @ ..]) if !rest.is_empty() => format!("$applyProc({p}, {})", rest.join(", ")),
    ("&list:apply", [xs, f]) => format!("$listApply({xs}, {f})"),
    ("parse-cirru-edn-as" | "try-parse-cirru-edn-as" | "decode-map-as" | "try-decode-map-as" | "encode-map-as", [v, shape]) => {
      if let Some(TypedExpr {
        kind: TypedExprKind::Literal(TypedLiteral::Str(shape_json)),
        ..
      }) = args.get(1)
      {
        for id in extract_shape_json_nominal_ids(shape_json) {
          ctx.note_type_owner_module(&id);
        }
      }
      let helper = match def {
        "parse-cirru-edn-as" => "$parseCirruEdnAs",
        "try-parse-cirru-edn-as" => "$tryParseCirruEdnAs",
        "decode-map-as" => "$decodeMapAs",
        "try-decode-map-as" => "$tryDecodeMapAs",
        _ => "$encodeMapAs",
      };
      format!("{helper}({v}, {shape})")
    }
    ("format-cirru", [v]) => format!("$formatCirru({v}, false)"),
    ("format-cirru", [v, inline_opt]) => format!("$formatCirru({v}, {inline_opt})"),
    ("format-cirru-edn", [v]) => format!("$formatCirruEdn({v}, true)"),
    ("format-cirru-edn", [v, inline_opt]) => format!("$formatCirruEdn({v}, {inline_opt})"),
    ("edn:format", [v]) => format!("$ednFormatValue({v}, true)"),
    ("edn:format", [v, inline_opt]) => format!("$ednFormatValue({v}, {inline_opt})"),
    ("'", xs) => format!("[{}]", xs.join(", ")),
    ("&init-builtin-impls!", []) => "undefined".to_owned(),
    (d, [n]) if number_convert_kind(d).is_some() => {
      let kind = number_convert_kind(d).expect("checked Some");
      format!("$numberConvert({n}, {}, {})", js_string(kind), js_string(d))
    }
    ("to-tag", [s]) => format!("Symbol.for(\":\" + $turnStr({s}))"),
    ("to-symbol", [s]) => format!("$sym($turnStr({s}))"),
    ("number?", [v]) => format!("(typeof ({v}) === \"number\")"),
    ("string?", [v]) => format!("(typeof ({v}) === \"string\")"),
    ("bool?", [v]) => format!("(typeof ({v}) === \"boolean\")"),
    ("nil?", [v]) => format!("(({v}) === null)"),
    ("tag?", [v]) => format!("(typeof ({v}) === \"symbol\")"),
    ("map?", [v]) => format!("(({v}) instanceof Map)"),
    ("set?", [v]) => format!("(({v}) instanceof Set)"),
    ("fn?", [v]) => format!("(typeof ({v}) === \"function\")"),
    ("blank?", [s]) => format!("(({s}).trim().length === 0)"),
    ("min", [xs]) => format!("$collMin({xs})"),
    ("max", [xs]) => format!("$collMax({xs})"),
    ("min" | "&min", [a, b]) => format!("Math.min({a}, {b})"),
    ("max" | "&max", [a, b]) => format!("Math.max({a}, {b})"),
    ("+", []) => "0".to_owned(),
    ("+", [x]) => format!("(+({x}))"),
    ("+", xs) => format!("({})", xs.iter().map(|x| format!("({x})")).collect::<Vec<_>>().join(" + ")),
    ("-", [x]) => format!("(-({x}))"),
    ("-", [head, rest @ ..]) if !rest.is_empty() => {
      let mut acc = format!("({head})");
      for item in rest {
        acc = format!("({acc} - ({item}))");
      }
      acc
    }
    ("*", []) => "1".to_owned(),
    ("*", [x]) => format!("(+({x}))"),
    ("*", xs) => format!("({})", xs.iter().map(|x| format!("({x})")).collect::<Vec<_>>().join(" * ")),
    ("/", [x]) => format!("(1 / ({x}))"),
    ("/", [head, rest @ ..]) if !rest.is_empty() => {
      let mut acc = format!("({head})");
      for item in rest {
        acc = format!("({acc} / ({item}))");
      }
      acc
    }
    ("=", [_]) => "true".to_owned(),
    ("=", [a, b]) => format!("$eq({a}, {b})"),
    ("=", xs) if xs.len() > 2 => format!("$eqAll({})", xs.join(", ")),
    ("not=" | "/=", [a, b]) => format!("(!$eq({a}, {b}))"),
    ("<", [a, b]) => format!("(({a}) < ({b}))"),
    ("<", xs) if xs.len() > 2 => format!("$ltChain({})", xs.join(", ")),
    (">", [a, b]) => format!("(({a}) > ({b}))"),
    (">", xs) if xs.len() > 2 => format!("$gtChain({})", xs.join(", ")),
    ("<=" | "&<=", [a, b]) => format!("(({a}) <= ({b}))"),
    ("<=", xs) if xs.len() > 2 => format!("$leChain({})", xs.join(", ")),
    (">=" | "&>=", [a, b]) => format!("(({a}) >= ({b}))"),
    (">=", xs) if xs.len() > 2 => format!("$geChain({})", xs.join(", ")),
    ("non-nil?", [v]) => format!("(({v}) !== null)"),
    ("buffer?", [v]) => format!("(({v}) instanceof Uint8Array)"),
    ("str", []) => "\"\"".to_owned(),
    ("str", [x]) => format!("$toStr({x})"),
    ("str", xs) => format!("$strMulti({})", xs.join(", ")),
    ("&str-spaced", [head_q, rest @ ..]) => {
      if rest.is_empty() {
        "\"\"".to_owned()
      } else {
        format!("$nativeStrSpaced({head_q}, {})", rest.join(", "))
      }
    }
    ("&list:empty", [x]) => format!("(({x}), [])"),
    ("&map:empty", [x]) => format!("(({x}), new Map())"),
    ("&set:empty", [x]) => format!("(({x}), new Set())"),
    ("&number:empty", [x]) => format!("(({x}), 0)"),
    ("&str:empty", [x]) => format!("(({x}), \"\")"),
    ("&dbg-print", [v]) => format!("(console.log($printable({v})), undefined)"),
    ("&edn:parse-pure", [s]) => format!("$ednParseValue({s})"),
    ("butlast", [xs]) => format!("({xs}).slice(0, -1)"),
    ("append", [xs, item]) => format!("[...({xs}), {item}]"),
    ("prepend", [xs, item]) => format!("[{item}, ...({xs})]"),
    ("sort", [xs]) => format!("$listSort({xs}, $compare)"),
    ("sort", [xs, cmp]) => format!("$listSort({xs}, {cmp})"),
    ("keys" | "&map:keys", [m]) => format!("new Set(({m}).keys())"),
    ("values" | "vals" | "&map:vals", [m]) => format!("Array.from(({m}).values())"),
    ("&map:to-list", [m]) => format!("Array.from(({m}).entries())"),
    (d, [s, rest @ ..]) if core_set_op_helper(d).is_some() => {
      if rest.is_empty() {
        format!("new Set({s})")
      } else {
        let helper = core_set_op_helper(d).expect("checked Some");
        format!("{helper}({s}, {})", rest.join(", "))
      }
    }
    ("&list:foldl-shortcut", [xs, init, def, f]) => format!("$listFoldlShortcut({xs}, {init}, {def}, {f})"),
    ("::" | "&::", [tag, rest @ ..]) => {
      if rest.is_empty() {
        format!("$anonEnum({tag})")
      } else {
        format!("$anonEnum({tag}, {})", rest.join(", "))
      }
    }
    ("concat", []) => "[]".to_owned(),
    ("concat", xs) => format!("[].concat({})", xs.join(", ")),
    ("slice" | "&slice-list" | "&slice-string", [xs, start]) => format!("$slice({xs}, {start}, $none)"),
    ("slice" | "&slice-list" | "&slice-string", [xs, start, end]) => format!("$slice({xs}, {start}, {end})"),
    ("option:some?", [opt]) => format!("(({opt}).tag === \"some\")"),
    ("option:none?", [opt]) => format!("(({opt}).tag === \"none\")"),
    ("result:ok?", [res]) => format!("(({res}).tag === \"ok\")"),
    ("result:err?", [res]) => format!("(({res}).tag === \"err\")"),
    ("println" | "echo", xs) => {
      format!("(console.log($printableLine({})), undefined)", xs.join(", "))
    }
    ("&assert-numeric", [val]) => val.clone(),
    ("eprintln", xs) => {
      format!("(console.error($printableLine({})), undefined)", xs.join(", "))
    }
    ("&try-catch", [thunk, handler]) => {
      let is_async = args
        .first()
        .is_some_and(|a| matches!(&a.kind, TypedExprKind::Lambda(f) if f.is_async))
        || args.iter().any(expr_has_await_js);
      if is_async {
        format!("(await $tryCatchAsync({thunk}, async () => ({handler})))")
      } else {
        format!("$tryCatch({thunk}, () => ({handler}))")
      }
    }
    ("fs:path", [p]) => format!("Object.freeze({{ __struct: \"calcit.core/FsPath\", value: {p} }})"),
    ("fs-path:to-string", [p]) => format!("({p}).value"),
    ("fs-path:read-text", [p]) => format!("$fsReadText(({p}).value, \"fs-path:read-text failed\")"),
    ("fs-path:write-text", [p, content]) => format!("$fsWriteText(({p}).value, {content}, \"fs-path:write-text failed\")"),
    ("fs-path:read-bytes", [p]) => format!("$fsReadBytes(({p}).value, \"fs-path:read-bytes failed\")"),
    ("fs-path:write-bytes", [p, content]) => format!("$fsWriteBytes(({p}).value, {content}, \"fs-path:write-bytes failed\")"),
    ("fs-path:read-dir", [p]) => format!("$fsReadDir(({p}).value, \"fs-path:read-dir failed\", false)"),
    ("fs-path:walk-dir", [p]) => format!("$fsReadDir(({p}).value, \"fs-path:walk-dir failed\", true)"),
    ("try-read-dir", [p]) => format!("$tryReadDirStrings({p})"),
    ("try-read-dir", [p, rec]) => format!("$tryReadDirStrings({p}, {rec})"),
    ("read-stdin-text", []) => {
      "$readStdinText(\"read-stdin-text failed: host read error, invalid UTF-8, or input exceeds 4 MiB\")".to_owned()
    }
    ("try-struct-assoc", [s, k, v]) => format!("$structTryWith({s}, {k}, {v})"),
    ("wait-ms", [ms]) => format!("$waitMs({ms}, \"wait-ms failed\")"),
    ("secure-random-bytes", [size]) => format!("$secureRandomBytes({size}, \"secure-random-bytes failed\")"),
    ("dbg", [x]) => format!("$dbg({x})"),
    ("dbg", [label, x]) => format!("$dbgLabeled({label}, {x})"),
    ("assert", [cond]) => format!("$assert({cond}, \"assertion failed\")"),
    ("assert", [cond, msg]) => format!("$assert({cond}, {msg})"),
    (other, [opt]) if other.starts_with("&option:empty?:impl-") => format!("(({opt}), false)"),
    (other, [res]) if other.starts_with("&result:empty?:impl-") => format!("(({res}), false)"),
    _ => {
      if let Some((helper, arity)) = core_runtime_helper(def)
        && arity.contains(&emitted.len())
      {
        return format!("{helper}({})", emitted.join(", "));
      }
      ctx.push_error(format!(
        "unsupported `calcit.core/{def}` call with {} argument(s) in typed-ir JS codegen",
        emitted.len()
      ));
      "undefined".to_owned()
    }
  }
}

pub(super) fn emit_calcit_test_call_direct(def: &str, args: &[TypedExpr], ctx: &mut EmitContext<'_>) -> String {
  let emitted: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
  match (def, emitted.as_slice()) {
    ("fail", []) => "$raise(\"test failed\")".to_owned(),
    ("fail", [msg]) => format!("$raise({msg})"),
    _ => {
      ctx.push_error(format!(
        "unsupported `calcit.test/{def}` call with {} argument(s) in typed-ir JS codegen",
        emitted.len()
      ));
      "undefined".to_owned()
    }
  }
}

pub(super) fn emit_call_proc(proc: CalcitProc, args: &[TypedExpr], ctx: &mut EmitContext<'_>) -> String {
  let emitted: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
  let check_arity = |expected: usize, ctx: &mut EmitContext<'_>| -> bool {
    if emitted.len() != expected {
      ctx.push_error(format!("proc `{proc}` expects {expected} argument(s), got {}", emitted.len()));
      false
    } else {
      true
    }
  };

  use CalcitProc::*;
  match proc {
    // Arithmetic
    NativeAdd => {
      if !check_arity(2, ctx) {
        return "undefined".to_owned();
      }
      format!("({} + {})", emitted[0], emitted[1])
    }
    NativeMinus => {
      if !check_arity(2, ctx) {
        return "undefined".to_owned();
      }
      format!("({} - {})", emitted[0], emitted[1])
    }
    NativeMultiply => {
      if !check_arity(2, ctx) {
        return "undefined".to_owned();
      }
      format!("({} * {})", emitted[0], emitted[1])
    }
    NativeDivide => {
      if !check_arity(2, ctx) {
        return "undefined".to_owned();
      }
      format!("({} / {})", emitted[0], emitted[1])
    }
    NativeNumberRem => {
      if !check_arity(2, ctx) {
        return "undefined".to_owned();
      }
      format!("$numberRem({}, {})", emitted[0], emitted[1])
    }
    NativeNumberFract => check_unary(proc, &emitted, ctx, |a| format!("$fract({a})")),
    NativeNumberFormat => check_binary(proc, &emitted, ctx, |a, n| format!("$numberFormat({a}, {n})")),
    NativeNumberDisplayBy => check_binary(proc, &emitted, ctx, |a, base| format!("$displayNumberBy({a}, {base})")),
    NativeNumberFits => check_binary(proc, &emitted, ctx, |a, tag| format!("$numberFits({a}, {tag})")),
    Round => check_unary(proc, &emitted, ctx, |a| format!("$round({a})")),
    Floor => check_unary(proc, &emitted, ctx, |a| format!("Math.floor({a})")),
    Ceil => check_unary(proc, &emitted, ctx, |a| format!("Math.ceil({a})")),
    Sqrt => check_unary(proc, &emitted, ctx, |a| format!("Math.sqrt({a})")),
    Sin => check_unary(proc, &emitted, ctx, |a| format!("Math.sin({a})")),
    Cos => check_unary(proc, &emitted, ctx, |a| format!("Math.cos({a})")),
    Pow => check_binary(proc, &emitted, ctx, |a, b| format!("$pow({a}, {b})")),
    IsInteger => check_unary(proc, &emitted, ctx, |a| format!("Number.isInteger({a})")),
    BitShl => check_binary(proc, &emitted, ctx, |a, b| format!("$bitOp({a}, {b}, \"<<\")")),
    BitShr => check_binary(proc, &emitted, ctx, |a, b| format!("$bitOp({a}, {b}, \">>\")")),
    BitAnd => check_binary(proc, &emitted, ctx, |a, b| format!("$bitOp({a}, {b}, \"&\")")),
    BitOr => check_binary(proc, &emitted, ctx, |a, b| format!("$bitOp({a}, {b}, \"|\")")),
    BitXor => check_binary(proc, &emitted, ctx, |a, b| format!("$bitOp({a}, {b}, \"^\")")),
    BitNot => check_unary(proc, &emitted, ctx, |a| format!("$bitNot({a})")),

    // Comparison & logic
    NativeEquals => check_binary(proc, &emitted, ctx, |a, b| format!("$eq({a}, {b})")),
    Identical => check_binary(proc, &emitted, ctx, |a, b| format!("(({a}) === ({b}))")),
    NativeLessThan => check_binary(proc, &emitted, ctx, |a, b| format!("({a} < {b})")),
    NativeGreaterThan => check_binary(proc, &emitted, ctx, |a, b| format!("({a} > {b})")),
    Not => check_unary(proc, &emitted, ctx, |a| format!("(!({a}))")),
    NativeCompare => check_binary(proc, &emitted, ctx, |a, b| format!("$compare({a}, {b})")),

    // Strings
    NativeStrConcat => check_binary(proc, &emitted, ctx, |a, b| format!("$strConcat2({a}, {b})")),
    NativeStr => match emitted.as_slice() {
      [] => "\"\"".to_owned(),
      [a] => format!("$toStr({a})"),
      xs => format!("((...$xs) => $toStr($xs[0]))({})", xs.join(", ")),
    },
    TurnString => check_unary(proc, &emitted, ctx, |a| format!("$turnStr({a})")),
    NativeStrCompare => check_binary(proc, &emitted, ctx, |a, b| format!("$compare({a}, {b})")),
    NativeStrCount => check_unary(proc, &emitted, ctx, |a| format!("Array.from({a}).length")),
    NativeStrUtf8ByteCount => check_unary(proc, &emitted, ctx, |a| format!("$utf8ByteCount({a})")),
    NativeStrEmpty => check_unary(proc, &emitted, ctx, |a| format!("(({a}).length === 0)")),
    NativeStrContains => check_binary(proc, &emitted, ctx, |s, idx| format!("$strContains({s}, {idx})")),
    NativeStrIncludes => check_binary(proc, &emitted, ctx, |s, sub| format!("({s}).includes({sub})")),
    StartsWith => check_binary(proc, &emitted, ctx, |s, p| format!("$startsWith({s}, {p})")),
    EndsWith => check_binary(proc, &emitted, ctx, |s, p| format!("$endsWith({s}, {p})")),
    Trim => match emitted.as_slice() {
      [s] => format!("({s}).trim()"),
      [s, ch] => format!("$strTrim({s}, {ch})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments in typed-ir JS codegen"));
        "undefined".to_owned()
      }
    },
    GetCharCode => check_unary(proc, &emitted, ctx, |c| format!("$getCharCode({c})")),
    CharFromCode => check_unary(proc, &emitted, ctx, |n| format!("$charFromCode({n})")),
    NativeStrEscape => check_unary(proc, &emitted, ctx, |s| format!("JSON.stringify({s})")),
    NativeStrPadLeft => check_ternary(proc, &emitted, ctx, |s, n, pat| format!("$strPadLeft({s}, {n}, {pat})")),
    NativeStrPadRight => check_ternary(proc, &emitted, ctx, |s, n, pat| format!("$strPadRight({s}, {n}, {pat})")),
    Split => check_binary(proc, &emitted, ctx, |s, sep| format!("$strSplit({s}, {sep})")),
    SplitLines => check_unary(proc, &emitted, ctx, |s| format!("$splitLines({s})")),
    NativeStrReplace => check_ternary(proc, &emitted, ctx, |s, from, to| format!("$strReplace({s}, {from}, {to})")),
    NativeStrSlice => match emitted.as_slice() {
      [s, start] => format!("$strSlice({s}, {start})"),
      [s, start, end] => format!("$strSlice({s}, {start}, {end})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 2 or 3 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeStrFindIndex => check_binary(proc, &emitted, ctx, |s, sub| format!("$strFindIndex({s}, {sub})")),
    NativeStrFirst => check_unary(proc, &emitted, ctx, |s| format!("$strFirst({s})")),
    NativeStrRest => check_unary(proc, &emitted, ctx, |s| format!("Array.from({s}).slice(1).join(\"\")")),
    NativeStrNth => check_binary(proc, &emitted, ctx, |s, idx| format!("$strNthStrict({s}, {idx})")),
    IsBlank => check_unary(proc, &emitted, ctx, |s| format!("(({s}).trim().length === 0)")),
    NativeJsStrToUpperCase => check_unary(proc, &emitted, ctx, |s| format!("({s}).toUpperCase()")),
    NativeJsStrToLowerCase => check_unary(proc, &emitted, ctx, |s| format!("({s}).toLowerCase()")),
    ParseFloat => check_unary(proc, &emitted, ctx, |s| format!("$tryParseFloat({s})")),

    // Lists
    List => format!("[{}]", emitted.join(", ")),
    NativeListCount => check_unary(proc, &emitted, ctx, |xs| format!("({xs}).length")),
    NativeListEmpty => check_unary(proc, &emitted, ctx, |xs| format!("(({xs}).length === 0)")),
    NativeListNth => check_binary(proc, &emitted, ctx, |xs, idx| format!("$listNthStrict({xs}, {idx})")),
    NativeListFirst => check_unary(proc, &emitted, ctx, |xs| format!("$listFirst({xs})")),
    NativeListLast => check_unary(proc, &emitted, ctx, |xs| format!("$listLast({xs})")),
    NativeListRest => check_unary(proc, &emitted, ctx, |xs| format!("({xs}).slice(1)")),
    NativeListButlast | Butlast => check_unary(proc, &emitted, ctx, |xs| format!("({xs}).slice(0, -1)")),
    NativeListAppend | Append => check_binary(proc, &emitted, ctx, |xs, item| format!("[...({xs}), {item}]")),
    NativeListPrepend | Prepend => check_binary(proc, &emitted, ctx, |xs, item| format!("[{item}, ...({xs})]")),
    NativeListConcat => format!("[].concat({})", emitted.join(", ")),
    NativeListReverse => check_unary(proc, &emitted, ctx, |xs| format!("$listReverse({xs})")),
    NativeListSlice => match emitted.as_slice() {
      [xs, start] => format!("$listSliceStrict({xs}, {start})"),
      [xs, start, end] => format!("$listSliceStrict({xs}, {start}, {end})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 2 or 3 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeListAssoc => check_ternary(proc, &emitted, ctx, |xs, idx, val| format!("$listAssoc({xs}, {idx}, {val})")),
    NativeListAssocBefore => check_ternary(proc, &emitted, ctx, |xs, idx, val| format!("$listAssocBefore({xs}, {idx}, {val})")),
    NativeListAssocAfter => check_ternary(proc, &emitted, ctx, |xs, idx, val| format!("$listAssocAfter({xs}, {idx}, {val})")),
    NativeListDissoc => check_binary(proc, &emitted, ctx, |xs, idx| format!("$listDissoc({xs}, {idx})")),
    NativeListDistinct => check_unary(proc, &emitted, ctx, |xs| format!("$listDistinct({xs})")),
    NativeListSort | Sort => match emitted.as_slice() {
      [xs] => format!("$listSort({xs}, $compare)"),
      [xs, cmp] => format!("$listSort({xs}, {cmp})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeListContains => check_binary(proc, &emitted, ctx, |xs, idx| format!("$listContains({xs}, {idx})")),
    NativeListIncludes => check_binary(proc, &emitted, ctx, |xs, item| format!("$listIncludes({xs}, {item})")),
    NativeListFoldl | Foldl => check_ternary(proc, &emitted, ctx, |xs, init, f| format!("$listFoldl({xs}, {init}, {f})")),
    NativeListFoldlShortcut => {
      if emitted.len() != 4 {
        ctx.push_error(format!("proc `{proc}` expects 4 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$listFoldlShortcut({}, {}, {}, {})", emitted[0], emitted[1], emitted[2], emitted[3])
    }
    NativeListToSet => check_unary(proc, &emitted, ctx, |xs| format!("$listToSet({xs})")),
    NativeListRange | Range => format!("$range({})", emitted.join(", ")),
    NativeBufListNew => format!("$makeBufList({})", emitted.join(", ")),
    NativeBufListPush => check_binary(proc, &emitted, ctx, |b, x| format!("$bufListPush({b}, {x})")),
    NativeBufListConcat => check_binary(proc, &emitted, ctx, |b, xs| format!("$bufListConcat({b}, {xs})")),
    NativeBufListToList => check_unary(proc, &emitted, ctx, |b| format!("Array.from({b})")),
    NativeBufListCount => check_unary(proc, &emitted, ctx, |b| format!("({b}).length")),

    // Maps
    NativeMap => {
      if !emitted.len().is_multiple_of(2) {
        ctx.push_error(format!("proc `{proc}` expects an even number of arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      if emitted.is_empty() {
        "new Map()".to_owned()
      } else {
        format!("$mapAssoc(new Map(), {})", emitted.join(", "))
      }
    }
    NativeMapCount => check_unary(proc, &emitted, ctx, |m| format!("({m}).size")),
    NativeMapEmpty => check_unary(proc, &emitted, ctx, |m| format!("(({m}).size === 0)")),
    NativeMapGet => check_binary(proc, &emitted, ctx, |m, k| format!("$mapGet({m}, {k})")),
    NativeMapContains => check_binary(proc, &emitted, ctx, |m, k| format!("$mapHas({m}, {k})")),
    NativeMapIncludes => check_binary(proc, &emitted, ctx, |m, v| format!("$mapIncludes({m}, {v})")),
    NativeMapAssoc => {
      if emitted.len() < 3 || emitted.len().is_multiple_of(2) {
        ctx.push_error(format!(
          "proc `{proc}` expects map plus key/value pairs (odd >= 3 args), got {}",
          emitted.len()
        ));
        return "undefined".to_owned();
      }
      format!("$mapAssoc({})", emitted.join(", "))
    }
    NativeMapDissoc => {
      if emitted.len() < 2 {
        ctx.push_error(format!("proc `{proc}` expects at least 2 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$mapDissoc({})", emitted.join(", "))
    }
    NativeMerge => check_binary(proc, &emitted, ctx, |a, b| format!("$mapMerge({a}, {b})")),
    NativeMapKeys => check_unary(proc, &emitted, ctx, |m| format!("new Set(({m}).keys())")),
    NativeMapVals => check_unary(proc, &emitted, ctx, |m| format!("Array.from(({m}).values())")),
    NativeMapToList => check_unary(proc, &emitted, ctx, |m| format!("Array.from(({m}).entries())")),
    ToPairs => check_unary(proc, &emitted, ctx, |m| format!("$toPairs({m})")),
    NativeMapFoldKv => check_ternary(proc, &emitted, ctx, |m, init, f| format!("$mapFoldKv({m}, {init}, {f})")),
    NativeMapDestruct => check_unary(proc, &emitted, ctx, |m| format!("$mapDestruct({m})")),
    NativeMapCommonKeys => check_binary(proc, &emitted, ctx, |a, b| format!("$mapCommonKeys({a}, {b})")),
    NativeMapDiffKeys => check_binary(proc, &emitted, ctx, |a, b| format!("$mapDiffKeys({a}, {b})")),
    NativeMapDiffNew => check_binary(proc, &emitted, ctx, |a, b| format!("$mapDiffNew({a}, {b})")),
    NativeMapDiffTriple => check_binary(proc, &emitted, ctx, |a, b| format!("$mapDiffTriple({a}, {b})")),

    // Sets
    Set => {
      if emitted.is_empty() {
        "new Set()".to_owned()
      } else {
        format!("$setInclude(new Set(), {})", emitted.join(", "))
      }
    }
    NativeSetCount => check_unary(proc, &emitted, ctx, |s| format!("({s}).size")),
    NativeSetEmpty => check_unary(proc, &emitted, ctx, |s| format!("(({s}).size === 0)")),
    NativeSetIncludes => check_binary(proc, &emitted, ctx, |s, x| format!("$setHas({s}, {x})")),
    NativeInclude => {
      if emitted.len() < 2 {
        ctx.push_error(format!("proc `{proc}` expects at least 2 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$setInclude({})", emitted.join(", "))
    }
    NativeExclude => {
      if emitted.len() < 2 {
        ctx.push_error(format!("proc `{proc}` expects at least 2 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$setExclude({})", emitted.join(", "))
    }
    NativeUnion => check_binary(proc, &emitted, ctx, |a, b| format!("$setUnion({a}, {b})")),
    NativeDifference => check_binary(proc, &emitted, ctx, |a, b| format!("$setDiff({a}, {b})")),
    NativeSetIntersection => check_binary(proc, &emitted, ctx, |a, b| format!("$setInter({a}, {b})")),
    NativeSetToList => check_unary(proc, &emitted, ctx, |s| format!("Array.from({s})")),
    NativeSetDestruct => check_unary(proc, &emitted, ctx, |s| format!("$setDestruct({s})")),

    // Nominal struct/enum & anonymous tuple (`::`) procs
    NativeStruct => {
      if emitted.is_empty() {
        ctx.push_error(format!("proc `{proc}` expects at least 1 argument, got 0"));
        return "undefined".to_owned();
      }
      format!("$nativeStructConstruct({})", emitted.join(", "))
    }
    NativeStructNew => {
      if emitted.is_empty() {
        ctx.push_error(format!("proc `{proc}` expects at least 1 argument, got 0"));
        return "undefined".to_owned();
      }
      format!("$structDefNew({})", emitted.join(", "))
    }
    NativeEnumNew => {
      if emitted.len() < 2 {
        ctx.push_error(format!("proc `{proc}` expects at least 2 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$enumDefNew({})", emitted.join(", "))
    }
    NativeTraitNew => match emitted.as_slice() {
      [name, methods] => format!("$traitNew({name}, {methods})"),
      [name, methods, reqs] => format!("$traitNew({name}, {methods}, {reqs})"),
      [name, methods, reqs, _assoc] => format!("$traitNew({name}, {methods}, {reqs})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 2 to 4 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeImplNew => {
      if emitted.is_empty() {
        ctx.push_error(format!("proc `{proc}` expects at least 1 argument, got 0"));
        return "undefined".to_owned();
      }
      format!("$implNew({})", emitted.join(", "))
    }
    NativeImplOrigin => check_unary(proc, &emitted, ctx, |imp| format!("$implOrigin({imp})")),
    NativeImplGet => check_binary(proc, &emitted, ctx, |imp, k| format!("$implGet({imp}, {k})")),
    NativeImplNth => check_binary(proc, &emitted, ctx, |imp, i| format!("$implNth({imp}, {i})")),
    NativeEnumDefHasVariant => check_binary(proc, &emitted, ctx, |e, tag| format!("$enumDefHasVariant({e}, {tag})")),
    NativeEnumDefVariantArity => check_binary(proc, &emitted, ctx, |e, tag| format!("$enumDefVariantArity({e}, {tag})")),
    NativeStructCount => check_unary(proc, &emitted, ctx, |s| format!("(Object.keys({s}).length - 1)")),
    NativeStructContains => check_binary(proc, &emitted, ctx, |s, k| format!("$structContains({s}, {k})")),
    NativeStructGet => check_binary(proc, &emitted, ctx, |s, k| format!("$structGet({s}, {k})")),
    NativeStructAssoc => check_ternary(proc, &emitted, ctx, |s, k, v| format!("$structAssoc({s}, {k}, {v})")),
    NativeStructWith => {
      if emitted.len() < 3 || !(emitted.len() - 1).is_multiple_of(2) {
        ctx.push_error(format!(
          "proc `{proc}` expects a struct and one or more key/value pairs, got {} argument(s)",
          emitted.len()
        ));
        return "undefined".to_owned();
      }
      format!("$structWith({})", emitted.join(", "))
    }
    NativeStructToMap => check_unary(proc, &emitted, ctx, |s| format!("$structToMap({s})")),
    NativeStructTryToMap => check_unary(proc, &emitted, ctx, |s| format!("$tryStructToMap({s})")),
    NativeStructTryWith => {
      if emitted.len() < 3 || !(emitted.len() - 1).is_multiple_of(2) {
        ctx.push_error(format!(
          "proc `{proc}` expects a struct and one or more key/value pairs, got {} argument(s)",
          emitted.len()
        ));
        return "undefined".to_owned();
      }
      format!("$structTryWith({})", emitted.join(", "))
    }
    NativeStructDefinition => check_unary(proc, &emitted, ctx, |s| format!("$structDefinition({s})")),
    NativeStructFieldTag => check_binary(proc, &emitted, ctx, |s, idx| format!("$structFieldTag({s}, {idx})")),
    NativeStructGetName => check_unary(proc, &emitted, ctx, |s| format!("$structGetName({s})")),
    NativeStructMatches => check_binary(proc, &emitted, ctx, |a, b| format!("$structMatches({a}, {b})")),
    NativeEnum => {
      if emitted.is_empty() {
        ctx.push_error(format!("proc `{proc}` expects at least 1 argument, got 0"));
        return "undefined".to_owned();
      }
      format!("$anonEnum({})", emitted.join(", "))
    }
    NativeEnumCount => check_unary(proc, &emitted, ctx, |e| format!("(({e}).fields.length + 1)")),
    NativeEnumNth => check_binary(proc, &emitted, ctx, |e, idx| format!("$tupleNth({e}, {idx})")),
    NativeEnumAssoc => check_ternary(proc, &emitted, ctx, |e, idx, val| format!("$enumAssoc({e}, {idx}, {val})")),
    NativeEnumParams => check_unary(proc, &emitted, ctx, |e| format!("(({e}).fields.slice())")),
    NativeEnumDefinition => check_unary(proc, &emitted, ctx, |e| format!("$enumDefinition({e})")),

    // Buffers
    NativeBuffer => {
      if emitted.is_empty() {
        "new Uint8Array(0)".to_owned()
      } else {
        format!("$buffer({})", emitted.join(", "))
      }
    }
    NativeBufferCount => check_unary(proc, &emitted, ctx, |b| format!("({b}).length")),
    NativeBufferFromUtf8 => check_unary(proc, &emitted, ctx, |s| format!("$utf8Encode({s})")),
    NativeBufferToUtf8 => match emitted.as_slice() {
      [b] => format!("$bufferToUtf8({b})"),
      [result_def, b] => format!("({result_def}, $bufferToUtf8({b}))"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },

    // Refs & Watches
    Ref => check_unary(proc, &emitted, ctx, |v| format!("new $Ref({v})")),
    AtomDeref => check_unary(proc, &emitted, ctx, |r| format!("$deref({r})")),

    // Type predicates
    NilQuestion => check_unary(proc, &emitted, ctx, |v| format!("({v} === null)")),
    BoolQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"boolean\")")),
    NumberQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"number\")")),
    StringQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"string\")")),
    TagQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"symbol\")")),
    SymbolQuestion => check_unary(proc, &emitted, ctx, |v| {
      format!("(($v) => $v !== null && typeof $v === \"object\" && $v.__kind === \"symbol\")({v})")
    }),
    ListQuestion | NativeListQ => check_unary(proc, &emitted, ctx, |v| format!("Array.isArray({v})")),
    MapQuestion => check_unary(proc, &emitted, ctx, |v| format!("(({v}) instanceof Map)")),
    SetQuestion => check_unary(proc, &emitted, ctx, |v| format!("(({v}) instanceof Set)")),
    FnQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"function\")")),
    StructQuestion => check_unary(proc, &emitted, ctx, |v| format!("$isStruct({v})")),
    EnumQuestion => check_unary(proc, &emitted, ctx, |v| format!("$isEnum({v})")),

    // Control & metadata
    NativeAssertTraits => match emitted.as_slice() {
      [] => "undefined".to_owned(),
      [first] => format!("({first})"),
      [first, rest @ ..] => format!("((($v) => ({}, $v))({first}))", rest.join(", ")),
    },
    Raise | Unreachable | NativeUnreachable | Todo => {
      let msg = emitted.first().cloned().unwrap_or_else(|| js_string(&format!("trap: {proc}")));
      format!("$raise({msg})")
    }
    NativeHash => check_unary(proc, &emitted, ctx, |v| format!("$hash({v})")),
    TypeOf => check_unary(proc, &emitted, ctx, |v| format!("$typeOf({v})")),
    TurnTag => check_unary(proc, &emitted, ctx, |v| format!("Symbol.for(\":\" + $turnStr({v}))")),
    TurnSymbol => check_unary(proc, &emitted, ctx, |v| format!("$sym($turnStr({v}))")),
    NativeGetCalcitBackend | NativeGetCalcitRunningMode => "Symbol.for(\":js\")".to_owned(),
    NativeDisplayStack => {
      if emitted.is_empty() {
        "undefined".to_owned()
      } else {
        format!("((..._xs) => undefined)({})", emitted.join(", "))
      }
    }
    FormatToLisp => check_unary(proc, &emitted, ctx, |v| format!("$formatToLisp({v})")),
    FormatToCirru => check_unary(proc, &emitted, ctx, |v| format!("$formatToLisp({v})")),
    FormatCirru => match emitted.as_slice() {
      [v] => format!("$formatCirru({v}, false)"),
      [v, use_inline] => format!("$formatCirru({v}, {use_inline})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    FormatCirruOneLiner => check_unary(proc, &emitted, ctx, |v| format!("$formatCirruOneLiner({v})")),
    ParseCirru => check_unary(proc, &emitted, ctx, |s| format!("$parseCirru({s})")),
    ParseCirruList => check_unary(proc, &emitted, ctx, |s| format!("$parseCirruList({s})")),
    NativeTryParseCirru => check_binary(proc, &emitted, ctx, |res_def, s| format!("({res_def}, $tryParseCirru({s}))")),
    NativeTryParseCirruList => check_binary(proc, &emitted, ctx, |res_def, s| format!("({res_def}, $tryParseCirruList({s}))")),
    NativeCirruType => check_unary(proc, &emitted, ctx, |q| format!("$cirruType({q})")),
    NativeCirruNth => check_binary(proc, &emitted, ctx, |q, idx| format!("$cirruNth({q}, {idx})")),
    NativeCirruQuoteToList => check_unary(proc, &emitted, ctx, |q| format!("$cirruQuoteToListStrict({q})")),
    NativeCirruQuoteLeafText => check_unary(proc, &emitted, ctx, |q| format!("$cirruQuoteLeafTextStrict({q})")),
    PrStr => format!("$toLispyString({})", emitted.join(", ")),
    GenerateId => match emitted.as_slice() {
      [] => "$generateId()".to_owned(),
      [len] => format!("$generateId({len})"),
      [len, charset] => format!("$generateId({len}, {charset})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 0..=2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    FormatCirruEdn => match emitted.as_slice() {
      [v] => format!("$formatCirruEdn({v}, true)"),
      [v, use_inline] => format!("$formatCirruEdn({v}, {use_inline})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeTryParseCirruEdn => match emitted.as_slice() {
      [res_def, s] => format!("({res_def}, $tryParseCirruEdnRaw({s}))"),
      [res_def, s, _opts] => format!("({res_def}, $tryParseCirruEdnRaw({s}))"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 2 or 3 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeTryParseEdnValue => check_ternary(proc, &emitted, ctx, |res_def, edn_def, s| {
      format!("({res_def}, {edn_def}, $ednParseValue({s}))")
    }),
    JsonStringify => check_unary(proc, &emitted, ctx, |v| format!("$jsonStringify({v})")),
    JsonPretty => check_unary(proc, &emitted, ctx, |v| format!("$jsonPretty({v})")),
    NativeTryParseJson => check_binary(proc, &emitted, ctx, |res_def, s| format!("({res_def}, $tryParseJson({s}))")),
    NativeTryParseJsonValue => check_ternary(proc, &emitted, ctx, |res_def, json_def, s| {
      format!("({res_def}, {json_def}, $jsonParseValue({s}))")
    }),
    Quit => check_unary(proc, &emitted, ctx, |code| format!("$quit({code})")),
    GetArgs => {
      if !check_arity(0, ctx) {
        return "undefined".to_owned();
      }
      "$getArgs()".to_owned()
    }
    GetEnv => check_unary(proc, &emitted, ctx, |k| format!("$getEnv({k})")),
    MonotonicTimeMs => {
      if !check_arity(0, ctx) {
        return "undefined".to_owned();
      }
      "$monotonicTimeMs()".to_owned()
    }
    UnixTimeMs => {
      if !check_arity(0, ctx) {
        return "undefined".to_owned();
      }
      "$unixTimeMs()".to_owned()
    }
    NativeWaitMs => check_ternary(proc, &emitted, ctx, |res_def, ms, host_err| {
      format!("({res_def}, $waitMs({ms}, {host_err}))")
    }),
    NativeSecureRandomBytes => check_ternary(proc, &emitted, ctx, |res_def, size, host_err| {
      format!("({res_def}, $secureRandomBytes({size}, {host_err}))")
    }),
    ReadFile => check_unary(proc, &emitted, ctx, |p| format!("$readFile({p})")),
    WriteFile => check_binary(proc, &emitted, ctx, |p, content| format!("$writeFile({p}, {content})")),
    ReadDir => match emitted.as_slice() {
      [p] => format!("$readDir({p})"),
      [p, rec] => format!("$readDir({p}, {rec})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeFsReadText => check_ternary(proc, &emitted, ctx, |res_def, p, host_err| {
      format!("({res_def}, $fsReadText({p}, {host_err}))")
    }),
    NativeFsWriteText => {
      if emitted.len() != 4 {
        ctx.push_error(format!("proc `{proc}` expects 4 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("({}, $fsWriteText({}, {}, {}))", emitted[0], emitted[1], emitted[2], emitted[3])
    }
    NativeFsReadBytes => check_ternary(proc, &emitted, ctx, |res_def, p, host_err| {
      format!("({res_def}, $fsReadBytes({p}, {host_err}))")
    }),
    NativeFsWriteBytes => {
      if emitted.len() != 4 {
        ctx.push_error(format!("proc `{proc}` expects 4 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("({}, $fsWriteBytes({}, {}, {}))", emitted[0], emitted[1], emitted[2], emitted[3])
    }
    NativeFsReadDir => match emitted.as_slice() {
      [res_def, path_def, p, host_err] => format!("({res_def}, {path_def}, $fsReadDir({p}, {host_err}, false))"),
      [res_def, path_def, p, host_err, rec] => format!("({res_def}, {path_def}, $fsReadDir({p}, {host_err}, {rec}))"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 4 or 5 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeReadStdinText => check_binary(proc, &emitted, ctx, |res_def, host_err| {
      format!("({res_def}, $readStdinText({host_err}))")
    }),

    other => {
      ctx.push_error(format!("unsupported proc `{other}` in typed-ir JS codegen"));
      "undefined".to_owned()
    }
  }
}

fn check_unary(proc: CalcitProc, emitted: &[String], ctx: &mut EmitContext<'_>, f: impl FnOnce(&str) -> String) -> String {
  if emitted.len() != 1 {
    ctx.push_error(format!("proc `{proc}` expects 1 argument, got {}", emitted.len()));
    return "undefined".to_owned();
  }
  f(&emitted[0])
}

fn check_binary(proc: CalcitProc, emitted: &[String], ctx: &mut EmitContext<'_>, f: impl FnOnce(&str, &str) -> String) -> String {
  if emitted.len() != 2 {
    ctx.push_error(format!("proc `{proc}` expects 2 arguments, got {}", emitted.len()));
    return "undefined".to_owned();
  }
  f(&emitted[0], &emitted[1])
}

fn check_ternary(
  proc: CalcitProc,
  emitted: &[String],
  ctx: &mut EmitContext<'_>,
  f: impl FnOnce(&str, &str, &str) -> String,
) -> String {
  if emitted.len() != 3 {
    ctx.push_error(format!("proc `{proc}` expects 3 arguments, got {}", emitted.len()));
    return "undefined".to_owned();
  }
  f(&emitted[0], &emitted[1], &emitted[2])
}
