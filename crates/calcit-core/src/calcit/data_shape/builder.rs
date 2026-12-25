use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use super::{DataShapeError, DataShapeGraph, DataShapeNode};
use crate::calcit::type_annotation::{TypeBindings, type_alias_declaration, validate_runtime_generic_where_bounds};
use crate::calcit::{CORE_NS, CalcitEnumDef, CalcitStructDef, CalcitTypeAnnotation, CalcitUnionDef, resolve_type_slot};
use crate::program;

struct GraphBuilder {
  nodes: Vec<Option<DataShapeNode>>,
  nominal_nodes: HashMap<String, usize>,
  resolving_aliases: HashSet<String>,
  alias_arguments: Vec<(usize, HashSet<String>, String)>,
  resolving_slots: HashSet<String>,
  path: Vec<String>,
  allow_dynamic: bool,
  allow_ffi_resource: bool,
  use_map_option: bool,
  allow_legacy_nested_option: bool,
}

fn is_option_shape_node(node: &DataShapeNode) -> bool {
  match node {
    DataShapeNode::MapOption { .. } => true,
    DataShapeNode::Enum { nominal, nominal_path, .. } => {
      nominal_path
        .as_ref()
        .is_some_and(|(ns, def)| ns.as_ref() == CORE_NS && def.as_ref() == "Option")
        || nominal.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/Option")
    }
    _ => false,
  }
}

impl DataShapeGraph {
  pub(super) fn build_with_options(
    target: &CalcitTypeAnnotation,
    default_ns: &str,
    allow_dynamic: bool,
    allow_ffi_resource: bool,
    use_map_option: bool,
    allow_legacy_nested_option: bool,
  ) -> Result<Self, DataShapeError> {
    let mut builder = GraphBuilder {
      nodes: vec![],
      nominal_nodes: HashMap::new(),
      resolving_aliases: HashSet::new(),
      alias_arguments: Vec::new(),
      resolving_slots: HashSet::new(),
      path: Vec::new(),
      allow_dynamic,
      allow_ffi_resource,
      use_map_option,
      allow_legacy_nested_option,
    };
    let root = builder.build_type(target, default_ns)?;
    let nodes = builder
      .nodes
      .into_iter()
      .enumerate()
      .map(|(idx, node)| node.ok_or_else(|| DataShapeError::new(format!("data shape node #{idx} was not completed"))))
      .collect::<Result<Vec<_>, _>>()?;
    Self::from_nodes(root, nodes)
  }
}

impl GraphBuilder {
  fn push(&mut self, node: DataShapeNode) -> usize {
    let id = self.nodes.len();
    self.nodes.push(Some(node));
    id
  }

  fn current_path(&self) -> String {
    self.path.join(" -> ")
  }

  fn attach_path(&self, err: DataShapeError) -> DataShapeError {
    if self.path.is_empty() {
      err
    } else {
      err.with_path(&self.current_path())
    }
  }

  fn build_child_type(
    &mut self,
    segment: impl Into<String>,
    target: &CalcitTypeAnnotation,
    default_ns: &str,
  ) -> Result<usize, DataShapeError> {
    self.path.push(segment.into());
    let result = self.build_type(target, default_ns);
    self.path.pop();
    result
  }

  fn build_type(&mut self, target: &CalcitTypeAnnotation, default_ns: &str) -> Result<usize, DataShapeError> {
    let address = std::ptr::from_ref(target) as usize;
    // Substitution preserves argument Arcs. An argument is evaluated in the
    // caller's alias context, not in the declaration that received it. This
    // permits finite F<F<T>> while still rejecting recursion in F's body.
    if let Some((_, context, caller_ns)) = self.alias_arguments.iter().rev().find(|(argument, _, _)| *argument == address) {
      let caller_ns = caller_ns.clone();
      let previous = std::mem::replace(&mut self.resolving_aliases, context.clone());
      let result = self.build_type_inner(target, &caller_ns);
      self.resolving_aliases = previous;
      return result;
    }
    self.build_type_inner(target, default_ns)
  }

