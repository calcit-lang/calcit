use super::super::*;

impl CalcitTypeAnnotation {
  /// Resolve a `TypeRef` via value aliases first so nominal definitions keep their value semantics
  /// instead of collapsing to constructor `:schema` metadata (`StructDef`/`EnumDef`/`Custom`).
  pub(in super::super) fn resolve_value_or_schema_alias(&self, name: &str, args: &[Arc<Self>]) -> Option<Arc<Self>> {
    let expanded = Self::expand_value_type_aliases(&Arc::new(self.clone()));
    (expanded.as_ref() != self)
      .then_some(expanded)
      .or_else(|| self.resolve_schema_alias())
      .or_else(|| resolve_type_ref_as_schema(name, args))
  }

  /// Resolve this type annotation to a `Fn` type, unwrapping Optional/TypeRef/TypeSlot layers.
  pub fn resolve_to_fn(&self) -> Option<Arc<CalcitFnTypeAnnotation>> {
    self.resolve_fn_with_optionality().map(|(signature, _)| signature)
  }

  /// Resolve a callable only when no Optional layer remains along its alias chain.
  pub fn resolve_to_nonoptional_fn(&self) -> Option<Arc<CalcitFnTypeAnnotation>> {
    self
      .resolve_fn_with_optionality()
      .and_then(|(signature, optional)| (!optional).then_some(signature))
  }

  pub(in super::super) fn resolve_fn_with_optionality(&self) -> Option<(Arc<CalcitFnTypeAnnotation>, bool)> {
    fn resolve(
      annotation: &CalcitTypeAnnotation,
      visited: &mut HashSet<String>,
      depth: usize,
    ) -> Option<(Arc<CalcitFnTypeAnnotation>, bool)> {
      if depth >= TYPE_DIAGNOSTIC_DEPTH_LIMIT {
        return None;
      }
      match annotation {
        CalcitTypeAnnotation::Fn(fn_annot) => Some((fn_annot.clone(), false)),
        CalcitTypeAnnotation::TypeRef(name, args) => {
          let stripped = name.trim_start_matches('\'').trim_start_matches(':');
          let key = format!("type:{stripped}");
          if !visited.insert(key) {
            return None;
          }
          if is_type_alias_definition(stripped) {
            // `deftype` already binds its own generics to `args`.
            let schema = resolve_type_ref_as_schema(stripped, args)?;
            return resolve(&schema, visited, depth + 1);
          }
          let schema = resolve_type_ref_as_schema(stripped, &[])?;
          let (signature, optional) = resolve(&schema, visited, depth + 1)?;
          if signature.generics.len() != args.len() {
            return None;
          }
          if args.is_empty() {
            return Some((signature, optional));
          }
          let bindings: TypeBindings = signature.generics.iter().cloned().zip(args.iter().cloned()).collect();
          validate_runtime_generic_where_bounds(&bindings, &signature.where_bounds).ok()?;
          let specialized = CalcitTypeAnnotation::Fn(signature).substitute_type_vars(&bindings);
          let CalcitTypeAnnotation::Fn(specialized) = specialized.as_ref() else {
            return None;
          };
          let mut specialized = specialized.as_ref().clone();
          specialized.generics = Arc::new(vec![]);
          specialized.where_bounds = Arc::new(vec![]);
          Some((Arc::new(specialized), optional))
        }
        CalcitTypeAnnotation::TypeSlot(name) => {
          let key = format!("slot:{name}");
          if !visited.insert(key) {
            return None;
          }
          resolve_type_slot(name).and_then(|bound| resolve(&bound, visited, depth + 1))
        }
        CalcitTypeAnnotation::AssocType(base, assoc, args) => {
          let projected = CalcitTypeAnnotation::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
          if projected.as_ref() == annotation {
            None
          } else {
            resolve(&projected, visited, depth + 1)
          }
        }
        _ => None,
      }
    }
    resolve(self, &mut HashSet::new(), 0)
  }

