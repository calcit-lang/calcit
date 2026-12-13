//! Explicit layer classification and target-aware Static Portable Core checking (#3151).
//!
//! Calcit separates cross-target portable semantics (`StaticCore`) from
//! target-specific host boundaries (`JsFfiBoundary`, `WasiHostBoundary`,
//! `NativeFfiBoundary`) and compile-time syntax transformations
//! (`CompileTimeMacro`).
//!
//! This module serves two purposes:
//! 1. Classify definitions, builtins, and type boundaries for `calcit query`
//!    and compiler diagnostics.
//! 2. Enforce `--static-core` portable validation during preprocessing so shared
//!    business/contract namespaces cannot mix in JS/WASI/Native host primitives,
//!    unproven `Dynamic`, or runtime reflection.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cirru_parser::Cirru;

use super::js_ffi::{ffi_metadata_target, trait_is_external_object};
use super::{ScopeTypes, is_core_or_replay_ns};
use crate::calcit::{
  self, Calcit, CalcitCallKind, CalcitErr, CalcitErrKind, CalcitFn, CalcitImport, CalcitList, CalcitProc, CalcitSyntax,
  CalcitTypeAnnotation, ImportInfo, LocatedWarning, MethodKind, NodeLocation, NullableOrigin, RawCodeType,
};
use crate::call_stack::CallStackList;
use crate::ffi_boundary::is_js_syntax_procs;
use crate::program;
use crate::snapshot::{self, CodeEntry, FeaturePolicy, SnapshotTarget, ffi_metadata_is_external_object, ffi_metadata_value};

pub const STATIC_CORE_BOUNDARY_ERROR: &str = "E_STATIC_CORE_BOUNDARY";
pub const DYNAMIC_POLICY: &str = "dynamic";
pub const DYNAMIC_BOUNDARY_WARNING: &str = "W_DYNAMIC_BOUNDARY_REQUIRED";
pub const DYNAMIC_BOUNDARY_ERROR: &str = "E_DYNAMIC_BOUNDARY_REQUIRED";
pub const DEPRECATED_LEGACY_DYNAMIC_WARNING: &str = "W_DEPRECATED_LEGACY_DYNAMIC";

static STATIC_CORE_MODE: AtomicBool = AtomicBool::new(false);
static STATIC_CORE_GUARD_STATE: Mutex<StaticCoreGuardState> = Mutex::new(StaticCoreGuardState {
  active_count: 0,
  saved_mode: false,
});

struct StaticCoreGuardState {
  active_count: usize,
  saved_mode: bool,
}

thread_local! {
  static ALLOWED_UNION_MATCH_TARGETS: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
  static BYPASS_LOWERED_UNION_PREDICATE: Cell<bool> = const { Cell::new(false) };
  static LOWERED_UNION_PREDICATE_IMPORTS: RefCell<Vec<HashSet<usize>>> = const { RefCell::new(Vec::new()) };
}

/// Scoped registry of compiler-generated `defunion` predicate imports (`ref?`, `buffer?`,
/// `cirru-quote?`) for the definition currently being preprocessed and validated.
pub(super) struct LoweredUnionPredicateScope(());

impl LoweredUnionPredicateScope {
  pub(super) fn enter() -> Self {
    LOWERED_UNION_PREDICATE_IMPORTS.with(|stack| stack.borrow_mut().push(HashSet::new()));
    Self(())
  }
}

impl Drop for LoweredUnionPredicateScope {
  fn drop(&mut self) {
    LOWERED_UNION_PREDICATE_IMPORTS.with(|stack| {
      stack.borrow_mut().pop();
    });
  }
}

/// Record a compiler-synthesized `Calcit::Import` emitted by `union_types::member_test`.
pub(super) fn register_lowered_union_predicate_import(expr: &Calcit) {
  let Calcit::Import(import) = expr else {
    return;
  };
  let ptr = Arc::as_ptr(&import.info) as usize;
  LOWERED_UNION_PREDICATE_IMPORTS.with(|stack| {
    if let Some(frame) = stack.borrow_mut().last_mut() {
      frame.insert(ptr);
    }
  });
}

fn is_lowered_union_predicate_import(import: &CalcitImport) -> bool {
  if import.ns.as_ref() != calcit::CORE_NS || !matches!(import.def.as_ref(), "ref?" | "buffer?" | "cirru-quote?") {
    return false;
  }
  let ptr = Arc::as_ptr(&import.info) as usize;
  LOWERED_UNION_PREDICATE_IMPORTS.with(|stack| stack.borrow().iter().any(|frame| frame.contains(&ptr)))
}

/// RAII guard registering the compiler-synthesized local for `defunion` `match` lowering
/// so lowered runtime predicates on that synthetic target are accepted under `--static-core`.
pub(super) struct AllowUnionMatchTargetGuard(Option<u16>);

impl AllowUnionMatchTargetGuard {
  pub(super) fn for_local(value_local: &Calcit) -> Self {
    if let Calcit::Local(loc) = value_local {
      ALLOWED_UNION_MATCH_TARGETS.with(|targets| targets.borrow_mut().push(loc.idx));
      Self(Some(loc.idx))
    } else {
      Self(None)
    }
  }
}

impl Drop for AllowUnionMatchTargetGuard {
  fn drop(&mut self) {
    if let Some(idx) = self.0 {
      ALLOWED_UNION_MATCH_TARGETS.with(|targets| {
        let mut stack = targets.borrow_mut();
        if let Some(pos) = stack.iter().rposition(|item| *item == idx) {
          stack.remove(pos);
        }
      });
    }
  }
}

/// Temporarily bypass predicate rejection ONLY while preprocessing the head of a compiler-generated
/// `defunion` member test `(pred __union_target_local)`.
pub(super) struct UnionPredicateCallGuard(bool);

impl UnionPredicateCallGuard {
  pub(super) fn enter_if_match_test(xs: &CalcitList) -> Option<Self> {
    if !static_core_mode() || xs.len() != 2 {
      return None;
    }
    let Some(Calcit::Local(loc)) = xs.get(1) else {
      return None;
    };
    let is_target = ALLOWED_UNION_MATCH_TARGETS.with(|targets| targets.borrow().contains(&loc.idx));
    if !is_target {
      return None;
    }
    let is_union_pred = match xs.first() {
      Some(Calcit::Proc(proc)) => is_runtime_type_predicate_proc(proc),
      Some(Calcit::Import(import)) => is_lowered_union_predicate_import(import),
      _ => false,
    };
    if !is_union_pred {
      return None;
    }
    let prev = BYPASS_LOWERED_UNION_PREDICATE.with(|flag| {
      let prev = flag.get();
      flag.set(true);
      prev
    });
    Some(Self(prev))
  }
}

impl Drop for UnionPredicateCallGuard {
  fn drop(&mut self) {
    BYPASS_LOWERED_UNION_PREDICATE.with(|flag| flag.set(self.0));
  }
}

fn bypassing_lowered_union_predicate() -> bool {
  BYPASS_LOWERED_UNION_PREDICATE.with(|flag| flag.get())
}

/// Enable or disable target-aware portable Static Core validation globally.
pub fn set_static_core_mode(enabled: bool) {
  STATIC_CORE_MODE.store(enabled, Ordering::SeqCst);
}

/// Whether portable Static Core validation is active.
pub fn static_core_mode() -> bool {
  STATIC_CORE_MODE.load(Ordering::Relaxed)
}

/// RAII guard for temporarily enabling portable Static Core validation.
pub struct StaticCoreModeGuard(());

impl StaticCoreModeGuard {
  pub fn enabled() -> Self {
    let mut state = STATIC_CORE_GUARD_STATE.lock().expect("static core guard mutex");
    if state.active_count == 0 {
      state.saved_mode = STATIC_CORE_MODE.swap(true, Ordering::SeqCst);
    } else {
      STATIC_CORE_MODE.store(true, Ordering::SeqCst);
    }
    state.active_count += 1;
    Self(())
  }
}

impl Drop for StaticCoreModeGuard {
  fn drop(&mut self) {
    let mut state = STATIC_CORE_GUARD_STATE.lock().expect("static core guard mutex");
    state.active_count = state.active_count.saturating_sub(1);
    if state.active_count == 0 {
      STATIC_CORE_MODE.store(state.saved_mode, Ordering::SeqCst);
    }
  }
}

/// Architectural layer of a Calcit definition, primitive, or type boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ApiLayer {
  StaticCore,
  DynamicBoundary,
  JsFfiBoundary,
  WasiHostBoundary,
  CompileTimeMacro,
  NativeFfiBoundary,
}

impl ApiLayer {
  /// Stable kebab-case identifier used across CLI structured outputs and docs.
  pub fn as_str(self) -> &'static str {
    match self {
      Self::StaticCore => "static-core",
      Self::DynamicBoundary => "dynamic-boundary",
      Self::JsFfiBoundary => "js-ffi-boundary",
      Self::WasiHostBoundary => "wasi-host-boundary",
      Self::CompileTimeMacro => "compile-time-macro",
      Self::NativeFfiBoundary => "native-ffi-boundary",
    }
  }
}

fn layer_priority(layer: ApiLayer) -> u8 {
  match layer {
    ApiLayer::JsFfiBoundary | ApiLayer::WasiHostBoundary | ApiLayer::NativeFfiBoundary => 4,
    ApiLayer::CompileTimeMacro => 3,
    ApiLayer::DynamicBoundary => 2,
    ApiLayer::StaticCore => 1,
  }
}

fn merge_layer(current: Option<ApiLayer>, next: Option<ApiLayer>) -> Option<ApiLayer> {
  match (current, next) {
    (Some(a), Some(b)) => Some(if layer_priority(a) >= layer_priority(b) { a } else { b }),
    (Some(a), None) => Some(a),
    (None, Some(b)) => Some(b),
    (None, None) => None,
  }
}

fn core_builtin_layer(definition: &str) -> Option<ApiLayer> {
  if is_js_syntax_procs(definition)
    || matches!(
      definition,
      "js-cast"
        | "try-js-cast"
        | "try-js"
        | "js-object"
        | "js-string"
        | "js-string:to-upper-case"
        | "js-string:to-lower-case"
        | "js-string:replace"
        | "js-string:replace-regex"
        | "js-string:char-code-at"
        | "JsString"
        | "JsStringOps"
        | "JsStringOpsImpl"
        | "js-callable"
        | "JsCallable"
        | "JsValue"
        | "js-value:from"
        | "js-value:as-string"
        | "js-value:as-number"
        | "js-value:as-bool"
        | "js-value:as-object"
        | "js-value:as-array"
        | "js-value:as-buffer"
        | "js-value:as-callable"
        | "js-value:nullish?"
        | "js-nullish?"
        | "js-present?"
        | "js-nullish->option"
        | "option->js-nullish"
        | "&js-str:check"
        | "&js-str:to-upper-case"
        | "&js-str:to-lower-case"
        | "&js-str:replace"
        | "&js-str:replace-regex"
        | "&js-str:char-code-at"
        | "&js-callable:check"
    )
  {
    return Some(ApiLayer::JsFfiBoundary);
  }
  if matches!(
    definition,
    "defwasm-import"
      | "defwasm-export"
      | "ReadableByteStream"
      | "FsPath"
      | "FsPathOps"
      | "FsPathOpsImpl"
      | "fs:path"
      | "fs-path:read-bytes"
      | "fs-path:read-text"
      | "fs-path:write-bytes"
      | "fs-path:write-text"
      | "fs-path:write-text!"
      | "fs-path:read-dir"
      | "fs-path:walk-dir"
      | "fs-path:to-string"
      | "read-stdin-text"
      | "&read-stdin-text"
      | "&fs-read-bytes"
      | "&fs-read-text"
      | "&fs-write-bytes"
      | "&fs-write-text"
      | "&fs-read-dir"
      | "get-args"
      | "&get-args"
      | "get-env"
      | "&get-env"
      | "wait-ms"
      | "&wait-ms"
      | "secure-random-bytes"
      | "&secure-random-bytes"
      | "&monotonic-time-ms"
      | "monotonic-time-ms"
      | "unix-time-ms"
      | "read-file"
      | "&read-file"
      | "write-file"
      | "read-dir"
      | "&read-dir"
      | "try-read-dir"
  ) {
    return Some(ApiLayer::WasiHostBoundary);
  }
  if matches!(
    definition,
    "FfiTask"
      | "FfiTaskOps"
      | "FfiTaskOpsImpl"
      | "FfiResponse"
      | "FfiResponseOps"
      | "FfiResponseOpsImpl"
      | "ffi:task"
      | "ffi:response"
      | "ffi-task:cancel"
      | "ffi-task:cancel-with"
      | "ffi-response:resolve"
      | "ffi-response:reject"
      | "&call-dylib-edn"
      | "&call-dylib-edn-fn"
      | "&try-call-dylib-edn"
      | "&try-call-dylib-edn-fn"
  ) {
    return Some(ApiLayer::NativeFfiBoundary);
  }
  if matches!(
    definition,
    "defmacro"
      | "quasiquote"
      | "~"
      | "~@"
      | "gensym"
      | "macroexpand"
      | "macroexpand-1"
      | "macroexpand-all"
      | "quote"
      | "hint-fn"
      | "assert-type"
      | "assert-traits"
      | "&"
      | "&call-spread"
      | "&data-to-code"
      | "&extract-code-into-edn"
      | "&cirru-type"
      | "&cirru-nth"
      | "&cirru-quote:to-list"
      | "&cirru-quote:leaf-text"
      | "is-spreading-mark?"
      | "&reset-gensym-index!"
  ) {
    return Some(ApiLayer::CompileTimeMacro);
  }
  if matches!(
    definition,
    "add-watch!"
      | "remove-watch!"
      | "parse-cirru-edn"
      | "try-parse-cirru-edn"
      | "&try-parse-cirru-edn"
      | "json-parse"
      | "try-parse-json"
      | "&try-parse-json"
      | "parse-cirru"
      | "try-parse-cirru"
      | "&try-parse-cirru"
      | "parse-cirru-list"
      | "try-parse-cirru-list"
      | "&try-parse-cirru-list"
      | "unsafe-coerce"
      | "try"
      | "eval"
      | "type-of"
      | "&type-of"
      | "struct-match"
      | "&inspect-type"
      | "&get-def-doc"
      | "&get-def-schema"
      | "&enum:validate"
      | "register-calcit-builtin-impls"
      | "list?"
      | "map?"
      | "set?"
      | "number?"
      | "string?"
      | "bool?"
      | "tag?"
      | "symbol?"
      | "nil?"
      | "non-nil?"
      | "enum?"
      | "struct?"
      | "&struct?"
      | "fn?"
      | "tuple?"
      | "buffer?"
      | "buf-list?"
      | "ref?"
      | "struct-def?"
      | "enum-def?"
      | "&struct:try-to-map"
      | "try-struct->map"
      | "&list?"
      | "cirru-quote?"
      | "::"
      | "%::"
      | "turn-tag"
      | "&turn-tag"
      | "to-tag"
      | "turn-symbol"
      | "&struct:from-map"
      | "&struct:extend-as"
      | "%{}"
      | "&%{}"
      | "?{}"
  ) {
    return Some(ApiLayer::DynamicBoundary);
  }
  None
}

fn is_weak_type_token(name: &str) -> bool {
  matches!(name, "Dynamic" | "AnyFn" | "AnyStruct" | "AnyEnum" | "Nil")
}

fn cirru_root_head(code: &Cirru) -> Option<&str> {
  let Cirru::List(items) = code else {
    return None;
  };
  let Cirru::Leaf(head) = items.first()? else {
    return None;
  };
  Some(head.as_ref())
}

fn classify_type_ref_name(name: &str) -> Option<ApiLayer> {
  match name {
    "JsObject"
    | "JsNullish"
    | "JsString"
    | "JsStringOps"
    | "JsCallable"
    | "JsValue"
    | "calcit.core/JsString"
    | "calcit.core/JsStringOps"
    | "calcit.core/JsCallable"
    | "calcit.core/JsValue" => Some(ApiLayer::JsFfiBoundary),
    "ReadableByteStream"
    | "calcit.core/ReadableByteStream"
    | "FsPath"
    | "calcit.core/FsPath"
    | "FsPathOps"
    | "calcit.core/FsPathOps" => Some(ApiLayer::WasiHostBoundary),
    "FfiResource"
    | "FfiTask"
    | "FfiResponse"
    | "FfiTaskOps"
    | "FfiResponseOps"
    | "calcit.core/FfiTask"
    | "calcit.core/FfiResponse"
    | "calcit.core/FfiTaskOps"
    | "calcit.core/FfiResponseOps" => Some(ApiLayer::NativeFfiBoundary),
    _ => None,
  }
}

fn classify_trait_boundary(
  trait_def: &crate::calcit::CalcitTrait,
  visited: &mut HashSet<Arc<str>>,
  include_dynamic: bool,
) -> Option<ApiLayer> {
  if trait_is_external_object(trait_def) {
    return Some(ApiLayer::JsFfiBoundary);
  }
  if let Some(def_ref) = trait_def.definition_ref.as_deref() {
    if let Some(layer) = classify_type_ref_name(def_ref) {
      return Some(layer);
    }
    if !visited.insert(Arc::from(def_ref)) {
      return None;
    }
  }
  trait_def.method_types.iter().fold(None, |acc, method_ty| {
    merge_layer(acc, classify_schema_boundary(method_ty.as_ref(), visited, include_dynamic))
  })
}

fn classify_schema_boundary(
  annotation: &CalcitTypeAnnotation,
  visited: &mut HashSet<Arc<str>>,
  include_dynamic: bool,
) -> Option<ApiLayer> {
  match annotation {
    CalcitTypeAnnotation::JsObject | CalcitTypeAnnotation::Nullable(_, NullableOrigin::JsHost) => Some(ApiLayer::JsFfiBoundary),
    CalcitTypeAnnotation::FfiResource => Some(ApiLayer::NativeFfiBoundary),
    CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::DynFn
    | CalcitTypeAnnotation::AnonymousEnum
    | CalcitTypeAnnotation::Nil
    | CalcitTypeAnnotation::Nullable(_, NullableOrigin::Inferred)
      if include_dynamic =>
    {
      Some(ApiLayer::DynamicBoundary)
    }
    _ if include_dynamic && annotation.open_family_name().is_some() => Some(ApiLayer::DynamicBoundary),
    CalcitTypeAnnotation::Trait(trait_def) | CalcitTypeAnnotation::DynTrait(trait_def) => {
      classify_trait_boundary(trait_def.as_ref(), visited, include_dynamic)
    }
    CalcitTypeAnnotation::Fn(signature) => {
      if signature.features.iter().any(|tag| tag.ref_str() == "js-ffi") {
        return Some(ApiLayer::JsFfiBoundary);
      }
      let mut layer = if include_dynamic && signature.open_reason.0.is_some() {
        Some(ApiLayer::DynamicBoundary)
      } else {
        None
      };
      for arg in signature.arg_types.iter() {
        layer = merge_layer(layer, classify_schema_boundary(arg.as_ref(), visited, include_dynamic));
      }
      if let Some(rest) = signature.rest_type.as_deref() {
        layer = merge_layer(layer, classify_schema_boundary(rest, visited, include_dynamic));
      }
      merge_layer(
        layer,
        classify_schema_boundary(signature.return_type.as_ref(), visited, include_dynamic),
      )
    }
    CalcitTypeAnnotation::Ref(inner, open_reason) => {
      let own = if include_dynamic && open_reason.0.is_some() {
        Some(ApiLayer::DynamicBoundary)
      } else {
        None
      };
      merge_layer(own, classify_schema_boundary(inner.as_ref(), visited, include_dynamic))
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Nullable(inner, _)
    | CalcitTypeAnnotation::Variadic(inner) => classify_schema_boundary(inner.as_ref(), visited, include_dynamic),
    CalcitTypeAnnotation::Map(k, v) => merge_layer(
      classify_schema_boundary(k.as_ref(), visited, include_dynamic),
      classify_schema_boundary(v.as_ref(), visited, include_dynamic),
    ),
    CalcitTypeAnnotation::Tuple(args) => args.iter().fold(None, |acc, arg| {
      merge_layer(acc, classify_schema_boundary(arg.as_ref(), visited, include_dynamic))
    }),
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      if let Some(def_ref) = struct_def.definition_ref.as_deref()
        && let Some(layer) = classify_type_ref_name(def_ref)
      {
        return Some(layer);
      }
      let arg_layer = args.iter().fold(None, |acc, arg| {
        merge_layer(acc, classify_schema_boundary(arg.as_ref(), visited, include_dynamic))
      });
      struct_def.field_types.iter().fold(arg_layer, |acc, field| {
        merge_layer(acc, classify_schema_boundary(field.as_ref(), visited, include_dynamic))
      })
    }
    CalcitTypeAnnotation::StructValue(struct_def) | CalcitTypeAnnotation::StructDef(struct_def) => {
      if let Some(def_ref) = struct_def.definition_ref.as_deref()
        && let Some(layer) = classify_type_ref_name(def_ref)
      {
        return Some(layer);
      }
      struct_def.field_types.iter().fold(None, |acc, field| {
        merge_layer(acc, classify_schema_boundary(field.as_ref(), visited, include_dynamic))
      })
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      let arg_layer = args.iter().fold(None, |acc, arg| {
        merge_layer(acc, classify_schema_boundary(arg.as_ref(), visited, include_dynamic))
      });
      enum_def.variants().iter().fold(arg_layer, |acc, variant| {
        variant.payload_types().iter().fold(acc, |acc, payload| {
          merge_layer(acc, classify_schema_boundary(payload.as_ref(), visited, include_dynamic))
        })
      })
    }
    CalcitTypeAnnotation::EnumValue(enum_def) | CalcitTypeAnnotation::EnumDef(enum_def) => {
      enum_def.variants().iter().fold(None, |acc, variant| {
        variant.payload_types().iter().fold(acc, |acc, payload| {
          merge_layer(acc, classify_schema_boundary(payload.as_ref(), visited, include_dynamic))
        })
      })
    }
    CalcitTypeAnnotation::TypeRef(name, args) => {
      if let Some(layer) = classify_type_ref_name(name.as_ref()) {
        return Some(layer);
      }
      let mut layer = if include_dynamic && is_weak_type_token(name.as_ref()) {
        Some(ApiLayer::DynamicBoundary)
      } else {
        None
      };
      for arg in args.iter() {
        layer = merge_layer(layer, classify_schema_boundary(arg.as_ref(), visited, include_dynamic));
      }
      if !visited.insert(name.clone()) {
        return layer;
      }
      if let Some(struct_def) = annotation.resolve_to_struct() {
        return struct_def.field_types.iter().fold(layer, |acc, field| {
          merge_layer(acc, classify_schema_boundary(field.as_ref(), visited, include_dynamic))
        });
      }
      if let Some(enum_def) = annotation.resolve_to_enum() {
        return enum_def.variants().iter().fold(layer, |acc, variant| {
          variant.payload_types().iter().fold(acc, |acc, payload| {
            merge_layer(acc, classify_schema_boundary(payload.as_ref(), visited, include_dynamic))
          })
        });
      }
      if let Some(union_def) = annotation.resolve_to_union() {
        if let Ok(members) = union_def.checked_members() {
          return members.iter().fold(layer, |acc, member| {
            merge_layer(acc, classify_schema_boundary(&member.annotation, visited, include_dynamic))
          });
        }
        return union_def.members().iter().fold(layer, |acc, member| {
          merge_layer(acc, classify_schema_boundary(member.as_ref(), visited, include_dynamic))
        });
      }
      if let Some((trait_def, _)) = annotation.resolve_to_source_trait_with_ref() {
        return merge_layer(layer, classify_trait_boundary(trait_def.as_ref(), visited, include_dynamic));
      }
      layer
    }
    CalcitTypeAnnotation::TraitSet(traits) => traits.iter().fold(None, |acc, trait_def| {
      merge_layer(acc, classify_trait_boundary(trait_def.as_ref(), visited, include_dynamic))
    }),
    _ => None,
  }
}

