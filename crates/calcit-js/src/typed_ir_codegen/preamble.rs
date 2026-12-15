//! Static-core JS runtime preamble, core shim exports, and helper usage analysis.

use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;
use std::sync::{Arc, LazyLock};

use super::mangle::{is_valid_js_prop_ident, mangle_ident};

/// Minimal pure-JS runtime preamble for static-core Typed IR output.
pub(super) const RUNTIME_PREAMBLE: &str = include_str!("runtime_preamble.js");

pub(super) const CORE_SHIM_EXPORTS: &str = r#"export const Option = $coreOptionDef;
export const Result = $coreResultDef;
export const PathError = $corePathErrorDef;
export const JsonValue = $coreJsonValueDef;
export const EdnValue = $coreEdnValueDef;
export const Data = $coreDataDef;
export const FsPath = $coreFsPathDef;
export const MapEntry = $coreMapEntryDef;
export const JsString = $coreJsStringDef;
export const JsCallable = $coreJsCallableDef;
export const JsValue = $coreJsValueDef;
export const monotonic_time_ms = $monotonicTimeMs;
export const unix_time_ms = $unixTimeMs;
export const to_string = $toStringTrait;
export const to_tag = $compatToTag;
export const turn_tag = $compatToTag;
export const newTag = $compatNewTag;
export const init_tags = $compatInitTags;
export const to_symbol = $compatToSymbol;
export const option$colonnone$q = $compatOptionNoneQ;
export const option_$o_none_$q_ = $compatOptionNoneQ;
export const option$colonsome$q = $compatOptionSomeQ;
export const option_$o_some_$q_ = $compatOptionSomeQ;
export const option$colonunwrap = $optionUnwrap;
export const option_$o_unwrap = $optionUnwrap;
export const option$colonunwrap_or = $optionUnwrapOr;
export const option_$o_unwrap_or = $optionUnwrapOr;
export const result$colonok$q = $compatResultOkQ;
export const result_$o_ok_$q_ = $compatResultOkQ;
export const result$colonerr$q = $compatResultErrQ;
export const result_$o_err_$q_ = $compatResultErrQ;
export const result$colonunwrap = $resultUnwrap;
export const result_$o_unwrap = $resultUnwrap;
export const nil_$gtoption = $compatNilToOption;
export const nil__GT_option = $compatNilToOption;
export const to_js_data = $toJsData;
export const to_calcit_data = $toCalcitData;
export const listToArray = $compatListToArray;
export const arrayToList = $compatArrayToList;
export const _$L_ = $compatList;
export const _$n__$M_ = $compatMap;
export const _$n_map_$o_get = $mapGet;
export const get = $get;
export const assoc_in = $assocIn;
export const count = $count;
export const concat = $compatConcat;
export const deref = $deref;
export const reset$bang = $resetRef;
export const reset_$x_ = $resetRef;
export const str = $strMulti;
export const format_cirru_edn = $formatCirruEdn;
export const parse_cirru_edn = $parseCirruEdnRaw;
export const _$n_hash = $hash;
export const hashFunction = $hash;
export const _$n_struct_$o_definition = $structDefinition;
export const _$n__PCT__$M_ = $nativeStructConstruct;
export const _PCT__$o__$o_ = $compatEnumConstruct;
export const _$o__$o_ = $anonEnum;
export const _$n_enum_$o_nth = $tupleNth;
export const _$e_ = $eqAll;
export const _$n__$e_ = $eq;
export const CalcitEnumValue = $compatCalcitEnumValue;
"#;

pub(super) fn append_filtered_core_shim_exports(emitted_defs: &HashSet<Arc<str>>, out: &mut String) {
  let mut emitted_js_idents: HashSet<String> = HashSet::with_capacity(emitted_defs.len() * 2);
  for name in emitted_defs {
    emitted_js_idents.insert(mangle_ident(name));
    if !calcit_core::util::string::has_ns_part(name) {
      let compat_name = crate::emit_js::escape_symbol_for_js(name);
      if is_valid_js_prop_ident(&compat_name) {
        emitted_js_idents.insert(compat_name);
      }
    }
  }
  for line in CORE_SHIM_EXPORTS.lines() {
    if let Some(rest) = line.strip_prefix("export const ")
      && let Some((ident, _)) = rest.split_once(" =")
      && emitted_js_idents.contains(ident.trim())
    {
      continue;
    }
    let _ = writeln!(out, "{line}");
  }
}

pub(super) fn runtime_exported_symbols() -> &'static BTreeSet<String> {
  static SYMBOLS: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    let mut set = BTreeSet::new();
    for line in RUNTIME_PREAMBLE.lines() {
      let rest = line
        .strip_prefix("const ")
        .or_else(|| line.strip_prefix("let "))
        .or_else(|| line.strip_prefix("var "))
        .or_else(|| line.strip_prefix("function "))
        .or_else(|| line.strip_prefix("async function "))
        .or_else(|| line.strip_prefix("class "));
      let Some(rest) = rest else {
        continue;
      };
      let ident: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
        .collect();
      if ident.starts_with('$') {
        set.insert(ident);
      }
    }
    set
  });
  &SYMBOLS
}

pub(super) fn shared_runtime_mjs() -> &'static str {
  static RUNTIME_MJS: LazyLock<String> = LazyLock::new(|| {
    let mut out = String::with_capacity(RUNTIME_PREAMBLE.len() + 4096);
    out.push_str(RUNTIME_PREAMBLE);
    if !out.ends_with('\n') {
      out.push('\n');
    }
    let exports: Vec<&str> = runtime_exported_symbols().iter().map(String::as_str).collect();
    let _ = writeln!(out, "export {{ {} }};", exports.join(", "));
    out
  });
  &RUNTIME_MJS
}

pub(super) fn collect_used_runtime_helpers(js_code: &str) -> Vec<&'static str> {
  let known = runtime_exported_symbols();
  let bytes = js_code.as_bytes();
  let mut used: BTreeSet<&'static str> = BTreeSet::new();
  let mut idx = 0;
  while idx < bytes.len() {
    if bytes[idx] == b'$' {
      let preceded_by_ident_or_dot =
        idx > 0 && (bytes[idx - 1].is_ascii_alphanumeric() || matches!(bytes[idx - 1], b'_' | b'$' | b'.'));
      let mut end = idx + 1;
      while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'$')) {
        end += 1;
      }
      if !preceded_by_ident_or_dot
        && end > idx + 1
        && let Some(found) = known.get(&js_code[idx..end])
      {
        used.insert(found.as_str());
      }
      idx = end;
    } else {
      idx += 1;
    }
  }
  used.into_iter().collect()
}
