use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedDataApiMigration {
  pub replacement: Option<String>,
  pub guidance: String,
}

pub fn removed_data_api_migration(name: &str) -> Option<RemovedDataApiMigration> {
  let replacement = match name {
    "&record:struct" => Some("&struct:definition".to_owned()),
    "&tuple:enum" => Some("&enum:definition".to_owned()),
    "&tuple:enum-has-variant?" => Some("&enum-def:has-variant?".to_owned()),
    "&tuple:enum-variant-arity" => Some("&enum-def:variant-arity".to_owned()),
    "&tuple:validate-enum" => Some("&enum:validate".to_owned()),
    _ if name.starts_with("&record:") => Some(name.replacen("&record:", "&struct:", 1)),
    _ if name.starts_with("&tuple:") => Some(name.replacen("&tuple:", "&enum:", 1)),
    _ => return None,
  };
  let guidance = replacement.clone().unwrap_or_default();
  Some(RemovedDataApiMigration { replacement, guidance })
}

/// Removed core functions with the release that removed them. An unresolved
/// reference keeps the regular unknown-symbol warning and appends the preferred spelling.
pub(super) fn retired_core_function_migration(name: &str) -> Option<(&'static str, &'static str)> {
  match name {
    ";nil" => Some(("0.48.0", "use `&unit` (for no-value statements) or `Option :none` (for absence)")),
    "either" => Some(("0.48.0", "use `Option<T>` with `.unwrap-or`, `if-let`, or `match`")),
    "non-nil!" => Some(("0.48.0", "use `Option<T>` with `match`, `if-let`, `.unwrap-or`, or `.unwrap`")),
    "keys-non-nil" | "merge-non-nil" | "&merge-non-nil" => Some((
      "0.48.0",
      "store `Option<V>` or omit absent keys instead of treating nil map values as absent",
    )),
    "impl-traits" | "&struct:impl-traits" | "&enum:impl-traits" | "&struct-def:impl-traits" | "&enum-def:impl-traits" => Some((
      "0.48.0",
      "declare static top-level `(:impls …)` + `defimpl`, or use `(Dyn Trait)` (`dyn:box`) for dynamic polymorphism",
    )),
    "%::" => Some((
      "0.48.0",
      "use a closed nominal `defenum` direct constructor (`Enum :variant`, or `calcit fix --rule named-enum-constructor-v1`)",
    )),
    "&methods-of" | "&inspect-methods" => Some((
      "0.62.0",
      "use static trait declarations and `calcit query def` / `calcit query type` at compile time",
    )),
    "data-view" => Some((
      "0.62.0",
      "use `match` on nominal `defenum` / `defunion`, `EdnValue`, `JsonValue`, or `any:downcast` on `Any`",
    )),
    "edn:from-dynamic" | "edn:distinct" | "edn:sort" => Some((
      "0.62.0",
      "parse directly into closed `EdnValue` with `edn:parse` or typed `try-parse-cirru-edn-as`, and use `distinct` / `sort` on typed collections",
    )),
    "tagging-edn" => Some((
      "0.62.0",
      "parse into closed `EdnValue` or decode directly into nominal types with `try-parse-cirru-edn-as` / `try-decode-map-as`",
    )),
    "json-parse" | "try-parse-json" => Some((
      "0.62.0",
      "use `json:parse` (Result<JsonValue, String>) and `try-decode-map-as` / `decode-map-as`",
    )),
    "&try-parse-json" => Some((
      "0.68.0",
      "use `json:parse` (Result<JsonValue, String>) and `try-decode-map-as` / `decode-map-as`",
    )),
    "parse-cirru-edn" | "try-parse-cirru-edn" => Some((
      "0.62.0",
      "use `edn:parse` (Result<EdnValue, String>) or typed `try-parse-cirru-edn-as` / `parse-cirru-edn-as`",
    )),
    "&try-parse-cirru-edn" => Some((
      "0.68.0",
      "use `edn:parse` (Result<EdnValue, String>) or typed `try-parse-cirru-edn-as` / `parse-cirru-edn-as`",
    )),
    "type-of" => Some((
      "0.62.0",
      "use nominal `defenum` / `defunion` `match`, `any:downcast` on `Any`, or `js-value:as-*` in `:js-ffi`",
    )),
    "struct?" => Some((
      "0.62.0",
      "use nominal `match` or `try-struct->map` in `(:open :decode)` FFI boundaries",
    )),
    "turn-tag" => Some((
      "0.62.0",
      "use static `Tag` literals, `to-tag` (String -> Tag), `defenum` variants, or `EdnValue`",
    )),
    "add-watch!" | "remove-watch!" => Some((
      "0.63.0",
      "use explicit pure updater functions, dispatch/update callbacks, and deterministic state projection instead of ref watchers",
    )),
    "defrecord" => Some(("0.63.0", "use `defstruct` instead")),
    "get-in" => Some((
      "0.65.0",
      "use nominal `defstruct` field access (`(:field value)`) or explicit `.get` / `match` chains on `Map<K, V>` / `List<T>`",
    )),
    "assoc-in" => Some((
      "0.65.0",
      "use nominal `defstruct` with `.with` / `try-struct-assoc` or a typed recursive updater using `.assoc` / `.get` on `Map<K, V>`",
    )),
    "update-in" => Some((
      "0.65.0",
      "use nominal `defstruct` with `.with` / `try-struct-assoc` or a typed recursive updater using `.assoc` / `.get` on `Map<K, V>`",
    )),
    "dissoc-in" => Some((
      "0.65.0",
      "use nominal `defstruct` with `Option<T>` fields or a typed recursive updater using `.dissoc` / `.assoc` on `Map<K, V>`",
    )),
    "contains-in?" => Some((
      "0.65.0",
      "use nominal `defstruct` field access or explicit `.get` / `.contains-key?` / `match` chains on `Map<K, V>` / `List<T>`",
    )),
    "pairs-map" => Some((
      "0.65.0",
      "use typed `foldl` + `.assoc` (e.g. `foldl pairs init (fn (acc pair) ...)` with typed `Tuple<K, V>`) or `&list:to-map`",
    )),
    "apply" => Some((
      "0.65.0",
      "pass an explicit `List<T>` parameter or call functions directly with trailing `Option<T>` omission",
    )),
    "nil->option" => Some((
      "0.65.0",
      "construct `Option` with `Some` / `None` directly, or use `js-nullish->option` inside `:features :js-ffi` boundaries",
    )),
    "with-type-slot" => Some((
      "0.65.0",
      "bind type slots at the entry level via `calcit config set-type-slot :slot-name ns/Type` (`:type-slots` in `calcit.cirru`)",
    )),
    "Data" => Some((
      "0.68.0",
      "use closed nominal `defenum` / `defunion`, `EdnValue` (`edn:parse`), `JsonValue` (`json:parse`), `try-decode-map-as`, or `Any` (`any:box` / `any:downcast`)",
    )),
    _ => None,
  }
}

