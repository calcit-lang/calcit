use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::{Arc, LazyLock};

use cirru_parser::Cirru;

use super::super::js_ffi::trait_is_external_object;
use super::*;
use crate::calcit::{self, CalcitTypeAnnotation};
use crate::ffi_boundary::is_js_syntax_procs;
use crate::program;
use crate::snapshot::{self, CodeEntry, SnapshotTarget};

pub(super) struct CoreMetadataIndex {
  pub(super) layers: HashMap<Arc<str>, ApiLayer>,
  type_ref_layers: HashMap<Arc<str>, ApiLayer>,
  pub(super) forbidden_static_core: HashSet<Arc<str>>,
}

fn layer_from_core_tags(tags: &HashSet<cirru_edn::EdnTag>) -> Option<ApiLayer> {
  if tags.iter().any(|tag| tag.ref_str() == "js-ffi") {
    return Some(ApiLayer::JsFfiBoundary);
  }
  if tags.iter().any(|tag| tag.ref_str() == "wasi") {
    return Some(ApiLayer::WasiHostBoundary);
  }
  if tags.iter().any(|tag| tag.ref_str() == "native-ffi") {
    return Some(ApiLayer::NativeFfiBoundary);
  }
  if tags.iter().any(|tag| tag.ref_str() == "dynamic") {
    return Some(ApiLayer::DynamicBoundary);
  }
  if tags.iter().any(|tag| tag.ref_str() == "macro") {
    return Some(ApiLayer::CompileTimeMacro);
  }
  None
}

pub(super) static CORE_METADATA_INDEX: LazyLock<CoreMetadataIndex> = LazyLock::new(|| {
  let mut layers = HashMap::new();
  let mut type_ref_layers = HashMap::new();
  let mut forbidden_static_core = HashSet::new();

  if let Ok(snapshot) = crate::core_runtime_snapshot()
    && let Some(core_file) = snapshot.files.get(calcit::CORE_NS)
  {
    for (def_name, entry) in &core_file.defs {
      let layer = layer_from_core_tags(&entry.tags);
      if let Some(layer) = layer {
        let name: Arc<str> = Arc::from(def_name.as_str());
        layers.insert(name.clone(), layer);
        if matches!(
          layer,
          ApiLayer::JsFfiBoundary | ApiLayer::WasiHostBoundary | ApiLayer::NativeFfiBoundary
        ) && entry.tags.iter().any(|tag| matches!(tag.ref_str(), "data" | "trait"))
        {
          type_ref_layers.insert(name, layer);
        }
      }
      let is_forbidden = entry.tags.iter().any(|tag| tag.ref_str() == "non-static-core")
        || (layer == Some(ApiLayer::DynamicBoundary) && def_name.as_str() != "&%{}");
      if is_forbidden {
        forbidden_static_core.insert(Arc::from(def_name.as_str()));
      }
    }
  }

  CoreMetadataIndex {
    layers,
    type_ref_layers,
    forbidden_static_core,
  }
});

pub(super) fn core_builtin_layer(definition: &str) -> Option<ApiLayer> {
  if is_js_syntax_procs(definition) {
    return Some(ApiLayer::JsFfiBoundary);
  }
  if let Some(&layer) = CORE_METADATA_INDEX.layers.get(definition) {
    return Some(layer);
  }
  // Builtin syntax forms, registered native dylib hooks, and retired/alias names
  // that do not have a CodeEntry in `calcit-core.cirru`.
  match definition {
    "js-cast" | "try-js-cast" | "to-js-dict" | "option->js-nullish" => Some(ApiLayer::JsFfiBoundary),
    "defwasm-import" | "defwasm-export" | "&monotonic-time-ms" => Some(ApiLayer::WasiHostBoundary),
    "&call-dylib-edn" | "&call-dylib-edn-fn" | "&try-call-dylib-edn" | "&try-call-dylib-edn-fn" => Some(ApiLayer::NativeFfiBoundary),
    "assert-traits" => Some(ApiLayer::CompileTimeMacro),
    "buf-list?" => Some(ApiLayer::DynamicBoundary),
    _ => None,
  }
}

