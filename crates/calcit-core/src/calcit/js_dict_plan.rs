//! Compile-time closed-shape validation and encoding plan for `(to-js-dict value)`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, Calcit, CalcitEnumDef, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation};
use crate::program;

/// Error returned when a type cannot be encoded by `(to-js-dict value)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsDictEncodeError {
  pub message: String,
}

impl JsDictEncodeError {
  pub fn new(message: impl Into<String>) -> Self {
    Self { message: message.into() }
  }
}

impl fmt::Display for JsDictEncodeError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.message)
  }
}

impl std::error::Error for JsDictEncodeError {}

/// Compile-time validated encoding plan for `(to-js-dict value)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsDictEncodePlan {
  /// Index of the root `defstruct` node in `nodes`.
  pub root: usize,
  /// Flat indexed node table (supports DAG sharing and indirected recursive structs).
  pub nodes: Vec<JsDictEncodeNode>,
}

/// One field in a [`JsDictEncodeNode::Struct`] descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsDictEncodeField {
  /// Original Calcit struct field tag (e.g. `depth-or-array-layers`).
  pub calcit_field: EdnTag,
  /// Precomputed JS camelCase property key (e.g. `depthOrArrayLayers`).
  pub js_key: Arc<str>,
  /// Index of the field value's encoding node in [`JsDictEncodePlan::nodes`].
  pub value_node: usize,
}

/// Compile-time encoding strategy for one closed type node in `(to-js-dict value)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsDictEncodeNode {
  /// `Number` / `Numeric` / `String` / `Bool` — emit as JS primitive unchanged.
  Primitive,
  /// `defexternal` / `defexternal-union` / `JsObject` / `JsCallable` — zero-copy passthrough.
  Passthrough,
  /// Nominal `defstruct` or `defenum` implementing `calcit.core/JsDictScalar`.
  /// Emits a call to `.to-js-scalar` (devirtualized when unique).
  ScalarTrait {
    /// Qualified nominal type id (e.g. `app.gpu/TextureUsage`) for devirtualization & reachability.
    type_id: Arc<str>,
  },
  /// `Option<U>` — at struct field level, `:none` omits the key entirely; `:some v` encodes `v`.
  Option { inner: usize },
  /// `List<U>` — emits a fresh native JS `Array` with each element encoded by `elem`.
  List { elem: usize },
  /// Closed nominal `defstruct` — emits a plain JS object `{ jsKey: encodedField, ... }`.
  Struct {
    /// Qualified struct type id (e.g. `app.gpu/GPUTextureDescriptor`) for diagnostics & reachability.
    type_id: Arc<str>,
    /// Ordered struct fields with precomputed camelCase JS keys.
    fields: Vec<JsDictEncodeField>,
  },
}

/// Convert a Calcit kebab-case field name to JavaScript camelCase.
///
/// Examples:
/// - `depth-or-array-layers` -> `depthOrArrayLayers`
/// - `mip-level-count` -> `mipLevelCount`
/// - `width` -> `width`
pub fn kebab_to_camel(name: &str) -> String {
  let trimmed = name.trim_end_matches(['?', '!']);
  let mut output = String::with_capacity(trimmed.len());
  let mut upper_next = false;
  for ch in trimmed.chars() {
    if ch == '-' {
      upper_next = true;
    } else if upper_next {
      output.extend(ch.to_uppercase());
      upper_next = false;
    } else {
      output.push(ch);
    }
  }
  if output.is_empty() { name.to_owned() } else { output }
}