fn is_js_postfix_method_token(token: &str) -> bool {
  if token.starts_with('|') || token.starts_with('"') || token.starts_with(':') {
    return false;
  }
  token.starts_with(".-")
    || token.starts_with(".!")
    || token.starts_with(".?-")
    || token.starts_with(".?!")
    || token.contains(".-")
    || token.contains(".!")
    || token.contains(".?-")
    || token.contains(".?!")
}

fn collect_param_bindings<'a>(params: &'a Cirru, bound: &mut HashSet<&'a str>) {
  let Cirru::List(items) = params else {
    return;
  };
  for item in items {
    if let Cirru::Leaf(leaf) = item {
      let name = leaf.as_ref();
      if !matches!(name, "&" | "?" | "*") && !name.starts_with(['|', '"', ':']) {
        bound.insert(name);
      }
    }
  }
}

fn collect_pattern_bindings<'a>(pattern: &'a Cirru, bound: &mut HashSet<&'a str>) {
  match pattern {
    Cirru::Leaf(leaf) => {
      let name = leaf.as_ref();
      if name != "_" && !name.starts_with(['|', '"', ':']) {
        bound.insert(name);
      }
    }
    Cirru::List(items) => {
      for item in items.iter().skip(1) {
        collect_pattern_bindings(item, bound);
      }
    }
  }
}

fn classify_hint_fn_cirru(items: &[Cirru]) -> Option<ApiLayer> {
  let mut layer = None;
  for item in items {
    if let Cirru::List(pair) = item
      && pair.len() >= 2
      && let (Cirru::Leaf(k), Cirru::Leaf(v)) = (&pair[0], &pair[1])
    {
      if k.as_ref() == ":features" && v.as_ref() == ":js-ffi" {
        return Some(ApiLayer::JsFfiBoundary);
      }
      if k.as_ref() == ":open" {
        layer = merge_layer(layer, Some(ApiLayer::DynamicBoundary));
      }
    }
    layer = merge_layer(layer, classify_source_cirru_boundary("", item, true, &HashSet::new()));
  }
  layer
}

fn classify_bare_boundary_token(namespace: &str, text: &str, bound: &HashSet<&str>) -> Option<ApiLayer> {
  if text.starts_with('|') || text.starts_with('"') || text.starts_with(':') || bound.contains(text) {
    return None;
  }
  if text.starts_with("js/") {
    return Some(ApiLayer::JsFfiBoundary);
  }
  if let Some((prefix, rest)) = text.split_once('/')
    && (prefix == crate::ffi_boundary::JS_FFI_NS
      || program::lookup_ns_target_in_import(namespace, prefix).is_some_and(|target| target.as_ref() == crate::ffi_boundary::JS_FFI_NS))
    && is_js_syntax_procs(rest)
  {
    return Some(ApiLayer::JsFfiBoundary);
  }
  if let Some((prefix, _)) = text.split_once('/')
    && prefix != calcit::CORE_NS
    && program::lookup_ns_target_in_import(namespace, prefix).is_some_and(|target| target.starts_with(['|', '"']))
  {
    return Some(ApiLayer::JsFfiBoundary);
  }
  if !text.contains('/') && program::lookup_default_target_in_import(namespace, text).is_some() {
    return Some(ApiLayer::JsFfiBoundary);
  }
  if !text.contains('/') && program::lookup_def_target_in_import(namespace, text).is_some_and(|target| target.starts_with(['|', '"'])) {
    return Some(ApiLayer::JsFfiBoundary);
  }
  if is_js_postfix_method_token(text) {
    return Some(ApiLayer::JsFfiBoundary);
  }

  // `calcit.core/x` and aliases such as `c/x` (from `calcit.core :as c`) name the same builtin.
  let (bare, is_qualified_core) = match text.split_once('/') {
    Some((prefix, rest))
      if prefix == calcit::CORE_NS
        || program::lookup_ns_target_in_import(namespace, prefix).is_some_and(|target| target.as_ref() == calcit::CORE_NS) =>
    {
      (rest, true)
    }
    _ => (text, false),
  };
  if !is_qualified_core
    && (is_js_syntax_procs(bare) || core_builtin_layer(bare) == Some(ApiLayer::DynamicBoundary))
    && (program::has_def_code(namespace, bare)
      || program::lookup_def_target_in_import(namespace, bare)
        .is_some_and(|target| target.as_ref() != calcit::CORE_NS && !target.starts_with(['|', '"'])))
  {
    return None;
  }

  if let Some(layer) = classify_type_ref_name(bare) {
    return Some(layer);
  }
  if is_weak_type_token(bare) || bare == "nil" {
    return Some(ApiLayer::DynamicBoundary);
  }
  if bare.starts_with("fs-path:") || bare.starts_with("&fs-") {
    return Some(ApiLayer::WasiHostBoundary);
  }
  if bare.starts_with("ffi-task:") || bare.starts_with("ffi-response:") {
    return Some(ApiLayer::NativeFfiBoundary);
  }
  match core_builtin_layer(bare) {
    Some(layer @ (ApiLayer::JsFfiBoundary | ApiLayer::WasiHostBoundary | ApiLayer::NativeFfiBoundary | ApiLayer::DynamicBoundary)) => {
      Some(layer)
    }
    _ => None,
  }
}

fn classify_source_cirru_boundary<'a>(namespace: &str, node: &'a Cirru, quoted: bool, bound: &HashSet<&'a str>) -> Option<ApiLayer> {
  match node {
    Cirru::Leaf(token) => {
      let text = token.as_ref();
      if quoted {
        return classify_type_ref_name(text).or_else(|| is_weak_type_token(text).then_some(ApiLayer::DynamicBoundary));
      }
      classify_bare_boundary_token(namespace, text, bound)
    }
    Cirru::List(items) => {
      let head = items.first().and_then(|item| match item {
        Cirru::Leaf(leaf) => Some(leaf.as_ref()),
        _ => None,
      });
      if !quoted && matches!(head, Some("defwasm-import" | "defwasm-export")) {
        return Some(ApiLayer::WasiHostBoundary);
      }
      if !quoted && matches!(head, Some("js-cast" | "try-js-cast" | "try-js")) {
        return Some(ApiLayer::JsFfiBoundary);
      }
      if !quoted && head == Some("hint-fn") {
        return classify_hint_fn_cirru(&items[1..]);
      }
      if !quoted && matches!(head, Some("unsafe-coerce" | "try" | "eval" | "::")) {
        let inner = items[1..].iter().fold(None, |acc, item| {
          merge_layer(acc, classify_source_cirru_boundary(namespace, item, false, bound))
        });
        return merge_layer(Some(ApiLayer::DynamicBoundary), inner);
      }
      if !quoted && matches!(head, Some("defn" | "defmacro")) && items.len() >= 3 {
        let mut inner_bound = bound.clone();
        collect_param_bindings(&items[2], &mut inner_bound);
        return items[3..].iter().fold(None, |acc, item| {
          merge_layer(acc, classify_source_cirru_boundary(namespace, item, false, &inner_bound))
        });
      }
      if !quoted && head == Some("fn") && items.len() >= 2 {
        let mut inner_bound = bound.clone();
        collect_param_bindings(&items[1], &mut inner_bound);
        return items[2..].iter().fold(None, |acc, item| {
          merge_layer(acc, classify_source_cirru_boundary(namespace, item, false, &inner_bound))
        });
      }
      if !quoted && matches!(head, Some("let" | "let*")) && items.len() >= 2 {
        let mut inner_bound = bound.clone();
        let mut layer = None;
        if let Cirru::List(bindings) = &items[1] {
          for binding in bindings {
            if let Cirru::List(pair) = binding
              && pair.len() >= 2
              && let Cirru::Leaf(name) = &pair[0]
            {
              for rhs in &pair[1..] {
                layer = merge_layer(layer, classify_source_cirru_boundary(namespace, rhs, false, &inner_bound));
              }
              if !name.starts_with(['|', '"', ':']) {
                inner_bound.insert(name.as_ref());
              }
            } else {
              layer = merge_layer(layer, classify_source_cirru_boundary(namespace, binding, false, &inner_bound));
            }
          }
        }
        return items[2..].iter().fold(layer, |acc, item| {
          merge_layer(acc, classify_source_cirru_boundary(namespace, item, false, &inner_bound))
        });
      }
      if !quoted && head == Some("&let") && items.len() >= 2 {
        let mut inner_bound = bound.clone();
        let mut layer = None;
        if let Cirru::List(pair) = &items[1]
          && pair.len() >= 2
          && let Cirru::Leaf(name) = &pair[0]
        {
          for rhs in &pair[1..] {
            layer = merge_layer(layer, classify_source_cirru_boundary(namespace, rhs, false, &inner_bound));
          }
          if !name.starts_with(['|', '"', ':']) {
            inner_bound.insert(name.as_ref());
          }
        } else {
          layer = merge_layer(layer, classify_source_cirru_boundary(namespace, &items[1], false, &inner_bound));
        }
        return items[2..].iter().fold(layer, |acc, item| {
          merge_layer(acc, classify_source_cirru_boundary(namespace, item, false, &inner_bound))
        });
      }
      if !quoted && head == Some("match") && items.len() >= 2 {
        let mut layer = classify_source_cirru_boundary(namespace, &items[1], false, bound);
        for branch in &items[2..] {
          if let Cirru::List(parts) = branch
            && parts.len() >= 2
          {
            if let Cirru::List(pattern) = &parts[0]
              && let Some(Cirru::Leaf(pat_head)) = pattern.first()
              && !pat_head.starts_with(':')
              && let Some(pat_layer) = classify_type_ref_name(pat_head.as_ref())
            {
              layer = merge_layer(layer, Some(pat_layer));
            }
            let mut branch_bound = bound.clone();
            collect_pattern_bindings(&parts[0], &mut branch_bound);
            for item in &parts[1..] {
              layer = merge_layer(layer, classify_source_cirru_boundary(namespace, item, false, &branch_bound));
            }
          } else {
            layer = merge_layer(layer, classify_source_cirru_boundary(namespace, branch, false, bound));
          }
        }
        return layer;
      }
      if !quoted && matches!(head, Some("defstruct" | "defenum" | "defunion" | "deftrait" | "deftype" | "def")) && items.len() >= 2 {
        return items[2..].iter().fold(None, |acc, item| {
          merge_layer(acc, classify_source_cirru_boundary(namespace, item, false, bound))
        });
      }
      let next_quoted = quoted || matches!(head, Some("quote" | "quasiquote"));
      let start = if matches!(head, Some("quote" | "quasiquote")) { 1 } else { 0 };
      items[start..].iter().fold(None, |acc, item| {
        merge_layer(acc, classify_source_cirru_boundary(namespace, item, next_quoted, bound))
      })
    }
  }
}

/// Classify a Snapshot `CodeEntry` into its explicit architectural layer.
pub fn classify_code_entry(namespace: &str, definition: &str, entry: &CodeEntry) -> ApiLayer {
  if let Some(ffi) = &entry.ffi {
    if let Ok(Some(target)) = snapshot::parse_ffi_target(ffi) {
      return match target {
        SnapshotTarget::Browser | SnapshotTarget::Node => ApiLayer::JsFfiBoundary,
        SnapshotTarget::Wasm => ApiLayer::WasiHostBoundary,
        SnapshotTarget::Native => ApiLayer::NativeFfiBoundary,
      };
    }
    if ffi_metadata_value(ffi, "js").is_some() || ffi_metadata_is_external_object(ffi) {
      return ApiLayer::JsFfiBoundary;
    }
  }
  if entry.tags.iter().any(|tag| tag.ref_str() == "js-ffi") {
    return ApiLayer::JsFfiBoundary;
  }
  if matches!(cirru_root_head(&entry.code), Some("defwasm-import" | "defwasm-export")) {
    return ApiLayer::WasiHostBoundary;
  }
  if namespace == calcit::CORE_NS
    && let Some(layer) = core_builtin_layer(definition)
  {
    return layer;
  }
  if entry.tags.iter().any(|tag| tag.ref_str() == "macro") || cirru_root_head(&entry.code) == Some("defmacro") {
    return ApiLayer::CompileTimeMacro;
  }
  let include_dynamic = namespace != calcit::CORE_NS;
  let schema_layer = if !snapshot::schema_annotation_is_missing(&entry.schema) {
    calcit::with_type_annotation_warning_context(format!("{namespace}/{definition}"), || {
      let qualified = super::resolve_namespace_type_refs_for_body(entry.schema.clone(), namespace);
      classify_schema_boundary(qualified.as_ref(), &mut HashSet::new(), include_dynamic)
    })
  } else if namespace != calcit::CORE_NS && cirru_root_head(&entry.code) == Some("defref") {
    // A `defref` without a schema falls back to `Dynamic`.
    Some(ApiLayer::DynamicBoundary)
  } else {
    None
  };
  let code_layer = if namespace != calcit::CORE_NS {
    classify_source_cirru_boundary(namespace, &entry.code, false, &HashSet::new())
  } else {
    None
  };
  merge_layer(schema_layer, code_layer).unwrap_or(ApiLayer::StaticCore)
}

/// Classify a special builtin entry exposed only via `query`'s builtin metadata table.
pub fn classify_special_builtin(namespace: &str, definition: &str, semantic_tags: &[&str]) -> ApiLayer {
  if semantic_tags.contains(&"js-ffi") || is_js_syntax_procs(definition) {
    return ApiLayer::JsFfiBoundary;
  }
  if semantic_tags.contains(&"wasi") {
    return ApiLayer::WasiHostBoundary;
  }
  if semantic_tags.contains(&"native-ffi") {
    return ApiLayer::NativeFfiBoundary;
  }
  if semantic_tags.contains(&"macro") {
    return ApiLayer::CompileTimeMacro;
  }
  if semantic_tags.contains(&"dynamic") {
    return ApiLayer::DynamicBoundary;
  }
  if namespace == calcit::CORE_NS
    && let Some(layer) = core_builtin_layer(definition)
  {
    return layer;
  }
  ApiLayer::StaticCore
}

fn static_core_error(message: String, call_stack: &CallStackList, location: Option<NodeLocation>) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!("[Error] {message}"),
    STATIC_CORE_BOUNDARY_ERROR,
    call_stack,
    location,
  )
}

fn is_forbidden_core_reflection_or_open_name(name: &str) -> bool {
  matches!(
    name,
    // Runtime reflection & inspection
    "type-of"
      | "&type-of"
      | "data-view"
      | "struct-match"
      | "&inspect-type"
      | "&inspect-methods"
      | "&methods-of"
      | "&get-def-doc"
      | "&get-def-schema"
      | "&enum:validate"
      | "register-calcit-builtin-impls"
      | "list?"
      | "map?"
      | "set?"
      | "number?"
      | "string?"
      | "bool?"
      | "tag?"
      | "symbol?"
      | "nil?"
      | "non-nil?"
      | "enum?"
      | "struct?"
      | "&struct?"
      | "fn?"
      | "tuple?"
      | "buffer?"
      | "buf-list?"
      | "ref?"
      | "struct-def?"
      | "enum-def?"
      | "&struct:try-to-map"
      | "try-struct->map"
      | "&list?"
      | "cirru-quote?"
      | "&cirru-type"
      | "&cirru-nth"
      | "&cirru-quote:to-list"
      | "&cirru-quote:leaf-text"
      | "&data-to-code"
      | "&extract-code-into-edn"
      | "&reset-gensym-index!"
      | "::"
      | "%::"
      | "%{}"
      | "?{}"
      | "add-watch!"
      | "remove-watch!"
      | "turn-tag"
      | "&turn-tag"
      | "to-tag"
      | "turn-symbol"
      // Open Dynamic parsers / decoders (prefer closed DataShapeGraph or EdnValue/JsonValue)
      | "parse-cirru-edn"
      | "try-parse-cirru-edn"
      | "&try-parse-cirru-edn"
      | "json-parse"
      | "try-parse-json"
      | "&try-parse-json"
      | "parse-cirru"
      | "try-parse-cirru"
      | "&try-parse-cirru"
      | "parse-cirru-list"
      | "try-parse-cirru-list"
      | "&try-parse-cirru-list"
      | "data-definition-clause?"
      | "data-definition-clauses"
      | "data-definition-form"
      | "data-definition-malformed-nesting?"
      | "data-definition-where-form?"
      // Host-divergent / legacy throwing runtime APIs
      | "&get-os"
      | "&get-calcit-backend"
      | "format-cirru"
      | "format-cirru-one-liner"
      | "format-to-cirru"
      | "read-file"
      | "&read-file"
      | "write-file"
      | "read-dir"
      | "&read-dir"
      | "try-read-dir"
      | "&fs-read-dir"
      // JS-FFI and Native-FFI core helpers
      | "to-js-data"
      | "to-calcit-data"
      | "js-array"
      | "js-object"
      | "&js-object"
      | "to-cirru-edn"
      | "extract-cirru-edn"
      | "js-string"
      | "js-string:to-upper-case"
      | "js-string:to-lower-case"
      | "js-string:replace"
      | "js-string:replace-regex"
      | "js-string:char-code-at"
      | "js-callable"
      | "js-value:from"
      | "js-value:as-string"
      | "js-value:as-number"
      | "js-value:as-bool"
      | "js-value:as-object"
      | "js-value:as-array"
      | "js-value:as-buffer"
      | "js-value:as-callable"
      | "js-value:nullish?"
      | "js-nullish?"
      | "js-present?"
      | "js-nullish->option"
      | "option->js-nullish"
      | "ffi:task"
      | "ffi:response"
      | "ffi-task:cancel"
      | "ffi-task:cancel-with"
      | "ffi-response:resolve"
      | "ffi-response:reject"
      | "&call-dylib-edn"
      | "&call-dylib-edn-fn"
      | "&try-call-dylib-edn"
      | "&try-call-dylib-edn-fn"
  )
}

fn is_runtime_type_predicate_proc(proc: &CalcitProc) -> bool {
  use CalcitProc::*;
  matches!(
    proc,
    ListQuestion
      | TagQuestion
      | SymbolQuestion
      | NilQuestion
      | StringQuestion
      | MapQuestion
      | NumberQuestion
      | BoolQuestion
      | SetQuestion
      | EnumQuestion
      | StructQuestion
      | FnQuestion
  )
}

fn is_forbidden_post_lowering_proc(proc: &CalcitProc) -> Option<&'static str> {
  if is_runtime_type_predicate_proc(proc) {
    // User calls to `list?`, `nil?`, etc. are already rejected at preprocess time via `check_proc_reference`
    // and `check_resolved_reference`; lowered `defunion`/`Option` `match` branches emit these predicates internally.
    return None;
  }
  is_forbidden_proc(proc)
}

fn is_forbidden_proc(proc: &CalcitProc) -> Option<&'static str> {
  use CalcitProc::*;
  match proc {
    NativeJsStrCheck
    | NativeJsStrToUpperCase
    | NativeJsStrToLowerCase
    | NativeJsStrReplace
    | NativeJsStrReplaceRegex
    | NativeJsStrCharCodeAt => {
      Some("JS-FFI string primitive (move JS string interop into a `:target :browser`/`:node` typed FFI adapter)")
    }
    NativeJsCallableCheck => {
      Some("JS-FFI callable primitive (move JS callable validation into a `:target :browser`/`:node` typed FFI adapter)")
    }
    AddWatch | RemoveWatch => {
      Some("legacy implicit ref-watch callback API (use explicit pure updater functions and deterministic state projection instead)")
    }
    _ if is_runtime_type_predicate_proc(proc) => Some("runtime reflection or dynamic structure primitive"),
    TypeOf
    | NativeInspectType
    | NativeGetDefDoc
    | NativeGetDefSchema
    | NativeEnumValidate
    | RegisterCalcitBuiltinImpls
    | NativeListQ
    | NativeDataToCode
    | NativeExtractCodeIntoEdn
    | NativeCirruType
    | NativeCirruNth
    | NativeCirruQuoteToList
    | NativeCirruQuoteLeafText
    | NativeResetGenSymIndex => Some("runtime reflection or dynamic structure primitive"),
    NativeStructFromMap | NativeStructExtendAs => {
      Some("dynamic struct construction primitive (use a nominal `defstruct` direct constructor or `try-decode-map-as`)")
    }
    NativeStructTryToMap => {
      Some("checked wire-struct map extractor (isolate inside `(:open :decode)` or replace with closed nominal decoding)")
    }
    NativeLooseStruct => Some(
      "legacy anonymous loose struct constructor `?{}` / `%{} _` (define a nominal `defstruct` and use direct constructor syntax, e.g. `Point :x 1`)",
    ),
    NativeEnum => Some(
      "legacy anonymous untyped enum constructor `::` (define a nominal `defenum` and use direct constructor syntax, e.g. `Result :ok value`)",
    ),
    TurnTag | TurnSymbol => Some("dynamic runtime interning primitive (use literal tags/symbols)"),
    ParseCirru | NativeTryParseCirru | ParseCirruList | NativeTryParseCirruList | NativeTryParseCirruEdn | NativeTryParseJson => {
      Some("open Dynamic parser (use closed `edn:parse`, `json:parse`, `try-parse-cirru-edn-as`, or `try-decode-map-as`)")
    }
    NativeGetOs
    | NativeGetCalcitBackend
    | FormatToCirru
    | FormatCirru
    | FormatCirruOneLiner
    | ReadFile
    | ReadDir
    | GetEnv
    | GetArgs
    | MonotonicTimeMs
    | UnixTimeMs
    | NativeWaitMs
    | NativeSecureRandomBytes
    | NativeFsReadText
    | NativeFsReadBytes
    | NativeReadStdinText
    | NativeFsReadDir
    | NativeFsWriteText
    | NativeFsWriteBytes
    | WriteFile => Some("host-specific or non-portable runtime primitive"),
    _ => None,
  }
}