pub(super) fn retired_js_syntax_proc_message(def: &str) -> Option<String> {
  is_js_syntax_procs(def).then(|| {
    format!(
      "`{def}` is no longer available as a bare symbol or in calcit.core as of 0.62.0; use `calcit.js/{def}` (or run `calcit <snapshot> fix --rule js-ffi-namespace-v1 --apply`)"
    )
  })
}

pub(super) fn warn_on_retired_core_import(ns: &str, name: &str, source: &Calcit, warnings: &RefCell<Vec<LocatedWarning>>) -> bool {
  if ns != calcit::CORE_NS || program::has_def_code(ns, name) {
    return false;
  }
  let msg = if let Some((version, migration)) = retired_core_function_migration(name) {
    format!("`{name}` was removed from calcit.core in {version}, {migration}")
  } else if let Some(js_msg) = retired_js_syntax_proc_message(name) {
    js_msg
  } else {
    return false;
  };
  let Calcit::Symbol { info, location, .. } = source else {
    return false;
  };
  gen_check_warning_with_location_code(
    format!("[Error] unknown `{name}` in {}/{}; {msg}", info.at_ns, info.at_def),
    "E_REMOVED_CORE_FUNCTION",
    NodeLocation::new(info.at_ns.clone(), info.at_def.clone(), location.clone().unwrap_or_default()),
    warnings,
  );
  true
}