impl JsDictEncodePlan {
  /// Validate that `root_ty` is a closed nominal `defstruct` whose transitive field graph
  /// consists solely of JS-dict-encodable types, and return the compile-time encoding plan.
  pub fn build(root_ty: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, JsDictEncodeError> {
    let mut builder = JsDictPlanBuilder {
      nodes: Vec::new(),
      struct_memo: HashMap::new(),
      direct_stack: HashSet::new(),
    };
    let root = builder.build_root_struct(root_ty, default_ns)?;
    let nodes = builder
      .nodes
      .into_iter()
      .map(|slot| slot.expect("all JsDictEncodePlan slots finalized"))
      .collect();
    Ok(Self { root, nodes })
  }

  /// Return the set of node indices that participate in a recursive cycle (reachable from themselves).
  pub fn cyclic_nodes(&self) -> HashSet<usize> {
    let mut cyclic = HashSet::new();
    for start in 0..self.nodes.len() {
      let mut visited = HashSet::new();
      let mut stack = Vec::new();
      self.push_children(start, &mut stack);
      while let Some(next) = stack.pop() {
        if next == start {
          cyclic.insert(start);
          break;
        }
        if visited.insert(next) {
          self.push_children(next, &mut stack);
        }
      }
    }
    cyclic
  }

  fn push_children(&self, idx: usize, out: &mut Vec<usize>) {
    match &self.nodes[idx] {
      JsDictEncodeNode::Primitive | JsDictEncodeNode::Passthrough | JsDictEncodeNode::ScalarTrait { .. } => {}
      JsDictEncodeNode::Option { inner } => out.push(*inner),
      JsDictEncodeNode::List { elem } => out.push(*elem),
      JsDictEncodeNode::Struct { fields, .. } => {
        for f in fields {
          out.push(f.value_node);
        }
      }
    }
  }
}

struct JsDictPlanBuilder {
  nodes: Vec<Option<JsDictEncodeNode>>,
  struct_memo: HashMap<String, usize>,
  /// Struct keys currently being expanded without passing through `Option` or `List`.
  direct_stack: HashSet<String>,
}

impl JsDictPlanBuilder {
  fn push_node(&mut self, node: JsDictEncodeNode) -> usize {
    let idx = self.nodes.len();
    self.nodes.push(Some(node));
    idx
  }

  fn build_root_struct(&mut self, raw_ty: &CalcitTypeAnnotation, default_ns: &str) -> Result<usize, JsDictEncodeError> {
    let qualified = qualify_in_ns(raw_ty, default_ns);
    let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&qualified);
    if matches!(expanded.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return Err(JsDictEncodeError::new(
        "to-js-dict expects a closed nominal defstruct value, got `Dynamic`; declare an explicit defstruct schema",
      ));
    }
    let Some((struct_def, type_args)) = resolve_struct_with_args(expanded.as_ref(), default_ns) else {
      return Err(JsDictEncodeError::new(format!(
        "to-js-dict expects a closed nominal defstruct value, got `{}`",
        raw_ty.to_brief_string()
      )));
    };
    if is_opaque_core_js_struct(&struct_def) {
      return Err(JsDictEncodeError::new(format!(
        "to-js-dict expects a user-defined closed defstruct, got opaque host type `{}`",
        struct_def.name
      )));
    }
    self.build_struct(struct_def, &type_args, default_ns, "$")
  }

  fn build_value(
    &mut self,
    raw_ty: &CalcitTypeAnnotation,
    default_ns: &str,
    path: &str,
    under_indirection: bool,
  ) -> Result<usize, JsDictEncodeError> {
    let qualified = qualify_in_ns(raw_ty, default_ns);
    let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&qualified);
    let ty = expanded.as_ref();

    // 1. JS primitives
    if is_js_primitive(ty) {
      return Ok(self.push_node(JsDictEncodeNode::Primitive));
    }

    // 2. Zero-copy JS host passthrough: JsObject, JsCallable, defexternal, defexternal-union
    if matches!(ty, CalcitTypeAnnotation::JsObject)
      || is_core_js_callable(ty)
      || is_external_object_type(ty, default_ns)
      || is_external_union_type(ty, default_ns)
    {
      return Ok(self.push_node(JsDictEncodeNode::Passthrough));
    }

    // 2b. Closed host-or-scalar regular `defunion` (e.g. `GPUPipelineLayout | "auto"`):
    //     zero-copy passthrough when every member is a JS primitive or external host.
    if let Some(union_def) = resolve_union(ty, default_ns) {
      let union_ns = union_def
        .definition_ref()
        .and_then(|r| r.rsplit_once('/'))
        .map(|(ns, _)| ns)
        .unwrap_or(default_ns);
      match union_def.checked_members() {
        Ok(members) if !members.is_empty() && members.iter().all(|m| is_js_passthrough_member(m.annotation.as_ref(), union_ns)) => {
          return Ok(self.push_node(JsDictEncodeNode::Passthrough));
        }
        Ok(members) => {
          let bad: Vec<String> = members
            .iter()
            .filter(|m| !is_js_passthrough_member(m.annotation.as_ref(), union_ns))
            .map(|m| m.annotation.to_brief_string())
            .collect();
          return Err(JsDictEncodeError::new(format!(
            "to-js-dict field `{path}` has defunion `{}` with unsupported member(s) `{}`; closed defunion fields in to-js-dict only allow JS primitives (`Number`, `String`, `Bool`) and external hosts (`defexternal`, `defexternal-union`, `JsObject`, `JsCallable`)",
            raw_ty.to_brief_string(),
            bad.join(", ")
          )));
        }
        Err(err) => {
          return Err(JsDictEncodeError::new(format!(
            "to-js-dict field `{path}` has invalid defunion `{}`: {err}",
            raw_ty.to_brief_string()
          )));
        }
      }
    }