fn is_js_backed_import(import: &CalcitImport) -> bool {
  matches!(import.info.as_ref(), ImportInfo::JsDefault { .. })
    || import.ns.starts_with(['|', '"'])
    || program::lookup_def_ffi(import.ns.as_ref(), import.def.as_ref()).is_some_and(|ffi| {
      ffi_metadata_value(&ffi, "js").is_some()
        || ffi_metadata_is_external_object(&ffi)
        || matches!(ffi_metadata_target(&ffi), Some(SnapshotTarget::Browser | SnapshotTarget::Node))
    })
}

fn forbidden_core_import_message(import: &CalcitImport, file_ns: &str, def_name: &str) -> String {
  match import.def.as_ref() {
    "add-watch!" | "remove-watch!" => format!(
      "`{}/{}` is a legacy implicit ref-watch callback API that is incompatible with acyclic Perceus RC and is not allowed in Static Core `{file_ns}/{def_name}`; use explicit pure updater functions and deterministic state projection instead",
      import.ns, import.def
    ),
    "%{}" | "?{}" => format!(
      "`{}/{}` is a legacy dynamic struct constructor and is not portable in Static Core `{file_ns}/{def_name}`; define a nominal `defstruct` and use direct constructor syntax (e.g. `Point :x 1`)",
      import.ns, import.def
    ),
    "::" | "%::" => format!(
      "`{}/{}` is a legacy dynamic enum constructor and is not portable in Static Core `{file_ns}/{def_name}`; define a nominal `defenum` and use direct constructor syntax (e.g. `Result :ok value`)",
      import.ns, import.def
    ),
    def if core_builtin_layer(def) == Some(ApiLayer::JsFfiBoundary) => format!(
      "`{}/{}` belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`; move host interop into a `:target :browser`/`:node` adapter using typed `:ffi` external-object traits or `calcit.js/*`",
      import.ns, import.def
    ),
    _ => format!(
      "`{}/{}` is not portable Static Core in `{file_ns}/{def_name}`; replace host FFI, runtime reflection, or open Dynamic decoders with closed nominal types",
      import.ns, import.def
    ),
  }
}

fn is_forbidden_core_import(import: &CalcitImport) -> bool {
  import.ns.as_ref() == calcit::CORE_NS
    && !is_lowered_union_predicate_import(import)
    && (is_forbidden_core_reflection_or_open_name(import.def.as_ref())
      || matches!(
        core_builtin_layer(import.def.as_ref()),
        Some(ApiLayer::JsFfiBoundary | ApiLayer::WasiHostBoundary | ApiLayer::NativeFfiBoundary)
      ))
}

/// Reject forbidden JS, Native, or runtime reflection symbol references during `--static-core` preprocessing.
pub(super) fn check_resolved_reference(
  resolved: &Calcit,
  origin_ns: &str,
  file_ns: &str,
  def_name: &str,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(file_ns) || bypassing_lowered_union_predicate() {
    return Ok(());
  }
  // Ignore synthetic references created inside core macro bodies (`assert=`, `defstruct`, etc.);
  // user-written calls keep the caller's namespace as `origin_ns`.
  if origin_ns == calcit::CORE_NS {
    return Ok(());
  }
  match resolved {
    Calcit::RawCode(RawCodeType::Js, name) => Err(static_core_error(
      format!("raw JavaScript global `js/{name}` belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`"),
      call_stack,
      location,
    )),
    Calcit::Registered(name)
      if matches!(
        name.as_ref(),
        "&call-dylib-edn" | "&call-dylib-edn-fn" | "&try-call-dylib-edn" | "&try-call-dylib-edn-fn"
      ) =>
    {
      Err(static_core_error(
        format!("native dylib FFI `{name}` belongs to Native FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`"),
        call_stack,
        location,
      ))
    }
    Calcit::Proc(proc) => check_proc_reference(*proc, file_ns, def_name, location, call_stack),
    Calcit::Struct(struct_def) => {
      if let Some(def_ref) = struct_def.struct_ref.definition_ref.as_deref()
        && let Some(layer) = classify_type_ref_name(def_ref)
      {
        return Err(static_core_error(
          format!(
            "host boundary struct `{def_ref}` ({}) is not allowed in Static Core `{file_ns}/{def_name}`",
            layer.as_str()
          ),
          call_stack,
          location,
        ));
      }
      Ok(())
    }
    Calcit::Import(import) if is_js_backed_import(import) => Err(static_core_error(
      format!(
        "JS-backed import `{}/{}` belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`",
        import.ns, import.def
      ),
      call_stack,
      location,
    )),
    Calcit::Import(import) if is_forbidden_core_import(import) => Err(static_core_error(
      forbidden_core_import_message(import, file_ns, def_name),
      call_stack,
      location,
    )),
    _ => Ok(()),
  }
}

/// Reject forbidden builtin procs during `--static-core` preprocessing of user-written references.
pub(super) fn check_proc_reference(
  proc: CalcitProc,
  file_ns: &str,
  def_name: &str,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(file_ns) || bypassing_lowered_union_predicate() {
    return Ok(());
  }
  if let Some(reason) = is_forbidden_proc(&proc) {
    return Err(static_core_error(
      format!("`{proc}` is a {reason} and is not allowed in Static Core `{file_ns}/{def_name}`"),
      call_stack,
      location,
    ));
  }
  Ok(())
}

/// Reject unlowered JS syntax procs (`aget`, `js-array`, `to-js-data`, etc.) under `--static-core`.
pub(super) fn check_js_syntax_proc(
  name: &str,
  file_ns: &str,
  def_name: &str,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(file_ns) || bypassing_lowered_union_predicate() {
    return Ok(());
  }
  Err(static_core_error(
    format!(
      "JavaScript interop form `{name}` belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`; move host interop into a `:target :browser`/`:node` adapter using `calcit.js/{name}` or typed `:ffi` external-object traits"
    ),
    call_stack,
    location,
  ))
}

/// Reject `unsafe-coerce` written outside `calcit.core` macros under `--static-core`.
pub(super) fn check_unsafe_coerce(
  head_ns: &str,
  file_ns: &str,
  def_name: &str,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(file_ns) || head_ns == calcit::CORE_NS {
    return Ok(());
  }
  Err(static_core_error(
    format!(
      "`unsafe-coerce` is forbidden in Static Core `{file_ns}/{def_name}`; prove nominal types statically or decode at an explicit boundary"
    ),
    call_stack,
    location,
  ))
}

/// Reject `js-cast` and JS native/external method syntax under `--static-core`.
pub(super) fn check_js_ffi_operation(
  operation: &str,
  file_ns: &str,
  def_name: &str,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(file_ns) || bypassing_lowered_union_predicate() {
    return Ok(());
  }
  Err(static_core_error(
    format!(
      "{operation} belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`; move host interop into a `:target :browser`/`:node` adapter using typed `:ffi` external-object traits"
    ),
    call_stack,
    location,
  ))
}

pub(super) fn find_non_static_core_type_reason(annotation: &CalcitTypeAnnotation, visited: &mut HashSet<Arc<str>>) -> Option<String> {
  if let Some(family) = annotation.open_family_name() {
    return Some(format!("open family type `{family}`"));
  }
  match annotation {
    CalcitTypeAnnotation::Dynamic => Some("unproven `Dynamic`".to_owned()),
    CalcitTypeAnnotation::Nil => Some("legacy `Nil` type; use `Option<T>` or `Unit`".to_owned()),
    CalcitTypeAnnotation::DynFn => Some("open family type `AnyFn` / bare `Fn`".to_owned()),
    CalcitTypeAnnotation::AnonymousEnum => Some("open family type `AnyEnum` / bare `Enum`".to_owned()),
    CalcitTypeAnnotation::Custom(custom) if matches!(custom.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "struct") => {
      Some("open family type `AnyStruct` / bare `Struct`".to_owned())
    }
    CalcitTypeAnnotation::JsObject => Some("JS host handle `JsObject`".to_owned()),
    CalcitTypeAnnotation::Nullable(_, NullableOrigin::Inferred) => Some("inferred nullable type; use `Option<T>`".to_owned()),
    CalcitTypeAnnotation::Nullable(_, NullableOrigin::JsHost) => Some("JS nullable host type `JsNullish`".to_owned()),
    CalcitTypeAnnotation::FfiResource => Some("native host handle `FfiResource`".to_owned()),
    CalcitTypeAnnotation::Fn(signature) => {
      if signature.features.iter().any(|tag| tag.ref_str() == "js-ffi") {
        return Some("JS-FFI capability feature `:js-ffi`".to_owned());
      }
      if let Some(reason) = signature.open_reason.0 {
        if reason == calcit::FnOpenReason::Cache {
          return Some(format!(
            "deprecated open boundary reason `(:open {})` (migrate to closed `Any` via `any:box`/`any:downcast` or concrete nominal types)",
            reason.as_str()
          ));
        }
        return Some(format!("open boundary reason `(:open {})`", reason.as_str()));
      }
      for arg in signature.arg_types.iter() {
        if let Some(reason) = find_non_static_core_type_reason(arg.as_ref(), visited) {
          return Some(reason);
        }
      }
      if let Some(rest) = signature.rest_type.as_deref()
        && let Some(reason) = find_non_static_core_type_reason(rest, visited)
      {
        return Some(reason);
      }
      find_non_static_core_type_reason(signature.return_type.as_ref(), visited)
    }
    CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) | CalcitTypeAnnotation::Variadic(inner) => {
      find_non_static_core_type_reason(inner.as_ref(), visited)
    }
    CalcitTypeAnnotation::Ref(inner, open_reason) => {
      if let Some(reason) = open_reason.0 {
        if reason == calcit::FnOpenReason::Cache {
          return Some(format!(
            "deprecated open boundary reason `(:open {})` on `Ref` (migrate to a concrete `RefSafe` payload such as scalars, String, Buffer, List, Set, Map, Tuple, Option, Result, or a RefSafe nominal Struct/Enum)",
            reason.as_str()
          ));
        }
        return Some(format!("open boundary reason `(:open {})`", reason.as_str()));
      }
      find_non_static_core_type_reason(inner.as_ref(), visited)
    }
    CalcitTypeAnnotation::Map(k, v) => {
      find_non_static_core_type_reason(k.as_ref(), visited).or_else(|| find_non_static_core_type_reason(v.as_ref(), visited))
    }
    CalcitTypeAnnotation::Tuple(args) => args.iter().find_map(|arg| find_non_static_core_type_reason(arg.as_ref(), visited)),
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      if let Some(def_ref) = struct_def.definition_ref.as_deref()
        && let Some(layer) = classify_type_ref_name(def_ref)
      {
        return Some(format!("host boundary type `{def_ref}` ({})", layer.as_str()));
      }
      args
        .iter()
        .find_map(|arg| find_non_static_core_type_reason(arg.as_ref(), visited))
        .or_else(|| {
          struct_def
            .field_types
            .iter()
            .find_map(|field| find_non_static_core_type_reason(field.as_ref(), visited))
        })
    }
    CalcitTypeAnnotation::StructValue(struct_def) | CalcitTypeAnnotation::StructDef(struct_def) => {
      if let Some(def_ref) = struct_def.definition_ref.as_deref()
        && let Some(layer) = classify_type_ref_name(def_ref)
      {
        return Some(format!("host boundary type `{def_ref}` ({})", layer.as_str()));
      }
      struct_def
        .field_types
        .iter()
        .find_map(|field| find_non_static_core_type_reason(field.as_ref(), visited))
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => args
      .iter()
      .find_map(|arg| find_non_static_core_type_reason(arg.as_ref(), visited))
      .or_else(|| {
        enum_def.variants().iter().find_map(|variant| {
          variant
            .payload_types()
            .iter()
            .find_map(|payload| find_non_static_core_type_reason(payload.as_ref(), visited))
        })
      }),
    CalcitTypeAnnotation::EnumValue(enum_def) | CalcitTypeAnnotation::EnumDef(enum_def) => {
      enum_def.variants().iter().find_map(|variant| {
        variant
          .payload_types()
          .iter()
          .find_map(|payload| find_non_static_core_type_reason(payload.as_ref(), visited))
      })
    }
    CalcitTypeAnnotation::Trait(trait_def) | CalcitTypeAnnotation::DynTrait(trait_def) => {
      if trait_is_external_object(trait_def.as_ref()) {
        return Some(format!("external-object host trait `{}`", trait_def.origin_label()));
      }
      if let Some(def_ref) = trait_def.definition_ref.as_deref() {
        if let Some(layer) = classify_type_ref_name(def_ref) {
          return Some(format!("host boundary trait `{def_ref}` ({})", layer.as_str()));
        }
        if !visited.insert(Arc::from(def_ref)) {
          return None;
        }
      }
      for method_ty in trait_def.method_types.iter() {
        if let Some(reason) = find_non_static_core_type_reason(method_ty.as_ref(), visited) {
          return Some(reason);
        }
      }
      None
    }
    CalcitTypeAnnotation::TraitSet(traits) => traits.iter().find_map(|trait_def| {
      if trait_is_external_object(trait_def.as_ref()) {
        Some(format!("external-object host trait `{}`", trait_def.origin_label()))
      } else if let Some(layer) = trait_def.definition_ref.as_deref().and_then(classify_type_ref_name) {
        Some(format!("host boundary trait `{}` ({})", trait_def.origin_label(), layer.as_str()))
      } else {
        trait_def
          .method_types
          .iter()
          .find_map(|method_ty| find_non_static_core_type_reason(method_ty.as_ref(), visited))
      }
    }),
    CalcitTypeAnnotation::TypeRef(name, args) => {
      if let Some(layer) = classify_type_ref_name(name.as_ref()) {
        return Some(format!("host boundary type `{name}` ({})", layer.as_str()));
      }
      if let Some(reason) = args.iter().find_map(|arg| find_non_static_core_type_reason(arg.as_ref(), visited)) {
        return Some(reason);
      }
      if !visited.insert(name.clone()) {
        return None;
      }
      if let Some(struct_def) = annotation.resolve_to_struct() {
        return struct_def
          .field_types
          .iter()
          .find_map(|field| find_non_static_core_type_reason(field.as_ref(), visited));
      }
      if let Some(enum_def) = annotation.resolve_to_enum() {
        return enum_def.variants().iter().find_map(|variant| {
          variant
            .payload_types()
            .iter()
            .find_map(|payload| find_non_static_core_type_reason(payload.as_ref(), visited))
        });
      }
      if let Some(union_def) = annotation.resolve_to_union() {
        if let Ok(members) = union_def.checked_members() {
          return members
            .iter()
            .find_map(|member| find_non_static_core_type_reason(&member.annotation, visited));
        }
        return union_def
          .members()
          .iter()
          .find_map(|member| find_non_static_core_type_reason(member.as_ref(), visited));
      }
      if let Some((trait_def, _)) = annotation.resolve_to_source_trait_with_ref() {
        if trait_is_external_object(trait_def.as_ref()) {
          return Some(format!("external-object host trait `{}`", trait_def.origin_label()));
        }
        for method_ty in trait_def.method_types.iter() {
          if let Some(reason) = find_non_static_core_type_reason(method_ty.as_ref(), visited) {
            return Some(reason);
          }
        }
      }
      None
    }
    _ => None,
  }
}

fn is_nominal_type_declaration(source: &Calcit, resolved: &Calcit) -> bool {
  if matches!(
    resolved,
    Calcit::StructDef(_) | Calcit::EnumDef(_) | Calcit::UnionDef(_) | Calcit::Trait(_) | Calcit::Impl(_)
  ) {
    return true;
  }
  if let Calcit::List(items) = resolved
    && matches!(
      items.first(),
      Some(Calcit::Proc(
        CalcitProc::NativeStructNew
          | CalcitProc::NativeEnumNew
          | CalcitProc::NativeUnionNew
          | CalcitProc::NativeTraitNew
          | CalcitProc::NativeImplNew
          | CalcitProc::NativeStructImplTraits
          | CalcitProc::NativeEnumImplTraits
      ))
    )
  {
    return true;
  }
  if let Calcit::List(items) = source
    && matches!(
      items.first(),
      Some(Calcit::Symbol { sym, .. })
        if matches!(sym.as_ref(), "defstruct" | "defenum" | "defunion" | "deftrait" | "defimpl" | "deftype")
    )
  {
    return true;
  }
  if let Calcit::List(items) = source
    && items.len() >= 3
    && matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def")
    && let Some(Calcit::List(inner)) = items.get(2)
    && matches!(
      inner.first(),
      Some(Calcit::Symbol { sym, .. })
        if matches!(sym.as_ref(), "defstruct" | "defenum" | "defunion" | "deftrait" | "defimpl" | "deftype")
    )
  {
    return true;
  }
  false
}

fn is_deftype_source(source: &Calcit) -> bool {
  match source {
    Calcit::List(items) => {
      matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "deftype")
        || (items.len() >= 3
          && matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def")
          && matches!(items.get(2), Some(Calcit::List(inner)) if matches!(inner.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "deftype")))
    }
    _ => false,
  }
}

fn is_quoted_leaf(expr: &Calcit) -> bool {
  matches!(
    expr,
    Calcit::List(items) if items.len() == 2 && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
      && !matches!(items.get(1), Some(Calcit::List(_)))
  )
}

fn find_non_static_core_runtime_construct_in_body(exprs: &[Calcit], ns: &str, def: &str) -> Option<(String, Option<NodeLocation>)> {
  let last_non_hint_idx = exprs.iter().rposition(|expr| {
    !matches!(
      expr,
      Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
    )
  });
  for (idx, expr) in exprs.iter().enumerate() {
    let is_last = Some(idx) == last_non_hint_idx;
    if !is_last && is_quoted_leaf(expr) {
      continue;
    }
    if let Some(found) = find_non_static_core_runtime_construct(expr, ns, def) {
      return Some(found);
    }
  }
  None
}

fn find_non_static_core_fn_reason(
  info: &CalcitFn,
  ns: &str,
  def: &str,
  location: Option<NodeLocation>,
) -> Option<(String, Option<NodeLocation>)> {
  for arg_ty in &info.arg_types {
    let resolved_arg = super::resolve_namespace_type_refs_for_body(arg_ty.clone(), ns);
    if let Some(reason) = find_non_static_core_type_reason(resolved_arg.as_ref(), &mut HashSet::new()) {
      return Some((
        format!("function `{}` parameter in Static Core `{ns}/{def}` uses {reason}", info.name),
        location,
      ));
    }
  }
  if let Some(rest_ty) = info.rest_type.as_ref() {
    let resolved_rest = super::resolve_namespace_type_refs_for_body(rest_ty.clone(), ns);
    if let Some(reason) = find_non_static_core_type_reason(resolved_rest.as_ref(), &mut HashSet::new()) {
      return Some((
        format!("function `{}` rest parameter in Static Core `{ns}/{def}` uses {reason}", info.name),
        location,
      ));
    }
  }
  let resolved_ret = super::resolve_namespace_type_refs_for_body(info.return_type.clone(), ns);
  if let Some(reason) = find_non_static_core_type_reason(resolved_ret.as_ref(), &mut HashSet::new()) {
    return Some((
      format!("function `{}` return type in Static Core `{ns}/{def}` uses {reason}", info.name),
      location,
    ));
  }
  find_non_static_core_runtime_construct_in_body(&info.body, ns, def)
}

fn check_type_annotation_form(type_form: &Calcit, ns: &str, def: &str, context: &str) -> Option<(String, Option<NodeLocation>)> {
  let parsed =
    super::resolve_namespace_type_refs_for_body(CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]), ns);
  find_non_static_core_type_reason(parsed.as_ref(), &mut HashSet::new()).map(|reason| {
    (
      format!("{context} in Static Core `{ns}/{def}` uses {reason}"),
      type_form.get_location(),
    )
  })
}