  fn build_type_inner(&mut self, target: &CalcitTypeAnnotation, default_ns: &str) -> Result<usize, DataShapeError> {
    match target {
      CalcitTypeAnnotation::Never => Err(unsupported_type("inferred uninhabited payload has no decodable value")),
      CalcitTypeAnnotation::Nil => Ok(self.push(DataShapeNode::Nil)),
      CalcitTypeAnnotation::Unit => Ok(self.push(DataShapeNode::Unit)),
      CalcitTypeAnnotation::Bool => Ok(self.push(DataShapeNode::Bool)),
      CalcitTypeAnnotation::Number => Ok(self.push(DataShapeNode::Number)),
      CalcitTypeAnnotation::Numeric(kind) => Ok(self.push(DataShapeNode::Numeric(*kind))),
      CalcitTypeAnnotation::String => Ok(self.push(DataShapeNode::String)),
      CalcitTypeAnnotation::Symbol => Ok(self.push(DataShapeNode::Symbol)),
      CalcitTypeAnnotation::Tag => Ok(self.push(DataShapeNode::Tag)),
      CalcitTypeAnnotation::BufList(_) => Err(self.attach_path(
        unsupported_type("BufList is mutable runtime storage").with_hint("convert BufList to an immutable List before serialization"),
      )),
      CalcitTypeAnnotation::Buffer => Ok(self.push(DataShapeNode::Buffer)),
      CalcitTypeAnnotation::CirruQuote => Ok(self.push(DataShapeNode::CirruQuote)),
      CalcitTypeAnnotation::List(inner) => {
        let inner = self.build_child_type("List<item>", inner, default_ns)?;
        Ok(self.push(DataShapeNode::List(inner)))
      }
      CalcitTypeAnnotation::Set(inner) => {
        let inner = self.build_child_type("Set<item>", inner, default_ns)?;
        Ok(self.push(DataShapeNode::Set(inner)))
      }
      CalcitTypeAnnotation::Tuple(slots) => {
        let mut items = Vec::with_capacity(slots.len());
        for (idx, slot) in slots.iter().enumerate() {
          items.push(self.build_child_type(format!("Tuple[{idx}]"), slot, default_ns)?);
        }
        Ok(self.push(DataShapeNode::Tuple(items)))
      }
      CalcitTypeAnnotation::Map(key, value) => {
        let key = self.build_child_type("Map<key>", key, default_ns)?;
        let value = self.build_child_type("Map<value>", value, default_ns)?;
        Ok(self.push(DataShapeNode::Map { key, value }))
      }
      CalcitTypeAnnotation::Ref(inner, _) => {
        let inner = self.build_child_type("Ref<inner>", inner, default_ns)?;
        Ok(self.push(DataShapeNode::Ref(inner)))
      }
      CalcitTypeAnnotation::Struct(nominal, args) => {
        let path = nominal
          .definition_ref
          .as_deref()
          .and_then(split_nominal_path)
          .or_else(|| infer_nominal_path(default_ns, nominal.name.ref_str()));
        self.build_struct(nominal.clone(), args, path, default_ns)
      }
      CalcitTypeAnnotation::Enum(nominal, args) if self.use_map_option && target.is_option_type() => {
        if args.len() != 1 {
          return Err(DataShapeError::new("Option requires one type argument"));
        }
        let inner = &args[0];
        if inner.is_option_type() && !self.allow_legacy_nested_option {
          return Err(
            self.attach_path(
              DataShapeError::new("nested Option<Option<T>> is not supported by decode-map-as")
                .with_hint("wrap the inner Option in a nominal Struct or Enum so nested :none/:some values stay unambiguous"),
            ),
          );
        }
        let inner_id = self.build_child_type("Option<some>", inner, default_ns)?;
        if matches!(self.nodes.get(inner_id), Some(Some(node)) if is_option_shape_node(node)) {
          if self.allow_legacy_nested_option {
            return Ok(self.push(DataShapeNode::Enum {
              nominal: nominal.clone(),
              nominal_path: Some((Arc::from(CORE_NS), Arc::from("Option"))),
              type_args: Arc::from(args.as_slice()),
              variants: vec![(EdnTag::new("none"), vec![]), (EdnTag::new("some"), vec![inner_id])],
            }));
          }
          return Err(
            self.attach_path(
              DataShapeError::new("nested Option<Option<T>> is not supported by decode-map-as")
                .with_hint("wrap the inner Option in a nominal Struct or Enum so nested :none/:some values stay unambiguous"),
            ),
          );
        }
        Ok(self.push(DataShapeNode::MapOption {
          nominal: nominal.clone(),
          nominal_path: Some((Arc::from(CORE_NS), Arc::from("Option"))),
          inner: inner_id,
        }))
      }
      CalcitTypeAnnotation::Enum(nominal, args) => {
        let path = nominal
          .definition_ref()
          .map(AsRef::as_ref)
          .and_then(split_nominal_path)
          .or_else(|| infer_nominal_path(default_ns, nominal.name().ref_str()));
        self.build_enum(nominal.clone(), args, path, default_ns)
      }
      CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::EnumDef(_) => Err(unsupported_type(
        "type-definition values are not closed application data; use the corresponding Struct or Enum instance type",
      )),
      CalcitTypeAnnotation::TypeRef(name, args) if self.use_map_option && target.is_option_type() => {
        if args.len() != 1 {
          return Err(DataShapeError::new("Option requires one type argument"));
        }
        let inner = &args[0];
        let (ns, def) = qualify_type_ref(name, default_ns);
        if ns.as_ref() != CORE_NS || def.as_ref() != "Option" {
          return Err(DataShapeError::new("Option must resolve to calcit.core/Option"));
        }
        let qualified = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), args.clone());
        let Some(nominal) = qualified.resolve_to_enum() else {
          return Err(DataShapeError::new("Option must resolve to calcit.core/Option"));
        };
        if inner.is_option_type() && !self.allow_legacy_nested_option {
          return Err(
            self.attach_path(
              DataShapeError::new("nested Option<Option<T>> is not supported by decode-map-as")
                .with_hint("wrap the inner Option in a nominal Struct or Enum so nested :none/:some values stay unambiguous"),
            ),
          );
        }
        let inner_id = self.build_child_type("Option<some>", inner, default_ns)?;
        if matches!(self.nodes.get(inner_id), Some(Some(node)) if is_option_shape_node(node)) {
          if self.allow_legacy_nested_option {
            return Ok(self.push(DataShapeNode::Enum {
              nominal: Arc::new(nominal),
              nominal_path: Some((ns, def)),
              type_args: Arc::from(args.as_slice()),
              variants: vec![(EdnTag::new("none"), vec![]), (EdnTag::new("some"), vec![inner_id])],
            }));
          }
          return Err(
            self.attach_path(
              DataShapeError::new("nested Option<Option<T>> is not supported by decode-map-as")
                .with_hint("wrap the inner Option in a nominal Struct or Enum so nested :none/:some values stay unambiguous"),
            ),
          );
        }
        Ok(self.push(DataShapeNode::MapOption {
          nominal: Arc::new(nominal),
          nominal_path: Some((ns, def)),
          inner: inner_id,
        }))
      }
      CalcitTypeAnnotation::TypeRef(name, args) => self.build_named(name, args, default_ns),
      CalcitTypeAnnotation::TypeSlot(name) => match resolve_type_slot(name) {
        Some(resolved) => {
          let slot_key = name.to_string();
          if !self.resolving_slots.insert(slot_key.clone()) {
            return Err(DataShapeError::new(format!("recursive type slot `*{name}`")));
          }
          let result = self.build_type(&resolved, default_ns);
          self.resolving_slots.remove(&slot_key);
          result
        }
        None => Err(DataShapeError::new(format!("unbound type slot `*{name}`"))),
      },
      CalcitTypeAnnotation::Dynamic if self.allow_dynamic => Ok(self.push(DataShapeNode::Dynamic)),
      CalcitTypeAnnotation::Dynamic => Err(
        self.attach_path(
          unsupported_type("Dynamic is forbidden in a closed data shape")
            .with_hint("narrow Dynamic to a concrete type, or decode/encode via EdnValue"),
        ),
      ),
      CalcitTypeAnnotation::TypeVar(name) => Err(self.attach_path(unsupported_type(&format!("generic variable '{name} is not bound")))),
      CalcitTypeAnnotation::AssocType(base, assoc, args) => {
        let projected = CalcitTypeAnnotation::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
        if projected.as_ref() == target {
          Err(self.attach_path(unsupported_type(&format!(
            "associated type `{}::{}` is not bound",
            base.to_brief_string(),
            assoc.ref_str()
          ))))
        } else {
          self.build_type(&projected, default_ns)
        }
      }
      CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Fn(_) => Err(
        self.attach_path(
          unsupported_type("function values are not closed data")
            .with_hint("functions cannot be serialized; omit them or represent behavior as a serializable data Enum"),
        ),
      ),
      CalcitTypeAnnotation::Method => Err(self.attach_path(unsupported_type("method selectors are not closed data"))),
      CalcitTypeAnnotation::Macro(_) | CalcitTypeAnnotation::Syntax(_) => {
        Err(self.attach_path(unsupported_type("compile-time macro syntax contracts are not application data")))
      }
      CalcitTypeAnnotation::TraitSet(_) | CalcitTypeAnnotation::DynTrait(_) => {
        Err(self.attach_path(unsupported_type("trait constraints are not data shapes")))
      }
      CalcitTypeAnnotation::FfiResource if self.allow_ffi_resource => Ok(self.push(DataShapeNode::FfiResource)),
      CalcitTypeAnnotation::JsObject | CalcitTypeAnnotation::FfiResource => match target.host_target() {
        Some(crate::ffi_boundary::HostTarget::Js) => Err(
          self.attach_path(
            unsupported_type("JsObject is an opaque host value")
              .with_hint("narrow or convert opaque JS host values to Calcit data at the :js-ffi boundary first"),
          ),
        ),
        Some(crate::ffi_boundary::HostTarget::Native) => Err(
          self.attach_path(
            unsupported_type("FfiResource is an opaque non-serializable native resource")
              .with_hint("extract serializable fields from the FfiResource handle before serialization"),
          ),
        ),
        Some(crate::ffi_boundary::HostTarget::Wasm) | None => unreachable!("host-target partition covers JsObject and FfiResource"),
      },
      CalcitTypeAnnotation::Any => Err(
        self.attach_path(
          unsupported_type("closed Any carries arbitrary typed payloads and cannot be decoded or encoded via DataShape")
            .with_hint("replace closed Any with a concrete type, nominal Enum, or defunion before serialization"),
        ),
      ),
      CalcitTypeAnnotation::Nullable(_) => Err(
        self.attach_path(
          unsupported_type("JsNullish is an opaque JavaScript boundary value")
            .with_hint("narrow or convert opaque JS host values to Calcit data at the :js-ffi boundary first"),
        ),
      ),
      CalcitTypeAnnotation::JsPromise(_) => Err(
        self.attach_path(
          unsupported_type("JsPromise is an opaque JavaScript host Promise handle")
            .with_hint("await the JsPromise and serialize its resolved Calcit value instead"),
        ),
      ),
      CalcitTypeAnnotation::Union(_)
      | CalcitTypeAnnotation::TraitDef(_)
      | CalcitTypeAnnotation::ImplDef(_)
      | CalcitTypeAnnotation::OpenFamily(_) => Err(unsupported_type(&format!("type `{}` has no data shape", target.to_brief_string()))),
      CalcitTypeAnnotation::Variadic(_) => Err(unsupported_type("Variadic is a function parameter constraint")),
    }
  }

  fn build_named(&mut self, name: &str, args: &[Arc<CalcitTypeAnnotation>], default_ns: &str) -> Result<usize, DataShapeError> {
    let (ns, def) = qualify_type_ref(name, default_ns);
    let qualified = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(args.to_vec()));
    if let Some(struct_def) = qualified.resolve_to_struct() {
      return self.build_struct(Arc::new(struct_def), args, Some((ns, def)), default_ns);
    }
    if let Some(enum_def) = qualified.resolve_to_enum() {
      return self.build_enum(Arc::new(enum_def), args, Some((ns, def)), default_ns);
    }
    if let Some(union_def) = qualified.resolve_to_union() {
      return self.build_union(union_def, ns, def);
    }

    let alias = if let Some(alias) = type_alias_declaration(&format!("{ns}/{def}")) {
      if alias.generics.len() != args.len() {
        return Err(DataShapeError::new(format!(
          "type alias `{ns}/{def}` expects {} type arguments, got {}",
          alias.generics.len(),
          args.len()
        )));
      }
      Some(alias.expand(&ns, args))
    } else {
      let schema = program::lookup_def_schema(&ns, &def);
      if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
        || matches!(schema.as_ref(), CalcitTypeAnnotation::TypeRef(schema_name, _) if schema_name.as_ref() == name)
      {
        None
      } else {
        if !args.is_empty() {
          return Err(DataShapeError::new(format!(
            "cannot apply generic arguments to type alias `{ns}/{def}`"
          )));
        }
        Some(schema)
      }
    };
    if let Some(alias) = alias {
      let alias_key = format!("{ns}/{def}");
      let argument_context = self.resolving_aliases.clone();
      if !self.resolving_aliases.insert(alias_key.clone()) {
        return Err(DataShapeError::new(format!(
          "recursive type alias `{alias_key}`; recursive data must use a nominal struct or enum"
        )));
      }
      let argument_base = self.alias_arguments.len();
      self.alias_arguments.extend(
        args
          .iter()
          .map(|arg| (Arc::as_ptr(arg) as usize, argument_context.clone(), default_ns.to_owned())),
      );
      let result = self.build_type(alias.as_ref(), &ns);
      self.alias_arguments.truncate(argument_base);
      self.resolving_aliases.remove(&alias_key);
      return result;
    }

    Err(DataShapeError::new(format!("cannot resolve named type `{ns}/{def}`")))
  }

  /// A union shape lists one node per checked member (nested unions are
  /// already flattened). Named members resolve through their own definition
  /// path; checked annotations already qualify short references and retain type arguments.
  fn build_union(&mut self, union_def: Arc<CalcitUnionDef>, ns: Arc<str>, def: Arc<str>) -> Result<usize, DataShapeError> {
    let key = format!("union:{ns}/{def}");
    if let Some(existing) = self.nominal_nodes.get(&key) {
      return Ok(*existing);
    }
    let members = union_def
      .checked_members()
      .map_err(|message| DataShapeError::new(format!("cannot derive `{ns}/{def}`: {message}")))?;
    let node_id = self.nodes.len();
    self.nodes.push(None);
    self.nominal_nodes.insert(key, node_id);
    let mut member_nodes = Vec::with_capacity(members.len());
    for (idx, member) in members.iter().enumerate() {
      let member_node = self.build_child_type(
        format!("Union:{}[{idx}]", union_def.name.ref_str()),
        member.annotation.as_ref(),
        &ns,
      )?;
      member_nodes.push(member_node);
    }
    self.nodes[node_id] = Some(DataShapeNode::Union {
      name: Arc::from(union_def.name.ref_str()),
      nominal_path: Some((ns, def)),
      members: member_nodes,
    });
    Ok(node_id)
  }

  fn build_struct(
    &mut self,
    nominal: Arc<CalcitStructDef>,
    args: &[Arc<CalcitTypeAnnotation>],
    nominal_path: Option<(Arc<str>, Arc<str>)>,
    default_ns: &str,
  ) -> Result<usize, DataShapeError> {
    if nominal.definition_ref.as_deref() == Some("calcit.core/JsCallable")
      || nominal_path
        .as_ref()
        .is_some_and(|(ns, def)| ns.as_ref() == CORE_NS && def.as_ref() == "JsCallable")
    {
      return Err(unsupported_type(
        "JsCallable is an opaque JavaScript callable handle; validate a JS function with `js-callable` at the `:js-ffi` boundary",
      ));
    }
    if nominal.definition_ref.as_deref() == Some("calcit.core/JsValue")
      || nominal_path
        .as_ref()
        .is_some_and(|(ns, def)| ns.as_ref() == CORE_NS && def.as_ref() == "JsValue")
    {
      return Err(unsupported_type(
        "JsValue is an opaque JavaScript host value; narrow it with `js-value:as-*` or `js-value:nullish?` at the `:js-ffi` boundary",
      ));
    }
    if nominal.definition_ref.as_deref() == Some("calcit.core/NativeAsyncCapability")
      || nominal_path
        .as_ref()
        .is_some_and(|(ns, def)| ns.as_ref() == CORE_NS && def.as_ref() == "NativeAsyncCapability")
    {
      return Err(unsupported_type(
        "NativeAsyncCapability is an opaque native async host capability handle and cannot be decoded or serialized",
      ));
    }
    validate_generic_application(&nominal.name.to_string(), &nominal.generics, args)?;
    if nominal.fields.len() != nominal.field_types.len() {
      return Err(DataShapeError::new(format!(
        "cannot derive `{}`: {} fields but {} field types",
        nominal.name,
        nominal.fields.len(),
        nominal.field_types.len()
      )));
    }
    let owner_ns = nominal_path.as_ref().map(|(ns, _)| ns.as_ref()).unwrap_or(default_ns);
    for arg in args.iter() {
      self.build_type(arg, default_ns)?;
    }
    let bindings = generic_bindings(&nominal.generics, args);
    validate_runtime_generic_where_bounds(&bindings, nominal.where_bounds.as_ref())
      .map_err(|message| DataShapeError::new(format!("cannot derive `{}`: {message}", nominal.name)))?;
    let key = nominal_key("struct", &nominal.name, args, nominal_path.as_ref(), owner_ns, default_ns);
    if let Some(existing) = self.nominal_nodes.get(&key) {
      return Ok(*existing);
    }
    let node_id = self.nodes.len();
    self.nodes.push(None);
    self.nominal_nodes.insert(key, node_id);

    let argument_base = self.push_argument_contexts(args, default_ns);
    let mut fields = Vec::with_capacity(nominal.fields.len());
    for (field, field_type) in nominal.fields.iter().zip(nominal.field_types.iter()) {
      let resolved = field_type.substitute_type_vars(&bindings);
      let field_node = match self.build_child_type(format!("{}.:{field}", nominal.name), resolved.as_ref(), owner_ns) {
        Ok(node) => node,
        Err(err) => {
          self.alias_arguments.truncate(argument_base);
          return Err(err);
        }
      };
      fields.push((field.clone(), field_node));
    }
    self.alias_arguments.truncate(argument_base);
    self.nodes[node_id] = Some(DataShapeNode::Struct {
      nominal,
      nominal_path,
      type_args: Arc::from(args),
      fields,
    });
    Ok(node_id)
  }

  fn build_enum(
    &mut self,
    nominal: Arc<CalcitEnumDef>,
    args: &[Arc<CalcitTypeAnnotation>],
    nominal_path: Option<(Arc<str>, Arc<str>)>,
    default_ns: &str,
  ) -> Result<usize, DataShapeError> {
    validate_generic_application(&nominal.name().to_string(), nominal.generics(), args)?;
    let owner_ns = nominal_path.as_ref().map(|(ns, _)| ns.as_ref()).unwrap_or(default_ns);
    for arg in args.iter() {
      self.build_type(arg, default_ns)?;
    }
    let bindings = generic_bindings(nominal.generics(), args);
    validate_runtime_generic_where_bounds(&bindings, nominal.where_bounds())
      .map_err(|message| DataShapeError::new(format!("cannot derive `{}`: {message}", nominal.name())))?;
    let key = nominal_key("enum", nominal.name(), args, nominal_path.as_ref(), owner_ns, default_ns);
    if let Some(existing) = self.nominal_nodes.get(&key) {
      return Ok(*existing);
    }
    let node_id = self.nodes.len();
    self.nodes.push(None);
    self.nominal_nodes.insert(key, node_id);

    let argument_base = self.push_argument_contexts(args, default_ns);
    let mut variants = Vec::with_capacity(nominal.variants().len());
    for variant in nominal.variants() {
      let mut payloads = Vec::with_capacity(variant.payload_types().len());
      let payload_count = variant.payload_types().len();
      for (payload_idx, payload_type) in variant.payload_types().iter().enumerate() {
        let resolved = payload_type.substitute_type_vars(&bindings);
        let segment = if payload_count > 1 {
          format!("{}:::{}[{payload_idx}]", nominal.name(), variant.tag)
        } else {
          format!("{}:::{}", nominal.name(), variant.tag)
        };
        match self.build_child_type(segment, resolved.as_ref(), owner_ns) {
          Ok(node) => payloads.push(node),
          Err(err) => {
            self.alias_arguments.truncate(argument_base);
            return Err(err);
          }
        }
      }
      variants.push((variant.tag.clone(), payloads));
    }
    self.alias_arguments.truncate(argument_base);
    self.nodes[node_id] = Some(DataShapeNode::Enum {
      nominal,
      nominal_path,
      type_args: Arc::from(args),
      variants,
    });
    Ok(node_id)
  }

  /// Record caller namespace and alias context for forwarded generic arguments
  /// that do not already carry provenance from an enclosing alias expansion.
  fn push_argument_contexts(&mut self, args: &[Arc<CalcitTypeAnnotation>], default_ns: &str) -> usize {
    let argument_base = self.alias_arguments.len();
    let argument_context = self.resolving_aliases.clone();
    for arg in args {
      let ptr = Arc::as_ptr(arg) as usize;
      if !self.alias_arguments.iter().any(|(existing, _, _)| *existing == ptr) {
        self.alias_arguments.push((ptr, argument_context.clone(), default_ns.to_owned()));
      }
    }
    argument_base
  }
}