    // 3. List<U> -> native JS Array
    if let CalcitTypeAnnotation::List(elem_ty) = ty {
      let elem_path = format!("{path}[]");
      let elem = self.build_value(elem_ty.as_ref(), default_ns, &elem_path, true)?;
      return Ok(self.push_node(JsDictEncodeNode::List { elem }));
    }

    // 4. Option<U> -> omit key when :none, recursively encode :some
    if let Some(inner_ty) = resolve_core_option_inner(ty) {
      let inner = self.build_value(inner_ty.as_ref(), default_ns, path, true)?;
      return Ok(self.push_node(JsDictEncodeNode::Option { inner }));
    }

    // 5. Nominal defstruct: check JsDictScalar BEFORE nested dictionary encoding
    if let Some((struct_def, type_args)) = resolve_struct_with_args(ty, default_ns) {
      if is_opaque_core_js_struct(&struct_def) {
        return Err(JsDictEncodeError::new(format!(
          "to-js-dict field `{path}` has unsupported opaque host type `{}`; use a primitive, defstruct, defexternal, JsObject, JsCallable, Option, List, or JsDictScalar type",
          raw_ty.to_brief_string()
        )));
      }
      if nominal_implements_js_dict_scalar(ty, Some(&struct_def), None) {
        let type_id = qualified_struct_id(&struct_def, default_ns);
        return Ok(self.push_node(JsDictEncodeNode::ScalarTrait { type_id }));
      }
      if under_indirection {
        let saved = std::mem::take(&mut self.direct_stack);
        let res = self.build_struct(struct_def, &type_args, default_ns, path);
        self.direct_stack = saved;
        return res;
      }
      return self.build_struct(struct_def, &type_args, default_ns, path);
    }

    // 6. Nominal defenum: only allowed if implementing JsDictScalar
    if let Some((enum_def, _type_args)) = resolve_enum_with_args(ty, default_ns) {
      if nominal_implements_js_dict_scalar(ty, None, Some(&enum_def)) {
        let type_id = qualified_enum_id(&enum_def, default_ns);
        return Ok(self.push_node(JsDictEncodeNode::ScalarTrait { type_id }));
      }
      return Err(JsDictEncodeError::new(format!(
        "to-js-dict field `{path}` has enum type `{}` which does not implement `JsDictScalar`; implement `defimpl {} JsDictScalar (.to-js-scalar ...)` to encode it as a JS primitive",
        raw_ty.to_brief_string(),
        enum_def.name()
      )));
    }