fn find_non_static_core_runtime_construct(expr: &Calcit, ns: &str, def: &str) -> Option<(String, Option<NodeLocation>)> {
  match expr {
    Calcit::Nil => Some((
      format!("bare `nil` literal is not allowed in Static Core `{ns}/{def}`; use `Option :none` (`None`) or `&unit` (`Unit`)"),
      None,
    )),
    Calcit::Syntax(CalcitSyntax::Try, _) => Some((
      format!("`try` is not portable in Static Core `{ns}/{def}`; return `Result<T, E>` with `let?` / `match` instead"),
      expr.get_location(),
    )),
    Calcit::Syntax(syn @ (CalcitSyntax::JsCast | CalcitSyntax::TryJsCast | CalcitSyntax::TryJs), _) => Some((
      format!("`{syn}` belongs to JS-FFI boundary and is not allowed in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::Syntax(CalcitSyntax::DefWasmImport | CalcitSyntax::DefWasmExport, _) => Some((
      format!("WASI host boundary declaration is not allowed in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::Syntax(
      syn @ (CalcitSyntax::Eval | CalcitSyntax::Macroexpand | CalcitSyntax::Macroexpand1 | CalcitSyntax::MacroexpandAll),
      _,
    ) => Some((
      format!("runtime/macro reflection `{syn}` is not portable in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::Syntax(syn @ (CalcitSyntax::Quote | CalcitSyntax::Quasiquote), _) => Some((
      format!("uneliminated runtime `{syn}` syntax value is not portable in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::RawCode(RawCodeType::Js, name) => Some((
      format!("raw JavaScript global `js/{name}` belongs to JS-FFI boundary and is not allowed in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::Registered(name)
      if matches!(
        name.as_ref(),
        "&call-dylib-edn" | "&call-dylib-edn-fn" | "&try-call-dylib-edn" | "&try-call-dylib-edn-fn"
      ) =>
    {
      Some((
        format!("native dylib FFI `{name}` belongs to Native FFI boundary and is not allowed in Static Core `{ns}/{def}`"),
        expr.get_location(),
      ))
    }
    Calcit::Method(
      name,
      MethodKind::InvokeNative
      | MethodKind::InvokeNativeOptional
      | MethodKind::ExternalAccess(_)
      | MethodKind::ExternalGet(_)
      | MethodKind::ExternalSet(_)
      | MethodKind::ExternalInvoke(_)
      | MethodKind::Access
      | MethodKind::AccessOptional,
    ) => Some((
      format!("JavaScript host method/property `{name}` belongs to JS-FFI boundary and is not allowed in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::Proc(proc) => is_forbidden_post_lowering_proc(proc).map(|reason| {
      (
        format!("`{proc}` is a {reason} and is not allowed in Static Core `{ns}/{def}`"),
        expr.get_location(),
      )
    }),
    Calcit::Struct(struct_def) => struct_def
      .struct_ref
      .definition_ref
      .as_deref()
      .and_then(classify_type_ref_name)
      .map(|layer| {
        (
          format!(
            "host boundary struct `{}` ({}) is not allowed in Static Core `{ns}/{def}`",
            struct_def.name().ref_str(),
            layer.as_str()
          ),
          expr.get_location(),
        )
      }),
    Calcit::Import(import) if is_js_backed_import(import) => Some((
      format!(
        "JS-backed import `{}/{}` belongs to JS-FFI boundary and is not allowed in Static Core `{ns}/{def}`",
        import.ns, import.def
      ),
      expr.get_location(),
    )),
    Calcit::Import(import) if is_forbidden_core_import(import) => {
      Some((forbidden_core_import_message(import, ns, def), expr.get_location()))
    }
    Calcit::Fn { info, .. } => find_non_static_core_fn_reason(info, ns, def, expr.get_location()),
    Calcit::Thunk(thunk) => find_non_static_core_runtime_construct(thunk.get_code(), ns, def),
    Calcit::Recur(items) => items.iter().find_map(|item| find_non_static_core_runtime_construct(item, ns, def)),
    Calcit::List(list) => {
      let items: Vec<&Calcit> = list.iter().collect();
      match items.first().copied() {
        Some(Calcit::Syntax(CalcitSyntax::HintFn, _)) => {
          if let CalcitCallKind::TypedFnHint(signature, _) = list.call_kind() {
            let fn_type = super::resolve_namespace_type_refs_for_body(Arc::new(CalcitTypeAnnotation::Fn(signature.clone())), ns);
            return find_non_static_core_type_reason(fn_type.as_ref(), &mut HashSet::new())
              .map(|reason| (format!("`hint-fn` in Static Core `{ns}/{def}` uses {reason}"), expr.get_location()));
          }
          if let Some(parsed) = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(expr) {
            let fn_type = super::resolve_namespace_type_refs_for_body(parsed, ns);
            return find_non_static_core_type_reason(fn_type.as_ref(), &mut HashSet::new())
              .map(|reason| (format!("`hint-fn` in Static Core `{ns}/{def}` uses {reason}"), expr.get_location()));
          }
          let schema = match items.get(1) {
            Some(form) if items.len() == 2 => form,
            _ => return None,
          };
          check_type_annotation_form(schema, ns, def, "`hint-fn`")
        }
        Some(Calcit::Syntax(CalcitSyntax::Defmacro, _)) => None,
        Some(Calcit::Syntax(CalcitSyntax::Defn, _)) if items.len() >= 4 => {
          let body: Vec<Calcit> = items[3..].iter().map(|it| (*it).clone()).collect();
          find_non_static_core_runtime_construct_in_body(&body, ns, def)
        }
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
          if let Calcit::List(binding) = items[1]
            && binding.len() == 2
            && let Some(rhs) = binding.get(1)
            && let Some(found) = find_non_static_core_runtime_construct(rhs, ns, def)
          {
            return Some(found);
          }
          let body: Vec<Calcit> = items[2..].iter().map(|it| (*it).clone()).collect();
          find_non_static_core_runtime_construct_in_body(&body, ns, def)
        }
        Some(Calcit::Syntax(
          syn @ (CalcitSyntax::AssertType
          | CalcitSyntax::AssertTraits
          | CalcitSyntax::ParseCirruEdnAs
          | CalcitSyntax::TryParseCirruEdnAs
          | CalcitSyntax::DecodeMapAs
          | CalcitSyntax::TryDecodeMapAs
          | CalcitSyntax::EncodeMapAs
          | CalcitSyntax::DynBox
          | CalcitSyntax::AnyDowncast),
          _,
        )) => {
          if let Some(value) = items.get(1)
            && let Some(found) = find_non_static_core_runtime_construct(value, ns, def)
          {
            return Some(found);
          }
          if !matches!(syn, CalcitSyntax::AssertTraits)
            && let Some(type_form) = items.get(2)
          {
            return check_type_annotation_form(type_form, ns, def, &format!("`{syn}` target type"));
          }
          None
        }
        Some(Calcit::Syntax(CalcitSyntax::AnyBox, _)) => items
          .get(1)
          .and_then(|value| find_non_static_core_runtime_construct(value, ns, def)),
        Some(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, head_ns)) => {
          if head_ns.as_ref() != calcit::CORE_NS {
            return Some((
              format!("`unsafe-coerce` is forbidden in Static Core `{ns}/{def}`"),
              expr.get_location(),
            ));
          }
          items
            .get(1)
            .and_then(|value| find_non_static_core_runtime_construct(value, ns, def))
        }
        Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
          if let Some(scrutinee) = items.get(1)
            && let Some(found) = find_non_static_core_runtime_construct(scrutinee, ns, def)
          {
            return Some(found);
          }
          if items.len() == 4
            && matches!(items.get(2), Some(Calcit::EnumDef(_)))
            && let Some(Calcit::List(branches)) = items.get(3)
          {
            for branch in branches.iter() {
              // Unused variant / wildcard slots in lowered indexed `match` tables hold `Calcit::Nil` sentinels.
              if matches!(branch, Calcit::Nil) {
                continue;
              }
              if let Calcit::List(parts) = branch
                && parts.len() >= 2
              {
                let body: Vec<Calcit> = parts.iter().skip(1).cloned().collect();
                if let Some(found) = find_non_static_core_runtime_construct_in_body(&body, ns, def) {
                  return Some(found);
                }
              } else if let Some(found) = find_non_static_core_runtime_construct(branch, ns, def) {
                return Some(found);
              }
            }
            return None;
          }
          for branch in items.iter().skip(2) {
            if let Calcit::List(parts) = branch
              && parts.len() >= 2
            {
              let body: Vec<Calcit> = parts.iter().skip(1).cloned().collect();
              if let Some(found) = find_non_static_core_runtime_construct_in_body(&body, ns, def) {
                return Some(found);
              }
            } else if let Some(found) = find_non_static_core_runtime_construct(branch, ns, def) {
              return Some(found);
            }
          }
          None
        }
        Some(Calcit::Proc(CalcitProc::FormatToLisp)) => {
          if items.len() == 2
            && let Calcit::List(quoted) = items[1]
            && matches!(quoted.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          {
            return None;
          }
          Some((
            format!("runtime `format-to-lisp` without a static quote is not portable in Static Core `{ns}/{def}`"),
            expr.get_location(),
          ))
        }
        Some(Calcit::Import(import)) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "format-to-lisp" => {
          if items.len() == 2
            && let Calcit::List(quoted) = items[1]
            && matches!(quoted.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          {
            return None;
          }
          Some((
            format!("runtime `format-to-lisp` without a static quote is not portable in Static Core `{ns}/{def}`"),
            expr.get_location(),
          ))
        }
        Some(Calcit::Proc(CalcitProc::NativeStruct)) => {
          let has_static_struct_def = matches!(items.get(1), Some(Calcit::StructDef(_) | Calcit::Import(_)))
            || matches!(
              items.get(1),
              Some(Calcit::Local(loc)) if matches!(loc.type_info.as_ref(), CalcitTypeAnnotation::StructDef(_))
            );
          if !has_static_struct_def {
            return Some((
              format!(
                "dynamic struct constructor `%{{}}` / `&%{{}}` without a statically resolved nominal `defstruct` is not portable in Static Core `{ns}/{def}`; use a direct nominal constructor (e.g. `Point :x 1`)"
              ),
              expr.get_location(),
            ));
          }
          items[1..]
            .iter()
            .find_map(|item| find_non_static_core_runtime_construct(item, ns, def))
        }
        Some(Calcit::Proc(
          CalcitProc::NativeStructNew
          | CalcitProc::NativeEnumNew
          | CalcitProc::NativeUnionNew
          | CalcitProc::NativeTraitNew
          | CalcitProc::NativeImplNew
          | CalcitProc::NativeStructImplTraits
          | CalcitProc::NativeEnumImplTraits,
        )) => None,
        _ => items
          .into_iter()
          .find_map(|item| find_non_static_core_runtime_construct(item, ns, def)),
      }
    }
    Calcit::Map(map) => map.iter().find_map(|(k, v)| {
      find_non_static_core_runtime_construct(k, ns, def).or_else(|| find_non_static_core_runtime_construct(v, ns, def))
    }),
    Calcit::Set(set) => set.iter().find_map(|item| find_non_static_core_runtime_construct(item, ns, def)),
    _ => None,
  }
}

fn validate_nominal_definition_types(ns: &str, def: &str, resolved: &Calcit, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  let mut visited = HashSet::new();
  let self_ref = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![]));
  if let Some(reason) = find_non_static_core_type_reason(&self_ref, &mut visited) {
    return Err(static_core_error(
      format!("nominal definition `{ns}/{def}` uses {reason}, which is not portable Static Core"),
      call_stack,
      Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
    ));
  }
  match resolved {
    Calcit::StructDef(struct_def) => {
      for field in struct_def.field_types.iter() {
        if let Some(reason) = find_non_static_core_type_reason(field.as_ref(), &mut HashSet::new()) {
          return Err(static_core_error(
            format!("struct `{ns}/{def}` field uses {reason}, which is not portable Static Core"),
            call_stack,
            Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
          ));
        }
      }
    }
    Calcit::EnumDef(enum_def) => {
      for variant in enum_def.variants().iter() {
        for payload in variant.payload_types().iter() {
          if let Some(reason) = find_non_static_core_type_reason(payload.as_ref(), &mut HashSet::new()) {
            return Err(static_core_error(
              format!("enum `{ns}/{def}` variant uses {reason}, which is not portable Static Core"),
              call_stack,
              Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
            ));
          }
        }
      }
    }
    Calcit::UnionDef(union_def) => {
      if let Ok(members) = union_def.checked_members() {
        for member in members {
          if let Some(reason) = find_non_static_core_type_reason(member.annotation.as_ref(), &mut HashSet::new()) {
            return Err(static_core_error(
              format!("union `{ns}/{def}` member uses {reason}, which is not portable Static Core"),
              call_stack,
              Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
            ));
          }
        }
      }
    }
    Calcit::Trait(trait_def) => {
      if trait_is_external_object(trait_def.as_ref()) {
        return Err(static_core_error(
          format!("external-object host trait `{ns}/{def}` belongs to JS-FFI boundary and is not portable Static Core"),
          call_stack,
          Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
        ));
      }
      for method_ty in trait_def.method_types.iter() {
        if let Some(reason) = find_non_static_core_type_reason(method_ty.as_ref(), &mut HashSet::new()) {
          return Err(static_core_error(
            format!("trait `{ns}/{def}` method uses {reason}, which is not portable Static Core"),
            call_stack,
            Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
          ));
        }
      }
      for default_fn in trait_def.defaults.iter().flatten() {
        if let Some((msg, loc)) = find_non_static_core_fn_reason(default_fn, ns, def, None) {
          return Err(static_core_error(msg, call_stack, loc));
        }
      }
    }
    Calcit::Impl(impl_def) => {
      for val in impl_def.values.iter() {
        if let Some((msg, loc)) = find_non_static_core_runtime_construct(val, ns, def) {
          return Err(static_core_error(msg, call_stack, loc));
        }
      }
    }
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeImplNew))) => {
      for item in items.iter().skip(1) {
        if let Calcit::List(pair) = item {
          for member in pair.iter() {
            if matches!(member, Calcit::Fn { .. })
              && let Some((msg, loc)) = find_non_static_core_runtime_construct(member, ns, def)
            {
              return Err(static_core_error(msg, call_stack, loc));
            }
          }
        }
      }
    }
    _ => {}
  }
  Ok(())
}

/// Validate one preprocessed definition against Static Portable Core constraints.
pub(super) fn validate_definition(
  ns: &str,
  def: &str,
  source: &Calcit,
  resolved: &Calcit,
  _scope_types: &ScopeTypes,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(ns) {
    return Ok(());
  }
  let def_location = Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![])));

  // 1. Definition-level FFI metadata is host-coupled and forbidden in portable Static Core.
  if let Some(ffi) = program::lookup_def_ffi(ns, def) {
    if let Some(target) = ffi_metadata_target(&ffi) {
      return Err(static_core_error(
        format!(
          "`{ns}/{def}` declares host `:ffi :target :{}`; move host-bound bindings out of the Static Core namespace",
          target.as_str()
        ),
        call_stack,
        def_location,
      ));
    }
    if ffi_metadata_value(&ffi, "js").is_some() || ffi_metadata_is_external_object(&ffi) {
      return Err(static_core_error(
        format!("`{ns}/{def}` declares JS-FFI metadata and cannot reside in portable Static Core"),
        call_stack,
        def_location,
      ));
    }
  }

  // 2. Reject WASI host import/export forms explicitly.
  if matches!(
    source,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "defwasm-import" | "defwasm-export"))
  ) {
    return Err(static_core_error(
      format!("`{ns}/{def}` uses WASI host boundary syntax (`defwasm-import`/`defwasm-export`), which is not allowed in Static Core"),
      call_stack,
      def_location,
    ));
  }

  let raw_schema = program::lookup_def_schema(ns, def);
  let schema_missing = snapshot::schema_annotation_is_missing(&raw_schema);
  let declared_schema = if schema_missing {
    raw_schema
  } else {
    super::resolve_namespace_type_refs_for_body(raw_schema, ns)
  };
  let is_macro = matches!(
    source,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro")
  );
  if is_macro {
    if let CalcitTypeAnnotation::Fn(signature) = declared_schema.as_ref()
      && signature.features.iter().any(|tag| tag.ref_str() == "js-ffi")
    {
      return Err(static_core_error(
        format!("macro `{ns}/{def}` declares `:js-ffi`, which is not allowed in Static Core"),
        call_stack,
        def_location,
      ));
    }
    return Ok(());
  }

  // 3. Check nominal declarations (`defstruct`, `defenum`, `defunion`, `deftrait`, `defimpl`, `deftype`).
  if is_deftype_source(source) {
    if let Calcit::List(items) = resolved
      && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
      && let Some(type_form) = items.get(1)
      && let Some((msg, loc)) = check_type_annotation_form(type_form, ns, def, "`deftype` alias")
    {
      return Err(static_core_error(msg, call_stack, loc.or(def_location)));
    }
    return Ok(());
  }
  if is_nominal_type_declaration(source, resolved) {
    return validate_nominal_definition_types(ns, def, resolved, call_stack);
  }

  // 4. Reject unproven Dynamic, open family types, `:js-ffi`, and host handles in definition schemas.
  if !snapshot::schema_annotation_is_missing(&declared_schema) {
    if let Some(reason) = find_non_static_core_type_reason(declared_schema.as_ref(), &mut HashSet::new()) {
      return Err(static_core_error(
        format!("`{ns}/{def}` schema uses {reason}, which is not allowed in portable Static Core"),
        call_stack,
        def_location,
      ));
    }
  } else {
    if is_defref_source(source) {
      return Err(static_core_error(
        format!(
          "unannotated `defref` `{ns}/{def}` falls back to `Dynamic` without an explicit `:schema`; add `:schema $ quote $ Ref <ClosedType>`"
        ),
        call_stack,
        def_location,
      ));
    }
    let inferred = super::infer_static_type_from_expr(resolved).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
    if let Some(reason) = find_non_static_core_type_reason(inferred.as_ref(), &mut HashSet::new()) {
      return Err(static_core_error(
        format!(
          "`{ns}/{def}` has inferred type `{}` containing {reason}; add a closed Static Core schema",
          inferred.to_brief_string()
        ),
        call_stack,
        def_location,
      ));
    }
  }

  // 5. Walk the lowered expression tree for remaining host boundaries, runtime reflection, or uneliminated quote/eval/try.
  if let Some((msg, loc)) = find_non_static_core_runtime_construct(resolved, ns, def) {
    return Err(static_core_error(msg, call_stack, loc.or(def_location)));
  }

  Ok(())
}

fn calcit_root_head(source: &Calcit) -> Option<&str> {
  match source {
    Calcit::List(items) => match items.first() {
      Some(Calcit::Symbol { sym, .. }) => Some(sym.as_ref()),
      Some(Calcit::Proc(proc)) => Some(proc.as_ref()),
      Some(Calcit::Syntax(syntax, _)) => Some(match syntax {
        CalcitSyntax::Defn => "defn",
        CalcitSyntax::Defmacro => "defmacro",
        CalcitSyntax::Defref => "defref",
        CalcitSyntax::DefWasmImport => "defwasm-import",
        CalcitSyntax::DefWasmExport => "defwasm-export",
        _ => return None,
      }),
      _ => None,
    },
    _ => None,
  }
}

fn is_defref_source(source: &Calcit) -> bool {
  calcit_root_head(source) == Some("defref")
}

fn project_open_reason(note: crate::calcit::FnOpenReasonNote) -> Option<crate::calcit::FnOpenReason> {
  note.0.filter(|reason| *reason != crate::calcit::FnOpenReason::Intrinsic)
}

fn signature_isolates_weak_types(signature: &crate::calcit::CalcitFnTypeAnnotation) -> bool {
  project_open_reason(signature.open_reason).is_some() || signature.features.iter().any(|tag| tag.ref_str() == "js-ffi")
}

fn find_unisolated_weak_type(annotation: &Arc<CalcitTypeAnnotation>) -> Option<&'static str> {
  super::schema_validation::find_schema_annotation_with(
    annotation,
    "schema",
    &mut |candidate, _| match candidate.as_ref() {
      CalcitTypeAnnotation::Dynamic => Some("Dynamic"),
      CalcitTypeAnnotation::DynFn => Some("AnyFn"),
      CalcitTypeAnnotation::AnonymousEnum => Some("AnyEnum"),
      CalcitTypeAnnotation::Custom(custom) if matches!(custom.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "struct") => {
        Some("AnyStruct")
      }
      _ => candidate.open_family_name(),
    },
    &|candidate| match candidate.as_ref() {
      CalcitTypeAnnotation::Fn(signature) => signature_isolates_weak_types(signature),
      CalcitTypeAnnotation::Ref(_, open_reason) => project_open_reason(*open_reason).is_some(),
      _ => false,
    },
  )
}

fn find_nominal_weak_type(ns: &str, def: &str, source: &Calcit, _resolved: &Calcit) -> Option<&'static str> {
  if is_deftype_source(source) {
    if let Some(alias) = crate::calcit::type_annotation::type_alias_from_code(source) {
      let generic_vars: Vec<Arc<CalcitTypeAnnotation>> = alias
        .generics
        .iter()
        .map(|g| Arc::new(CalcitTypeAnnotation::TypeVar(g.clone())))
        .collect();
      let expanded = alias.expand(ns, &generic_vars);
      return find_unisolated_weak_type(&expanded);
    }
    return None;
  }
  let self_ref = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![]));
  if let Some(struct_def) = self_ref.resolve_to_struct() {
    return struct_def.field_types.iter().find_map(find_unisolated_weak_type);
  }
  if let Some(enum_def) = self_ref.resolve_to_enum() {
    return enum_def
      .variants()
      .iter()
      .flat_map(|variant| variant.payload_types().iter())
      .find_map(find_unisolated_weak_type);
  }
  if let Some(union_def) = self_ref.resolve_to_union() {
    return match union_def.checked_members() {
      Ok(members) => members.iter().find_map(|member| find_unisolated_weak_type(&member.annotation)),
      Err(_) => union_def.members().iter().find_map(find_unisolated_weak_type),
    };
  }
  if let Some((trait_def, _)) = self_ref.resolve_to_source_trait_with_ref() {
    return trait_def.method_types.iter().find_map(find_unisolated_weak_type);
  }
  None
}

fn fn_has_isolated_boundary_hint(body: &[Calcit]) -> bool {
  body.iter().any(|item| {
    let Calcit::List(list) = item else {
      return false;
    };
    if let CalcitCallKind::TypedFnHint(signature, _) = list.call_kind() {
      return signature_isolates_weak_types(signature);
    }
    CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(item)
      .and_then(|parsed| match parsed.as_ref() {
        CalcitTypeAnnotation::Fn(signature) => Some(signature_isolates_weak_types(signature)),
        _ => None,
      })
      .unwrap_or(false)
  })
}