fn validate_generic_application(name: &str, generics: &[Arc<str>], args: &[Arc<CalcitTypeAnnotation>]) -> Result<(), DataShapeError> {
  if generics.len() != args.len() {
    return Err(DataShapeError::new(format!(
      "expected {} generic argument(s) for `{name}`, got {}",
      generics.len(),
      args.len()
    )));
  }
  Ok(())
}

fn generic_bindings(generics: &[Arc<str>], args: &[Arc<CalcitTypeAnnotation>]) -> TypeBindings {
  generics.iter().cloned().zip(args.iter().cloned()).collect()
}

/// Qualify a type name through the namespace's imports, so `:as` aliases,
/// `:refer` names and full paths reach the same nominal declaration.
fn qualify_type_ref(name: &str, default_ns: &str) -> (Arc<str>, Arc<str>) {
  program::resolve_type_name_in_ns(default_ns, name).unwrap_or_else(|| {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    (Arc::from(CORE_NS), Arc::from(stripped))
  })
}

fn infer_nominal_path(default_ns: &str, name: &str) -> Option<(Arc<str>, Arc<str>)> {
  if program::has_def_code(default_ns, name) {
    Some((Arc::from(default_ns), Arc::from(name)))
  } else if program::has_def_code(CORE_NS, name) {
    Some((Arc::from(CORE_NS), Arc::from(name)))
  } else {
    None
  }
}