    // 7. Everything else is statically rejected (Dynamic, Fn, Map, Set, Tuple, Tag, Nil, Unit, etc.)
    Err(JsDictEncodeError::new(format!(
      "to-js-dict field `{path}` has unsupported type `{}`; supported field types are Number, String, Bool, Option<U>, List<U>, nested defstruct, defexternal, JsObject, JsCallable, or nominal types implementing `JsDictScalar`",
      raw_ty.to_brief_string()
    )))
  }

  fn build_struct(
    &mut self,
    struct_def: Arc<CalcitStructDef>,
    type_args: &[Arc<CalcitTypeAnnotation>],
    default_ns: &str,
    path: &str,
  ) -> Result<usize, JsDictEncodeError> {
    if struct_def.generics.len() != type_args.len() {
      return Err(JsDictEncodeError::new(format!(
        "to-js-dict at `{path}`: generic struct `{}` expects {} type argument(s), got {}",
        struct_def.name,
        struct_def.generics.len(),
        type_args.len()
      )));
    }
    if struct_def.fields.len() != struct_def.field_types.len() {
      return Err(JsDictEncodeError::new(format!(
        "to-js-dict at `{path}`: struct `{}` has mismatched fields and field types",
        struct_def.name
      )));
    }

    let type_id = qualified_struct_id(&struct_def, default_ns);
    let owner_ns = type_id.split_once('/').map(|(ns, _)| ns).unwrap_or(default_ns);
    let memo_key = if type_args.is_empty() {
      type_id.to_string()
    } else {
      let args_s: Vec<String> = type_args.iter().map(|a| a.to_brief_string()).collect();
      format!("{}<{}>", type_id, args_s.join(","))
    };

    if self.direct_stack.contains(&memo_key) {
      return Err(JsDictEncodeError::new(format!(
        "to-js-dict at `{path}`: struct `{}` contains a direct non-indirected recursive cycle; wrap recursive fields in `Option` or `List`",
        struct_def.name
      )));
    }
    if let Some(&existing) = self.struct_memo.get(&memo_key) {
      return Ok(existing);
    }

    let node_idx = self.nodes.len();
    self.nodes.push(None);
    self.struct_memo.insert(memo_key.clone(), node_idx);
    self.direct_stack.insert(memo_key.clone());

    let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> =
      struct_def.generics.iter().cloned().zip(type_args.iter().cloned()).collect();

    let mut fields = Vec::with_capacity(struct_def.fields.len());
    let mut seen_js_keys: HashMap<String, EdnTag> = HashMap::with_capacity(struct_def.fields.len());

    for (field_tag, field_ty) in struct_def.fields.iter().zip(struct_def.field_types.iter()) {
      let js_key_str = kebab_to_camel(field_tag.ref_str());
      if let Some(prev_tag) = seen_js_keys.insert(js_key_str.clone(), field_tag.clone()) {
        self.direct_stack.remove(&memo_key);
        return Err(JsDictEncodeError::new(format!(
          "to-js-dict at `{path}`: struct `{}` fields `:{}` and `:{}` both map to JS key `{js_key_str}`",
          struct_def.name,
          prev_tag.ref_str(),
          field_tag.ref_str()
        )));
      }
      let resolved_field_ty = if bindings.is_empty() {
        field_ty.clone()
      } else {
        field_ty.substitute_type_vars(&bindings)
      };
      let field_path = format!("{path}.{}", field_tag.ref_str());
      let value_node = match self.build_value(resolved_field_ty.as_ref(), owner_ns, &field_path, false) {
        Ok(idx) => idx,
        Err(err) => {
          self.direct_stack.remove(&memo_key);
          return Err(err);
        }
      };
      fields.push(JsDictEncodeField {
        calcit_field: field_tag.clone(),
        js_key: Arc::from(js_key_str),
        value_node,
      });
    }

    self.direct_stack.remove(&memo_key);
    self.nodes[node_idx] = Some(JsDictEncodeNode::Struct { type_id, fields });
    Ok(node_idx)
  }
}

fn qualified_struct_id(s: &CalcitStructDef, fallback_ns: &str) -> Arc<str> {
  if let Some(def_ref) = s.definition_ref.as_deref() {
    Arc::from(def_ref)
  } else if !fallback_ns.is_empty() {
    Arc::from(format!("{fallback_ns}/{}", s.name.ref_str()))
  } else {
    Arc::from(s.name.ref_str())
  }
}

fn qualified_enum_id(e: &CalcitEnumDef, fallback_ns: &str) -> Arc<str> {
  if let Some(def_ref) = e.definition_ref() {
    def_ref.clone()
  } else if !fallback_ns.is_empty() {
    Arc::from(format!("{fallback_ns}/{}", e.name().ref_str()))
  } else {
    Arc::from(e.name().ref_str())
  }
}

fn is_core_js_callable(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Struct(s, args) if args.is_empty() => s.definition_ref.as_deref() == Some("calcit.core/JsCallable"),
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      matches!(name.trim_start_matches('\''), "JsCallable" | "calcit.core/JsCallable")
        || ty
          .resolve_to_struct()
          .is_some_and(|s| s.definition_ref.as_deref() == Some("calcit.core/JsCallable"))
    }
    _ => false,
  }
}

fn is_opaque_core_js_struct(s: &CalcitStructDef) -> bool {
  matches!(
    s.definition_ref.as_deref(),
    Some("calcit.core/JsCallable" | "calcit.core/JsValue" | "calcit.core/JsString" | "calcit.core/NativeAsyncCapability")
  )
}

fn qualify_in_ns(raw_ty: &CalcitTypeAnnotation, default_ns: &str) -> Arc<CalcitTypeAnnotation> {
  let arc = Arc::new(raw_ty.clone());
  if default_ns.is_empty() {
    arc
  } else {
    super::type_refs::qualify_namespace_type_refs(arc, default_ns)
  }
}