/// A weak-type use that the `:dynamic` policy reports inside a definition body.
enum WeakUse {
  Coerce(Option<NodeLocation>),
  Signature(&'static str, Option<NodeLocation>),
  AnonymousEnum(Option<NodeLocation>),
  LooseStruct(Option<NodeLocation>),
  OpenDynamicCall {
    callee: String,
    hint: &'static str,
    loc: Option<NodeLocation>,
  },
  UnhintedDynamicLambda {
    param: Option<Arc<str>>,
    loc: Option<NodeLocation>,
  },
}

/// The first weak type that one explicit `hint-fn` form leaves unisolated.
fn hint_form_weak_type(expr: &Calcit) -> Option<&'static str> {
  let Calcit::List(list) = expr else {
    return None;
  };
  let is_surrounding = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(expr);
  let annotation = if let CalcitCallKind::TypedFnHint(signature, _) = list.call_kind() {
    Arc::new(CalcitTypeAnnotation::Fn(signature.clone()))
  } else if let Some(parsed) = is_surrounding.as_ref() {
    parsed.clone()
  } else {
    let form = list.get(1).filter(|_| list.len() == 2)?;
    CalcitTypeAnnotation::parse_type_annotation_form_with_generics(form, &[])
  };
  if let CalcitTypeAnnotation::Fn(sig) = annotation.as_ref() {
    if signature_isolates_weak_types(sig) {
      return None;
    }
    if is_surrounding.is_some() {
      if CalcitTypeAnnotation::surrounding_fn_hint_declares(expr, "args")
        && let Some(kind) = sig.arg_types.iter().find_map(|ty| find_unisolated_weak_type(ty))
      {
        return Some(kind);
      }
      if CalcitTypeAnnotation::surrounding_fn_hint_declares(expr, "rest")
        && let Some(kind) = sig.rest_type.as_ref().and_then(|ty| find_unisolated_weak_type(ty))
      {
        return Some(kind);
      }
      if let Some(kind) = sig
        .cases
        .iter()
        .find_map(|case| find_unisolated_weak_type(&Arc::new(CalcitTypeAnnotation::Fn(Arc::clone(case)))))
      {
        return Some(kind);
      }
      if CalcitTypeAnnotation::surrounding_fn_hint_declares(expr, "return") {
        return find_unisolated_weak_type(&sig.return_type);
      }
      return None;
    }
  }
  find_unisolated_weak_type(&annotation)
}

fn is_generated_fn_hint(expr: &Calcit) -> bool {
  matches!(
    expr,
    Calcit::List(list) if matches!(list.call_kind(), CalcitCallKind::GeneratedFnHint | CalcitCallKind::TypedFnHint(_, true))
  )
}

fn hint_declares_parameters(expr: &Calcit) -> bool {
  CalcitTypeAnnotation::surrounding_fn_hint_declares(expr, "args") || CalcitTypeAnnotation::surrounding_fn_hint_declares(expr, "rest")
}

fn is_user_hint_fn_form(expr: &Calcit) -> bool {
  let Calcit::List(list) = expr else {
    return false;
  };
  !is_generated_fn_hint(expr)
    && hint_declares_parameters(expr)
    && (matches!(list.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
      || matches!(list.call_kind(), CalcitCallKind::TypedFnHint(_, false)))
}

fn is_closed_fn_hint_form(expr: &Calcit) -> bool {
  let Calcit::List(list) = expr else {
    return false;
  };
  hint_declares_parameters(expr)
    && (matches!(list.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
      || matches!(
        list.call_kind(),
        CalcitCallKind::GeneratedFnHint | CalcitCallKind::TypedFnHint(_, _)
      ))
    && hint_form_weak_type(expr).is_none()
}

fn open_dynamic_callee_hint(ns: &str, def: &str) -> Option<&'static str> {
  if ns == calcit::CORE_NS || ns == crate::ffi_boundary::JS_FFI_NS {
    return match def {
      "json-parse" | "try-parse-json" | "&try-parse-json" => Some(
        "migrate to `json:parse` (returning `Result JsonValue String`) or `try-decode-map-as`, or mark an intentional boundary with `(:open :decode)`",
      ),
      "parse-cirru-edn" | "try-parse-cirru-edn" | "&try-parse-cirru-edn" | "edn:from-dynamic" | "tagging-edn" => Some(
        "migrate to `edn:parse` (returning `Result EdnValue String`) or `try-parse-cirru-edn-as`, or mark an intentional boundary with `(:open :decode)`",
      ),
      "to-calcit-data" | "extract-cirru-edn" => Some(
        "narrow host values at a `:features :js-ffi` boundary with `JsValue` (`js-value:from` / `js-value:as-*`), `try-js-cast`, or `try-decode-map-as`",
      ),
      "data-view" | "eval" => Some(
        "replace open runtime reflection with static `match` / `Any` (`any:box`/`any:downcast`), or mark an intentional boundary with `(:open :reflect)`",
      ),
      _ => None,
    };
  }
  let raw_schema = program::lookup_def_schema(ns, def);
  if snapshot::schema_annotation_is_missing(&raw_schema) {
    return None;
  }
  let resolved_schema = super::resolve_namespace_type_refs_for_body(raw_schema, ns);
  match resolved_schema.as_ref() {
    CalcitTypeAnnotation::Fn(sig) if sig.cases.is_empty() && find_unisolated_weak_type(&sig.return_type).is_some() => Some(
      "decode or narrow the open return inside the callee before returning a closed static type (or `Any`), or mark the caller with `(:open ...)`",
    ),
    _ => None,
  }
}

fn bind_defn_params_into_scope(params_expr: Option<&Calcit>, base_scope: &ScopeTypes) -> ScopeTypes {
  let mut next = base_scope.clone();
  if let Some(Calcit::List(params)) = params_expr {
    for param in params.iter() {
      if let Calcit::Local(local) = param {
        next.shadow_parameter(&local.sym);
        if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
          next.bind_parameter(local.sym.clone(), local.type_info.clone());
        }
      }
    }
  }
  next
}

fn local_node_location(local: &crate::calcit::CalcitLocal) -> Option<NodeLocation> {
  local
    .location
    .as_ref()
    .map(|coord| NodeLocation::new(local.info.at_ns.clone(), local.info.at_def.clone(), coord.clone()))
}

fn find_unisolated_weak_use(expr: &Calcit, isolated: bool, is_root_defn: bool, scope_types: &ScopeTypes) -> Option<WeakUse> {
  match expr {
    Calcit::Proc(proc) if !isolated => match proc {
      CalcitProc::NativeEnum => Some(WeakUse::AnonymousEnum(expr.get_location())),
      CalcitProc::NativeLooseStruct => Some(WeakUse::LooseStruct(expr.get_location())),
      _ => open_dynamic_callee_hint(calcit::CORE_NS, proc.as_ref()).map(|hint| WeakUse::OpenDynamicCall {
        callee: proc.as_ref().to_owned(),
        hint,
        loc: expr.get_location(),
      }),
    },
    Calcit::Import(import) if !isolated => open_dynamic_callee_hint(import.ns.as_ref(), import.def.as_ref()).map(|hint| {
      let callee = if import.ns.as_ref() == calcit::CORE_NS {
        import.def.to_string()
      } else {
        format!("{}/{}", import.ns, import.def)
      };
      WeakUse::OpenDynamicCall {
        callee,
        hint,
        loc: expr.get_location(),
      }
    }),
    Calcit::Symbol { sym, .. } if !isolated => crate::ffi_boundary::js_syntax_proc_name(sym.as_ref())
      .and_then(|canonical| open_dynamic_callee_hint(crate::ffi_boundary::JS_FFI_NS, canonical))
      .map(|hint| WeakUse::OpenDynamicCall {
        callee: sym.to_string(),
        hint,
        loc: expr.get_location(),
      }),
    Calcit::Fn { info, .. } => {
      let fn_isolated = isolated || fn_has_isolated_boundary_hint(&info.body);
      info
        .body
        .iter()
        .find_map(|item| find_unisolated_weak_use(item, fn_isolated, false, scope_types))
    }
    Calcit::Impl(impl_def) => impl_def
      .values
      .iter()
      .find_map(|item| find_unisolated_weak_use(item, isolated, false, scope_types)),
    Calcit::Thunk(thunk) => find_unisolated_weak_use(thunk.get_code(), isolated, false, scope_types),
    Calcit::Recur(items) => items
      .iter()
      .find_map(|item| find_unisolated_weak_use(item, isolated, false, scope_types)),
    Calcit::List(list) => {
      let items: Vec<&Calcit> = list.iter().collect();
      match items.first().copied() {
        Some(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, head_ns)) => {
          if !isolated && head_ns.as_ref() != calcit::CORE_NS {
            return Some(WeakUse::Coerce(expr.get_location()));
          }
          items
            .get(1)
            .and_then(|value| find_unisolated_weak_use(value, isolated, false, scope_types))
        }
        Some(Calcit::Syntax(
          CalcitSyntax::AssertType
          | CalcitSyntax::AssertTraits
          | CalcitSyntax::ParseCirruEdnAs
          | CalcitSyntax::TryParseCirruEdnAs
          | CalcitSyntax::DecodeMapAs
          | CalcitSyntax::TryDecodeMapAs
          | CalcitSyntax::EncodeMapAs
          | CalcitSyntax::DynBox
          | CalcitSyntax::AnyDowncast
          | CalcitSyntax::JsCast
          | CalcitSyntax::TryJsCast
          | CalcitSyntax::TryJs
          | CalcitSyntax::AnyBox,
          _,
        )) => items
          .get(1)
          .and_then(|value| find_unisolated_weak_use(value, isolated, false, scope_types)),
        Some(Calcit::Syntax(CalcitSyntax::HintFn, _)) => {
          // Each explicit signature is checked at its own position, so a nested one is not hidden by the outer closed signature.
          if isolated || is_generated_fn_hint(expr) {
            return None;
          }
          hint_form_weak_type(expr).map(|kind| WeakUse::Signature(kind, expr.get_location()))
        }
        Some(Calcit::Syntax(CalcitSyntax::Defmacro | CalcitSyntax::Quote | CalcitSyntax::Quasiquote, _)) => None,
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
          if let Some(Calcit::List(pair)) = items.get(1)
            && let Some(init) = pair.get(1)
            && let Some(found) = find_unisolated_weak_use(init, isolated, false, scope_types)
          {
            return Some(found);
          }
          let inner_scope = super::type_inference::core_let_scope(list, scope_types);
          items
            .iter()
            .skip(2)
            .find_map(|item| find_unisolated_weak_use(item, isolated, false, &inner_scope))
        }
        Some(Calcit::Syntax(CalcitSyntax::Defn, _)) if items.len() >= 4 => {
          let body: Vec<Calcit> = items[3..].iter().map(|it| (*it).clone()).collect();
          let fn_isolated = isolated || fn_has_isolated_boundary_hint(&body);
          let has_user_hint = body.iter().any(is_user_hint_fn_form);
          let has_closed_hint = body.iter().any(is_closed_fn_hint_form);
          if !is_root_defn
            && !fn_isolated
            && !has_user_hint
            && !has_closed_hint
            && let Some(Calcit::List(params)) = items.get(2)
          {
            if params.iter().any(|p| matches!(p, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
              return Some(WeakUse::UnhintedDynamicLambda {
                param: None,
                loc: expr.get_location(),
              });
            }
            for param in params.iter() {
              if let Calcit::Local(local) = param
                && find_unisolated_weak_type(&local.type_info).is_some()
              {
                return Some(WeakUse::UnhintedDynamicLambda {
                  param: Some(local.sym.clone()),
                  loc: local_node_location(local).or_else(|| expr.get_location()),
                });
              }
            }
          }
          let inner_scope = bind_defn_params_into_scope(items.get(2).copied(), scope_types);
          body
            .iter()
            .find_map(|item| find_unisolated_weak_use(item, fn_isolated, false, &inner_scope))
        }
        Some(Calcit::List(head_list))
          if matches!(head_list.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) && head_list.len() >= 4 =>
        {
          let call_args = &items[1..];
          if let Some(found) = call_args
            .iter()
            .find_map(|arg| find_unisolated_weak_use(arg, isolated, false, scope_types))
          {
            return Some(found);
          }
          if let Some(Calcit::List(params)) = head_list.get(2)
            && !params.iter().any(|p| matches!(p, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
            && params.len() == call_args.len()
          {
            let mut arg_types = Vec::with_capacity(call_args.len());
            for arg in call_args {
              if let Some(arg_ty) = super::infer_type_from_expr(arg, scope_types)
                && find_unisolated_weak_type(&arg_ty).is_none()
              {
                arg_types.push(arg_ty);
              } else {
                break;
              }
            }
            if arg_types.len() == call_args.len() {
              let mut iife_scope = scope_types.clone();
              for (param, arg_ty) in params.iter().zip(arg_types) {
                if let Calcit::Local(local) = param {
                  iife_scope.shadow_parameter(&local.sym);
                  iife_scope.bind_parameter(local.sym.clone(), arg_ty);
                }
              }
              let head_body: Vec<Calcit> = head_list.iter().skip(3).cloned().collect();
              let fn_isolated = isolated || fn_has_isolated_boundary_hint(&head_body);
              return head_body
                .iter()
                .find_map(|item| find_unisolated_weak_use(item, fn_isolated, false, &iife_scope));
            }
          }
          items
            .into_iter()
            .find_map(|item| find_unisolated_weak_use(item, isolated, false, scope_types))
        }
        _ => items
          .into_iter()
          .find_map(|item| find_unisolated_weak_use(item, isolated, false, scope_types)),
      }
    }
    Calcit::Map(map) => map.iter().find_map(|(k, v)| {
      find_unisolated_weak_use(k, isolated, false, scope_types).or_else(|| find_unisolated_weak_use(v, isolated, false, scope_types))
    }),
    Calcit::Set(set) => set
      .iter()
      .find_map(|item| find_unisolated_weak_use(item, isolated, false, scope_types)),
    _ => None,
  }
}

fn is_host_ffi_definition(ns: &str, def: &str, source: &Calcit, declared_schema: &CalcitTypeAnnotation) -> bool {
  if matches!(calcit_root_head(source), Some("defwasm-import" | "defwasm-export")) {
    return true;
  }
  if let Some(ffi) = program::lookup_def_ffi(ns, def)
    && (ffi_metadata_target(&ffi).is_some() || ffi_metadata_value(&ffi, "js").is_some() || ffi_metadata_is_external_object(&ffi))
  {
    return true;
  }
  // Only a boundary declared on the definition itself exempts it; a nested host
  // callback exempts just its own subtree (handled by `find_unisolated_weak_type`).
  matches!(declared_schema, CalcitTypeAnnotation::Fn(signature) if signature.features.iter().any(|tag| tag.ref_str() == "js-ffi"))
}

/// Enforce configurable entry `:feature-policy` `:dynamic` (`:allow` | `:warn` | `:error`)
/// so weak/open types (`Dynamic`, `AnyEnum`/`AnyFn`/`AnyStruct`, unannotated `defref`,
/// and user-written `unsafe-coerce`) stay confined to explicit host FFI or `(:open ...)` boundaries.
pub(crate) fn check_dynamic_boundary_policy(ns: &str, def: &str, source: &Calcit, resolved: &Calcit) -> Vec<LocatedWarning> {
  if is_core_or_replay_ns(ns) {
    return vec![];
  }
  let policy = program::configured_feature_policy(DYNAMIC_POLICY).unwrap_or_else(|| {
    if super::default_proof_enabled() {
      FeaturePolicy::Error
    } else {
      FeaturePolicy::Allow
    }
  });
  let (code, severity_label) = match policy {
    FeaturePolicy::Allow => return vec![],
    FeaturePolicy::Warn => (DYNAMIC_BOUNDARY_WARNING, "Warning"),
    FeaturePolicy::Error => (DYNAMIC_BOUNDARY_ERROR, "Error"),
  };
  if matches!(calcit_root_head(source), Some("defmacro" | "deftype-slot")) {
    return vec![];
  }
  let raw_schema = program::lookup_def_schema(ns, def);
  let schema_missing = snapshot::schema_annotation_is_missing(&raw_schema);
  let declared_schema = if schema_missing {
    raw_schema
  } else {
    super::resolve_namespace_type_refs_for_body(raw_schema, ns)
  };
  if is_host_ffi_definition(ns, def, source, declared_schema.as_ref()) {
    return vec![];
  }
  let def_location = NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]));
  let make_warning = |message: String, loc: Option<NodeLocation>| {
    LocatedWarning::new_with_detail(
      format!("[{severity_label}] {message}"),
      loc.unwrap_or_else(|| def_location.clone()),
      Some(code.to_owned()),
      None,
    )
  };

  if is_defref_source(source) && schema_missing {
    return vec![make_warning(
      format!(
        "unannotated `defref` `{ns}/{def}` falls back to `Dynamic`; add `:schema $ quote $ Ref <Type>` or mark reviewed dynamic state as `quote $ Ref Dynamic (:open :cache)`"
      ),
      source.get_location(),
    )];
  }

  let weak_use_warning = |weak_use: WeakUse| match weak_use {
    WeakUse::Coerce(loc) => make_warning(
      format!(
        "`unsafe-coerce` in `{ns}/{def}` is outside an FFI (`:features :js-ffi`) or `(:open ...)` boundary; move coercions into a host adapter or narrow with `match`/`try-decode-map-as`/`any:downcast`"
      ),
      loc,
    ),
    WeakUse::Signature(kind, loc) => make_warning(
      format!(
        "nested function signature in `{ns}/{def}` uses unisolated weak type `{kind}`; mark its own `(:open :decode)` / `(:open :reflect)` / `(:open :host)` / `(:open :cache)` or `:features :js-ffi`, or replace with `:generics`, `Any`, `(Dyn Trait)`, `EdnValue`, or `JsonValue`"
      ),
      loc,
    ),
    WeakUse::AnonymousEnum(loc) => make_warning(
      format!(
        "anonymous untyped enum constructor `::` in `{ns}/{def}` is outside an FFI (`:features :js-ffi`) or `(:open ...)` boundary; define a nominal `defenum` and use direct constructor syntax (e.g. `Result :ok value`)"
      ),
      loc,
    ),
    WeakUse::LooseStruct(loc) => make_warning(
      format!(
        "anonymous loose struct constructor `?{{}}` / `%{{}} _` in `{ns}/{def}` is outside an FFI (`:features :js-ffi`) or `(:open ...)` boundary; define a nominal `defstruct` and use direct constructor syntax (e.g. `Point :x 1`)"
      ),
      loc,
    ),
    WeakUse::OpenDynamicCall { callee, hint, loc } => make_warning(
      format!(
        "open `Dynamic`-returning `{callee}` in `{ns}/{def}` is outside an FFI (`:features :js-ffi`) or `(:open ...)` boundary; {hint}"
      ),
      loc,
    ),
    WeakUse::UnhintedDynamicLambda { param, loc } => {
      let detail = match param {
        Some(sym) => format!("parameter `{sym}` falls back to `Dynamic`"),
        None => "variadic rest parameter falls back to `Dynamic`".to_owned(),
      };
      make_warning(
        format!(
          "unhinted local function in `{ns}/{def}` ({detail}) is outside an FFI (`:features :js-ffi`) or `(:open ...)` boundary; add `hint-fn $ Fn <ParamTypes> (-> <ReturnType>)`, pass it directly to a typed higher-order function, or use `Any` / `JsValue`"
        ),
        loc,
      )
    }
  };

  let mut root_scope = ScopeTypes::default();
  if let CalcitTypeAnnotation::Fn(signature) = declared_schema.as_ref() {
    root_scope.bind_function_generics(signature, ns);
  }
  if let Calcit::List(items) = resolved
    && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
  {
    root_scope = bind_defn_params_into_scope(items.get(2), &root_scope);
  }

  if is_deftype_source(source) || is_nominal_type_declaration(source, resolved) {
    if let Some(kind) = find_nominal_weak_type(ns, def, source, resolved) {
      return vec![make_warning(
        format!(
          "nominal type or alias `{ns}/{def}` uses weak type `{kind}` outside an FFI/open boundary; use a concrete type, `:generics`, `(Dyn Trait)`, or `Any` (`any:box`/`any:downcast`)"
        ),
        source.get_location(),
      )];
    }
    if is_deftype_source(source) {
      return vec![];
    }
    // Implementation bodies (`defimpl`) hold ordinary function values.
    return find_unisolated_weak_use(resolved, false, false, &root_scope)
      .map(weak_use_warning)
      .into_iter()
      .collect();
  }

  if !schema_missing && let Some(kind) = find_unisolated_weak_type(&declared_schema) {
    return vec![make_warning(
      format!(
        "`{ns}/{def}` schema uses unisolated weak type `{kind}`; move dynamic logic into FFI (`:features :js-ffi`), mark `(:open :decode)` / `(:open :reflect)` / `(:open :host)` / `(:open :cache)`, or replace with `:generics`, `Any`, `(Dyn Trait)`, `EdnValue`, or `JsonValue`"
      ),
      None,
    )];
  }

  let top_isolated = matches!(
    declared_schema.as_ref(),
    CalcitTypeAnnotation::Fn(signature) if signature_isolates_weak_types(signature)
  );
  find_unisolated_weak_use(resolved, top_isolated, true, &root_scope)
    .map(weak_use_warning)
    .into_iter()
    .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenCacheKind {
  RefBoundary,
  FnBoundary,
}

fn annotation_open_cache_kind(ty: &CalcitTypeAnnotation) -> Option<OpenCacheKind> {
  let mut found = None;
  ty.walk_components(&mut |component| {
    if found.is_some() {
      return false;
    }
    match component {
      CalcitTypeAnnotation::Ref(_, open_reason) if open_reason.0 == Some(calcit::FnOpenReason::Cache) => {
        found = Some(OpenCacheKind::RefBoundary);
        false
      }
      CalcitTypeAnnotation::Fn(sig) if sig.open_reason.0 == Some(calcit::FnOpenReason::Cache) => {
        found = Some(OpenCacheKind::FnBoundary);
        false
      }
      _ => true,
    }
  });
  found
}

fn open_cache_deprecation_message(kind: OpenCacheKind, ns: &str, def: &str) -> String {
  match kind {
    OpenCacheKind::RefBoundary => format!(
      "`(:open :cache)` on `Ref` in `{ns}/{def}` is deprecated; migrate to a concrete `RefSafe` payload (scalars, String, Buffer, List, Set, Map, Tuple, Option, Result, or a RefSafe nominal Struct/Enum)"
    ),
    OpenCacheKind::FnBoundary => format!(
      "`(:open :cache)` in `{ns}/{def}` is deprecated; migrate to closed `Any` (`any:box`/`any:downcast`), `(Dyn Trait)`, or concrete nominal types"
    ),
  }
}

