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
  CalcitTypeAnnotation, ImportInfo, MethodKind, NodeLocation, NullableOrigin, RawCodeType,
};
use crate::call_stack::CallStackList;
use crate::ffi_boundary::is_js_syntax_procs;
use crate::program;
use crate::snapshot::{self, CodeEntry, SnapshotTarget, ffi_metadata_is_external_object, ffi_metadata_value};

pub const STATIC_CORE_BOUNDARY_ERROR: &str = "E_STATIC_CORE_BOUNDARY";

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
      Self::JsFfiBoundary => "js-ffi-boundary",
      Self::WasiHostBoundary => "wasi-host-boundary",
      Self::CompileTimeMacro => "compile-time-macro",
      Self::NativeFfiBoundary => "native-ffi-boundary",
    }
  }
}

fn core_builtin_layer(definition: &str) -> Option<ApiLayer> {
  if is_js_syntax_procs(definition)
    || matches!(
      definition,
      "js-cast"
        | "js-string"
        | "js-string:to-upper-case"
        | "js-string:to-lower-case"
        | "js-string:replace"
        | "js-string:replace-regex"
        | "JsString"
        | "JsStringOps"
        | "JsStringOpsImpl"
        | "js-nullish?"
        | "js-present?"
        | "js-nullish->option"
        | "option->js-nullish"
        | "&js-str:check"
        | "&js-str:to-upper-case"
        | "&js-str:to-lower-case"
        | "&js-str:replace"
        | "&js-str:replace-regex"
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
  None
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
    "JsObject" | "JsNullish" | "JsString" | "JsStringOps" | "calcit.core/JsString" | "calcit.core/JsStringOps" => {
      Some(ApiLayer::JsFfiBoundary)
    }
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

fn classify_trait_boundary(trait_def: &crate::calcit::CalcitTrait, visited: &mut HashSet<Arc<str>>) -> Option<ApiLayer> {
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
  trait_def
    .method_types
    .iter()
    .find_map(|method_ty| classify_schema_boundary(method_ty.as_ref(), visited))
}

fn classify_schema_boundary(annotation: &CalcitTypeAnnotation, visited: &mut HashSet<Arc<str>>) -> Option<ApiLayer> {
  match annotation {
    CalcitTypeAnnotation::JsObject | CalcitTypeAnnotation::Nullable(_, NullableOrigin::JsHost) => Some(ApiLayer::JsFfiBoundary),
    CalcitTypeAnnotation::FfiResource => Some(ApiLayer::NativeFfiBoundary),
    CalcitTypeAnnotation::Trait(trait_def) | CalcitTypeAnnotation::DynTrait(trait_def) => {
      classify_trait_boundary(trait_def.as_ref(), visited)
    }
    CalcitTypeAnnotation::Fn(signature) => {
      if signature.features.iter().any(|tag| tag.ref_str() == "js-ffi") {
        return Some(ApiLayer::JsFfiBoundary);
      }
      signature
        .arg_types
        .iter()
        .find_map(|arg| classify_schema_boundary(arg.as_ref(), visited))
        .or_else(|| {
          signature
            .rest_type
            .as_deref()
            .and_then(|rest| classify_schema_boundary(rest, visited))
        })
        .or_else(|| classify_schema_boundary(signature.return_type.as_ref(), visited))
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, _)
    | CalcitTypeAnnotation::Variadic(inner) => classify_schema_boundary(inner.as_ref(), visited),
    CalcitTypeAnnotation::Map(k, v) => {
      classify_schema_boundary(k.as_ref(), visited).or_else(|| classify_schema_boundary(v.as_ref(), visited))
    }
    CalcitTypeAnnotation::Tuple(args) => args.iter().find_map(|arg| classify_schema_boundary(arg.as_ref(), visited)),
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      if let Some(def_ref) = struct_def.definition_ref.as_deref()
        && let Some(layer) = classify_type_ref_name(def_ref)
      {
        return Some(layer);
      }
      args
        .iter()
        .find_map(|arg| classify_schema_boundary(arg.as_ref(), visited))
        .or_else(|| {
          struct_def
            .field_types
            .iter()
            .find_map(|field| classify_schema_boundary(field.as_ref(), visited))
        })
    }
    CalcitTypeAnnotation::StructValue(struct_def) | CalcitTypeAnnotation::StructDef(struct_def) => {
      if let Some(def_ref) = struct_def.definition_ref.as_deref()
        && let Some(layer) = classify_type_ref_name(def_ref)
      {
        return Some(layer);
      }
      struct_def
        .field_types
        .iter()
        .find_map(|field| classify_schema_boundary(field.as_ref(), visited))
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      args
        .iter()
        .find_map(|arg| classify_schema_boundary(arg.as_ref(), visited))
        .or_else(|| {
          enum_def.variants().iter().find_map(|variant| {
            variant
              .payload_types()
              .iter()
              .find_map(|payload| classify_schema_boundary(payload.as_ref(), visited))
          })
        })
    }
    CalcitTypeAnnotation::EnumValue(enum_def) | CalcitTypeAnnotation::EnumDef(enum_def) => {
      enum_def.variants().iter().find_map(|variant| {
        variant
          .payload_types()
          .iter()
          .find_map(|payload| classify_schema_boundary(payload.as_ref(), visited))
      })
    }
    CalcitTypeAnnotation::TypeRef(name, args) => {
      if let Some(layer) = classify_type_ref_name(name.as_ref()) {
        return Some(layer);
      }
      if let Some(layer) = args.iter().find_map(|arg| classify_schema_boundary(arg.as_ref(), visited)) {
        return Some(layer);
      }
      if !visited.insert(name.clone()) {
        return None;
      }
      if let Some(struct_def) = annotation.resolve_to_struct() {
        return struct_def
          .field_types
          .iter()
          .find_map(|field| classify_schema_boundary(field.as_ref(), visited));
      }
      if let Some(enum_def) = annotation.resolve_to_enum() {
        return enum_def.variants().iter().find_map(|variant| {
          variant
            .payload_types()
            .iter()
            .find_map(|payload| classify_schema_boundary(payload.as_ref(), visited))
        });
      }
      if let Some(union_def) = annotation.resolve_to_union() {
        if let Ok(members) = union_def.checked_members() {
          return members
            .iter()
            .find_map(|member| classify_schema_boundary(&member.annotation, visited));
        }
        return union_def
          .members()
          .iter()
          .find_map(|member| classify_schema_boundary(member.as_ref(), visited));
      }
      if let Some((trait_def, _)) = annotation.resolve_to_source_trait_with_ref() {
        return classify_trait_boundary(trait_def.as_ref(), visited);
      }
      None
    }
    CalcitTypeAnnotation::TraitSet(traits) => traits
      .iter()
      .find_map(|trait_def| classify_trait_boundary(trait_def.as_ref(), visited)),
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
  for item in items {
    if let Cirru::List(pair) = item
      && pair.len() >= 2
      && matches!((&pair[0], &pair[1]), (Cirru::Leaf(k), Cirru::Leaf(v)) if k.as_ref() == ":features" && v.as_ref() == ":js-ffi")
    {
      return Some(ApiLayer::JsFfiBoundary);
    }
    if let Some(layer) = classify_source_cirru_boundary("", item, true, &HashSet::new()) {
      return Some(layer);
    }
  }
  None
}

fn classify_bare_boundary_token(namespace: &str, text: &str, bound: &HashSet<&str>) -> Option<ApiLayer> {
  if text.starts_with('|') || text.starts_with('"') || text.starts_with(':') || bound.contains(text) {
    return None;
  }
  if text.starts_with("js/") {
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

  let bare = text.strip_prefix("calcit.core/").unwrap_or(text);
  let is_qualified_core = text.starts_with("calcit.core/");
  if !is_qualified_core
    && is_js_syntax_procs(bare)
    && (program::has_def_code(namespace, bare)
      || program::lookup_def_target_in_import(namespace, bare)
        .is_some_and(|target| target.as_ref() != calcit::CORE_NS && !target.starts_with(['|', '"'])))
  {
    return None;
  }

  if let Some(layer) = classify_type_ref_name(bare) {
    return Some(layer);
  }
  if bare.starts_with("fs-path:") || bare.starts_with("&fs-") {
    return Some(ApiLayer::WasiHostBoundary);
  }
  if bare.starts_with("ffi-task:") || bare.starts_with("ffi-response:") {
    return Some(ApiLayer::NativeFfiBoundary);
  }
  match core_builtin_layer(bare) {
    Some(layer @ (ApiLayer::JsFfiBoundary | ApiLayer::WasiHostBoundary | ApiLayer::NativeFfiBoundary)) => Some(layer),
    _ => None,
  }
}

fn classify_source_cirru_boundary<'a>(namespace: &str, node: &'a Cirru, quoted: bool, bound: &HashSet<&'a str>) -> Option<ApiLayer> {
  match node {
    Cirru::Leaf(token) => {
      let text = token.as_ref();
      if quoted {
        return classify_type_ref_name(text);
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
      if !quoted && head == Some("js-cast") {
        return Some(ApiLayer::JsFfiBoundary);
      }
      if !quoted && head == Some("hint-fn") {
        return classify_hint_fn_cirru(&items[1..]);
      }
      if !quoted && matches!(head, Some("defn" | "defmacro")) && items.len() >= 3 {
        let mut inner_bound = bound.clone();
        collect_param_bindings(&items[2], &mut inner_bound);
        return items[3..]
          .iter()
          .find_map(|item| classify_source_cirru_boundary(namespace, item, false, &inner_bound));
      }
      if !quoted && head == Some("fn") && items.len() >= 2 {
        let mut inner_bound = bound.clone();
        collect_param_bindings(&items[1], &mut inner_bound);
        return items[2..]
          .iter()
          .find_map(|item| classify_source_cirru_boundary(namespace, item, false, &inner_bound));
      }
      if !quoted && matches!(head, Some("let" | "let*")) && items.len() >= 2 {
        let mut inner_bound = bound.clone();
        if let Cirru::List(bindings) = &items[1] {
          for binding in bindings {
            if let Cirru::List(pair) = binding
              && pair.len() >= 2
              && let Cirru::Leaf(name) = &pair[0]
            {
              for rhs in &pair[1..] {
                if let Some(layer) = classify_source_cirru_boundary(namespace, rhs, false, &inner_bound) {
                  return Some(layer);
                }
              }
              if !name.starts_with(['|', '"', ':']) {
                inner_bound.insert(name.as_ref());
              }
            } else if let Some(layer) = classify_source_cirru_boundary(namespace, binding, false, &inner_bound) {
              return Some(layer);
            }
          }
        }
        return items[2..]
          .iter()
          .find_map(|item| classify_source_cirru_boundary(namespace, item, false, &inner_bound));
      }
      if !quoted && head == Some("&let") && items.len() >= 2 {
        let mut inner_bound = bound.clone();
        if let Cirru::List(pair) = &items[1]
          && pair.len() >= 2
          && let Cirru::Leaf(name) = &pair[0]
        {
          for rhs in &pair[1..] {
            if let Some(layer) = classify_source_cirru_boundary(namespace, rhs, false, &inner_bound) {
              return Some(layer);
            }
          }
          if !name.starts_with(['|', '"', ':']) {
            inner_bound.insert(name.as_ref());
          }
        } else if let Some(layer) = classify_source_cirru_boundary(namespace, &items[1], false, &inner_bound) {
          return Some(layer);
        }
        return items[2..]
          .iter()
          .find_map(|item| classify_source_cirru_boundary(namespace, item, false, &inner_bound));
      }
      if !quoted && head == Some("match") && items.len() >= 2 {
        if let Some(layer) = classify_source_cirru_boundary(namespace, &items[1], false, bound) {
          return Some(layer);
        }
        for branch in &items[2..] {
          if let Cirru::List(parts) = branch
            && parts.len() >= 2
          {
            if let Cirru::List(pattern) = &parts[0]
              && let Some(Cirru::Leaf(pat_head)) = pattern.first()
              && !pat_head.starts_with(':')
              && let Some(layer) = classify_type_ref_name(pat_head.as_ref())
            {
              return Some(layer);
            }
            let mut branch_bound = bound.clone();
            collect_pattern_bindings(&parts[0], &mut branch_bound);
            if let Some(layer) = parts[1..]
              .iter()
              .find_map(|item| classify_source_cirru_boundary(namespace, item, false, &branch_bound))
            {
              return Some(layer);
            }
          } else if let Some(layer) = classify_source_cirru_boundary(namespace, branch, false, bound) {
            return Some(layer);
          }
        }
        return None;
      }
      if !quoted && matches!(head, Some("defstruct" | "defenum" | "defunion" | "deftrait" | "deftype" | "def")) && items.len() >= 2 {
        return items[2..]
          .iter()
          .find_map(|item| classify_source_cirru_boundary(namespace, item, false, bound));
      }
      let next_quoted = quoted || matches!(head, Some("quote" | "quasiquote"));
      let start = if matches!(head, Some("quote" | "quasiquote")) { 1 } else { 0 };
      items[start..]
        .iter()
        .find_map(|item| classify_source_cirru_boundary(namespace, item, next_quoted, bound))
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
  let schema_layer = calcit::with_type_annotation_warning_context(format!("{namespace}/{definition}"), || {
    let qualified = super::resolve_namespace_type_refs_for_body(entry.schema.clone(), namespace);
    classify_schema_boundary(qualified.as_ref(), &mut HashSet::new())
  });
  if let Some(layer) = schema_layer {
    return layer;
  }
  if namespace != calcit::CORE_NS
    && let Some(layer) = classify_source_cirru_boundary(namespace, &entry.code, false, &HashSet::new())
  {
    return layer;
  }
  ApiLayer::StaticCore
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
      | "fn?"
      | "tuple?"
      | "buffer?"
      | "buf-list?"
      | "ref?"
      | "struct-def?"
      | "enum-def?"
      | "&list?"
      | "cirru-quote?"
      | "&cirru-type"
      | "&cirru-nth"
      | "&cirru-quote:to-list"
      | "&cirru-quote:leaf-text"
      | "&data-to-code"
      | "&extract-code-into-edn"
      | "&reset-gensym-index!"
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
      | "edn:from-dynamic"
      | "edn:distinct"
      | "edn:sort"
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
      | "&js-object"
      | "to-cirru-edn"
      | "extract-cirru-edn"
      | "js-string"
      | "js-string:to-upper-case"
      | "js-string:to-lower-case"
      | "js-string:replace"
      | "js-string:replace-regex"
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
    NativeJsStrCheck | NativeJsStrToUpperCase | NativeJsStrToLowerCase | NativeJsStrReplace | NativeJsStrReplaceRegex => {
      Some("JS-FFI string primitive")
    }
    _ if is_runtime_type_predicate_proc(proc) => Some("runtime reflection or dynamic structure primitive"),
    TypeOf
    | NativeInspectType
    | NativeInspectMethods
    | NativeMethodsOf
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
    | NativeResetGenSymIndex
    | NativeStructFromMap
    | NativeStructExtendAs
    | NativeLooseStruct => Some("runtime reflection or dynamic structure primitive"),
    ParseCirru
    | NativeTryParseCirru
    | ParseCirruList
    | NativeTryParseCirruList
    | ParseCirruEdn
    | NativeTryParseCirruEdn
    | JsonParse
    | NativeTryParseJson => {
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
    Calcit::Registered(name) if matches!(name.as_ref(), "&call-dylib-edn" | "&call-dylib-edn-fn") => Err(static_core_error(
      format!("native dylib FFI `{name}` belongs to Native FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`"),
      call_stack,
      location,
    )),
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
      format!(
        "`{}/{}` is not portable Static Core in `{file_ns}/{def_name}`; replace host FFI, runtime reflection, or open Dynamic decoders with closed nominal types",
        import.ns, import.def
      ),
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
    format!("JavaScript interop form `{name}` belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`"),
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
    format!("{operation} belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`"),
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
    CalcitTypeAnnotation::DynFn => Some("open family type `AnyFn` / bare `Fn`".to_owned()),
    CalcitTypeAnnotation::AnonymousEnum => Some("open family type `AnyEnum` / bare `Enum`".to_owned()),
    CalcitTypeAnnotation::Custom(custom) if matches!(custom.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "struct") => {
      Some("open family type `AnyStruct` / bare `Struct`".to_owned())
    }
    CalcitTypeAnnotation::JsObject => Some("JS host handle `JsObject`".to_owned()),
    CalcitTypeAnnotation::Nullable(_, NullableOrigin::JsHost) => Some("JS nullable host type `JsNullish`".to_owned()),
    CalcitTypeAnnotation::FfiResource => Some("native host handle `FfiResource`".to_owned()),
    CalcitTypeAnnotation::Fn(signature) => {
      if signature.features.iter().any(|tag| tag.ref_str() == "js-ffi") {
        return Some("JS-FFI capability feature `:js-ffi`".to_owned());
      }
      if let Some(reason) = signature.open_reason.0 {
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
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Nullable(inner, _)
    | CalcitTypeAnnotation::Variadic(inner) => find_non_static_core_type_reason(inner.as_ref(), visited),
    CalcitTypeAnnotation::Ref(inner, open_reason) => {
      if let Some(reason) = open_reason.0 {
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
    Calcit::Syntax(CalcitSyntax::Try, _) => Some((
      format!("`try` is not portable in Static Core `{ns}/{def}`; return `Result<T, E>` with `match` instead"),
      expr.get_location(),
    )),
    Calcit::Syntax(CalcitSyntax::JsCast, _) => Some((
      format!("`js-cast` belongs to JS-FFI boundary and is not allowed in Static Core `{ns}/{def}`"),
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
    Calcit::Registered(name) if matches!(name.as_ref(), "&call-dylib-edn" | "&call-dylib-edn-fn") => Some((
      format!("native dylib FFI `{name}` belongs to Native FFI boundary and is not allowed in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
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
    Calcit::Import(import) if is_forbidden_core_import(import) => Some((
      format!(
        "`{}/{}` is not portable Static Core in `{ns}/{def}`; replace host FFI, runtime reflection, or open Dynamic decoders with closed nominal types",
        import.ns, import.def
      ),
      expr.get_location(),
    )),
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

  let declared_schema = super::resolve_namespace_type_refs_for_body(program::lookup_def_schema(ns, def), ns);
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
      classify_code_entry(app_ns, "double-expr", file.defs.get("double-expr").unwrap()),
      ApiLayer::CompileTimeMacro
    );
    assert_eq!(
      classify_code_entry(app_ns, "use-js", file.defs.get("use-js").unwrap()),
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
      body: vec![Calcit::Nil],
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
      classify_schema_boundary(&CalcitTypeAnnotation::Trait(js_trait.clone()), &mut HashSet::new()),
      Some(ApiLayer::JsFfiBoundary)
    );
    assert_eq!(
      classify_schema_boundary(&CalcitTypeAnnotation::DynTrait(js_trait), &mut HashSet::new()),
      Some(ApiLayer::JsFfiBoundary)
    );
  }
}