fn qualify_type_name(name: &str, default_ns: &str) -> Arc<str> {
  let trimmed = name.trim_start_matches('\'');
  if !default_ns.is_empty()
    && let Some((ns, def)) = program::resolve_type_name_in_ns(default_ns, trimmed)
  {
    return Arc::from(format!("{ns}/{def}"));
  }
  if trimmed.contains('/') || default_ns.is_empty() {
    Arc::from(trimmed)
  } else {
    Arc::from(format!("{default_ns}/{trimmed}"))
  }
}

fn is_js_primitive(ty: &CalcitTypeAnnotation) -> bool {
  matches!(
    ty,
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) | CalcitTypeAnnotation::String | CalcitTypeAnnotation::Bool
  )
}

fn is_js_passthrough_member(ty: &CalcitTypeAnnotation, default_ns: &str) -> bool {
  let qualified = qualify_in_ns(ty, default_ns);
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&qualified);
  let member_ty = expanded.as_ref();
  is_js_primitive(member_ty)
    || matches!(member_ty, CalcitTypeAnnotation::JsObject)
    || is_core_js_callable(member_ty)
    || is_external_object_type(member_ty, default_ns)
    || is_external_union_type(member_ty, default_ns)
}

fn resolve_union(ty: &CalcitTypeAnnotation, default_ns: &str) -> Option<Arc<crate::calcit::CalcitUnionDef>> {
  match ty {
    CalcitTypeAnnotation::Union(u) => Some(u.clone()),
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      if let Some(u) = ty.resolve_to_union() {
        return Some(u);
      }
      let qualified_name = qualify_type_name(name, default_ns);
      CalcitTypeAnnotation::TypeRef(qualified_name, Arc::new(vec![])).resolve_to_union()
    }
    _ => ty.resolve_to_union(),
  }
}

fn is_external_object_type(ty: &CalcitTypeAnnotation, default_ns: &str) -> bool {
  match ty {
    CalcitTypeAnnotation::TraitSet(traits) if !traits.is_empty() => traits.iter().all(|t| {
      t.definition_ref
        .as_deref()
        .and_then(|r| r.rsplit_once('/'))
        .and_then(|(ns, def)| program::lookup_def_ffi(ns, def))
        .is_some_and(|ffi| crate::snapshot::ffi_metadata_is_external_object(&ffi))
    }),
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      if ty.resolve_to_external_object_trait_with_ref().is_some() {
        return true;
      }
      let qualified_name = qualify_type_name(name, default_ns);
      CalcitTypeAnnotation::TypeRef(qualified_name, Arc::new(vec![]))
        .resolve_to_external_object_trait_with_ref()
        .is_some()
    }
    _ => ty.resolve_to_external_object_trait_with_ref().is_some(),
  }
}

fn is_external_union_type(ty: &CalcitTypeAnnotation, default_ns: &str) -> bool {
  match ty {
    CalcitTypeAnnotation::Union(u) => u.is_external_union(),
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      if ty.resolve_to_union().is_some_and(|u| u.is_external_union()) {
        return true;
      }
      let qualified_name = qualify_type_name(name, default_ns);
      CalcitTypeAnnotation::TypeRef(qualified_name, Arc::new(vec![]))
        .resolve_to_union()
        .is_some_and(|u| u.is_external_union())
    }
    _ => ty.resolve_to_union().is_some_and(|u| u.is_external_union()),
  }
}

fn is_core_option_enum(enum_def: &CalcitEnumDef) -> bool {
  enum_def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/Option") || enum_def.core_helper_prefix() == Some("option")
}

fn resolve_core_option_inner(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::Enum(enum_def, args) if args.len() == 1 && is_core_option_enum(enum_def) => Some(args[0].clone()),
    CalcitTypeAnnotation::TypeRef(name, args) if args.len() == 1 => {
      let trimmed = name.trim_start_matches('\'');
      if matches!(trimmed, "Option" | "calcit.core/Option") {
        Some(args[0].clone())
      } else if let Some(enum_def) = CalcitTypeAnnotation::TypeRef(Arc::from(trimmed), args.clone()).resolve_to_enum()
        && is_core_option_enum(&enum_def)
      {
        Some(args[0].clone())
      } else {
        None
      }
    }
    _ => None,
  }
}