fn collect_deprecated_legacy_dynamic_in_expr(
  expr: &Calcit,
  ns: &str,
  def: &str,
  allow_top_level_nominal: bool,
  def_location: &NodeLocation,
  out: &mut Vec<LocatedWarning>,
) {
  let push_warn = |out: &mut Vec<LocatedWarning>, msg: String, loc: Option<NodeLocation>| {
    out.push(LocatedWarning::new_with_detail(
      format!("[Warn] {msg}"),
      loc.unwrap_or_else(|| def_location.clone()),
      Some(DEPRECATED_LEGACY_DYNAMIC_WARNING.to_owned()),
      None,
    ));
  };

  match expr {
    Calcit::Import(import)
      if import.ns.as_ref() == calcit::CORE_NS && matches!(import.def.as_ref(), "add-watch!" | "remove-watch!") =>
    {
      push_warn(
        out,
        format!(
          "`{}/{}` in `{ns}/{def}` is deprecated and incompatible with acyclic Perceus RC; use explicit pure updater functions and deterministic state projection instead",
          import.ns, import.def
        ),
        expr.get_location(),
      );
    }
    Calcit::Proc(proc @ (CalcitProc::AddWatch | CalcitProc::RemoveWatch)) => {
      push_warn(
        out,
        format!(
          "`{}` in `{ns}/{def}` is deprecated and incompatible with acyclic Perceus RC; use explicit pure updater functions and deterministic state projection instead",
          proc.as_ref()
        ),
        expr.get_location(),
      );
    }
    Calcit::List(items) if !items.is_empty() => {
      if matches!(
        items.first(),
        Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::Quasiquote, _))
      ) {
        return;
      }
      if let CalcitCallKind::TypedFnHint(sig, _) = items.call_kind()
        && let Some(kind) = annotation_open_cache_kind(&CalcitTypeAnnotation::Fn(sig.clone()))
      {
        push_warn(
          out,
          open_cache_deprecation_message(kind, ns, def),
          items.first().and_then(Calcit::get_location).or_else(|| expr.get_location()),
        );
      }
      match items.first() {
        Some(Calcit::Method(field_name, MethodKind::TagAccess)) => {
          push_warn(
            out,
            format!(
              "postfix `.:{field_name}` map-key shorthand in `{ns}/{def}` is deprecated; use `(.get m :{field_name})` for explicit `Option<V>` lookup or define a nominal `defstruct`"
            ),
            items.first().and_then(Calcit::get_location).or_else(|| expr.get_location()),
          );
        }
        Some(Calcit::Proc(
          proc @ (CalcitProc::NativeStructNew
          | CalcitProc::NativeEnumNew
          | CalcitProc::NativeUnionNew
          | CalcitProc::NativeStructImplTraits
          | CalcitProc::NativeEnumImplTraits),
        )) if !allow_top_level_nominal => {
          let kind = match proc {
            CalcitProc::NativeStructNew => "defstruct",
            CalcitProc::NativeEnumNew => "defenum",
            CalcitProc::NativeUnionNew => "defunion",
            CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits => "impl-traits",
            _ => unreachable!(),
          };
          push_warn(
            out,
            format!(
              "local non-top-level `{kind}` in `{ns}/{def}` is deprecated; declare nominal types (`defstruct`/`defenum`/`defunion`) and `defimpl` at module top level"
            ),
            items.first().and_then(Calcit::get_location).or_else(|| expr.get_location()),
          );
        }
        Some(Calcit::Import(import))
          if !allow_top_level_nominal && import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "impl-traits" =>
        {
          push_warn(
            out,
            format!(
              "local non-top-level `impl-traits` in `{ns}/{def}` is deprecated; declare nominal types (`defstruct`/`defenum`/`defunion`) and `defimpl` at module top level"
            ),
            items.first().and_then(Calcit::get_location).or_else(|| expr.get_location()),
          );
        }
        _ => {}
      }
      let child_allow_top_level = allow_top_level_nominal
        && matches!(
          items.first(),
          Some(Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits))
        );
      for item in items.iter() {
        collect_deprecated_legacy_dynamic_in_expr(item, ns, def, child_allow_top_level, def_location, out);
      }
    }
    Calcit::Fn { info, .. } => {
      if let Some(kind) = info
        .arg_types
        .iter()
        .find_map(|t| annotation_open_cache_kind(t.as_ref()))
        .or_else(|| annotation_open_cache_kind(info.return_type.as_ref()))
      {
        push_warn(out, open_cache_deprecation_message(kind, ns, def), expr.get_location());
      }
      for body_item in &info.body {
        collect_deprecated_legacy_dynamic_in_expr(body_item, ns, def, false, def_location, out);
      }
    }
    _ => {}
  }
}