fn split_nominal_path(path: &str) -> Option<(Arc<str>, Arc<str>)> {
  path
    .rsplit_once('/')
    .map(|(namespace, definition)| (Arc::from(namespace), Arc::from(definition)))
}

fn render_type_arg_key(ty: &CalcitTypeAnnotation, default_ns: &str) -> String {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let (ns, def) = qualify_type_ref(name, default_ns);
      if args.is_empty() {
        format!("{ns}/{def}")
      } else {
        let inner = args
          .iter()
          .map(|arg| render_type_arg_key(arg, default_ns))
          .collect::<Vec<_>>()
          .join(",");
        format!("{ns}/{def}<{inner}>")
      }
    }
    CalcitTypeAnnotation::List(inner) => format!("List<{}>", render_type_arg_key(inner, default_ns)),
    CalcitTypeAnnotation::Set(inner) => format!("Set<{}>", render_type_arg_key(inner, default_ns)),
    CalcitTypeAnnotation::Tuple(items) => {
      let inner = items
        .iter()
        .map(|item| render_type_arg_key(item, default_ns))
        .collect::<Vec<_>>()
        .join(",");
      format!("Tuple<{inner}>")
    }
    CalcitTypeAnnotation::Map(k, v) => {
      format!("Map<{},{}>", render_type_arg_key(k, default_ns), render_type_arg_key(v, default_ns))
    }
    CalcitTypeAnnotation::Ref(inner, _) => format!("Ref<{}>", render_type_arg_key(inner, default_ns)),
    _ => ty.to_brief_string(),
  }
}

fn nominal_key(
  kind: &str,
  name: &EdnTag,
  args: &[Arc<CalcitTypeAnnotation>],
  path: Option<&(Arc<str>, Arc<str>)>,
  owner_ns: &str,
  arg_ns: &str,
) -> String {
  let identity = path
    .map(|(ns, def)| format!("{ns}/{def}"))
    .unwrap_or_else(|| format!("{owner_ns}/{}", name.ref_str()));
  let rendered_args = args
    .iter()
    .map(|arg| render_type_arg_key(arg, arg_ns))
    .collect::<Vec<_>>()
    .join(",");
  format!("{kind}:{identity}<{rendered_args}>")
}

fn unsupported_type(reason: &str) -> DataShapeError {
  DataShapeError::new(format!("cannot derive a closed data shape: {reason}"))
}