fn resolve_struct_with_args(
  ty: &CalcitTypeAnnotation,
  default_ns: &str,
) -> Option<(Arc<CalcitStructDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
  match ty {
    CalcitTypeAnnotation::Struct(s, args) => Some((s.clone(), args.to_vec())),
    CalcitTypeAnnotation::TypeRef(name, args) => {
      if let Some(s) = ty.resolve_to_struct() {
        return Some((Arc::new(s), args.to_vec()));
      }
      let qualified_name = qualify_type_name(name, default_ns);
      let qualified = CalcitTypeAnnotation::TypeRef(qualified_name, args.clone());
      if let Some(s) = qualified.resolve_to_struct() {
        return Some((Arc::new(s), args.to_vec()));
      }
      None
    }
    _ => None,
  }
}

fn resolve_enum_with_args(ty: &CalcitTypeAnnotation, default_ns: &str) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
  match ty {
    CalcitTypeAnnotation::Enum(e, args) => Some((e.clone(), args.to_vec())),
    CalcitTypeAnnotation::TypeRef(name, args) => {
      if let Some(e) = ty.resolve_to_enum() {
        return Some((Arc::new(e), args.to_vec()));
      }
      let qualified_name = qualify_type_name(name, default_ns);
      let qualified = CalcitTypeAnnotation::TypeRef(qualified_name, args.clone());
      if let Some(e) = qualified.resolve_to_enum() {
        return Some((Arc::new(e), args.to_vec()));
      }
      None
    }
    _ => None,
  }
}

fn nominal_implements_js_dict_scalar(
  ty: &CalcitTypeAnnotation,
  target_struct: Option<&Arc<CalcitStructDef>>,
  target_enum: Option<&Arc<CalcitEnumDef>>,
) -> bool {
  let scalar_trait = CalcitTrait::new_reference("calcit.core/JsDictScalar");
  if ty.satisfies_trait_bound(&scalar_trait) {
    return true;
  }
  let target_ref = target_struct
    .and_then(|s| s.definition_ref.as_deref())
    .or_else(|| target_enum.and_then(|e| e.definition_ref().map(|r| r.as_ref())));
  let target_short = target_struct
    .map(|s| s.name.ref_str())
    .or_else(|| target_enum.map(|e| e.name().ref_str()));
  let Some(target_short) = target_short else {
    return false;
  };
  let Ok(prgm) = program::PROGRAM_CODE_DATA.read() else {
    return false;
  };
  for (ns, file_data) in prgm.iter() {
    for entry in file_data.defs.values() {
      let Calcit::List(items) = &entry.code else {
        continue;
      };
      let is_defimpl = match items.first() {
        Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "defimpl",
        Some(Calcit::Import(imp)) => imp.ns.as_ref() == CORE_NS && imp.def.as_ref() == "defimpl",
        _ => false,
      };
      if !is_defimpl {
        continue;
      }
      let Some(target_node) = items.get(1) else {
        continue;
      };
      let Some(trait_node) = items.get(2) else {
        continue;
      };
      let trait_matches = match trait_node {
        Calcit::Symbol { sym, .. } => {
          let s = sym.trim_start_matches('\'');
          s == "JsDictScalar" || s == "calcit.core/JsDictScalar"
        }
        Calcit::Import(imp) => imp.ns.as_ref() == CORE_NS && imp.def.as_ref() == "JsDictScalar",
        Calcit::Trait(t) => t.definition_ref.as_deref() == Some("calcit.core/JsDictScalar"),
        _ => false,
      };
      if !trait_matches {
        continue;
      }
      let target_matches = match target_node {
        Calcit::Symbol { sym, .. } => {
          let s = sym.trim_start_matches('\'');
          if let Some(tr) = target_ref {
            s == tr || format!("{ns}/{s}") == tr
          } else {
            s == target_short
          }
        }
        Calcit::Import(imp) => {
          let full = format!("{}/{}", imp.ns, imp.def);
          if let Some(tr) = target_ref {
            full == tr
          } else {
            imp.def.as_ref() == target_short
          }
        }
        Calcit::StructDef(sd) => target_struct.is_some_and(|s| CalcitStructDef::same_identity(sd, s)),
        Calcit::EnumDef(ed) => target_enum.is_some_and(|e| CalcitEnumDef::same_identity(ed, e)),
        _ => false,
      };
      if target_matches {
        return true;
      }
    }
  }
  false
}