/// Emit non-breaking deprecation advisories (`W_DEPRECATED_LEGACY_DYNAMIC`) for
/// legacy dynamic warts that conflict with Static Portable Core and acyclic
/// Perceus RC: `(:open :cache)`, `add-watch!`/`remove-watch!`, local
/// non-top-level `defstruct`/`defenum`/`defunion`/`impl-traits`, and postfix
/// `.:field` map-key shorthand.
pub(super) fn check_deprecated_legacy_dynamic_advisories(
  ns: &str,
  def: &str,
  source: &Calcit,
  resolved: &Calcit,
) -> Vec<LocatedWarning> {
  if is_core_or_replay_ns(ns) {
    return vec![];
  }
  if matches!(calcit_root_head(source), Some("defmacro" | "deftype-slot")) {
    return vec![];
  }

  let def_location = NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]));
  let mut out = Vec::new();

  let raw_schema = program::lookup_def_schema(ns, def);
  if !snapshot::schema_annotation_is_missing(&raw_schema) {
    let declared = super::resolve_namespace_type_refs_for_body(raw_schema, ns);
    if let Some(kind) = annotation_open_cache_kind(declared.as_ref()) {
      out.push(LocatedWarning::new_with_detail(
        format!("[Warn] {}", open_cache_deprecation_message(kind, ns, def)),
        def_location.clone(),
        Some(DEPRECATED_LEGACY_DYNAMIC_WARNING.to_owned()),
        None,
      ));
    }
  }

  // Also inspect nominal `defstruct` fields and `defenum` variant payloads for `(:open :cache)`.
  let self_ref = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![]));
  if let Some(struct_def) = self_ref.resolve_to_struct() {
    if let Some(kind) = struct_def.field_types.iter().find_map(|f| annotation_open_cache_kind(f.as_ref())) {
      out.push(LocatedWarning::new_with_detail(
        format!("[Warn] {}", open_cache_deprecation_message(kind, ns, def)),
        def_location.clone(),
        Some(DEPRECATED_LEGACY_DYNAMIC_WARNING.to_owned()),
        None,
      ));
    }
  } else if let Some(enum_def) = self_ref.resolve_to_enum()
    && let Some(kind) = enum_def
      .variants()
      .iter()
      .flat_map(|v| v.payload_types().iter())
      .find_map(|pt| annotation_open_cache_kind(pt.as_ref()))
  {
    out.push(LocatedWarning::new_with_detail(
      format!("[Warn] {}", open_cache_deprecation_message(kind, ns, def)),
      def_location.clone(),
      Some(DEPRECATED_LEGACY_DYNAMIC_WARNING.to_owned()),
      None,
    ));
  }

  let allow_top_level_nominal = is_nominal_type_declaration(source, resolved);
  collect_deprecated_legacy_dynamic_in_expr(resolved, ns, def, allow_top_level_nominal, &def_location, &mut out);
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{load_core_snapshot, program, runner, snapshot};
  use std::cell::RefCell;
  use std::collections::HashMap;

  fn build_test_snapshot_with_ns(app_ns: &str, ns_decl: &str, defs: &[(&str, &str)]) -> snapshot::Snapshot {
    let mut snap = load_core_snapshot().expect("embedded core snapshot should load");
    let ns_code = cirru_parser::parse(ns_decl)
      .expect("ns parses")
      .into_iter()
      .next()
      .expect("ns node");
    let mut def_map = HashMap::new();
    for (name, code_str) in defs {
      let mut parsed = cirru_parser::parse(code_str).unwrap_or_else(|e| panic!("def `{name}` parse error: {e}"));
      assert_eq!(parsed.len(), 1, "expected 1 form for def `{name}`");
      let code = parsed.pop().unwrap();
      let entry = CodeEntry::from_code(code);
      def_map.insert((*name).to_owned(), entry);
    }
    snap.files.insert(
      app_ns.to_owned(),
      snapshot::FileInSnapShot {
        ns: snapshot::NsEntry {
          doc: String::new(),
          code: ns_code,
        },
        defs: def_map,
      },
    );
    snap
  }

  fn build_test_snapshot(app_ns: &str, defs: &[(&str, &str)]) -> snapshot::Snapshot {
    build_test_snapshot_with_ns(app_ns, &format!("ns {app_ns}"), defs)
  }

  fn load_test_app_with_ns_and_check(ns_decl: &str, defs_to_check: &[&str], defs: &[(&str, &str)]) -> Result<(), CalcitErr> {
    let _program_guard = program::lock_program_test_state();
    let app_ns = "app.static_core_test";
    let snap = build_test_snapshot_with_ns(app_ns, ns_decl, defs);
    let defs: Vec<String> = defs_to_check.iter().map(|s| (*s).to_owned()).collect();
    std::thread::spawn(move || {
      runner::preprocess::set_project_namespaces(&HashSet::from([app_ns.to_owned()]));
      {
        let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
        *prgm = program::extract_program_data(&snap).expect("extract program data");
      }
      program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

      let _guard = StaticCoreModeGuard::enabled();
      let warnings: RefCell<Vec<crate::LocatedWarning>> = RefCell::new(vec![]);
      let call_stack = CallStackList::default();
      for def in &defs {
        runner::preprocess::ensure_ns_def_compiled(app_ns, def, &warnings, &call_stack)?;
      }
      Ok(())
    })
    .join()
    .expect("static core test thread should not panic")
  }

  fn load_test_app_and_check(defs_to_check: &[&str], defs: &[(&str, &str)]) -> Result<(), CalcitErr> {
    load_test_app_with_ns_and_check("ns app.static_core_test", defs_to_check, defs)
  }

  #[test]
  fn classifies_all_explicit_architectural_layers() {
    let app_ns = "app.static_core_classify";
    let snap = build_test_snapshot(
      app_ns,
      &[
        ("pure-add", "defn pure-add (a b)\n  hint-fn $ Fn Number Number (-> Number)\n  + a b"),
        (
          "pure-string-literal",
          "defn pure-string-literal ()\n  hint-fn $ Fn (-> String)\n  , |hello.!",
        ),
        ("double-expr", "defmacro double-expr (x)\n  quasiquote $ + ~x ~x"),
        ("use-js", "defn use-js (x)\n  hint-fn $ Fn JsObject (-> Unit)\n  .!log js/console x"),
        (
          "use-wasi",
          "defn use-wasi (x)\n  hint-fn $ Fn ReadableByteStream (-> ReadableByteStream)\n  , x",
        ),
        (
          "use-native",
          "defn use-native (x)\n  hint-fn $ Fn FfiResource (-> FfiResource)\n  , x",
        ),
        ("use-dyn", "defn use-dyn (x)\n  hint-fn $ Fn Dynamic (-> String)\n  , |dyn"),
        (
          "use-open-decode",
          "defn use-open-decode (x)\n  hint-fn $ Fn Dynamic (-> String) (:open :decode)\n  , |ok",
        ),
        (
          "use-coerce",
          "defn use-coerce (x)\n  hint-fn $ Fn Number (-> String)\n  unsafe-coerce x String",
        ),
        ("use-anon-enum", "defn use-anon-enum ()\n  :: :ok 1"),
        ("use-any-box", "defn use-any-box (x)\n  hint-fn $ Fn Number (-> Any)\n  any:box x"),
        (
          "use-js-with-dyn",
          "defn use-js-with-dyn (obj)\n  hint-fn $ Fn JsObject (-> Dynamic) (:features :js-ffi)\n  , obj",
        ),
      ],
    );
    let file = snap.files.get(app_ns).expect("app file");
    assert_eq!(
      classify_code_entry(app_ns, "pure-add", file.defs.get("pure-add").unwrap()),
      ApiLayer::StaticCore
    );
    assert_eq!(
      classify_code_entry(app_ns, "pure-string-literal", file.defs.get("pure-string-literal").unwrap()),
      ApiLayer::StaticCore
    );
    assert_eq!(
      classify_code_entry(app_ns, "use-any-box", file.defs.get("use-any-box").unwrap()),
      ApiLayer::StaticCore
    );
    assert_eq!(
      classify_code_entry(app_ns, "double-expr", file.defs.get("double-expr").unwrap()),
      ApiLayer::CompileTimeMacro
    );
    assert_eq!(
      classify_code_entry(app_ns, "use-js", file.defs.get("use-js").unwrap()),
      ApiLayer::JsFfiBoundary
    );
    assert_eq!(
      classify_code_entry(app_ns, "use-js-with-dyn", file.defs.get("use-js-with-dyn").unwrap()),
      ApiLayer::JsFfiBoundary
    );
    assert_eq!(
      classify_code_entry(app_ns, "use-wasi", file.defs.get("use-wasi").unwrap()),
      ApiLayer::WasiHostBoundary
    );
    assert_eq!(
      classify_code_entry(app_ns, "use-native", file.defs.get("use-native").unwrap()),
      ApiLayer::NativeFfiBoundary
    );
    for name in ["use-dyn", "use-open-decode", "use-coerce", "use-anon-enum"] {
      assert_eq!(
        classify_code_entry(app_ns, name, file.defs.get(name).unwrap()),
        ApiLayer::DynamicBoundary,
        "{name} should classify as dynamic-boundary"
      );
    }

    assert_eq!(
      classify_special_builtin("calcit.core", "to-js-data", &["js-ffi"]),
      ApiLayer::JsFfiBoundary
    );
    assert_eq!(
      classify_special_builtin("calcit.core", "defstruct", &["macro", "data"]),
      ApiLayer::CompileTimeMacro
    );
    assert_eq!(
      classify_special_builtin("calcit.core", "read-stdin-text", &["wasi", "io"]),
      ApiLayer::WasiHostBoundary
    );
    assert_eq!(
      classify_special_builtin("calcit.core", "ffi:task", &["ffi", "native"]),
      ApiLayer::NativeFfiBoundary
    );
    assert_eq!(classify_special_builtin("calcit.core", "range", &["list"]), ApiLayer::StaticCore);
    for dyn_name in ["parse-cirru-edn", "try-parse-json", "unsafe-coerce", "type-of", "::"] {
      assert_eq!(
        classify_special_builtin("calcit.core", dyn_name, &[]),
        ApiLayer::DynamicBoundary,
        "calcit.core/{dyn_name} should classify as dynamic-boundary"
      );
    }
    assert_eq!(
      core_builtin_layer("try-decode-map-as"),
      None,
      "closed DataShapeGraph codec remains static-core"
    );
    assert_eq!(core_builtin_layer("map"), None, "calcit.core/map remains static-core");
  }

  #[test]
  fn classifies_unannotated_defref_as_dynamic_boundary() {
    let app_ns = "app.static_core_alias_classify";
    let snap = build_test_snapshot_with_ns(
      app_ns,
      "ns app.static_core_alias_classify\n  :require\n    calcit.core :as c",
      &[
        (
          "aliased-list?",
          "defn aliased-list? (xs)\n  hint-fn $ Fn (List Number) (-> Bool)\n  c/list? xs",
        ),
        (
          "qualified-list?",
          "defn qualified-list? (xs)\n  hint-fn $ Fn (List Number) (-> Bool)\n  calcit.core/list? xs",
        ),
        (
          "aliased-map",
          "defn aliased-map (xs)\n  hint-fn $ Fn (List Number) (-> (List Number))\n  c/map xs inc",
        ),
        ("*unannotated", "defref *unannotated $ {}"),
        ("*closed", "defref *closed 0"),
      ],
    );
    let file = snap.files.get(app_ns).expect("app file");
    let mut closed = file.defs.get("*closed").unwrap().clone();
    closed.schema =
      snapshot::parse_schema_annotation_for_write(&cirru_parser::parse("Ref Number").unwrap().pop().unwrap()).expect("valid schema");
    assert_eq!(
      classify_code_entry(app_ns, "qualified-list?", file.defs.get("qualified-list?").unwrap()),
      ApiLayer::DynamicBoundary,
      "qualified reflective builtin"
    );
    assert_eq!(
      classify_code_entry(app_ns, "aliased-map", file.defs.get("aliased-map").unwrap()),
      ApiLayer::StaticCore,
      "closed builtins stay static-core"
    );
    assert_eq!(
      classify_code_entry(app_ns, "*unannotated", file.defs.get("*unannotated").unwrap()),
      ApiLayer::DynamicBoundary,
      "unannotated defref falls back to Dynamic"
    );
    assert_eq!(
      classify_code_entry(app_ns, "*closed", &closed),
      ApiLayer::StaticCore,
      "an explicit closed Ref schema stays static-core"
    );
  }

  #[test]
  fn static_core_accepts_closed_nominal_types_unions_traits_and_macros() {
    let res = load_test_app_and_check(
      &[
        "Point",
        "Color",
        "Value",
        "Renderable",
        "Point-Renderable",
        "id-alias",
        "render-point",
        "render-value",
        "twice-inc",
      ],
      &[
        ("Point", "defstruct Point (:x Number) (:y Number) (:impls Renderable)"),
        ("Color", "defenum Color (:red) (:rgb Number Number Number)"),
        ("Value", "defunion Value Number String Point"),
        ("NumAlias", "deftype NumAlias 'Number"),
        ("Renderable", "deftrait Renderable (.render $ Fn Self (-> String))"),
        (
          "Point-Renderable",
          "defimpl Point Renderable\n  .render $ fn (s)\n    hint-fn $ Fn Point (-> String)\n    to-string (:x s)",
        ),
        ("twice-inc", "defmacro twice-inc (x)\n  quasiquote $ + ~x ~x"),
        ("id-alias", "defn id-alias (v)\n  hint-fn $ Fn NumAlias (-> Number)\n  twice-inc v"),
        (
          "render-point",
          "defn render-point (p)\n  hint-fn $ Fn Point (-> String)\n  .render p",
        ),
        (
          "render-value",
          "defn render-value (v)\n  hint-fn $ Fn Value (-> String)\n  match v\n    (Number n) (to-string n)\n    (String s) s\n    (Point p) (.render p)",
        ),
      ],
    );
    assert!(res.is_ok(), "pure Static Core nominal/union/trait/macro program failed: {res:?}");
  }

  #[test]
  fn static_core_rejects_host_boundaries_reflection_and_unproven_dynamic() {
    let cases = [
      (
        "js global and method",
        "bad-js",
        "defn bad-js (x)\n  hint-fn $ Fn String (-> Unit)\n  .!log js/console x",
      ),
      (
        "js-cast",
        "bad-cast",
        "defn bad-cast (x)\n  hint-fn $ Fn String (-> JsObject)\n  js-cast x JsObject",
      ),
      (
        "try-js-cast",
        "bad-try-cast",
        "defn bad-try-cast (x)\n  hint-fn $ Fn String (-> (Option JsObject))\n  try-js-cast x JsObject",
      ),
      (
        "js-ffi feature tag",
        "bad-feature",
        "defn bad-feature (x)\n  hint-fn $ Fn String (-> String) (:features :js-ffi)\n  , x",
      ),
      (
        "to-js-data core boundary helper",
        "bad-to-js",
        "defn bad-to-js (x)\n  hint-fn $ Fn String (-> Dynamic)\n  to-js-data x",
      ),
      (
        "wasi FsPath boundary",
        "bad-wasi",
        "defn bad-wasi ()\n  hint-fn $ Fn (-> String)\n  let ((p $ FsPath :value |foo.txt))\n    match (.read-text p)\n      (:ok s) s\n      (:err e) e",
      ),
      (
        "native FfiResource type",
        "bad-native",
        "defn bad-native (x)\n  hint-fn $ Fn FfiResource (-> FfiResource)\n  , x",
      ),
      (
        "unproven Dynamic schema",
        "bad-dynamic",
        "defn bad-dynamic (x)\n  hint-fn $ Fn Dynamic (-> String)\n  , |nope",
      ),
      (
        "runtime reflection even with (:open :reflect)",
        "bad-reflect",
        "defn bad-reflect (x)\n  hint-fn $ Fn (List Number) (-> Bool) (:open :reflect)\n  list? x",
      ),
      (
        "unsafe-coerce",
        "bad-coerce",
        "defn bad-coerce (x)\n  hint-fn $ Fn Number (-> String)\n  unsafe-coerce x String",
      ),
      (
        "try exception handling",
        "bad-try",
        "defn bad-try ()\n  hint-fn $ Fn (-> Number)\n  try\n    + 1 2\n    fn (_e) 0",
      ),
      (
        "runtime eval",
        "bad-eval",
        "defn bad-eval ()\n  hint-fn $ Fn (-> Number)\n  eval $ quote 1",
      ),
      (
        "bare nil literal",
        "bad-nil-lit",
        "defn bad-nil-lit ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x nil))\n    , &unit",
      ),
      (
        "legacy Nil type annotation",
        "bad-nil-type",
        "defn bad-nil-type (x)\n  hint-fn $ Fn Nil (-> Unit)\n  , &unit",
      ),
      (
        "anonymous untyped enum constructor ::",
        "bad-anon-enum",
        "defn bad-anon-enum ()\n  hint-fn $ Fn (-> Number)\n  let ((e $ :: :ok 1))\n    , 1",
      ),
      (
        "&turn-tag runtime interning",
        "bad-turn-tag",
        "defn bad-turn-tag (s)\n  hint-fn $ Fn String (-> Tag)\n  &turn-tag s",
      ),
      (
        "&try-parse-cirru-edn open parser",
        "bad-parse-cirru-edn",
        "defn bad-parse-cirru-edn ()\n  hint-fn $ Fn (-> String)\n  &try-parse-cirru-edn Result \"|:ok\"\n  , |done",
      ),
      ("unannotated defref", "*bad-unannotated-ref", "defref *bad-unannotated-ref $ {}"),
    ];

    for (label, def, code) in cases {
      let err = match load_test_app_and_check(&[def], &[(def, code)]) {
        Ok(()) => panic!("{label} unexpectedly passed under Static Core"),
        Err(err) => err,
      };
      assert_eq!(
        err.code.as_deref(),
        Some(STATIC_CORE_BOUNDARY_ERROR),
        "{label} returned wrong error code: {err:?}"
      );
    }

    // The nil case keeps a closed signature, so only the literal can fail it.
    let nil_err = load_test_app_and_check(
      &["bad-nil-lit"],
      &[(
        "bad-nil-lit",
        "defn bad-nil-lit ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x nil))\n    , &unit",
      )],
    )
    .expect_err("bare nil literal must fail");
    assert!(
      format!("{nil_err:?}").contains("bare `nil` literal"),
      "expected the literal-specific reason: {nil_err:?}"
    );
    let unit_ok = load_test_app_and_check(
      &["ok-unit-let"],
      &[(
        "ok-unit-let",
        "defn ok-unit-let ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x &unit))\n    , &unit",
      )],
    );
    assert!(unit_ok.is_ok(), "&unit binding must pass Static Core: {unit_ok:?}");
  }

  #[test]
  fn static_core_allows_defunion_match_on_buffer_ref_and_cirru_quote_but_rejects_user_calls() {
    let ok_res = load_test_app_and_check(
      &["BufOrNum", "RefOrNum", "QuoteOrNum", "read-buf", "read-ref", "read-quote"],
      &[
        ("BufOrNum", "defunion BufOrNum Number Buffer"),
        ("RefOrNum", "defunion RefOrNum Number (Ref Number)"),
        ("QuoteOrNum", "defunion QuoteOrNum Number CirruQuote"),
        (
          "read-buf",
          "defn read-buf (v)\n  hint-fn $ Fn BufOrNum (-> Number)\n  match v\n    (Number n) n\n    (Buffer b) 0",
        ),
        (
          "read-ref",
          "defn read-ref (v)\n  hint-fn $ Fn RefOrNum (-> Number)\n  match v\n    (Number n) n\n    (Ref r) @r",
        ),
        (
          "read-quote",
          "defn read-quote (v)\n  hint-fn $ Fn QuoteOrNum (-> Number)\n  match v\n    (Number n) n\n    (CirruQuote _q) 1",
        ),
      ],
    );
    assert!(ok_res.is_ok(), "defunion match on Buffer/Ref/CirruQuote failed: {ok_res:?}");

    for (label, def, code) in [
      (
        "explicit buffer? call",
        "bad-buf-pred",
        "defn bad-buf-pred (x)\n  hint-fn $ Fn Buffer (-> Bool)\n  buffer? x",
      ),
      (
        "explicit qualified ref? call",
        "bad-ref-pred",
        "defn bad-ref-pred (x)\n  hint-fn $ Fn (Ref Number) (-> Bool)\n  calcit.core/ref? x",
      ),
      (
        "explicit cirru-quote? call",
        "bad-quote-pred",
        "defn bad-quote-pred (x)\n  hint-fn $ Fn CirruQuote (-> Bool)\n  cirru-quote? x",
      ),
    ] {
      let err = load_test_app_and_check(&[def], &[(def, code)]).expect_err(label);
      assert_eq!(err.code.as_deref(), Some(STATIC_CORE_BOUNDARY_ERROR), "{label}: {err:?}");
    }
  }

  #[test]
  fn static_core_rejects_nested_hint_fn_calcit_fn_contracts_unix_time_qualified_procs_and_js_imports() {
    let nested_ok = load_test_app_and_check(
      &["nested-good"],
      &[(
        "nested-good",
        "defn nested-good ()\n  hint-fn $ Fn (-> Number)\n  let ((f $ fn (x)\n      hint-fn $ Fn Number (-> Number)\n      + x 1))\n    f 2",
      )],
    );
    assert!(nested_ok.is_ok(), "valid closed nested fn failed: {nested_ok:?}");

    let bad_cases = [
      (
        "nested fn hint-fn with Dynamic",
        "ns app.static_core_test",
        "bad-nested-dyn",
        "defn bad-nested-dyn ()\n  hint-fn $ Fn (-> Unit)\n  let ((f $ fn (x)\n      hint-fn $ Fn Dynamic (-> String)\n      , |ok))\n    , &unit",
      ),
      (
        "nested fn hint-fn with :features :js-ffi",
        "ns app.static_core_test",
        "bad-nested-js-ffi",
        "defn bad-nested-js-ffi ()\n  hint-fn $ Fn (-> Unit)\n  let ((f $ fn (x)\n      hint-fn $ Fn String (-> String) (:features :js-ffi)\n      , x))\n    , &unit",
      ),
      (
        "unix-time-ms proc",
        "ns app.static_core_test",
        "bad-unix-time",
        "defn bad-unix-time ()\n  hint-fn $ Fn (-> Number)\n  unix-time-ms",
      ),
      (
        "qualified calcit.core/list? proc",
        "ns app.static_core_test",
        "bad-qualified-listq",
        "defn bad-qualified-listq (xs)\n  hint-fn $ Fn (List Number) (-> Bool)\n  calcit.core/list? xs",
      ),
      (
        "aliased calcit.core :as c list? proc",
        "ns app.static_core_test\n  :require\n    calcit.core :as c",
        "bad-aliased-listq",
        "defn bad-aliased-listq (xs)\n  hint-fn $ Fn (List Number) (-> Bool)\n  c/list? xs",
      ),
      (
        "plain JS module import call (|fs :as fs)",
        "ns app.static_core_test\n  :require\n    |fs :as fs",
        "bad-js-module-as",
        "defn bad-js-module-as (p)\n  hint-fn $ Fn String (-> Bool)\n  fs/existsSync p",
      ),
      (
        "plain JS module import call (|node:fs :as fs)",
        "ns app.static_core_test\n  :require\n    |node:fs :as fs",
        "bad-js-module-node-as",
        "defn bad-js-module-node-as (p)\n  hint-fn $ Fn String (-> Bool)\n  fs/existsSync p",
      ),
      (
        "plain JS module import call (\"\\\"fs\" :as fs)",
        "ns app.static_core_test\n  :require\n    \"\\\"fs\" :as fs",
        "bad-js-module-quoted",
        "defn bad-js-module-quoted (p)\n  hint-fn $ Fn String (-> Bool)\n  fs/existsSync p",
      ),
      (
        "plain JS module refer import (|fs :refer (existsSync))",
        "ns app.static_core_test\n  :require\n    |fs :refer $ existsSync",
        "bad-js-module-refer",
        "defn bad-js-module-refer (p)\n  hint-fn $ Fn String (-> Bool)\n  existsSync p",
      ),
      (
        "plain JS module default import (|fs :default fs)",
        "ns app.static_core_test\n  :require\n    |fs :default fs",
        "bad-js-module-default",
        "defn bad-js-module-default (p)\n  hint-fn $ Fn String (-> Bool)\n  fs p",
      ),
    ];

    for (label, ns_decl, def, code) in bad_cases {
      let err = load_test_app_with_ns_and_check(ns_decl, &[def], &[(def, code)]).expect_err(label);
      assert_eq!(err.code.as_deref(), Some(STATIC_CORE_BOUNDARY_ERROR), "{label}: {err:?}");
    }
  }

  #[test]
  fn static_core_checks_structural_open_families_and_calcit_fn_types() {
    let fresh_dyn_fn = Arc::new(CalcitTypeAnnotation::DynFn);
    assert_eq!(fresh_dyn_fn.open_family_name(), None);
    assert!(
      find_non_static_core_type_reason(&fresh_dyn_fn, &mut HashSet::new()).is_some(),
      "structural DynFn must be rejected"
    );

    let fresh_anon_enum = Arc::new(CalcitTypeAnnotation::AnonymousEnum);
    assert_eq!(fresh_anon_enum.open_family_name(), None);
    assert!(
      find_non_static_core_type_reason(&fresh_anon_enum, &mut HashSet::new()).is_some(),
      "structural AnonymousEnum must be rejected"
    );

    let fresh_any_struct = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct"))));
    assert_eq!(fresh_any_struct.open_family_name(), None);
    assert!(
      find_non_static_core_type_reason(&fresh_any_struct, &mut HashSet::new()).is_some(),
      "structural Custom(:struct) must be rejected"
    );

    let base_fn = CalcitFn {
      name: Arc::from("inner"),
      def_ns: Arc::from("app.test"),
      def_ref: None,
      usage: Default::default(),
      scope: Arc::new(crate::calcit::CalcitScope::default()),
      args: Arc::new(crate::calcit::CalcitFnArgs::Args(vec![])),
      call_shape: crate::calcit::CalcitFnCallShape::fixed(0),
      body: vec![Calcit::Unit],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      arg_types: vec![],
      rest_type: None,
    };

    let mut bad_arg_fn = base_fn.clone();
    bad_arg_fn.arg_types = vec![fresh_dyn_fn];
    assert!(find_non_static_core_fn_reason(&bad_arg_fn, "app.test", "outer", None).is_some());

    let mut bad_rest_fn = base_fn.clone();
    bad_rest_fn.rest_type = Some(Arc::new(CalcitTypeAnnotation::Dynamic));
    assert!(find_non_static_core_fn_reason(&bad_rest_fn, "app.test", "outer", None).is_some());

    let mut bad_ret_fn = base_fn;
    bad_ret_fn.return_type = fresh_any_struct;
    assert!(find_non_static_core_fn_reason(&bad_ret_fn, "app.test", "outer", None).is_some());
  }

  #[test]
  fn static_core_mode_guard_restores_mode_only_when_last_guard_drops() {
    let _program_guard = program::lock_program_test_state();
    assert!(!static_core_mode());
    let g1 = StaticCoreModeGuard::enabled();
    assert!(static_core_mode());
    let g2 = StaticCoreModeGuard::enabled();
    assert!(static_core_mode());
    drop(g1);
    assert!(static_core_mode(), "mode must remain enabled while g2 is still live");
    drop(g2);
    assert!(!static_core_mode(), "mode must be restored once last guard drops");
  }

  #[test]
  fn classifies_wasi_native_trait_methods_and_shadowed_bindings_accurately() {
    let app_ns = "app.static_core_layers";
    let snap = build_test_snapshot(
      app_ns,
      &[
        (
          "use-fspath",
          "defn use-fspath ()\n  hint-fn $ Fn (-> String)\n  let ((p $ FsPath :value |a.txt))\n    , |a.txt",
        ),
        (
          "use-fspath-ctor",
          "defn use-fspath-ctor ()\n  hint-fn $ Fn (-> String)\n  .to-string (fs:path |a.txt)",
        ),
        (
          "use-fspath-fn",
          "defn use-fspath-fn (p)\n  hint-fn $ Fn String (-> String)\n  fs-path:to-string (calcit.core/fs:path p)",
        ),
        ("use-stdin", "defn use-stdin ()\n  hint-fn $ Fn (-> Dynamic)\n  read-stdin-text"),
        (
          "use-args",
          "defn use-args ()\n  hint-fn $ Fn (-> (List String))\n  calcit.core/get-args",
        ),
        (
          "use-env",
          "defn use-env (k)\n  hint-fn $ Fn String (-> (Option String))\n  get-env k",
        ),
        ("use-wait", "defn use-wait ()\n  hint-fn $ Fn (-> Unit)\n  wait-ms 10"),
        ("use-rand", "defn use-rand ()\n  hint-fn $ Fn (-> Dynamic)\n  secure-random-bytes 4"),
        ("use-mono", "defn use-mono ()\n  hint-fn $ Fn (-> Number)\n  &monotonic-time-ms"),
        (
          "use-ffi-task",
          "defn use-ffi-task (t)\n  hint-fn $ Fn String (-> Unit)\n  ffi-task:cancel t",
        ),
        (
          "use-ffi-resp",
          "defn use-ffi-resp (r)\n  hint-fn $ Fn String (-> Unit)\n  calcit.core/ffi-response:resolve r |ok",
        ),
        (
          "shadowed-exists",
          "defn shadowed-exists (exists?)\n  hint-fn $ Fn Bool (-> Bool)\n  , exists?",
        ),
        (
          "local-let-exists",
          "defn local-let-exists ()\n  hint-fn $ Fn Bool\n  let ((exists? true))\n    , exists?",
        ),
        (
          "real-js-exists",
          "defn real-js-exists ()\n  hint-fn $ Fn (-> Bool)\n  exists? js/window",
        ),
        ("JsTrait", "deftrait JsTrait (.log $ Fn Self JsObject (-> Unit))"),
      ],
    );
    let file = snap.files.get(app_ns).expect("app file");
    for name in [
      "use-fspath",
      "use-fspath-ctor",
      "use-fspath-fn",
      "use-stdin",
      "use-args",
      "use-env",
      "use-wait",
      "use-rand",
      "use-mono",
    ] {
      assert_eq!(
        classify_code_entry(app_ns, name, file.defs.get(name).unwrap()),
        ApiLayer::WasiHostBoundary,
        "{name} should classify as wasi-host-boundary"
      );
    }
    for name in ["use-ffi-task", "use-ffi-resp"] {
      assert_eq!(
        classify_code_entry(app_ns, name, file.defs.get(name).unwrap()),
        ApiLayer::NativeFfiBoundary,
        "{name} should classify as native-ffi-boundary"
      );
    }
    assert_eq!(
      classify_code_entry(app_ns, "shadowed-exists", file.defs.get("shadowed-exists").unwrap()),
      ApiLayer::StaticCore
    );
    assert_eq!(
      classify_code_entry(app_ns, "local-let-exists", file.defs.get("local-let-exists").unwrap()),
      ApiLayer::StaticCore
    );
    assert_eq!(
      classify_code_entry(app_ns, "real-js-exists", file.defs.get("real-js-exists").unwrap()),
      ApiLayer::JsFfiBoundary
    );
    assert_eq!(
      classify_code_entry(app_ns, "JsTrait", file.defs.get("JsTrait").unwrap()),
      ApiLayer::JsFfiBoundary
    );

    for core_name in ["read-file", "&read-file", "write-file", "read-dir", "&read-dir", "try-read-dir"] {
      assert_eq!(
        core_builtin_layer(core_name),
        Some(ApiLayer::WasiHostBoundary),
        "{core_name} should be wasi-host-boundary"
      );
    }

    let js_trait = Arc::new(crate::calcit::CalcitTrait {
      runtime_id: None,
      name: cirru_edn::EdnTag::from("HostTrait"),
      definition_ref: Some(Arc::from("app.test/HostTrait")),
      methods: Arc::new(vec![cirru_edn::EdnTag::from("send")]),
      method_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Fn(Arc::new(
        crate::calcit::CalcitFnTypeAnnotation {
          open_reason: Default::default(),
          cases: Default::default(),
          guard: None,
          runtime_arity: None,
          generics: Arc::new(vec![]),
          where_bounds: Arc::new(vec![]),
          arg_types: vec![Arc::new(CalcitTypeAnnotation::JsObject)],
          return_type: Arc::new(CalcitTypeAnnotation::Unit),
          fn_kind: crate::calcit::SchemaKind::Fn,
          rest_type: None,
          features: Arc::new(HashSet::new()),
        },
      )))]),
      member_kinds: Arc::new(vec![crate::calcit::CalcitTraitMemberKind::Method]),
      requires: Arc::new(vec![]),
      defaults: Arc::new(vec![None]),
    });
    assert_eq!(
      classify_schema_boundary(&CalcitTypeAnnotation::Trait(js_trait.clone()), &mut HashSet::new(), true),
      Some(ApiLayer::JsFfiBoundary)
    );
    assert_eq!(
      classify_schema_boundary(&CalcitTypeAnnotation::DynTrait(js_trait), &mut HashSet::new(), true),
      Some(ApiLayer::JsFfiBoundary)
    );
  }

  #[test]
  fn dynamic_boundary_policy_isolates_weak_types_to_ffi_and_open_boundaries() {
    let _program_guard = program::lock_program_test_state();
    let app_ns = "app.dynamic_policy_test";
    let mut snap = build_test_snapshot(
      app_ns,
      &[
        ("BadRec", "defstruct BadRec (:x Dynamic)"),
        ("*unannotated", "defref *unannotated $ {}"),
        ("*cache", "defref *cache $ {}"),
        ("bad-fn", "defn bad-fn (x)\n  , |dyn"),
        ("open-fn", "defn open-fn (x)\n  , |ok"),
        ("ffi-fn", "defn ffi-fn (x)\n  , x"),
        ("closed-any", "defn closed-any (x)\n  any:box x"),
        ("bad-coerce", "defn bad-coerce (x)\n  unsafe-coerce x String"),
        (
          "bad-nested-sig",
          "defn bad-nested-sig ()\n  let\n      f $ fn (x)\n        hint-fn $ Fn Dynamic (-> String)\n        , |ok\n    , |done",
        ),
        (
          "open-nested-sig",
          "defn open-nested-sig ()\n  let\n      f $ fn (x)\n        hint-fn $ Fn Dynamic (-> String) (:open :decode)\n        , |ok\n    , |done",
        ),
        ("bad-callback-dyn", "defn bad-callback-dyn (cb x)\n  , |ok"),
        ("ok-callback", "defn ok-callback (cb x)\n  , |ok"),
        ("BoxA", "defstruct BoxA (:x Number) (:impls Renderable)"),
        ("BoxB", "defstruct BoxB (:x Number) (:impls Renderable)"),
        ("Renderable", "deftrait Renderable (.render $ Fn Self (-> String))"),
        ("OkAlias", "deftype OkAlias $ Tuple Number Number Number"),
        ("OkGenericAlias", "deftype OkGenericAlias (:generics T) $ List T"),
        ("BadAlias", "deftype BadAlias $ List Dynamic"),
        (
          "BoxA-Renderable",
          "defimpl BoxA Renderable\n  .render $ fn (s)\n    hint-fn $ Fn BoxA (-> String)\n    unsafe-coerce (:x s) String",
        ),
        (
          "BoxB-Renderable",
          "defimpl BoxB Renderable\n  .render $ fn (s)\n    hint-fn $ Fn BoxB (-> String)\n    to-string (:x s)",
        ),
      ],
    );
    let defs = &mut snap.files.get_mut(app_ns).expect("app file").defs;
    let parse_schema = |src: &str| {
      let parsed = cirru_parser::parse(src).expect("schema parses").pop().expect("form");
      snapshot::parse_schema_annotation_for_write(&parsed).expect("valid schema")
    };
    defs.get_mut("*cache").unwrap().schema = parse_schema("Ref Dynamic (:open :cache)");
    defs.get_mut("bad-fn").unwrap().schema = parse_schema("Fn Dynamic (-> String)");
    defs.get_mut("open-fn").unwrap().schema = parse_schema("Fn Dynamic (-> String) (:open :decode)");
    defs.get_mut("ffi-fn").unwrap().schema = parse_schema("Fn JsObject (-> Dynamic) (:features :js-ffi)");
    defs.get_mut("closed-any").unwrap().schema = parse_schema("Fn Number (-> Any)");
    defs.get_mut("bad-coerce").unwrap().schema = parse_schema("Fn Number (-> String)");
    defs.get_mut("bad-nested-sig").unwrap().schema = parse_schema("Fn (-> String)");
    defs.get_mut("open-nested-sig").unwrap().schema = parse_schema("Fn (-> String)");
    defs.get_mut("bad-callback-dyn").unwrap().schema =
      parse_schema("Fn (Fn JsObject (-> Unit) (:features :js-ffi)) Dynamic (-> String)");
    defs.get_mut("ok-callback").unwrap().schema = parse_schema("Fn (Fn JsObject (-> Unit) (:features :js-ffi)) Number (-> String)");

    {
      let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
      *prgm = program::extract_program_data(&snap).expect("extract program data");
    }
    program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

    let run_checks = |policy_map: HashMap<String, FeaturePolicy>| -> HashMap<&'static str, Vec<LocatedWarning>> {
      program::configure_entry_feature_policy(&policy_map);
      program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");
      let warnings = RefCell::new(vec![]);
      let call_stack = CallStackList::default();
      let mut out = HashMap::new();
      for name in [
        "BadRec",
        "*unannotated",
        "*cache",
        "bad-fn",
        "open-fn",
        "ffi-fn",
        "closed-any",
        "bad-coerce",
        "bad-nested-sig",
        "open-nested-sig",
        "bad-callback-dyn",
        "ok-callback",
        "BoxA",
        "BoxB",
        "Renderable",
        "OkAlias",
        "OkGenericAlias",
        "BadAlias",
        "BoxA-Renderable",
        "BoxB-Renderable",
      ] {
        let source = program::lookup_def_code(app_ns, name).expect("program def source");
        let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, name, &warnings, &call_stack);
        let direct_resolved = program::lookup_compiled_def(app_ns, name)
          .map(|compiled| compiled.preprocessed_code)
          .unwrap_or_else(|| source.clone());
        out.insert(name, check_dynamic_boundary_policy(app_ns, name, &source, &direct_resolved));
      }
      out
    };

    let allow_res = run_checks(HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Allow)]));
    for (name, list) in &allow_res {
      assert!(list.is_empty(), "explicit allow should emit nothing for {name}: {list:?}");
    }

    let warn_res = run_checks(HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Warn)]));
    for bad in [
      "BadRec",
      "*unannotated",
      "bad-fn",
      "bad-coerce",
      "bad-nested-sig",
      "bad-callback-dyn",
      "BoxA-Renderable",
      "BadAlias",
    ] {
      assert_eq!(warn_res[bad].len(), 1, "{bad} should warn once under :warn");
      assert_eq!(warn_res[bad][0].code(), Some(DYNAMIC_BOUNDARY_WARNING));
    }
    for ok in [
      "*cache",
      "open-fn",
      "ffi-fn",
      "closed-any",
      "open-nested-sig",
      "ok-callback",
      "BoxB-Renderable",
      "OkAlias",
      "OkGenericAlias",
    ] {
      assert!(warn_res[ok].is_empty(), "{ok} should pass cleanly under :warn: {:?}", warn_res[ok]);
    }

    struct StrictGuard(bool);
    impl Drop for StrictGuard {
      fn drop(&mut self) {
        runner::preprocess::set_strict_types(self.0);
      }
    }
    let _strict_guard = StrictGuard(runner::preprocess::is_strict_types_enabled());
    runner::preprocess::set_strict_types(true);

    for (label, policy) in [
      ("default omitted policy", HashMap::new()),
      (
        "explicit :error",
        HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Error)]),
      ),
    ] {
      let err_res = run_checks(policy);
      for bad in [
        "BadRec",
        "*unannotated",
        "bad-fn",
        "bad-coerce",
        "bad-nested-sig",
        "bad-callback-dyn",
        "BoxA-Renderable",
        "BadAlias",
      ] {
        assert_eq!(err_res[bad].len(), 1, "{bad} should error once under {label}");
        assert_eq!(err_res[bad][0].code(), Some(DYNAMIC_BOUNDARY_ERROR));
      }
      for ok in [
        "*cache",
        "open-fn",
        "ffi-fn",
        "closed-any",
        "open-nested-sig",
        "ok-callback",
        "BoxB-Renderable",
        "OkAlias",
        "OkGenericAlias",
      ] {
        assert!(err_res[ok].is_empty(), "{ok} should pass cleanly under {label}: {:?}", err_res[ok]);
      }
    }

    // A definition compiled under `:allow` is reused under `:error` and must still report.
    program::configure_entry_feature_policy(&HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Allow)]));
    program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");
    let warnings = RefCell::new(vec![]);
    let call_stack = CallStackList::default();
    runner::preprocess::ensure_ns_def_compiled(app_ns, "bad-fn", &warnings, &call_stack).expect("compile under allow");
    let _ = runner::preprocess::take_advisories();
    program::configure_entry_feature_policy(&HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Error)]));
    runner::preprocess::ensure_ns_def_compiled(app_ns, "bad-fn", &warnings, &call_stack).expect("reuse under error");
    let reused = runner::preprocess::take_advisories();
    assert!(
      reused.iter().any(|advisory| advisory.code() == Some(DYNAMIC_BOUNDARY_ERROR)),
      "reused definition must report the active :dynamic policy: {reused:?}"
    );

    program::configure_entry_feature_policy(&HashMap::new());
  }

  #[test]
  fn static_core_rejects_legacy_js_aliases_watches_and_dynamic_constructors_with_migration_hints() {
    let app_ns = "app.static_core_legacy_classify";
    let snap = build_test_snapshot(
      app_ns,
      &[
        ("make-js-obj", "defn make-js-obj ()\n  js-object (:a 1)"),
        ("legacy-struct", "defn legacy-struct (p)\n  %{} p (:x 1)"),
      ],
    );
    let file = snap.files.get(app_ns).expect("app file");
    assert_eq!(
      classify_code_entry(app_ns, "make-js-obj", file.defs.get("make-js-obj").unwrap()),
      ApiLayer::JsFfiBoundary,
      "caller of calcit.core/js-object must classify as js-ffi-boundary"
    );
    assert_eq!(
      classify_code_entry(app_ns, "legacy-struct", file.defs.get("legacy-struct").unwrap()),
      ApiLayer::DynamicBoundary,
      "caller of calcit.core/%{{}} must classify as dynamic-boundary"
    );
    assert_eq!(core_builtin_layer("js-object"), Some(ApiLayer::JsFfiBoundary));
    assert_eq!(core_builtin_layer("%{}"), Some(ApiLayer::DynamicBoundary));

    let legacy_cases: &[(&str, &str, &str, &str, &str)] = &[
      (
        "bare js-get",
        "ns app.static_core_test",
        "bad-js-get",
        "defn bad-js-get (x)\n  hint-fn $ Fn String (-> String)\n  js-get x :k\n  , x",
        "calcit.js/js-get",
      ),
      (
        "bare js-set",
        "ns app.static_core_test",
        "bad-js-set",
        "defn bad-js-set (x)\n  hint-fn $ Fn String (-> Unit)\n  js-set x :k 1\n  , &unit",
        "calcit.js/js-set",
      ),
      (
        "bare js-delete",
        "ns app.static_core_test",
        "bad-js-delete",
        "defn bad-js-delete (x)\n  hint-fn $ Fn String (-> Bool)\n  js-delete x :k",
        "calcit.js/js-delete",
      ),
      (
        "bare js-array",
        "ns app.static_core_test",
        "bad-js-array",
        "defn bad-js-array ()\n  hint-fn $ Fn (-> Unit)\n  js-array 1 2\n  , &unit",
        "calcit.js/js-array",
      ),
      (
        "bare js-object macro",
        "ns app.static_core_test",
        "bad-js-object",
        "defn bad-js-object ()\n  hint-fn $ Fn (-> Unit)\n  js-object (:a 1)\n  , &unit",
        "external-object",
      ),
      (
        "bare &js-object",
        "ns app.static_core_test",
        "bad-raw-js-object",
        "defn bad-raw-js-object ()\n  hint-fn $ Fn (-> Unit)\n  &js-object :a 1\n  , &unit",
        "calcit.js/&js-object",
      ),
      (
        "bare js-await",
        "ns app.static_core_test",
        "bad-js-await",
        "defn bad-js-await (x)\n  hint-fn $ Fn String (-> Unit)\n  js-await x\n  , &unit",
        "calcit.js/js-await",
      ),
      (
        "bare js-for-await",
        "ns app.static_core_test",
        "bad-js-for-await",
        "defn bad-js-for-await (x)\n  hint-fn $ Fn String (-> Unit)\n  js-for-await x\n  , &unit",
        "calcit.js/js-for-await",
      ),
      (
        "bare to-js-data",
        "ns app.static_core_test",
        "bad-to-js-data",
        "defn bad-to-js-data (x)\n  hint-fn $ Fn String (-> Unit)\n  to-js-data x\n  , &unit",
        "calcit.js/to-js-data",
      ),
      (
        "bare to-calcit-data",
        "ns app.static_core_test",
        "bad-to-calcit-data",
        "defn bad-to-calcit-data (x)\n  hint-fn $ Fn String (-> Unit)\n  to-calcit-data x\n  , &unit",
        "calcit.js/to-calcit-data",
      ),
      (
        "qualified calcit.core/js-get",
        "ns app.static_core_test",
        "bad-core-js-get",
        "defn bad-core-js-get (x)\n  hint-fn $ Fn String (-> Unit)\n  calcit.core/js-get x :k\n  , &unit",
        "calcit.js/js-get",
      ),
      (
        "aliased calcit.core :as c to-js-data",
        "ns app.static_core_test\n  :require\n    calcit.core :as c",
        "bad-aliased-to-js",
        "defn bad-aliased-to-js (x)\n  hint-fn $ Fn String (-> Unit)\n  c/to-js-data x\n  , &unit",
        "calcit.js/to-js-data",
      ),
      (
        "qualified calcit.js/js-array",
        "ns app.static_core_test",
        "bad-calcit-js-array",
        "defn bad-calcit-js-array ()\n  hint-fn $ Fn (-> Unit)\n  calcit.js/js-array 1 2\n  , &unit",
        "calcit.js/js-array",
      ),
      (
        "add-watch!",
        "ns app.static_core_test",
        "bad-add-watch",
        "defn bad-add-watch (r)\n  hint-fn $ Fn (Ref Number) (-> Unit) (:features :state)\n  add-watch! r :tick $ fn (curr prev)\n    hint-fn $ Fn Number Number (-> Unit)\n    , &unit",
        "updater",
      ),
      (
        "remove-watch!",
        "ns app.static_core_test",
        "bad-remove-watch",
        "defn bad-remove-watch (r)\n  hint-fn $ Fn (Ref Number) (-> Unit) (:features :state)\n  remove-watch! r :tick",
        "updater",
      ),
      (
        "try",
        "ns app.static_core_test",
        "bad-try-form",
        "defn bad-try-form ()\n  hint-fn $ Fn (-> Number)\n  try\n    + 1 2\n    fn (_e) 0",
        "Result<T, E>",
      ),
      (
        "anonymous loose struct ?{}",
        "ns app.static_core_test",
        "bad-loose-struct",
        "defn bad-loose-struct ()\n  hint-fn $ Fn (-> Unit)\n  let ((_s $ ?{} :x 1))\n    , &unit",
        "defstruct",
      ),
      (
        "legacy %{} _ macro",
        "ns app.static_core_test",
        "bad-legacy-struct-macro",
        "defn bad-legacy-struct-macro ()\n  hint-fn $ Fn (-> Unit)\n  let ((_s $ %{} _ (:x 1)))\n    , &unit",
        "defstruct",
      ),
      (
        "dynamic &%{} without static StructDef",
        "ns app.static_core_test",
        "bad-dyn-native-struct",
        "defn bad-dyn-native-struct (proto)\n  hint-fn $ Fn StructDef (-> Unit)\n  let ((_s $ &%{} proto :x 1))\n    , &unit",
        "direct nominal constructor",
      ),
      (
        "anonymous enum ::",
        "ns app.static_core_test",
        "bad-anon-enum-hint",
        "defn bad-anon-enum-hint ()\n  hint-fn $ Fn (-> Unit)\n  let ((_e $ :: :ok 1))\n    , &unit",
        "defenum",
      ),
    ];

    for &(label, ns_decl, def, code, expected_hint) in legacy_cases {
      let err = load_test_app_with_ns_and_check(ns_decl, &[def], &[(def, code)]).expect_err(label);
      assert_eq!(err.code.as_deref(), Some(STATIC_CORE_BOUNDARY_ERROR), "{label}: {err:?}");
      assert!(
        err.msg.contains(expected_hint),
        "{label} expected migration hint `{expected_hint}` in message: {}",
        err.msg
      );
    }
  }

  #[test]
  fn dynamic_boundary_policy_flags_unisolated_anonymous_enum_and_loose_struct() {
    let _program_guard = program::lock_program_test_state();
    let app_ns = "app.dynamic_policy_anon_test";
    let mut snap = build_test_snapshot(
      app_ns,
      &[
        ("Point", "defstruct Point (:x Number)"),
        ("Status", "defenum Status (:ok Number)"),
        ("bad-anon-enum", "defn bad-anon-enum ()\n  let ((_e $ :: :ok 1))\n    , &unit"),
        (
          "bad-loose-struct",
          "defn bad-loose-struct ()\n  let ((_s $ %{} _ (:x 1)))\n    , &unit",
        ),
        ("open-anon-enum", "defn open-anon-enum ()\n  let ((_e $ :: :ok 1))\n    , &unit"),
        (
          "open-loose-struct",
          "defn open-loose-struct ()\n  let ((_s $ ?{} :x 1))\n    , &unit",
        ),
        (
          "ok-nominal",
          "defn ok-nominal ()\n  let ((_p $ Point :x 1) (_s $ Status :ok 1))\n    , &unit",
        ),
      ],
    );
    let defs = &mut snap.files.get_mut(app_ns).expect("app file").defs;
    let parse_schema = |src: &str| {
      let parsed = cirru_parser::parse(src).expect("schema parses").pop().expect("form");
      snapshot::parse_schema_annotation_for_write(&parsed).expect("valid schema")
    };
    defs.get_mut("bad-anon-enum").unwrap().schema = parse_schema("Fn (-> Unit)");
    defs.get_mut("bad-loose-struct").unwrap().schema = parse_schema("Fn (-> Unit)");
    defs.get_mut("open-anon-enum").unwrap().schema = parse_schema("Fn (-> Unit) (:open :reflect)");
    defs.get_mut("open-loose-struct").unwrap().schema = parse_schema("Fn (-> Unit) (:open :reflect)");
    defs.get_mut("ok-nominal").unwrap().schema = parse_schema("Fn (-> Unit)");

    {
      let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
      *prgm = program::extract_program_data(&snap).expect("extract program data");
    }
    program::configure_entry_feature_policy(&HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Error)]));
    program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

    let warnings = RefCell::new(vec![]);
    let call_stack = CallStackList::default();
    for (name, expected_hint) in [("bad-anon-enum", "defenum"), ("bad-loose-struct", "defstruct")] {
      let source = program::lookup_def_code(app_ns, name).expect("program def source");
      let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, name, &warnings, &call_stack);
      let resolved = program::lookup_compiled_def(app_ns, name)
        .map(|compiled| compiled.preprocessed_code)
        .unwrap_or_else(|| source.clone());
      let advisories = check_dynamic_boundary_policy(app_ns, name, &source, &resolved);
      assert_eq!(advisories.len(), 1, "{name} should report 1 error under :dynamic :error");
      assert_eq!(advisories[0].code(), Some(DYNAMIC_BOUNDARY_ERROR));
      assert!(
        advisories[0].message().contains(expected_hint),
        "{name} expected `{expected_hint}` in {}",
        advisories[0].message()
      );
    }

    for ok_name in ["open-anon-enum", "open-loose-struct", "ok-nominal"] {
      let source = program::lookup_def_code(app_ns, ok_name).expect("program def source");
      let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, ok_name, &warnings, &call_stack);
      let resolved = program::lookup_compiled_def(app_ns, ok_name)
        .map(|compiled| compiled.preprocessed_code)
        .unwrap_or_else(|| source.clone());
      let advisories = check_dynamic_boundary_policy(app_ns, ok_name, &source, &resolved);
      assert!(
        advisories.is_empty(),
        "{ok_name} should pass cleanly under :dynamic :error: {advisories:?}"
      );
    }

    program::configure_entry_feature_policy(&HashMap::new());
  }

  #[test]
  fn dynamic_boundary_policy_flags_unisolated_open_calls_and_unhinted_local_lambdas() {
    let _program_guard = program::lock_program_test_state();
    let app_ns = "app.dynamic_policy_expr_test";
    let mut snap = build_test_snapshot(
      app_ns,
      &[
        ("open-helper", "defn open-helper (s)\n  &try-parse-cirru-edn Result s"),
        (
          "bad-json-parse",
          "defn bad-json-parse (s)\n  let ((_v $ &try-parse-json Result s))\n    , 0",
        ),
        (
          "bad-edn-parse",
          "defn bad-edn-parse (s)\n  match (&try-parse-cirru-edn Result s)\n    (:ok _v) 1\n    (:err _e) 0",
        ),
        ("bad-open-callee", "defn bad-open-callee (s)\n  let ((_v $ open-helper s))\n    , 0"),
        (
          "bad-unhinted-lambda",
          "defn bad-unhinted-lambda ()\n  let\n      f $ fn (x) (str x)\n    + (count (f 41)) (count (f |ok))",
        ),
        (
          "open-json-parse",
          "defn open-json-parse (s)\n  let ((_v $ &try-parse-json Result s))\n    , 0",
        ),
        (
          "ok-closed-exprs",
          "defn ok-closed-exprs (s)\n  let\n      *acc $ ref 0\n      empty $ assert-type ([]) (List String)\n      bump $ fn (n)\n        hint-fn $ Fn Number (-> Number)\n        + n 1\n      mapped $ map ([] 1 2) $ fn (item) (+ item 10)\n      _ $ swap! *acc $ fn (cur) (+ cur (count mapped))\n    match (json:parse s)\n      (:ok _v) (+ (count empty) (bump (deref *acc)))\n      (:err _e) 0",
        ),
      ],
    );
    let defs = &mut snap.files.get_mut(app_ns).expect("app file").defs;
    let parse_schema = |src: &str| {
      let parsed = cirru_parser::parse(src).expect("schema parses").pop().expect("form");
      snapshot::parse_schema_annotation_for_write(&parsed).expect("valid schema")
    };
    defs.get_mut("open-helper").unwrap().schema = parse_schema("Fn String (-> Dynamic) (:open :decode)");
    defs.get_mut("bad-json-parse").unwrap().schema = parse_schema("Fn String (-> Number)");
    defs.get_mut("bad-edn-parse").unwrap().schema = parse_schema("Fn String (-> Number)");
    defs.get_mut("bad-open-callee").unwrap().schema = parse_schema("Fn String (-> Number)");
    defs.get_mut("bad-unhinted-lambda").unwrap().schema = parse_schema("Fn (-> Number)");
    defs.get_mut("open-json-parse").unwrap().schema = parse_schema("Fn String (-> Number) (:open :decode)");
    defs.get_mut("ok-closed-exprs").unwrap().schema = parse_schema("Fn String (-> Number)");

    {
      let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
      *prgm = program::extract_program_data(&snap).expect("extract program data");
    }

    for (policy, expected_code) in [
      (FeaturePolicy::Warn, DYNAMIC_BOUNDARY_WARNING),
      (FeaturePolicy::Error, DYNAMIC_BOUNDARY_ERROR),
    ] {
      program::configure_entry_feature_policy(&HashMap::from([(DYNAMIC_POLICY.to_owned(), policy)]));
      program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

      let warnings = RefCell::new(vec![]);
      let call_stack = CallStackList::default();
      for (name, expected_hint) in [
        ("bad-json-parse", "json:parse"),
        ("bad-edn-parse", "edn:parse"),
        ("bad-open-callee", "open-helper"),
        ("bad-unhinted-lambda", "hint-fn"),
      ] {
        let source = program::lookup_def_code(app_ns, name).expect("program def source");
        let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, name, &warnings, &call_stack);
        let resolved = program::lookup_compiled_def(app_ns, name)
          .map(|compiled| compiled.preprocessed_code)
          .unwrap_or_else(|| source.clone());
        let advisories = check_dynamic_boundary_policy(app_ns, name, &source, &resolved);
        assert_eq!(
          advisories.len(),
          1,
          "{name} should report 1 advisory under {policy:?}: {advisories:?}"
        );
        assert_eq!(advisories[0].code(), Some(expected_code));
        assert!(
          advisories[0].message().contains(expected_hint),
          "{name} expected `{expected_hint}` in {}",
          advisories[0].message()
        );
      }

      for ok_name in ["open-helper", "open-json-parse", "ok-closed-exprs"] {
        let source = program::lookup_def_code(app_ns, ok_name).expect("program def source");
        let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, ok_name, &warnings, &call_stack);
        let resolved = program::lookup_compiled_def(app_ns, ok_name)
          .map(|compiled| compiled.preprocessed_code)
          .unwrap_or_else(|| source.clone());
        let advisories = check_dynamic_boundary_policy(app_ns, ok_name, &source, &resolved);
        assert!(
          advisories.is_empty(),
          "{ok_name} should pass cleanly under {policy:?}: {advisories:?}"
        );
      }
    }

    program::configure_entry_feature_policy(&HashMap::new());
  }

  #[test]
  fn async_marker_hint_on_closed_fn_passes_under_error_policy_while_dynamic_hint_fails() {
    let _program_guard = program::lock_program_test_state();
    let app_ns = "tests.static-core-async-marker";
    let mut snap = build_test_snapshot(
      app_ns,
      &[
        ("ok-async", "fn () (hint-fn Async) 7"),
        ("bad-dynamic-hint", "fn () (hint-fn $ Fn (-> Dynamic)) 7"),
        ("bad-async-unhinted", "fn () (fn (x) (hint-fn Async) x)"),
      ],
    );
    let parse_schema = |schema_src: &str| {
      let parsed = cirru_parser::parse(schema_src).expect("schema parses").pop().expect("form");
      snapshot::parse_schema_annotation_for_write(&parsed).expect("valid schema")
    };
    let defs = &mut snap.files.get_mut(app_ns).expect("ns").defs;
    defs.get_mut("ok-async").unwrap().schema = parse_schema("Fn (-> Number)");
    defs.get_mut("bad-dynamic-hint").unwrap().schema = parse_schema("Fn (-> Number)");
    defs.get_mut("bad-async-unhinted").unwrap().schema = parse_schema("Fn (-> $ Fn Dynamic (-> Dynamic))");

    {
      let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
      *prgm = program::extract_program_data(&snap).expect("extract program data");
    }

    program::configure_entry_feature_policy(&HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Error)]));
    program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

    let warnings = RefCell::new(vec![]);
    let call_stack = CallStackList::default();

    let ok_source = program::lookup_def_code(app_ns, "ok-async").expect("ok-async source");
    let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, "ok-async", &warnings, &call_stack);
    let ok_resolved = program::lookup_compiled_def(app_ns, "ok-async")
      .map(|compiled| compiled.preprocessed_code)
      .unwrap_or_else(|| ok_source.clone());
    let ok_advisories = check_dynamic_boundary_policy(app_ns, "ok-async", &ok_source, &ok_resolved);
    assert!(
      ok_advisories.is_empty(),
      "async marker hint on closed fn must not fail dynamic boundary policy: {ok_advisories:?}; ok_resolved={ok_resolved:?}"
    );

    let bad_source = program::lookup_def_code(app_ns, "bad-dynamic-hint").expect("bad-dynamic-hint source");
    let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, "bad-dynamic-hint", &warnings, &call_stack);
    let bad_resolved = program::lookup_compiled_def(app_ns, "bad-dynamic-hint")
      .map(|compiled| compiled.preprocessed_code)
      .unwrap_or_else(|| bad_source.clone());
    let bad_advisories = check_dynamic_boundary_policy(app_ns, "bad-dynamic-hint", &bad_source, &bad_resolved);
    assert_eq!(bad_advisories.len(), 1);
    assert_eq!(bad_advisories[0].code(), Some(DYNAMIC_BOUNDARY_ERROR));

    let unhinted_source = program::lookup_def_code(app_ns, "bad-async-unhinted").expect("bad-async-unhinted source");
    let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, "bad-async-unhinted", &warnings, &call_stack);
    let unhinted_resolved = program::lookup_compiled_def(app_ns, "bad-async-unhinted")
      .map(|compiled| compiled.preprocessed_code)
      .unwrap_or_else(|| unhinted_source.clone());
    let unhinted_advisories = check_dynamic_boundary_policy(app_ns, "bad-async-unhinted", &unhinted_source, &unhinted_resolved);
    assert_eq!(unhinted_advisories.len(), 1);
    assert_eq!(unhinted_advisories[0].code(), Some(DYNAMIC_BOUNDARY_ERROR));

    program::configure_entry_feature_policy(&HashMap::new());
  }
}