  /// The schema a `TypeRef` names when its definition is a plain schema alias,
  /// such as `Coord` declared with schema `List Number` (#2590). Nominal
  /// definitions (structs, enums, unions) carry no such schema and stay `None`.
  /// Alias chains are followed to the first non-alias schema; a cycle yields `None`.
  pub(crate) fn resolve_schema_alias(&self) -> Option<Arc<Self>> {
    let mut visited = Vec::new();
    let mut current: Option<Arc<Self>> = None;
    loop {
      let node = current.as_deref().unwrap_or(self);
      let Self::TypeRef(name, args) = node else {
        return current;
      };
      let name = name.trim_start_matches('\'').trim_start_matches(':');
      // A generic alias may legitimately wrap itself with different arguments,
      // such as Id<Id<Number>>. Reject repeated applications, not just names,
      // and bound aliases whose arguments grow on every expansion.
      if (!args.is_empty() && !is_type_alias_definition(name)) || visited.len() >= 256 || visited.contains(node) {
        return None;
      }
      visited.push(node.clone());
      current = Some(resolve_type_ref_as_schema(name, args)?);
    }
  }

  /// The schema a plain alias names, or the type itself when it is not one,
  /// so shape-directed checks see `Vec3` as the `Tuple Number Number Number`
  /// it aliases.
  pub fn expand_schema_alias(type_value: &Arc<Self>) -> Arc<Self> {
    match type_value.as_ref() {
      Self::TypeRef(..) => type_value.resolve_schema_alias().unwrap_or_else(|| type_value.clone()),
      _ => type_value.clone(),
    }
  }

  // Slot bindings may name values with schemas or nominal type definitions.
  // Expand only the former; a definition's schema denotes its constructor,
  // not an instance of that nominal type.
  pub(in super::super) fn expand_slot_schema_alias(type_value: &Arc<Self>) -> Arc<Self> {
    let expanded = Self::expand_schema_alias(type_value);
    // An explicit open family describes instances, not a nominal constructor.
    if expanded.open_family_name().is_none()
      && matches!(
        expanded.as_ref(),
        Self::EnumDef(_) | Self::StructDef(_) | Self::TraitDef(_) | Self::ImplDef(_) | Self::OpenFamily(_)
      )
    {
      type_value.clone()
    } else {
      expanded
    }
  }

  /// Expands one `deftype` or non-constructor schema alias step from a `TypeRef`.
  /// Unlike `resolve_schema_alias`, this stops before following a nominal type
  /// target into its constructor `:schema` metadata (`StructDef`, `EnumDef`,
  /// `Trait`, or `UnionDef`).
  /// Returns true for constructor / metadata schemas that must not be unfolded
  /// as value-level type aliases.
  pub(crate) fn is_non_value_schema_def(&self) -> bool {
    matches!(
      self,
      Self::StructDef(_)
        | Self::EnumDef(_)
        | Self::TraitDef(_)
        | Self::ImplDef(_)
        | Self::OpenFamily(_)
        | Self::Macro(_)
        | Self::Syntax(_)
        | Self::TraitSet(_)
    )
  }

  pub(crate) fn expand_single_type_alias(&self) -> Option<Arc<Self>> {
    let Self::TypeRef(name, args) = self else {
      return None;
    };
    let name = name.trim_start_matches('\'').trim_start_matches(':');
    let (ns, def) = if let Some((ns, def)) = name.split_once('/') {
      (Arc::from(ns), Arc::from(def))
    } else if let Some(ns) = current_type_annotation_namespace() {
      (ns, Arc::from(name))
    } else {
      (Arc::from(CORE_NS), Arc::from(name))
    };
    if let Some(alias) = lookup_def_code_registered(&ns, &def).and_then(|code| type_alias_from_code(&code)) {
      if alias.generics.len() == args.len() {
        return Some(alias.expand(&ns, args));
      }
      return None;
    }
    if !args.is_empty() {
      return None;
    }
    let schema = lookup_schema_registered(&ns, &def)?;
    if schema.is_non_value_schema_def() {
      return None;
    }
    Some(super::super::type_refs::qualify_namespace_type_refs(schema, &ns))
  }

  /// Follows `deftype` and non-constructor schema alias chains to their target
  /// while rejecting cycles and unbounded growing recursive aliases (returning
  /// `None`), stopping before nominal constructor metadata.
  pub(crate) fn resolve_non_constructor_type_alias(&self) -> Option<Arc<Self>> {
    let mut visited: Vec<Arc<Self>> = Vec::new();
    let mut current: Option<Arc<Self>> = None;
    loop {
      let node = current.as_deref().unwrap_or(self);
      let Some(next) = node.expand_single_type_alias() else {
        return current;
      };
      if visited.len() >= 256 || visited.iter().any(|seen| seen.as_ref() == node) {
        return None;
      }
      visited.push(Arc::new(node.clone()));
      current = Some(next);
    }
  }