pub(super) fn warn_on_removed_data_api_call(
  head: &Calcit,
  call_location: Option<NodeLocation>,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let Calcit::Import(CalcitImport { ns, def, .. }) = head else {
    return;
  };
  if ns.as_ref() != calcit::CORE_NS {
    return;
  }
  let Some(migration) = removed_data_api_migration(def) else {
    return;
  };
  let message = format!(
    "[Error] `{def}` was removed by the struct/enum data-model migration; use `{}`",
    migration.guidance
  );
  if let Some(location) = call_location {
    gen_check_warning_with_location_code(message, "E_REMOVED_DATA_API", location, check_warnings);
  } else {
    gen_check_warning_code(message, "E_REMOVED_DATA_API", file_ns, check_warnings);
  }
}

pub(super) fn removed_surface_syntax_error(
  name: &str,
  source_ns: &str,
  expr: &Calcit,
  call_stack: &CallStackList,
) -> Option<CalcitErr> {
  match name {
    "tag-match" => Some(removed_tag_match_error(expr, call_stack)),
    "eval" => Some(removed_runtime_eval_error(expr, call_stack)),
    calcit::LEGACY_HINT_FN_SYNTAX_NAME => Some(removed_hint_fn_error(source_ns, expr, call_stack)),
    _ => None,
  }
}

/// True when `source_ns` belongs to a loaded dependency module rather than the
/// current project's own namespaces (or `calcit.core`).
fn is_dependency_module_namespace(source_ns: &str) -> bool {
  !should_emit_project_source_lint(source_ns) && source_ns != calcit::CORE_NS
}

fn removed_hint_fn_error(source_ns: &str, expr: &Calcit, call_stack: &CallStackList) -> CalcitErr {
  let msg = if is_dependency_module_namespace(source_ns) {
    format!(
      "`hint-fn` was retired in 0.69.0; this definition comes from a dependency module (`{source_ns}`); run `caps` or update `deps.cirru` to refresh `.calcit/modules`"
    )
  } else {
    "`hint-fn` was retired in 0.69.0; migrate to `fn-type` (e.g. `fn-type $ Fn …` or `fn-type Async`), or run `calcit edit format` to rewrite the Snapshot".to_owned()
  };
  CalcitErr::use_msg_stack_location_with_code(CalcitErrKind::Syntax, msg, "E_REMOVED_SYNTAX", call_stack, expr.get_location())
}

fn removed_tag_match_error(expr: &Calcit, call_stack: &CallStackList) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Syntax,
    "`tag-match` was removed from the Calcit 0.14.16 surface; use native `match`. For existing source, run Calcit 0.14.15 `calcit fix --rule tag-match-to-match-v1` before upgrading to 0.14.16 or later",
    "E_REMOVED_SYNTAX",
    call_stack,
    expr.get_location(),
  )
}

fn removed_runtime_eval_error(expr: &Calcit, call_stack: &CallStackList) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Syntax,
    "runtime `(eval ...)` syntax was removed in 0.68.0 to align Native with compiled JS/WASM/WASI backends; move code generation to compile-time `defmacro`, or use the `calcit eval` CLI subcommand for one-off snippets",
    "E_REMOVED_SYNTAX",
    call_stack,
    expr.get_location(),
  )
}