pub(super) fn is_weak_type_token(name: &str) -> bool {
  matches!(name, "Dynamic" | "AnyFn" | "AnyStruct" | "Nil")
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

pub(super) fn classify_type_ref_name(name: &str) -> Option<ApiLayer> {
  match name {
    "JsObject" | "JsNullish" | "JsPromise" => Some(ApiLayer::JsFfiBoundary),
    "FfiResource" => Some(ApiLayer::NativeFfiBoundary),
    _ => {
      let bare = name.strip_prefix("calcit.core/").unwrap_or(name);
      CORE_METADATA_INDEX.type_ref_layers.get(bare).copied()
    }
  }
}

pub(super) enum TypeBoundaryHit<'a> {
  OpenFamily(&'static str),
  Dynamic,
  Nil,
  DynFn,
  AnyStructCustom,
  JsObject,
  NullableJsHost,
  JsPromiseHost,
  FfiResource,
  JsFfiFeature,
  OpenReason(crate::calcit::FnOpenReason),
  HostBoundaryType { name: &'a str, layer: ApiLayer },
  ExternalObjectTrait(String),
  HostBoundaryTrait { label: String, layer: ApiLayer },
  WeakTypeRefToken,
}

fn scan_trait_boundary<T>(
  trait_def: &crate::calcit::CalcitTrait,
  visited: &mut HashSet<Arc<str>>,
  on_hit: &mut impl FnMut(TypeBoundaryHit<'_>) -> ControlFlow<T>,
) -> ControlFlow<T> {
  if trait_is_external_object(trait_def) {
    on_hit(TypeBoundaryHit::ExternalObjectTrait(trait_def.origin_label()))?;
    return ControlFlow::Continue(());
  }
  if let Some(def_ref) = trait_def.definition_ref.as_deref() {
    if let Some(layer) = classify_type_ref_name(def_ref) {
      on_hit(TypeBoundaryHit::HostBoundaryTrait {
        label: def_ref.to_owned(),
        layer,
      })?;
      return ControlFlow::Continue(());
    }
    if !visited.insert(Arc::from(def_ref)) {
      return ControlFlow::Continue(());
    }
  }
  for method_ty in trait_def.method_types.iter() {
    scan_type_boundary(method_ty.as_ref(), visited, on_hit)?;
  }
  ControlFlow::Continue(())
}

pub(super) fn scan_type_boundary<T>(
  annotation: &CalcitTypeAnnotation,
  visited: &mut HashSet<Arc<str>>,
  on_hit: &mut impl FnMut(TypeBoundaryHit<'_>) -> ControlFlow<T>,
) -> ControlFlow<T> {
  if let Some(family) = annotation.open_family_name() {
    on_hit(TypeBoundaryHit::OpenFamily(family))?;
  }
  match annotation {
    CalcitTypeAnnotation::JsObject => on_hit(TypeBoundaryHit::JsObject),
    CalcitTypeAnnotation::Nullable(_) => on_hit(TypeBoundaryHit::NullableJsHost),
    CalcitTypeAnnotation::JsPromise(_) => on_hit(TypeBoundaryHit::JsPromiseHost),
    CalcitTypeAnnotation::FfiResource => on_hit(TypeBoundaryHit::FfiResource),
    CalcitTypeAnnotation::Dynamic => on_hit(TypeBoundaryHit::Dynamic),
    CalcitTypeAnnotation::Nil => on_hit(TypeBoundaryHit::Nil),
    CalcitTypeAnnotation::DynFn => on_hit(TypeBoundaryHit::DynFn),
    CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::Struct) => on_hit(TypeBoundaryHit::AnyStructCustom),
    CalcitTypeAnnotation::DynTrait(trait_def) => scan_trait_boundary(trait_def.as_ref(), visited, on_hit),
    CalcitTypeAnnotation::TraitSet(traits) => {
      for trait_def in traits.iter() {
        scan_trait_boundary(trait_def.as_ref(), visited, on_hit)?;
      }
      ControlFlow::Continue(())
    }
    CalcitTypeAnnotation::Fn(signature) => {
      if signature.features.iter().any(|tag| tag.ref_str() == "js-ffi") {
        on_hit(TypeBoundaryHit::JsFfiFeature)?;
      }
      if let Some(reason) = signature.open_reason.0 {
        on_hit(TypeBoundaryHit::OpenReason(reason))?;
      }
      for arg in signature.arg_types.iter() {
        scan_type_boundary(arg.as_ref(), visited, on_hit)?;
      }
      if let Some(rest) = signature.rest_type.as_deref() {
        scan_type_boundary(rest, visited, on_hit)?;
      }
      scan_type_boundary(signature.return_type.as_ref(), visited, on_hit)
    }
    CalcitTypeAnnotation::Ref(inner, open_reason) => {
      if let Some(reason) = open_reason.0 {
        on_hit(TypeBoundaryHit::OpenReason(reason))?;
      }
      scan_type_boundary(inner.as_ref(), visited, on_hit)
    }
    CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) | CalcitTypeAnnotation::Variadic(inner) => {
      scan_type_boundary(inner.as_ref(), visited, on_hit)
    }
    CalcitTypeAnnotation::Map(k, v) => {
      scan_type_boundary(k.as_ref(), visited, on_hit)?;
      scan_type_boundary(v.as_ref(), visited, on_hit)
    }
    CalcitTypeAnnotation::Tuple(args) => {
      for arg in args.iter() {
        scan_type_boundary(arg.as_ref(), visited, on_hit)?;
      }
      ControlFlow::Continue(())
    }
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      if let Some(def_ref) = struct_def.definition_ref.as_deref()
        && let Some(layer) = classify_type_ref_name(def_ref)
      {
        return on_hit(TypeBoundaryHit::HostBoundaryType { name: def_ref, layer });
      }
      for arg in args.iter() {
        scan_type_boundary(arg.as_ref(), visited, on_hit)?;
      }
      for field in struct_def.field_types.iter() {
        scan_type_boundary(field.as_ref(), visited, on_hit)?;
      }
      ControlFlow::Continue(())
    }
    CalcitTypeAnnotation::StructDef(struct_def) => {
      if let Some(def_ref) = struct_def.definition_ref.as_deref()
        && let Some(layer) = classify_type_ref_name(def_ref)
      {
        return on_hit(TypeBoundaryHit::HostBoundaryType { name: def_ref, layer });
      }
      for field in struct_def.field_types.iter() {
        scan_type_boundary(field.as_ref(), visited, on_hit)?;
      }
      ControlFlow::Continue(())
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      for arg in args.iter() {
        scan_type_boundary(arg.as_ref(), visited, on_hit)?;
      }
      for variant in enum_def.variants().iter() {
        for payload in variant.payload_types().iter() {
          scan_type_boundary(payload.as_ref(), visited, on_hit)?;
        }
      }
      ControlFlow::Continue(())
    }
    CalcitTypeAnnotation::EnumDef(enum_def) => {
      for variant in enum_def.variants().iter() {
        for payload in variant.payload_types().iter() {
          scan_type_boundary(payload.as_ref(), visited, on_hit)?;
        }
      }
      ControlFlow::Continue(())
    }
    CalcitTypeAnnotation::TypeRef(name, args) => {
      if let Some(layer) = classify_type_ref_name(name.as_ref()) {
        return on_hit(TypeBoundaryHit::HostBoundaryType {
          name: name.as_ref(),
          layer,
        });
      }
      if is_weak_type_token(name.as_ref()) {
        on_hit(TypeBoundaryHit::WeakTypeRefToken)?;
      }
      for arg in args.iter() {
        scan_type_boundary(arg.as_ref(), visited, on_hit)?;
      }
      if !visited.insert(name.clone()) {
        return ControlFlow::Continue(());
      }
      if let Some(struct_def) = annotation.resolve_to_struct() {
        for field in struct_def.field_types.iter() {
          scan_type_boundary(field.as_ref(), visited, on_hit)?;
        }
      } else if let Some(enum_def) = annotation.resolve_to_enum() {
        for variant in enum_def.variants().iter() {
          for payload in variant.payload_types().iter() {
            scan_type_boundary(payload.as_ref(), visited, on_hit)?;
          }
        }
      } else if let Some(union_def) = annotation.resolve_to_union() {
        if union_def.is_external_union() {
          let label = union_def
            .definition_ref()
            .map(|r| r.to_string())
            .unwrap_or_else(|| union_def.name.ref_str().to_owned());
          on_hit(TypeBoundaryHit::ExternalObjectTrait(label))?;
        }
        if let Ok(members) = union_def.checked_members() {
          for member in members {
            scan_type_boundary(&member.annotation, visited, on_hit)?;
          }
        } else {
          for member in union_def.members().iter() {
            scan_type_boundary(member.as_ref(), visited, on_hit)?;
          }
        }
      } else if let Some((trait_def, _)) = annotation.resolve_to_source_trait_with_ref() {
        scan_trait_boundary(trait_def.as_ref(), visited, on_hit)?;
      }
      ControlFlow::Continue(())
    }
    _ => ControlFlow::Continue(()),
  }
}

pub(super) fn classify_schema_boundary(
  annotation: &CalcitTypeAnnotation,
  visited: &mut HashSet<Arc<str>>,
  include_dynamic: bool,
) -> Option<ApiLayer> {
  let mut best: Option<ApiLayer> = None;
  let _ = scan_type_boundary(annotation, visited, &mut |hit| {
    let layer = match hit {
      TypeBoundaryHit::JsObject
      | TypeBoundaryHit::NullableJsHost
      | TypeBoundaryHit::JsPromiseHost
      | TypeBoundaryHit::JsFfiFeature
      | TypeBoundaryHit::ExternalObjectTrait(_) => Some(ApiLayer::JsFfiBoundary),
      TypeBoundaryHit::FfiResource => Some(ApiLayer::NativeFfiBoundary),
      TypeBoundaryHit::HostBoundaryType { layer, .. } | TypeBoundaryHit::HostBoundaryTrait { layer, .. } => Some(layer),
      TypeBoundaryHit::OpenFamily(_)
      | TypeBoundaryHit::Dynamic
      | TypeBoundaryHit::Nil
      | TypeBoundaryHit::DynFn
      | TypeBoundaryHit::OpenReason(_)
      | TypeBoundaryHit::WeakTypeRefToken
        if include_dynamic =>
      {
        Some(ApiLayer::DynamicBoundary)
      }
      _ => None,
    };
    best = merge_layer(best, layer);
    if best.is_some_and(|l| layer_priority(l) == 4) {
      ControlFlow::Break(())
    } else {
      ControlFlow::Continue(())
    }
  });
  best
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

fn classify_let_binding_pair<'a>(namespace: &str, binding: &'a Cirru, bound: &mut HashSet<&'a str>) -> Option<ApiLayer> {
  if let Cirru::List(pair) = binding
    && pair.len() >= 2
    && let Cirru::Leaf(name) = &pair[0]
  {
    let layer = pair[1..].iter().fold(None, |acc, rhs| {
      merge_layer(acc, classify_source_cirru_boundary(namespace, rhs, false, bound))
    });
    if !name.starts_with(['|', '"', ':']) {
      bound.insert(name.as_ref());
    }
    layer
  } else {
    classify_source_cirru_boundary(namespace, binding, false, bound)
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
      if !quoted
        && matches!(head, Some("js-cast" | "try-js-cast" | "try-js" | "defexternal-union"))
        && !head.is_some_and(|name| bound.contains(name))
      {
        return Some(ApiLayer::JsFfiBoundary);
      }
      if !quoted && head.is_some_and(crate::calcit::CalcitSyntax::is_fn_type_head) {
        return classify_hint_fn_cirru(&items[1..]);
      }
      if !quoted && matches!(head, Some("unsafe-coerce" | "try" | "::")) {
        let inner = items[1..].iter().fold(None, |acc, item| {
          merge_layer(acc, classify_source_cirru_boundary(namespace, item, false, bound))
        });
        return merge_layer(Some(ApiLayer::DynamicBoundary), inner);
      }
      if !quoted && matches!(head, Some("defn" | "defmacro" | "fn")) {
        let param_idx = if head == Some("fn") { 1 } else { 2 };
        if items.len() > param_idx {
          let mut inner_bound = bound.clone();
          collect_param_bindings(&items[param_idx], &mut inner_bound);
          return items[param_idx + 1..].iter().fold(None, |acc, item| {
            merge_layer(acc, classify_source_cirru_boundary(namespace, item, false, &inner_bound))
          });
        }
      }
      if !quoted && matches!(head, Some("let" | "let*" | "&let")) && items.len() >= 2 {
        let mut inner_bound = bound.clone();
        let mut layer = None;
        if head == Some("&let") {
          layer = merge_layer(layer, classify_let_binding_pair(namespace, &items[1], &mut inner_bound));
        } else if let Cirru::List(bindings) = &items[1] {
          for binding in bindings {
            layer = merge_layer(layer, classify_let_binding_pair(namespace, binding, &mut inner_bound));
          }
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
    if ffi_metadata_is_js(ffi) {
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
      let qualified = super::super::resolve_namespace_type_refs_for_body(entry.schema.clone(), namespace);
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