  /// Follows `TypeSlot` and `deftype` / non-constructor schema alias chains
  /// until reaching a concrete type, nominal reference (`Struct`, `Enum`,
  /// `Union`, `Trait`), or unexpanded root, stopping before constructor
  /// metadata (`StructDef`, `EnumDef`, `Custom`, `Macro`, `Syntax`, `Trait`).
  pub fn expand_value_type_aliases(type_value: &Arc<Self>) -> Arc<Self> {
    let mut visited: Vec<Arc<Self>> = Vec::new();
    let mut current = type_value.clone();
    for _ in 0..256 {
      match current.as_ref() {
        Self::TypeSlot(slot) => {
          let Some(bound) = resolve_type_slot(slot) else {
            return current;
          };
          if visited
            .iter()
            .any(|seen| Arc::ptr_eq(seen, &bound) || seen.as_ref() == bound.as_ref())
          {
            return current;
          }
          visited.push(current.clone());
          current = bound;
        }
        Self::TypeRef(..) => {
          if current.resolve_to_struct_with_ref().is_some()
            || current.resolve_to_enum_with_ref().is_some()
            || current.resolve_to_union().is_some()
            || current.resolve_to_source_trait_with_ref().is_some()
            || current.resolve_to_external_object_trait_with_ref().is_some()
          {
            return current;
          }
          let Some(expanded) = current.expand_single_type_alias() else {
            return current;
          };
          if visited
            .iter()
            .any(|seen| Arc::ptr_eq(seen, &expanded) || seen.as_ref() == expanded.as_ref())
          {
            return current;
          }
          visited.push(current.clone());
          current = expanded;
        }
        Self::AssocType(base, assoc, args) => {
          let projected = Self::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
          if Arc::ptr_eq(&projected, &current)
            || projected.as_ref() == current.as_ref()
            || visited
              .iter()
              .any(|seen| Arc::ptr_eq(seen, &projected) || seen.as_ref() == projected.as_ref())
          {
            return current;
          }
          visited.push(current.clone());
          current = projected;
        }
        _ => return current,
      }
    }
    current
  }

  /// Expands `deftype` and non-constructor aliases on an `any:downcast` target
  /// recursively across container and type-arg positions while preserving
  /// nominal references (`Struct`, `Enum`, `Union`) and stopping on cycles.
  pub fn normalize_any_downcast_target(type_value: &Arc<Self>) -> Arc<Self> {
    let mut visiting = Vec::new();
    Self::normalize_any_downcast_target_inner(type_value, &mut visiting, 0)
  }

  pub(in super::super) fn normalize_any_downcast_target_inner(
    type_value: &Arc<Self>,
    visiting: &mut Vec<Arc<Self>>,
    depth: usize,
  ) -> Arc<Self> {
    let expanded = Self::expand_value_type_aliases(type_value);
    if depth >= 64 || visiting.iter().any(|seen| seen.as_ref() == expanded.as_ref()) {
      return expanded;
    }
    visiting.push(expanded.clone());
    let mut norm = |child: &Arc<Self>| Self::normalize_any_downcast_target_inner(child, visiting, depth + 1);
    let result = match expanded.as_ref() {
      Self::List(inner) => Arc::new(Self::List(norm(inner))),
      Self::Set(inner) => Arc::new(Self::Set(norm(inner))),
      Self::Ref(inner, open_reason) => Arc::new(Self::Ref(norm(inner), *open_reason)),
      Self::BufList(inner) => Arc::new(Self::BufList(norm(inner))),
      Self::Nullable(inner) => Arc::new(Self::Nullable(norm(inner))),
      Self::JsPromise(inner) => Arc::new(Self::JsPromise(norm(inner))),
      Self::Tuple(items) => Arc::new(Self::Tuple(Arc::new(items.iter().map(&mut norm).collect()))),
      Self::Map(k, v) => Arc::new(Self::Map(norm(k), norm(v))),
      Self::TypeRef(name, args) if !args.is_empty() => {
        Arc::new(Self::TypeRef(name.clone(), Arc::new(args.iter().map(&mut norm).collect())))
      }
      Self::Struct(base, args) if !args.is_empty() => {
        Arc::new(Self::Struct(base.clone(), Arc::new(args.iter().map(&mut norm).collect())))
      }
      Self::Enum(base, args) if !args.is_empty() => Arc::new(Self::Enum(base.clone(), Arc::new(args.iter().map(&mut norm).collect()))),
      _ => expanded.clone(),
    };
    visiting.pop();
    result
  }
}
