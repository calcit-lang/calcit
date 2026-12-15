use super::*;

impl CalcitTypeAnnotation {
  pub(crate) fn core_impl_list_symbol(&self) -> Option<&'static str> {
    match self {
      Self::List(_) | Self::Tuple(_) => Some("&core-list-impls"),
      Self::String => Some("&core-string-impls"),
      Self::Map(_, _) => Some("&core-map-impls"),
      Self::Set(_) => Some("&core-set-impls"),
      Self::Ref(_, _) => Some("&core-ref-impls"),
      Self::Buffer => Some("&core-buffer-impls"),
      Self::BufList => Some("&core-buf-list-impls"),
      Self::Number => Some("&core-number-impls"),
      Self::Numeric(_) => Some("&core-number-impls"),
      Self::DynFn | Self::Fn(_) => Some("&core-fn-impls"),
      Self::Bool | Self::Tag | Self::Symbol => Some("&core-text-scalar-impls"),
      Self::Unit | Self::Nil => Some("&core-scalar-impls"),
      Self::CirruQuote => Some("&core-cirru-quote-impls"),
      Self::Any => Some("&core-any-box-impls"),
      Self::StructDef(_) | Self::EnumDef(_) | Self::Method => Some("&core-def-impls"),
      Self::Custom(value)
        if matches!(value.as_ref(), Calcit::UnionDef(_) | Calcit::Trait(_) | Calcit::Impl(_))
          || matches!(
            value.as_ref(),
            Calcit::Tag(tag) if matches!(tag.ref_str(), "struct-def" | "enum-def" | "union-def" | "trait" | "impl")
          ) =>
      {
        Some("&core-def-impls")
      }
      Self::Nullable(inner, NullableOrigin::Inferred) => inner.core_impl_list_symbol(),
      Self::TypeRef(..) => {
        let expanded = Self::expand_value_type_aliases(&Arc::new(self.clone()));
        if matches!(expanded.as_ref(), Self::TypeRef(..)) {
          None
        } else {
          expanded.core_impl_list_symbol()
        }
      }
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.core_impl_list_symbol()),
      _ => None,
    }
  }

  pub(super) fn resolve_impl_from_value(value: &Calcit) -> Option<Arc<CalcitImpl>> {
    match value {
      Calcit::Impl(imp) => Some(imp.clone()),
      Calcit::Import(import) => resolve_calcit_value(&Calcit::Import(import.clone()))
        .and_then(|resolved| match resolved {
          Calcit::Impl(imp) => Some(imp),
          _ => None,
        })
        .or_else(|| {
          lookup_def_code_registered(import.ns.as_ref(), import.def.as_ref())
            .and_then(|code| Self::extract_def_value_from_code(&code))
            .and_then(|resolved| match resolved {
              Calcit::Impl(imp) => Some(imp),
              _ => None,
            })
        }),
      Calcit::Symbol { info, sym, .. } => resolve_calcit_value(value)
        .and_then(|resolved| match resolved {
          Calcit::Impl(imp) => Some(imp),
          _ => None,
        })
        .or_else(|| {
          lookup_def_code_registered(info.at_ns.as_ref(), sym)
            .and_then(|code| Self::extract_def_value_from_code(&code))
            .and_then(|resolved| match resolved {
              Calcit::Impl(imp) => Some(imp),
              _ => None,
            })
        }),
      _ => None,
    }
  }

  pub(super) fn collect_impls_from_value(value: &Calcit) -> Option<Vec<Arc<CalcitImpl>>> {
    match value {
      Calcit::Impl(_) | Calcit::Import(_) | Calcit::Symbol { .. } => Self::resolve_impl_from_value(value).map(|imp| vec![imp]),
      Calcit::List(items) => {
        let start = if items.first().is_some_and(Self::is_args_list_head) { 1 } else { 0 };
        let mut impls: Vec<Arc<CalcitImpl>> = Vec::with_capacity(items.len().saturating_sub(start));
        for item in items.iter().skip(start) {
          if let Some(imp) = Self::resolve_impl_from_value(item) {
            impls.push(imp);
          }
        }
        if impls.is_empty() { None } else { Some(impls) }
      }
      _ => None,
    }
  }

  pub(super) fn extract_def_value_from_code(code: &Calcit) -> Option<Calcit> {
    let Calcit::List(items) = code else {
      return None;
    };

    match (items.first(), items.get(2)) {
      (Some(Calcit::Symbol { sym, .. }), Some(value)) if sym.as_ref() == "def" => Some(value.to_owned()),
      (Some(Calcit::Import(import)), Some(value)) if import.ns.as_ref() == CORE_NS && import.def.as_ref() == "def" => {
        Some(value.to_owned())
      }
      _ => None,
    }
  }

  pub(super) fn collect_static_impls(&self) -> Option<Vec<Arc<CalcitImpl>>> {
    match self {
      Self::Struct(struct_def, _) | Self::StructValue(struct_def) => Some(struct_def.impls.to_vec()),
      Self::Enum(enum_def, _) | Self::EnumValue(enum_def) => Some(enum_def.impls().to_vec()),
      Self::Nullable(inner, NullableOrigin::Inferred) => inner.collect_static_impls(),
      Self::TypeRef(name, args) => {
        if self.expands_to_union() {
          None
        } else {
          resolve_type_ref_as_schema(name, args).and_then(|schema| schema.collect_static_impls())
        }
      }
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.collect_static_impls()),
      _ => self.core_impl_list_symbol().and_then(|symbol| {
        lookup_runtime_ready_registered(CORE_NS, symbol)
          .and_then(|value| Self::collect_impls_from_value(&value))
          .or_else(|| {
            lookup_def_code_registered(CORE_NS, symbol)
              .and_then(|code| Self::extract_def_value_from_code(&code))
              .and_then(|value| Self::collect_impls_from_value(&value))
          })
      }),
    }
  }

  pub(super) fn impl_references_match(actual: &CalcitImpl, expected: &CalcitImpl) -> bool {
    if actual.name != expected.name || actual.fields != expected.fields {
      return false;
    }
    match (actual.origin(), expected.origin()) {
      (Some(actual_trait), Some(expected_trait)) => {
        if Self::trait_references_match(actual_trait, expected_trait) {
          return true;
        }
        if let (Some(actual_ref), Some(expected_ref)) = (&actual_trait.definition_ref, &expected_trait.definition_ref) {
          return actual_ref == expected_ref
            && actual_trait.name == expected_trait.name
            && actual_trait.methods == expected_trait.methods;
        }
        if actual_trait.definition_ref.is_none()
          && expected_trait.definition_ref.is_none()
          && let (Some(actual_id), Some(expected_id)) = (actual_trait.runtime_id, expected_trait.runtime_id)
        {
          return actual_id == expected_id;
        }
        actual_trait.name == expected_trait.name && actual_trait.methods == expected_trait.methods
      }
      (Some(actual_trait), None) => actual_trait.name == expected.name,
      (None, Some(expected_trait)) => expected_trait.name == actual.name,
      (None, None) => true,
    }
  }

  pub(super) fn impl_matches_trait(imp: &CalcitImpl, expected_trait: &CalcitTrait) -> bool {
    let Some(origin) = imp.origin() else {
      return false;
    };
    if expected_trait.validate_reachable_method_schemas().is_err() || origin.validate_reachable_method_schemas().is_err() {
      return false;
    }
    origin
      .normalized_reachable_traits()
      .is_ok_and(|traits| traits.iter().any(|actual| Self::trait_references_match(actual, expected_trait)))
  }

  pub(super) fn trait_annotation_proves(actual: &CalcitTrait, expected: &CalcitTrait) -> bool {
    if expected.validate_reachable_method_schemas().is_err() || actual.validate_reachable_method_schemas().is_err() {
      return false;
    }
    actual
      .normalized_reachable_traits()
      .is_ok_and(|traits| traits.iter().any(|reachable| Self::trait_references_match(reachable, expected)))
  }

  /// Shared builtin core trait names for nominal structs (used by both frontend
  /// type checking and Core Lint so both layers agree on one table).
  pub(crate) const BUILTIN_STRUCT_TRAIT_NAMES: &'static [&'static str] =
    &["Debug", "Eq", "Hash", "Countable", "Contains", "ContainsField", "Updatable"];

  /// Shared builtin core trait names for nominal enums (used by both frontend
  /// type checking and Core Lint so both layers agree on one table).
  pub(crate) const BUILTIN_ENUM_TRAIT_NAMES: &'static [&'static str] = &[
    "Debug",
    "Eq",
    "Hash",
    "Countable",
    "Contains",
    "ContainsIndex",
    "Sequence",
    "Lookup",
    "Updatable",
  ];

  /// Shared builtin core trait names for heterogeneous tuples (used by both
  /// frontend type checking and Core Lint).
  pub(crate) const BUILTIN_TUPLE_TRAIT_NAMES: &'static [&'static str] = &["Debug", "Eq", "Hash", "Countable", "Len"];

  /// Shared builtin core trait names for homogeneous tuples (used by both
  /// frontend type checking and Core Lint).
  pub(crate) const BUILTIN_HOMOGENEOUS_TUPLE_TRAIT_NAMES: &'static [&'static str] = &[
    "Debug",
    "Eq",
    "Hash",
    "Countable",
    "Len",
    "Mappable",
    "Sequence",
    "Lookup",
    "Iterable",
    "Filterable",
    "Searchable",
    "Updatable",
  ];

  /// Builtin core trait names for a tuple, widening to sequence/mapping traits
  /// only when all slot types are homogeneous.
  pub(crate) fn builtin_tuple_trait_names(items: &[Arc<Self>]) -> &'static [&'static str] {
    if Self::homogeneous_tuple_item(items).is_some() {
      Self::BUILTIN_HOMOGENEOUS_TUPLE_TRAIT_NAMES
    } else {
      Self::BUILTIN_TUPLE_TRAIT_NAMES
    }
  }

  /// Whether a trait annotation refers to a `calcit.core/<Name>` trait (or an
  /// unqualified placeholder without a `definition_ref`).
  pub(crate) fn trait_is_core_ref(trait_def: &CalcitTrait) -> bool {
    match trait_def.definition_ref.as_deref() {
      Some(def_ref) => def_ref == format!("{CORE_NS}/{}", trait_def.name.ref_str()),
      None => true,
    }
  }

  /// Non-recursive leaf subtyping rules shared by surface elaboration and CoreLint:
  /// numeric refinements, `Nil <: Nullable`, and metadata descriptor tags.
  pub(crate) fn leaf_subtype_relation(&self, expected: &Self) -> Option<bool> {
    match (self, expected) {
      (Self::Numeric(w1), Self::Numeric(w2)) => Some(w1 == w2),
      (Self::Numeric(_), Self::Number) => Some(true),
      (Self::Nil, Self::Nullable(_, _)) => Some(true),
      (Self::StructDef(_), Self::Custom(c)) if Self::custom_keyword_matches(c, "struct-def") => Some(true),
      (Self::EnumDef(_), Self::Custom(c)) if Self::custom_keyword_matches(c, "enum-def") => Some(true),
      (Self::Trait(_), Self::Custom(c)) if Self::custom_keyword_matches(c, "trait") => Some(true),
      (Self::Custom(c1), Self::Custom(c2))
        if (matches!(c1.as_ref(), Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin")
          && Self::custom_keyword_matches(c2, "union-def"))
          || (matches!(c1.as_ref(), Calcit::Impl(_)) && Self::custom_keyword_matches(c2, "impl")) =>
      {
        Some(true)
      }
      _ => None,
    }
  }

  /// Shared builtin core trait names keyed by core impl-list symbol.
  pub(crate) fn builtin_core_trait_names_for_impl_list(impl_list: &str) -> &'static [&'static str] {
    match impl_list {
      "&core-list-impls" => &[
        "Debug",
        "Eq",
        "Hash",
        "Add",
        "Len",
        "Mappable",
        "Countable",
        "Sliceable",
        "Emptyable",
        "Sequence",
        "Lookup",
        "Iterable",
        "Filterable",
        "Searchable",
        "Updatable",
      ],
      "&core-map-impls" => &[
        "Debug",
        "Eq",
        "Hash",
        "Len",
        "Mappable",
        "Countable",
        "Emptyable",
        "Lookup",
        "Iterable",
        "Filterable",
        "Searchable",
        "Updatable",
      ],
      "&core-set-impls" => &[
        "Debug",
        "Eq",
        "Hash",
        "Len",
        "Mappable",
        "Countable",
        "Emptyable",
        "Iterable",
        "Filterable",
        "Searchable",
      ],
      "&core-string-impls" => &[
        "Debug",
        "Eq",
        "Hash",
        "Add",
        "Len",
        "Countable",
        "Compare",
        "Sliceable",
        "ToString",
        "Emptyable",
        "Sequence",
        "Lookup",
        "Searchable",
      ],
      "&core-number-impls" => &["Debug", "Eq", "Hash", "Add", "Multiply", "Compare", "ToString", "Emptyable"],
      "&core-fn-impls" => &["Debug"],
      "&core-any-box-impls" => &["Debug"],
      "&core-ref-impls" => &["Debug"],
      "&core-buffer-impls" => &["Debug", "Eq", "Hash", "Len", "Countable"],
      "&core-buf-list-impls" => &["Debug"],
      "&core-def-impls" => &["Debug", "Eq", "Hash"],
      "&core-scalar-impls" => &["Debug", "Eq", "Hash", "Compare"],
      "&core-cirru-quote-impls" => &["Debug", "Eq", "Hash"],
      "&core-text-scalar-impls" => &["Debug", "Eq", "Hash", "Compare", "ToString"],
      _ => &[],
    }
  }

  /// Bootstrap metadata used only before a core impl list has been evaluated.
  /// Runtime dispatch and evaluated static metadata both use the real impl
  /// origins from calcit-core; this table prevents preprocessing order from
  /// changing whether an otherwise identical core call emits a warning.
  pub(super) fn builtin_core_trait_names(&self) -> &'static [&'static str] {
    if matches!(self, Self::StructValue(_) | Self::Struct(_, _)) {
      return Self::BUILTIN_STRUCT_TRAIT_NAMES;
    }
    if matches!(self, Self::EnumValue(_) | Self::Enum(_, _)) {
      return Self::BUILTIN_ENUM_TRAIT_NAMES;
    }
    self
      .core_impl_list_symbol()
      .map(Self::builtin_core_trait_names_for_impl_list)
      .unwrap_or(&[])
  }

  pub(super) fn resolve_nominal_instance_type(&self) -> Option<Self> {
    // A nominal reference in a value schema denotes an instance, not the
    // declaration's StructDef/EnumDef metadata. Reuse source-backed resolution
    // before checking the same capabilities as an already resolved instance.
    if let Self::TypeRef(_, arguments) = self {
      if let Some(definition) = self.resolve_to_struct() {
        return Some(Self::Struct(Arc::new(definition), arguments.clone()));
      }
      if let Some(definition) = self.resolve_to_enum() {
        return Some(Self::Enum(Arc::new(definition), arguments.clone()));
      }
    }
    None
  }

  pub(super) fn trait_takes_non_receiver_self(trait_def: &CalcitTrait, depth: usize) -> bool {
    if depth == 0 {
      return false;
    }
    let mentions_self_in_extra_params = trait_def.method_types.iter().any(|method_type| {
      method_type.as_function().is_some_and(|sig| {
        sig.arg_types.iter().skip(1).chain(sig.rest_type.iter()).any(|param| {
          free_type_variable_names(std::slice::from_ref(param))
            .iter()
            .any(|name| source_type_variable(name) == "Self")
        })
      })
    });
    if mentions_self_in_extra_params {
      return true;
    }
    if trait_def.method_types.is_empty()
      && trait_def.requires.is_empty()
      && let Some((resolved, _)) = Self::TypeRef(
        Arc::from(trait_def.definition_ref.as_deref().unwrap_or_else(|| trait_def.name.ref_str())),
        Arc::new(vec![]),
      )
      .resolve_to_source_trait_with_ref()
      && (!resolved.method_types.is_empty() || !resolved.requires.is_empty())
    {
      return Self::trait_takes_non_receiver_self(resolved.as_ref(), depth - 1);
    }
    trait_def
      .requires
      .iter()
      .any(|required| Self::trait_takes_non_receiver_self(required.as_ref(), depth - 1))
  }

  pub(super) fn union_satisfies_trait_bound(&self, union_def: &CalcitUnionDef, expected_trait: &CalcitTrait) -> bool {
    // Binary traits whose method signature accepts another `Self` operand
    // (e.g. `Compare .compare`, `Add .add`) cannot safely dispatch across
    // distinct runtime variants (`String` vs `Number`, or different structs).
    // Keep `calcit.core/Eq` allowed because core collections (`distinct`,
    // `frequencies`, `group-by`, `index-of`) compare union variants structurally
    // without calling a variant-specific `.eq?` method across mismatched operands.
    let is_core_eq = expected_trait.definition_ref.as_deref() == Some("calcit.core/Eq")
      || (expected_trait.definition_ref.is_none()
        && expected_trait.runtime_id.is_none()
        && expected_trait.method_types.is_empty()
        && expected_trait.name.ref_str() == "Eq"
        && Self::TypeRef(Arc::from("Eq"), Arc::new(vec![]))
          .resolve_to_source_trait_with_ref()
          .is_some_and(|(_, (ns, def))| ns.as_ref() == CORE_NS && def.as_ref() == "Eq"));
    if !is_core_eq && Self::trait_takes_non_receiver_self(expected_trait, 64) {
      return false;
    }
    let Ok(members) = union_def.checked_members() else {
      return false;
    };
    if members.is_empty() {
      return false;
    }
    let Some(_assumption) = enter_union_trait_assumption(union_def, expected_trait) else {
      return true;
    };
    members.iter().all(|member| member.annotation.satisfies_trait_bound(expected_trait))
  }

  /// Returns true when a nominal Struct/Enum has an explicit attached impl matching `expected_trait`
  /// (as opposed to inheriting shared built-in core capabilities).
  pub(crate) fn has_attached_trait_impl(&self, expected_trait: &CalcitTrait) -> bool {
    let resolved = self.resolve_nominal_instance_type();
    let target = resolved.as_ref().unwrap_or(self);
    match target {
      Self::Struct(struct_def, _) | Self::StructValue(struct_def) => {
        struct_def.impls.iter().any(|imp| Self::impl_matches_trait(imp, expected_trait))
      }
      Self::Enum(enum_def, _) | Self::EnumValue(enum_def) => {
        enum_def.impls().iter().any(|imp| Self::impl_matches_trait(imp, expected_trait))
      }
      _ => false,
    }
  }

  pub(crate) fn satisfies_trait_bound(&self, expected_trait: &CalcitTrait) -> bool {
    if matches!(self, Self::TypeRef(_, _) | Self::TypeSlot(_))
      && self.resolve_nominal_instance_type().is_none()
      && self.resolve_to_union().is_none()
    {
      // Expand `deftype`/non-constructor aliases without following nominal definitions
      // into constructor metadata (`Custom(Tag "union-def")`), so closed-union aliases
      // undergo member-by-member checking rather than inheriting `&core-def-impls`.
      let expanded = Self::expand_value_type_aliases(&Arc::new(self.clone()));
      return expanded.satisfies_trait_bound_normalized(expected_trait);
    }
    self.satisfies_trait_bound_normalized(expected_trait)
  }

  pub(super) fn satisfies_trait_bound_normalized(&self, expected_trait: &CalcitTrait) -> bool {
    // A tuple keeps its arity and slot types, so it only has the capabilities
    // that do not return a value of its own type: slicing or emptying would
    // claim the same tuple type for a different length. Mapping needs one
    // element type, which only a homogeneous tuple has.
    if let Self::Tuple(items) = self {
      if !Self::builtin_tuple_trait_names(items).contains(&expected_trait.name.ref_str()) {
        return false;
      }
      if expected_trait.name.ref_str() == "Searchable"
        && let Some(item) = Self::homogeneous_tuple_item(items)
        && !matches!(item.as_ref(), Self::Dynamic | Self::Never | Self::TypeVar(_))
        && !item.satisfies_trait_bound(&CalcitTrait::new_reference("calcit.core/Eq"))
      {
        return false;
      }
    }
    if let Self::List(item) = self
      && expected_trait.name.ref_str() == "Searchable"
      && !matches!(item.as_ref(), Self::Dynamic | Self::Never | Self::TypeVar(_))
      && !item.satisfies_trait_bound(&CalcitTrait::new_reference("calcit.core/Eq"))
    {
      return false;
    }
    if let Some(instance) = self.resolve_nominal_instance_type() {
      return instance.satisfies_trait_bound(expected_trait);
    }
    if let Some(union_def) = self.resolve_to_union() {
      return self.union_satisfies_trait_bound(&union_def, expected_trait);
    }
    match self {
      Self::Trait(actual_trait) | Self::DynTrait(actual_trait) if Self::trait_annotation_proves(actual_trait, expected_trait) => {
        return true;
      }
      Self::TraitSet(actual_traits)
        if actual_traits
          .iter()
          .any(|actual_trait| Self::trait_annotation_proves(actual_trait, expected_trait)) =>
      {
        return true;
      }
      _ => {}
    }
    if let Some(impls) = self.collect_static_impls() {
      if impls.iter().any(|imp| Self::impl_matches_trait(imp, expected_trait)) {
        return true;
      }
      // Primitive values use a real core impl list whenever it has finished
      // evaluating. Do not let bootstrap names override that authoritative
      // result; struct/enum categories keep their shared core capabilities in
      // the fallback because their attached impl list is separate.
      if self.core_impl_list_symbol().is_some() {
        return false;
      }
    }
    if !self.builtin_core_trait_names().contains(&expected_trait.name.ref_str()) {
      return false;
    }

    let core_reference = format!("{CORE_NS}/{}", expected_trait.name.ref_str());
    if let Some(definition_ref) = expected_trait.definition_ref.as_deref() {
      return definition_ref == core_reference;
    }

    // Evaluated traits are nominal. If the core trait value is not ready yet,
    // do not let an unrelated runtime trait pass merely because its short name
    // is the same as a built-in capability.
    if expected_trait.runtime_id.is_some() {
      return lookup_runtime_ready_registered(CORE_NS, expected_trait.name.ref_str())
        .and_then(|value| match value {
          Calcit::Trait(core_trait) => Some(core_trait.as_ref() == expected_trait),
          _ => None,
        })
        .unwrap_or(false);
    }

    // Bare unqualified placeholders are retained only for legacy schemas that
    // predate namespace-qualified symbol references.
    expected_trait.methods.is_empty()
  }

  pub(super) fn satisfies_trait_bounds(&self, expected_traits: &[Arc<CalcitTrait>]) -> bool {
    expected_traits
      .iter()
      .all(|trait_def| self.satisfies_trait_bound(trait_def.as_ref()))
  }

  /// The shared slot type of a tuple whose positions all have the same type.
  /// Only such a tuple may also be used as a `List` of that type.
  pub fn homogeneous_tuple_item(items: &[Arc<CalcitTypeAnnotation>]) -> Option<&Arc<CalcitTypeAnnotation>> {
    let first = items.first()?;
    // Slots that differ only in a `(:open …)` reason are still the same type.
    if items.iter().all(|item| item == first) {
      return Some(first);
    }
    let first_type = super::type_refs::without_open_reasons(first.clone());
    items
      .iter()
      .all(|item| super::type_refs::without_open_reasons(item.clone()) == first_type)
      .then_some(first)
  }

  pub fn is_compatible_with(&self, expected: &CalcitTypeAnnotation) -> bool {
    let mut bindings = TypeBindings::new();
    self.compatible_with_bindings(expected, &mut bindings)
  }

  /// Require concrete static proof rather than legacy compatibility across an open boundary.
  pub fn is_proven_for(&self, expected: &CalcitTypeAnnotation) -> bool {
    let mut bindings = TypeBindings::new();
    self.prove_with_bindings(expected, &mut bindings).is_proven()
  }

  pub(crate) fn compatible_with_bindings(&self, expected: &CalcitTypeAnnotation, bindings: &mut TypeBindings) -> bool {
    if matches!(self, Self::Never) {
      return true;
    }
    if matches!(expected, Self::Never) {
      return false;
    }
    if matches!(self, Self::AssocType(_, _)) || matches!(expected, Self::AssocType(_, _)) {
      let actual_proj = self.substitute_type_vars(bindings);
      let expected_proj = expected.substitute_type_vars(bindings);
      if actual_proj.as_ref() != self || expected_proj.as_ref() != expected {
        return actual_proj.compatible_with_bindings(expected_proj.as_ref(), bindings);
      }
    }
    if let Some(proof) = self.union_relation(expected, bindings, PlainRelationMode::Compatibility) {
      return !proof.is_mismatch();
    }
    let _relation_guard = enter_compatibility_relation();
    // The bounded plain relation intentionally does not carry generic bindings.
    // Let the binding-aware matcher below specialize either side before taking
    // this fast path, otherwise a callback such as Fn(T) is rejected against
    // an expected Fn(Number) before T can be bound.
    if !self.contains_type_var() && !expected.contains_type_var() {
      match bounded_plain_type_relation(self, expected, PlainRelationMode::Compatibility) {
        Ok(Some((result, _))) => return !result.is_mismatch(),
        Err(_) => return false,
        Ok(None) => {}
      }
    }
    let mut worklist = vec![(self, expected)];
    let mut visited = HashSet::new();
    while let Some((actual, expected)) = worklist.pop() {
      if !visited.insert((actual as *const Self as usize, expected as *const Self as usize)) {
        continue;
      }
      if !consume_compatibility_relation_visit() {
        return false;
      }
      match (actual, expected) {
        (Self::List(actual), Self::List(expected))
        | (Self::Set(actual), Self::Set(expected))
        | (Self::Ref(actual, _), Self::Ref(expected, _))
        | (Self::Variadic(actual), Self::Variadic(expected))
        | (Self::Nullable(actual, NullableOrigin::Inferred), Self::Nullable(expected, NullableOrigin::Inferred))
        | (Self::Nullable(actual, NullableOrigin::JsHost), Self::Nullable(expected, NullableOrigin::JsHost)) => {
          worklist.push((actual.as_ref(), expected.as_ref()));
        }
        (Self::Map(actual_key, actual_value), Self::Map(expected_key, expected_value)) => {
          worklist.push((actual_value.as_ref(), expected_value.as_ref()));
          worklist.push((actual_key.as_ref(), expected_key.as_ref()));
        }
        (Self::TypeRef(actual_name, actual_args), Self::TypeRef(expected_name, expected_args))
          if actual_args.len() == expected_args.len()
            && !actual_args.is_empty()
            && expected.resolve_to_struct().is_none()
            && Self::type_ref_nominal_match(actual_name, expected_name).unwrap_or_else(|| {
              Self::type_ref_name_matches(actual_name, expected_name) || Self::type_ref_name_matches(expected_name, actual_name)
            }) =>
        {
          worklist.extend(
            actual_args
              .iter()
              .zip(expected_args.iter())
              .rev()
              .map(|(actual, expected)| (actual.as_ref(), expected.as_ref())),
          );
        }
        (Self::Enum(actual_base, actual_args), Self::Enum(expected_base, expected_args))
          if actual_args.len() == expected_args.len()
            && !actual_args.is_empty()
            && Self::enum_nominal_match(actual_base, expected_base).unwrap_or_else(|| actual_base.name() == expected_base.name()) =>
        {
          worklist.extend(
            actual_args
              .iter()
              .zip(expected_args.iter())
              .rev()
              .map(|(actual, expected)| (actual.as_ref(), expected.as_ref())),
          );
        }
        _ if actual.compatible_one_with_bindings(expected, bindings) => {}
        _ => return false,
      }
    }
    true
  }

  pub(super) fn compatible_one_with_bindings(&self, expected: &CalcitTypeAnnotation, bindings: &mut TypeBindings) -> bool {
    if matches!(self, Self::AssocType(_, _)) || matches!(expected, Self::AssocType(_, _)) {
      let actual_proj = self.substitute_type_vars(bindings);
      let expected_proj = expected.substitute_type_vars(bindings);
      if actual_proj.as_ref() != self || expected_proj.as_ref() != expected {
        return actual_proj.compatible_one_with_bindings(expected_proj.as_ref(), bindings);
      }
    }
    if let Some(proof) = self.union_relation(expected, bindings, PlainRelationMode::Compatibility) {
      return !proof.is_mismatch();
    }
    // Applied Struct arguments are a payload contract, not a nominal wildcard.
    // Reuse proof so a bare instance or Dynamic argument cannot borrow concrete
    // evidence from the destination declaration, including nested call types.
    if matches!(self, Self::Struct(_, _) | Self::StructValue(_) | Self::TypeRef(_, _))
      && matches!(expected, Self::Struct(_, args) | Self::TypeRef(_, args) if !args.is_empty())
      && expected.resolve_to_struct().is_some()
    {
      return self.prove_with_bindings(expected, bindings).is_proven();
    }
    match (self, expected) {
      (Self::Never, _) => true,
      (_, Self::Never) => false,
      (Self::Macro(actual), Self::Macro(expected)) => actual == expected,
      (Self::Syntax(actual), Self::Syntax(expected)) => match (actual.as_ref(), expected.as_ref()) {
        (MacroSyntaxType::Expr(a), MacroSyntaxType::Expr(e)) => a.compatible_with_bindings(e, bindings),
        (_, MacroSyntaxType::Syntax) => true,
        _ => actual == expected,
      },
      (Self::TypeVar(actual), Self::TypeVar(expected)) if actual == expected => true,
      // Macro-expanded callback hints may carry an outer generic as an
      // unresolved zero-argument TypeRef because the generated local function
      // does not redeclare the enclosing schema's generic list. When the
      // expected contract names the same generic, it refers to that binding.
      (Self::TypeRef(actual, args), Self::TypeVar(expected)) if args.is_empty() && Self::type_ref_name_matches(actual, expected) => {
        true
      }
      (Self::TypeVar(actual), Self::TypeRef(expected, args)) if args.is_empty() && Self::type_ref_name_matches(expected, actual) => {
        true
      }
      (actual, Self::TypeVar(var)) => match bindings.get(var) {
        Some(bound) if bound.as_ref() == actual => true,
        Some(bound) if bound.can_refine_bottom_binding(actual) => {
          bindings.insert(var.to_owned(), Arc::new(actual.to_owned()));
          true
        }
        Some(bound) => {
          let bound = bound.clone();
          actual.compatible_with_bindings(bound.as_ref(), bindings)
        }
        None if actual.contains_type_var_named_with_bindings(var, bindings) => true,
        None => {
          bindings.insert(var.to_owned(), Arc::new(actual.to_owned()));
          true
        }
      },
      (_, Self::Dynamic) | (Self::Dynamic, _) => true,
      // Compare the whole binding before unwrapping an explicit nullable
      // destination. A Nil binding satisfies it without changing the binding.
      (Self::TypeVar(var), Self::Nullable(_, _)) if bindings.contains_key(var) => {
        let bound = bindings.get(var).cloned().expect("bound type var");
        bound.as_ref() == expected || bound.compatible_with_bindings(expected, bindings)
      }
      // The two origins never accept each other.
      (_, Self::Nullable(expected_inner, expected_origin)) => match self {
        Self::Nullable(actual_inner, actual_origin) => {
          actual_origin == expected_origin && actual_inner.compatible_with_bindings(expected_inner, bindings)
        }
        Self::Nil => true,
        _ => self.compatible_with_bindings(expected_inner, bindings),
      },
      (Self::Nullable(_, _), _) => false,
      (Self::Bool, Self::Bool)
      | (Self::Number, Self::Number)
      | (Self::String, Self::String)
      | (Self::Symbol, Self::Symbol)
      | (Self::Tag, Self::Tag)
      | (Self::DynFn, Self::DynFn)
      | (Self::Buffer, Self::Buffer)
      | (Self::BufList, Self::BufList)
      | (Self::CirruQuote, Self::CirruQuote)
      | (Self::Method, Self::Method)
      | (Self::JsObject, Self::JsObject)
      | (Self::FfiResource, Self::FfiResource)
      | (Self::Any, Self::Any)
      | (Self::Nil, Self::Nil)
      | (Self::Unit, Self::Unit) => true,
      (Self::Numeric(actual), Self::Numeric(expected)) => actual == expected,
      (Self::Numeric(_), Self::Number) => true,
      (Self::TypeVar(var), expected_type) => match bindings.get(var) {
        Some(bound) if bound.as_ref() == expected_type => true,
        Some(bound) => {
          let bound = bound.clone();
          bound.as_ref().compatible_with_bindings(expected_type, bindings)
        }
        None if expected_type.contains_type_var_named_with_bindings(var, bindings) => true,
        None => {
          bindings.insert(var.to_owned(), Arc::new(expected_type.to_owned()));
          true
        }
      },
      (Self::TypeRef(a_name, a_args), Self::TypeRef(b_name, b_args)) => {
        if a_name != b_name {
          if let Some(actual) = self.resolve_non_constructor_type_alias() {
            let Ok(_actual_guard) = enter_alias_relation(a_name, expected, true, false) else {
              return false;
            };
            return actual.compatible_with_bindings(expected, bindings);
          }
          if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
            let Ok(_expected_guard) = enter_alias_relation(b_name, self, false, false) else {
              return false;
            };
            return self.compatible_with_bindings(expected_expanded.as_ref(), bindings);
          }
          if let (Some(actual), Some(expected)) = (self.resolve_schema_alias(), expected.resolve_schema_alias())
            && !matches!(actual.as_ref(), Self::StructDef(_) | Self::EnumDef(_) | Self::Custom(_))
            && !matches!(expected.as_ref(), Self::StructDef(_) | Self::EnumDef(_) | Self::Custom(_))
          {
            let Ok(_actual_guard) = enter_alias_relation(a_name, expected.as_ref(), true, false) else {
              return false;
            };
            let Ok(_expected_guard) = enter_alias_relation(b_name, actual.as_ref(), false, false) else {
              return false;
            };
            return actual.compatible_with_bindings(expected.as_ref(), bindings);
          }
        }
        let nominal_matches = Self::type_ref_nominal_match(a_name, b_name)
          .unwrap_or_else(|| Self::type_ref_name_matches(a_name, b_name) || Self::type_ref_name_matches(b_name, a_name));
        if !nominal_matches {
          return false;
        }
        if a_args.is_empty() || b_args.is_empty() {
          return true;
        }
        a_args.len() == b_args.len()
          && a_args
            .iter()
            .zip(b_args.iter())
            .all(|(x, y)| x.compatible_with_bindings(y, bindings))
      }
      (Self::List(a), Self::List(b)) => a.compatible_with_bindings(b, bindings),
      (Self::Tuple(a), Self::Tuple(b)) => {
        a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.compatible_with_bindings(y, bindings))
      }
      (Self::Tuple(a), Self::List(b)) => Self::homogeneous_tuple_item(a).is_some_and(|item| item.compatible_with_bindings(b, bindings)),
      (Self::Map(ak, av), Self::Map(bk, bv)) => ak.compatible_with_bindings(bk, bindings) && av.compatible_with_bindings(bv, bindings),
      (Self::Set(a), Self::Set(b)) => a.compatible_with_bindings(b, bindings),
      (Self::Ref(a, _), Self::Ref(b, _)) => a.compatible_with_bindings(b, bindings),
      (Self::TypeRef(name, args), Self::Struct(base, other_args)) | (Self::Struct(base, other_args), Self::TypeRef(name, args)) => {
        if matches!(self, Self::TypeRef(_, _)) {
          if let Some(actual) = self.resolve_non_constructor_type_alias() {
            let Ok(_guard) = enter_alias_relation(name, expected, true, false) else {
              return false;
            };
            return actual.compatible_with_bindings(expected, bindings);
          }
        } else if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
          let Ok(_guard) = enter_alias_relation(name, self, false, false) else {
            return false;
          };
          return self.compatible_with_bindings(expected_expanded.as_ref(), bindings);
        }
        let nominal_matches = Self::type_ref_matches_struct_definition(name, base).unwrap_or_else(|| {
          Self::type_ref_name_matches(name, base.name.ref_str()) || Self::type_ref_resolves_to_struct_name(name, base.name.ref_str())
        });
        if !nominal_matches {
          return false;
        }
        let (actual_args, expected_args) = if matches!(self, Self::TypeRef(_, _)) {
          (args, other_args)
        } else {
          (other_args, args)
        };
        match (args.is_empty(), other_args.is_empty()) {
          (true, true) => true,
          (false, false) => {
            args.len() == other_args.len()
              && actual_args
                .iter()
                .zip(expected_args.iter())
                .all(|(x, y)| x.compatible_with_bindings(y, bindings))
          }
          (true, false) => Self::bind_declared_generics_from_applied_args(base.generics.as_ref(), other_args.as_ref(), bindings),
          (false, true) => Self::bind_declared_generics_from_applied_args(base.generics.as_ref(), args.as_ref(), bindings),
        }
      }
      (Self::TypeRef(name, args), Self::Enum(base, other_args)) | (Self::Enum(base, other_args), Self::TypeRef(name, args)) => {
        if matches!(self, Self::TypeRef(_, _)) {
          if let Some(actual) = self.resolve_non_constructor_type_alias() {
            let Ok(_guard) = enter_alias_relation(name, expected, true, false) else {
              return false;
            };
            return actual.compatible_with_bindings(expected, bindings);
          }
        } else if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
          let Ok(_guard) = enter_alias_relation(name, self, false, false) else {
            return false;
          };
          return self.compatible_with_bindings(expected_expanded.as_ref(), bindings);
        }
        let nominal_matches = Self::type_ref_matches_enum_definition(name, base).unwrap_or_else(|| {
          Self::type_ref_name_matches(name, base.name().ref_str()) || Self::type_ref_resolves_to_enum_name(name, base.name().ref_str())
        });
        if !nominal_matches {
          return false;
        }
        let (actual_args, expected_args) = if matches!(self, Self::TypeRef(_, _)) {
          (args, other_args)
        } else {
          (other_args, args)
        };
        match (args.is_empty(), other_args.is_empty()) {
          (true, true) => true,
          (false, false) => {
            args.len() == other_args.len()
              && actual_args
                .iter()
                .zip(expected_args.iter())
                .all(|(x, y)| x.compatible_with_bindings(y, bindings))
          }
          (true, false) => Self::bind_declared_generics_from_applied_args(base.generics(), other_args.as_ref(), bindings),
          (false, true) => Self::bind_declared_generics_from_applied_args(base.generics(), args.as_ref(), bindings),
        }
      }
      (Self::TypeRef(name, _), Self::StructValue(base)) | (Self::StructValue(base), Self::TypeRef(name, _)) => {
        if matches!(self, Self::TypeRef(_, _)) {
          if let Some(actual) = self.resolve_non_constructor_type_alias() {
            let Ok(_guard) = enter_alias_relation(name, expected, true, false) else {
              return false;
            };
            return actual.compatible_with_bindings(expected, bindings);
          }
        } else if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
          let Ok(_guard) = enter_alias_relation(name, self, false, false) else {
            return false;
          };
          return self.compatible_with_bindings(expected_expanded.as_ref(), bindings);
        }
        // Structs are structurally map-like (field name -> value), so procs typed as
        // accepting a generic "map" (e.g. `to-pairs`/`keys`) should also accept structs,
        // in addition to matching the struct's own type name.
        Self::type_ref_name_matches(name, "map")
          || Self::type_ref_matches_struct_definition(name, base).unwrap_or_else(|| {
            Self::type_ref_name_matches(name, base.name.ref_str()) || Self::type_ref_resolves_to_struct_name(name, base.name.ref_str())
          })
      }
      (Self::TypeRef(name, _), Self::EnumValue(base)) | (Self::EnumValue(base), Self::TypeRef(name, _)) => {
        if matches!(self, Self::TypeRef(_, _)) {
          if let Some(actual) = self.resolve_non_constructor_type_alias() {
            let Ok(_guard) = enter_alias_relation(name, expected, true, false) else {
              return false;
            };
            return actual.compatible_with_bindings(expected, bindings);
          }
        } else if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
          let Ok(_guard) = enter_alias_relation(name, self, false, false) else {
            return false;
          };
          return self.compatible_with_bindings(expected_expanded.as_ref(), bindings);
        }
        Self::type_ref_matches_enum_definition(name, base).unwrap_or_else(|| {
          Self::type_ref_name_matches(name, base.name().ref_str()) || Self::type_ref_resolves_to_enum_name(name, base.name().ref_str())
        })
      }
      (Self::Struct(a, a_args), Self::Struct(b, b_args)) => {
        if !Self::struct_nominal_match(a, b).unwrap_or_else(|| a.name == b.name) {
          return false;
        }
        match (a_args.is_empty(), b_args.is_empty()) {
          (true, true) => true,
          (false, false) => {
            a_args.len() == b_args.len()
              && a_args
                .iter()
                .zip(b_args.iter())
                .all(|(x, y)| x.compatible_with_bindings(y, bindings))
          }
          _ => {
            // one applied, one bare — bind generics from the applied side
            let (base, args) = if !a_args.is_empty() { (a, a_args) } else { (b, b_args) };
            Self::bind_declared_generics_from_applied_args(base.generics.as_ref(), args.as_ref(), bindings)
          }
        }
      }
      (Self::Enum(a, a_args), Self::Enum(b, b_args)) => {
        if !Self::enum_nominal_match(a, b).unwrap_or_else(|| a.name() == b.name()) {
          return false;
        }
        if a_args.is_empty() || b_args.is_empty() {
          return true;
        }
        a_args.len() == b_args.len()
          && a_args
            .iter()
            .zip(b_args.iter())
            .all(|(x, y)| x.compatible_with_bindings(y, bindings))
      }
      (Self::TypeRef(name, args), Self::Trait(trait_def)) => {
        args.is_empty()
          && (Self::type_ref_matches_trait(name, trait_def.as_ref())
            || self
              .resolve_to_external_object_trait_with_ref()
              .is_some_and(|(actual_trait, _)| Self::trait_annotation_proves(&actual_trait, trait_def)))
          || self
            .resolve_nominal_instance_type()
            .is_some_and(|instance| instance.satisfies_trait_bound(trait_def.as_ref()))
          || self.satisfies_trait_bound(trait_def.as_ref())
      }
      (Self::Trait(trait_def), Self::TypeRef(name, args)) => args.is_empty() && Self::trait_upcasts_to_type_ref(trait_def, name),
      (Self::Trait(a), Self::Trait(b)) => Self::trait_references_match(a, b) || Self::trait_annotation_proves(a, b),
      (Self::DynTrait(a), Self::DynTrait(b)) => Self::trait_references_match(a, b),
      (Self::TraitSet(actual), Self::Trait(expected)) => {
        actual.iter().any(|trait_def| Self::trait_references_match(trait_def, expected))
      }
      (Self::Trait(actual), Self::TraitSet(expected)) => {
        expected.len() == 1 && expected.iter().any(|trait_def| Self::trait_references_match(actual, trait_def))
      }
      (Self::TraitSet(actual), Self::TraitSet(expected)) => expected.iter().all(|expected_trait| {
        actual
          .iter()
          .any(|actual_trait| Self::trait_references_match(actual_trait, expected_trait))
      }),
      (actual, Self::Trait(expected)) => actual.satisfies_trait_bound(expected.as_ref()),
      (actual, Self::TraitSet(expected)) => actual.satisfies_trait_bounds(expected.as_ref()),
      (Self::Struct(_, _), Self::Custom(expected))
        if Self::custom_keyword_matches(expected, "struct") || Self::custom_keyword_matches(expected, "record") =>
      {
        true
      }
      (Self::Enum(_, _), Self::Custom(expected))
        if Self::custom_keyword_matches(expected, "enum") || Self::custom_keyword_matches(expected, "tuple") =>
      {
        true
      }
      (Self::TypeRef(_, _), Self::Custom(expected)) if Self::custom_keyword_matches(expected, "struct-def") => {
        self.resolve_to_struct().is_some()
      }
      (Self::TypeRef(_, _), Self::Custom(expected)) if Self::custom_keyword_matches(expected, "enum-def") => {
        self.resolve_to_enum().is_some()
      }
      (Self::StructDef(actual), Self::StructDef(expected)) => {
        Self::struct_nominal_match(actual, expected).unwrap_or_else(|| actual.name == expected.name)
      }
      (Self::EnumDef(actual), Self::EnumDef(expected)) => {
        Self::enum_nominal_match(actual, expected).unwrap_or_else(|| actual.name() == expected.name())
      }
      (Self::StructDef(_), Self::Custom(expected)) if Self::custom_keyword_matches(expected, "struct-def") => true,
      (Self::EnumDef(_), Self::Custom(expected)) if Self::custom_keyword_matches(expected, "enum-def") => true,
      (Self::Custom(actual), Self::Custom(expected))
        if (Self::custom_keyword_matches(expected, "impl") && matches!(actual.as_ref(), Calcit::Impl(_)))
          || (Self::custom_keyword_matches(expected, "trait") && matches!(actual.as_ref(), Calcit::Trait(_))) =>
      {
        true
      }
      // Function type matching: DynFn accepts non-`:pass` functions and satisfies concrete signatures;
      // a `:pass` callback cannot escape into an erased `AnyFn` (`DynFn`) contract (#2841).
      (Self::Fn(actual), Self::DynFn) => !actual.is_pass_callback(),
      (Self::DynFn, Self::Fn(_)) => true,
      // Tags are callable in Calcit (as map key accessors), so they satisfy :fn requirements
      (Self::Tag, Self::DynFn) | (Self::Tag, Self::Fn(_)) => true,
      (Self::Fn(a), Self::Fn(b)) => a.compatible_signature_with_bindings(b.as_ref(), bindings),
      (Self::Variadic(a), Self::Variadic(b)) => a.compatible_with_bindings(b, bindings),
      (Self::Custom(a), Self::Custom(b)) if let (Calcit::Trait(actual), Calcit::Trait(expected)) = (a.as_ref(), b.as_ref()) => {
        // The shared relation preserves qualified source placeholders and
        // keeps two evaluated nominal identities distinct.
        Self::trait_references_match(actual, expected)
      }
      (Self::Custom(a), Self::Custom(b)) if let (Calcit::Impl(actual), Calcit::Impl(expected)) = (a.as_ref(), b.as_ref()) => {
        Self::impl_references_match(actual, expected)
      }
      (Self::Custom(a), Self::Custom(b)) => a.as_ref() == b.as_ref(),
      (Self::StructValue(a), Self::StructValue(b)) => Self::struct_nominal_match(a, b).unwrap_or_else(|| a.name == b.name),
      (Self::StructValue(a), Self::Struct(b, _)) => Self::struct_nominal_match(a, b).unwrap_or_else(|| a.name == b.name),
      (Self::StructValue(_), Self::Custom(expected))
        if Self::custom_keyword_matches(expected, "record") || Self::custom_keyword_matches(expected, "struct") =>
      {
        true
      }
      (Self::EnumValue(a), Self::EnumValue(b)) => Self::enum_nominal_match(a, b).unwrap_or_else(|| a.name() == b.name()),
      (Self::EnumValue(a), Self::Enum(b, _)) | (Self::Enum(b, _), Self::EnumValue(a)) => {
        Self::enum_nominal_match(a, b).unwrap_or_else(|| a.name() == b.name())
      }
      (type_ref @ Self::TypeRef(_, _), Self::Custom(expected)) | (Self::Custom(expected), type_ref @ Self::TypeRef(_, _))
        if Self::custom_keyword_matches(expected, "record") || Self::custom_keyword_matches(expected, "struct") =>
      {
        type_ref.resolve_to_struct().is_some()
      }
      // TypeRef schema resolution: when a TypeRef doesn't match any concrete type above,
      // try to resolve it as a type alias by looking up the definition's schema.
      (Self::TypeRef(name, args), other) => {
        if let Some(resolved) = self.resolve_schema_alias().or_else(|| resolve_type_ref_as_schema(name, args)) {
          let Ok(_guard) = enter_alias_relation(name, other, true, false) else {
            return false;
          };
          return resolved.compatible_with_bindings(other, bindings);
        }
        false
      }
      (other, Self::TypeRef(name, args)) => {
        if let Some(resolved) = expected.resolve_schema_alias().or_else(|| resolve_type_ref_as_schema(name, args)) {
          let Ok(_guard) = enter_alias_relation(name, other, false, false) else {
            return false;
          };
          return other.compatible_with_bindings(resolved.as_ref(), bindings);
        }
        false
      }
      // Expand a shared binding on both sides before entering the recursion
      // guard, so an acyclic slot is not mistaken for its own recursive alias.
      (Self::TypeSlot(actual), Self::TypeSlot(expected)) if actual == expected => resolve_type_slot(actual).is_none_or(|resolved| {
        with_type_relation_symbol(&TYPE_RELATION_SLOT_STACK, actual, || {
          let resolved = Self::expand_slot_schema_alias(&resolved);
          resolved.compatible_with_bindings(resolved.as_ref(), bindings)
        })
        .unwrap_or(false)
      }),
      // TypeSlot: resolve the bound type from the global registry and delegate,
      // keeping the slot on its own side of the relation.
      (Self::TypeSlot(name), other) => {
        if let Some(resolved) = resolve_type_slot(name) {
          return with_type_relation_symbol(&TYPE_RELATION_SLOT_STACK, name, || {
            Self::expand_slot_schema_alias(&resolved).compatible_with_bindings(other, bindings)
          })
          .unwrap_or(false);
        }
        // Slot not yet bound — treat as Dynamic (no checking)
        true
      }
      (other, Self::TypeSlot(name)) => {
        if let Some(resolved) = resolve_type_slot(name) {
          return with_type_relation_symbol(&TYPE_RELATION_SLOT_STACK, name, || {
            other.compatible_with_bindings(Self::expand_slot_schema_alias(&resolved).as_ref(), bindings)
          })
          .unwrap_or(false);
        }
        true
      }
      (Self::AssocType(actual_base, actual_assoc), Self::AssocType(expected_base, expected_assoc)) => {
        let actual_proj = self.substitute_type_vars(bindings);
        let expected_proj = expected.substitute_type_vars(bindings);
        if actual_proj.as_ref() != self || expected_proj.as_ref() != expected {
          return actual_proj.compatible_with_bindings(expected_proj.as_ref(), bindings);
        }
        actual_assoc == expected_assoc && actual_base.compatible_with_bindings(expected_base.as_ref(), bindings)
      }
      (Self::AssocType(_, _), other) => {
        let actual_proj = self.substitute_type_vars(bindings);
        if actual_proj.as_ref() != self {
          actual_proj.compatible_with_bindings(other, bindings)
        } else {
          false
        }
      }
      (other, Self::AssocType(_, _)) => {
        let expected_proj = expected.substitute_type_vars(bindings);
        if expected_proj.as_ref() != expected {
          other.compatible_with_bindings(expected_proj.as_ref(), bindings)
        } else {
          false
        }
      }
      (actual, Self::Syntax(expected)) => match expected.as_ref() {
        MacroSyntaxType::Syntax => actual.is_syntax_node_compatible(bindings),
        MacroSyntaxType::SyntaxSymbol => matches!(actual, Self::Symbol),
        MacroSyntaxType::SyntaxList => match actual {
          Self::List(inner) => inner.compatible_with_bindings(&Self::Syntax(Arc::new(MacroSyntaxType::Syntax)), bindings),
          Self::Tuple(items) => items
            .iter()
            .all(|item| item.compatible_with_bindings(&Self::Syntax(Arc::new(MacroSyntaxType::Syntax)), bindings)),
          _ => false,
        },
        MacroSyntaxType::Expr(expected_inner) => actual.compatible_with_bindings(expected_inner, bindings),
      },
      _ => false,
    }
  }

  fn is_syntax_node_compatible(&self, bindings: &mut TypeBindings) -> bool {
    match self {
      Self::Syntax(_)
      | Self::Symbol
      | Self::Tag
      | Self::String
      | Self::Number
      | Self::Numeric(_)
      | Self::Bool
      | Self::Unit
      | Self::Nil
      | Self::CirruQuote => true,
      Self::List(inner) => inner.compatible_with_bindings(&Self::Syntax(Arc::new(MacroSyntaxType::Syntax)), bindings),
      Self::Tuple(items) => items
        .iter()
        .all(|item| item.compatible_with_bindings(&Self::Syntax(Arc::new(MacroSyntaxType::Syntax)), bindings)),
      _ => false,
    }
  }

  /// Prove that `self` satisfies `expected` using only concrete static
  /// evidence. Bindings are committed atomically only for a complete proof.
  /// Legacy compatibility boundaries remain observable as `NeedsBoundary`.
  pub fn prove_with_bindings(&self, expected: &CalcitTypeAnnotation, bindings: &mut TypeBindings) -> TypeProof {
    let mut staged = bindings.clone();
    let result = self.prove_with_staged_bindings_in_fresh(expected, &mut staged, None);
    if result.is_proven() {
      *bindings = staged;
    }
    result
  }

  pub(super) fn prove_with_bindings_for_fresh(
    &self,
    expected: &CalcitTypeAnnotation,
    bindings: &mut TypeBindings,
    fresh_names: &HashSet<Arc<str>>,
  ) -> TypeProof {
    let mut staged = bindings.clone();
    let result = self.prove_with_staged_bindings_in_fresh(expected, &mut staged, Some(fresh_names));
    if result.is_proven() {
      *bindings = staged;
    }
    result
  }

  /// Collect concrete bindings that were proven before an unrelated boundary
  /// was encountered. A mismatch still rolls the whole relation back. This is
  /// intended for output projections such as `Result<T, Dynamic> -> T`.
  pub fn prove_available_bindings(&self, expected: &CalcitTypeAnnotation, bindings: &mut TypeBindings) -> TypeProof {
    let mut staged = bindings.clone();
    let result = self.prove_with_staged_bindings_in_fresh(expected, &mut staged, None);
    if !result.is_mismatch() {
      *bindings = staged;
    }
    result
  }

  pub(super) fn prove_available_bindings_for_fresh(
    &self,
    expected: &CalcitTypeAnnotation,
    bindings: &mut TypeBindings,
    fresh_names: &HashSet<Arc<str>>,
  ) -> TypeProof {
    let mut staged = bindings.clone();
    let result = self.prove_with_staged_bindings_in_fresh(expected, &mut staged, Some(fresh_names));
    if !result.is_mismatch() {
      *bindings = staged;
    }
    result
  }

  pub(super) fn prove_with_staged_bindings_in_fresh(
    &self,
    expected: &CalcitTypeAnnotation,
    bindings: &mut TypeBindings,
    bind_never_vars: Option<&HashSet<Arc<str>>>,
  ) -> TypeProof {
    use TypeBoundaryReason as Boundary;
    use TypeProof::{Mismatch, NeedsBoundary, Proven};

    if matches!(self, Self::Never) {
      if let Self::TypeVar(var) = expected
        && bind_never_vars.is_some_and(|vars| vars.contains(var))
        && !bindings.contains_key(var)
      {
        bindings.insert(var.clone(), Arc::new(Self::Never));
      }
      return Proven;
    }
    if matches!(self, Self::AssocType(_, _)) || matches!(expected, Self::AssocType(_, _)) {
      let actual_proj = self.substitute_type_vars(bindings);
      let expected_proj = expected.substitute_type_vars(bindings);
      if actual_proj.as_ref() != self || expected_proj.as_ref() != expected {
        return actual_proj.prove_with_staged_bindings_in_fresh(expected_proj.as_ref(), bindings, bind_never_vars);
      }
    }
    if let Some(proof) = self.union_relation(expected, bindings, PlainRelationMode::Proof) {
      return proof;
    }

    match bounded_plain_type_relation(self, expected, PlainRelationMode::Proof) {
      Ok(Some((result, _))) => return result,
      Err(_) => return NeedsBoundary(Boundary::TypeComplexityLimit),
      Ok(None) => {}
    }

    if matches!(expected, Self::Trait(_) | Self::TraitSet(_))
      && let Some(instance) = self.resolve_nominal_instance_type()
    {
      return instance.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars);
    }

    match (self, expected) {
      (Self::TypeVar(actual), Self::TypeVar(expected)) if actual == expected => Proven,
      // Invariant and contravariant relations can revisit an inferred variable
      // as actual evidence. Resolve it before binding an expected variable.
      (Self::TypeVar(var), _) if bindings.contains_key(var) => {
        let bound = bindings.get(var).expect("checked binding").clone();
        if bound.contains_type_var_named_with_bindings(var, bindings) {
          return NeedsBoundary(Boundary::RecursiveTypeVariable);
        }
        bound.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars)
      }
      (actual, Self::TypeVar(var)) => match bindings.get(var).cloned() {
        Some(bound) if bound.can_refine_bottom_binding(actual) => {
          bindings.insert(var.clone(), Arc::new(actual.clone()));
          Proven
        }
        Some(bound) => actual.prove_with_staged_bindings_in_fresh(bound.as_ref(), bindings, bind_never_vars),
        None if actual.contains_type_var_named_with_bindings(var, bindings) => NeedsBoundary(Boundary::RecursiveTypeVariable),
        None => {
          bindings.insert(var.clone(), Arc::new(actual.clone()));
          Proven
        }
      },
      (_, Self::Dynamic) => Proven,
      (Self::Nil, Self::Nullable(_, _)) => Proven,
      // Lift the expected payload before handling an unbound actual variable:
      // T proves Optional<T>, but still cannot prove an unrelated concrete type.
      (actual, Self::Nullable(expected, _)) if !matches!(actual, Self::Nullable(_, _)) => {
        actual.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars)
      }
      (Self::TypeVar(var), expected_type) => match bindings.get(var).cloned() {
        Some(bound) => bound.prove_with_staged_bindings_in_fresh(expected_type, bindings, bind_never_vars),
        None if expected_type.contains_type_var_named_with_bindings(var, bindings) => NeedsBoundary(Boundary::RecursiveTypeVariable),
        // Expected variables can be inferred from actual evidence. The reverse
        // direction cannot turn an arbitrary actual T into a concrete value.
        None => NeedsBoundary(Boundary::UnboundTypeVariable),
      },
      (Self::Dynamic, _) => NeedsBoundary(Boundary::Dynamic),
      (Self::Syntax(_), expected) if !matches!(expected, Self::Syntax(_)) => NeedsBoundary(Boundary::SyntaxValue),
      (Self::Syntax(actual), Self::Syntax(expected)) => match (actual.as_ref(), expected.as_ref()) {
        (MacroSyntaxType::Expr(a), MacroSyntaxType::Expr(e)) => a.prove_with_staged_bindings_in_fresh(e, bindings, bind_never_vars),
        (_, MacroSyntaxType::Syntax) => Proven,
        _ if actual == expected => Proven,
        (MacroSyntaxType::Syntax, _) => NeedsBoundary(Boundary::SyntaxValue),
        _ => Mismatch,
      },
      // A broad runtime family does not contradict a particular nominal
      // identity, but it cannot prove that identity without a checked boundary.
      (Self::Custom(actual), expected)
        if (Self::custom_keyword_matches(actual, "struct") || Self::custom_keyword_matches(actual, "record"))
          && matches!(expected, Self::Struct(_, _) | Self::StructValue(_) | Self::TypeRef(_, _))
          && expected.resolve_to_struct().is_some() =>
      {
        NeedsBoundary(Boundary::UnresolvedNominalIdentity)
      }
      (Self::Struct(_, _) | Self::StructValue(_), Self::Custom(expected))
        if Self::custom_keyword_matches(expected, "struct") || Self::custom_keyword_matches(expected, "record") =>
      {
        Proven
      }
      (actual @ Self::TypeRef(_, _), Self::Custom(expected))
        if Self::custom_keyword_matches(expected, "struct") || Self::custom_keyword_matches(expected, "record") =>
      {
        if actual.resolve_to_struct().is_some() {
          Proven
        } else {
          NeedsBoundary(Boundary::UnresolvedNominalIdentity)
        }
      }
      (Self::Nullable(actual, actual_origin), Self::Nullable(expected, expected_origin)) if actual_origin == expected_origin => {
        actual.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars)
      }
      (Self::Nullable(actual, _), expected) if !matches!(expected, Self::Nullable(_, _)) => actual
        .prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars)
        .and(NeedsBoundary(Boundary::NullableElimination)),
      (_, Self::Nullable(_, _)) | (Self::Nullable(_, _), _) => {
        if self.compatible_with_bindings(expected, &mut bindings.clone()) {
          NeedsBoundary(Boundary::NullableElimination)
        } else {
          Mismatch
        }
      }
      (Self::TypeRef(a_name, a_args), Self::TypeRef(b_name, b_args)) => {
        if a_name != b_name {
          if let Some(actual) = self.resolve_non_constructor_type_alias() {
            let Ok(_actual_guard) = enter_alias_relation(a_name, expected, true, true) else {
              return NeedsBoundary(Boundary::RecursiveTypeAlias);
            };
            return actual.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars);
          }
          if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
            let Ok(_expected_guard) = enter_alias_relation(b_name, self, false, true) else {
              return NeedsBoundary(Boundary::RecursiveTypeAlias);
            };
            return self.prove_with_staged_bindings_in_fresh(expected_expanded.as_ref(), bindings, bind_never_vars);
          }
          if let (Some(actual), Some(expected)) = (self.resolve_schema_alias(), expected.resolve_schema_alias())
            && !matches!(actual.as_ref(), Self::StructDef(_) | Self::EnumDef(_) | Self::Custom(_))
            && !matches!(expected.as_ref(), Self::StructDef(_) | Self::EnumDef(_) | Self::Custom(_))
          {
            let Ok(_actual_guard) = enter_alias_relation(a_name, expected.as_ref(), true, true) else {
              return NeedsBoundary(Boundary::RecursiveTypeAlias);
            };
            let Ok(_expected_guard) = enter_alias_relation(b_name, actual.as_ref(), false, true) else {
              return NeedsBoundary(Boundary::RecursiveTypeAlias);
            };
            return actual.prove_with_staged_bindings_in_fresh(expected.as_ref(), bindings, bind_never_vars);
          }
        }
        match Self::type_ref_nominal_match(a_name, b_name) {
          Some(true) => {}
          Some(false) => return Mismatch,
          None => return NeedsBoundary(Boundary::UnresolvedNominalIdentity),
        }
        if a_args.is_empty() != b_args.is_empty() {
          return NeedsBoundary(Boundary::ErasedTypeArguments);
        }
        Self::prove_slices_in_fresh(a_args, b_args, bindings, bind_never_vars)
      }
      (Self::TypeRef(name, actual_args), Self::Struct(base, expected_args)) => {
        if let Some(actual) = self.resolve_non_constructor_type_alias() {
          let Ok(_guard) = enter_alias_relation(name, expected, true, true) else {
            return NeedsBoundary(Boundary::RecursiveTypeAlias);
          };
          return actual.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars);
        }
        match Self::type_ref_matches_struct_definition(name, base) {
          Some(true) => {}
          Some(false) => return Mismatch,
          None => return NeedsBoundary(Boundary::UnresolvedNominalIdentity),
        }
        match (actual_args.is_empty(), expected_args.is_empty()) {
          (true, true) => Proven,
          (false, false) => Self::prove_slices_in_fresh(actual_args, expected_args, bindings, bind_never_vars),
          _ => NeedsBoundary(Boundary::ErasedTypeArguments),
        }
      }
      (Self::Struct(base, actual_args), Self::TypeRef(name, expected_args)) => {
        if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
          let Ok(_guard) = enter_alias_relation(name, self, false, true) else {
            return NeedsBoundary(Boundary::RecursiveTypeAlias);
          };
          return self.prove_with_staged_bindings_in_fresh(expected_expanded.as_ref(), bindings, bind_never_vars);
        }
        match Self::type_ref_matches_struct_definition(name, base) {
          Some(true) => {}
          Some(false) => return Mismatch,
          None => return NeedsBoundary(Boundary::UnresolvedNominalIdentity),
        }
        match (actual_args.is_empty(), expected_args.is_empty()) {
          (true, true) => Proven,
          (false, false) => Self::prove_slices_in_fresh(actual_args, expected_args, bindings, bind_never_vars),
          _ => NeedsBoundary(Boundary::ErasedTypeArguments),
        }
      }
      (Self::TypeRef(name, actual_args), Self::Enum(base, expected_args)) => {
        if let Some(actual) = self.resolve_non_constructor_type_alias() {
          let Ok(_guard) = enter_alias_relation(name, expected, true, true) else {
            return NeedsBoundary(Boundary::RecursiveTypeAlias);
          };
          return actual.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars);
        }
        match Self::type_ref_matches_enum_definition(name, base) {
          Some(true) => {}
          Some(false) => return Mismatch,
          None => return NeedsBoundary(Boundary::UnresolvedNominalIdentity),
        }
        match (actual_args.is_empty(), expected_args.is_empty()) {
          (true, true) => Proven,
          (false, false) => Self::prove_slices_in_fresh(actual_args, expected_args, bindings, bind_never_vars),
          _ => NeedsBoundary(Boundary::ErasedTypeArguments),
        }
      }
      (Self::Enum(base, actual_args), Self::TypeRef(name, expected_args)) => {
        if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
          let Ok(_guard) = enter_alias_relation(name, self, false, true) else {
            return NeedsBoundary(Boundary::RecursiveTypeAlias);
          };
          return self.prove_with_staged_bindings_in_fresh(expected_expanded.as_ref(), bindings, bind_never_vars);
        }
        match Self::type_ref_matches_enum_definition(name, base) {
          Some(true) => {}
          Some(false) => return Mismatch,
          None => return NeedsBoundary(Boundary::UnresolvedNominalIdentity),
        }
        match (actual_args.is_empty(), expected_args.is_empty()) {
          (true, true) => Proven,
          (false, false) => Self::prove_slices_in_fresh(actual_args, expected_args, bindings, bind_never_vars),
          _ => NeedsBoundary(Boundary::ErasedTypeArguments),
        }
      }
      (Self::TypeRef(name, args), Self::StructValue(base)) | (Self::StructValue(base), Self::TypeRef(name, args)) => {
        if matches!(self, Self::TypeRef(_, _)) {
          if let Some(actual) = self.resolve_non_constructor_type_alias() {
            let Ok(_guard) = enter_alias_relation(name, expected, true, true) else {
              return NeedsBoundary(Boundary::RecursiveTypeAlias);
            };
            return actual.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars);
          }
        } else if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
          let Ok(_guard) = enter_alias_relation(name, self, false, true) else {
            return NeedsBoundary(Boundary::RecursiveTypeAlias);
          };
          return self.prove_with_staged_bindings_in_fresh(expected_expanded.as_ref(), bindings, bind_never_vars);
        }
        match Self::type_ref_matches_struct_definition(name, base) {
          Some(false) => Mismatch,
          Some(true) if args.is_empty() && base.generics.is_empty() => Proven,
          Some(true) => NeedsBoundary(Boundary::ErasedTypeArguments),
          None => NeedsBoundary(Boundary::UnresolvedNominalIdentity),
        }
      }
      (Self::TypeRef(name, args), Self::EnumValue(base)) | (Self::EnumValue(base), Self::TypeRef(name, args)) => {
        if matches!(self, Self::TypeRef(_, _)) {
          if let Some(actual) = self.resolve_non_constructor_type_alias() {
            let Ok(_guard) = enter_alias_relation(name, expected, true, true) else {
              return NeedsBoundary(Boundary::RecursiveTypeAlias);
            };
            return actual.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars);
          }
        } else if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
          let Ok(_guard) = enter_alias_relation(name, self, false, true) else {
            return NeedsBoundary(Boundary::RecursiveTypeAlias);
          };
          return self.prove_with_staged_bindings_in_fresh(expected_expanded.as_ref(), bindings, bind_never_vars);
        }
        match Self::type_ref_matches_enum_definition(name, base) {
          Some(false) => Mismatch,
          Some(true) if args.is_empty() && base.generics().is_empty() => Proven,
          Some(true) => NeedsBoundary(Boundary::ErasedTypeArguments),
          None => NeedsBoundary(Boundary::UnresolvedNominalIdentity),
        }
      }
      (Self::List(actual), Self::List(expected))
      | (Self::Set(actual), Self::Set(expected))
      | (Self::Variadic(actual), Self::Variadic(expected)) => {
        actual.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars)
      }
      (Self::Tuple(actual), Self::Tuple(expected)) => Self::prove_slices_in_fresh(actual, expected, bindings, bind_never_vars),
      (Self::Tuple(actual), Self::List(expected)) => match Self::homogeneous_tuple_item(actual) {
        Some(item) => item.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars),
        None => TypeProof::Mismatch,
      },
      (Self::Ref(actual, _), Self::Ref(expected, _)) => {
        let mut invariant_bindings = bindings.clone();
        let result = actual
          .prove_with_staged_bindings_in_fresh(expected, &mut invariant_bindings, bind_never_vars)
          .and(expected.prove_with_staged_bindings_in_fresh(actual, &mut invariant_bindings, bind_never_vars));
        if result.is_proven() {
          *bindings = invariant_bindings;
        }
        result
      }
      (Self::Map(actual_key, actual_value), Self::Map(expected_key, expected_value)) => actual_key
        .prove_with_staged_bindings_in_fresh(expected_key, bindings, bind_never_vars)
        .and(actual_value.prove_with_staged_bindings_in_fresh(expected_value, bindings, bind_never_vars)),
      (Self::Struct(actual, actual_args), Self::Struct(expected, expected_args)) => {
        match Self::struct_nominal_match(actual, expected) {
          Some(true) => {}
          Some(false) => return Mismatch,
          None => return NeedsBoundary(Boundary::UnresolvedNominalIdentity),
        }
        if actual_args.is_empty() != expected_args.is_empty() {
          NeedsBoundary(Boundary::ErasedTypeArguments)
        } else {
          Self::prove_slices_in_fresh(actual_args, expected_args, bindings, bind_never_vars)
        }
      }
      (Self::Enum(actual, actual_args), Self::Enum(expected, expected_args)) => {
        match Self::enum_nominal_match(actual, expected) {
          Some(true) => {}
          Some(false) => return Mismatch,
          None => return NeedsBoundary(Boundary::UnresolvedNominalIdentity),
        }
        if actual_args.is_empty() != expected_args.is_empty() {
          NeedsBoundary(Boundary::ErasedTypeArguments)
        } else {
          Self::prove_slices_in_fresh(actual_args, expected_args, bindings, bind_never_vars)
        }
      }
      (Self::StructValue(actual), Self::StructValue(expected)) => match Self::struct_nominal_match(actual, expected) {
        Some(true) => Proven,
        Some(false) => Mismatch,
        None => NeedsBoundary(Boundary::UnresolvedNominalIdentity),
      },
      (Self::StructValue(actual), Self::Struct(expected, expected_args)) => match Self::struct_nominal_match(actual, expected) {
        Some(false) => Mismatch,
        Some(true) if expected_args.is_empty() && actual.generics.is_empty() => Proven,
        Some(true) => NeedsBoundary(Boundary::ErasedTypeArguments),
        None => NeedsBoundary(Boundary::UnresolvedNominalIdentity),
      },
      (Self::Struct(actual, actual_args), Self::StructValue(expected)) => match Self::struct_nominal_match(actual, expected) {
        Some(false) => Mismatch,
        Some(true) if actual_args.is_empty() && expected.generics.is_empty() => Proven,
        Some(true) => NeedsBoundary(Boundary::ErasedTypeArguments),
        None => NeedsBoundary(Boundary::UnresolvedNominalIdentity),
      },
      (Self::EnumValue(actual), Self::EnumValue(expected)) => match Self::enum_nominal_match(actual, expected) {
        Some(true) => Proven,
        Some(false) => Mismatch,
        None => NeedsBoundary(Boundary::UnresolvedNominalIdentity),
      },
      (Self::EnumValue(actual), Self::Enum(expected, expected_args))
      | (Self::Enum(expected, expected_args), Self::EnumValue(actual)) => match Self::enum_nominal_match(actual, expected) {
        Some(false) => Mismatch,
        Some(true) if expected_args.is_empty() && actual.generics().is_empty() => Proven,
        Some(true) => NeedsBoundary(Boundary::ErasedTypeArguments),
        None => NeedsBoundary(Boundary::UnresolvedNominalIdentity),
      },
      (Self::StructDef(actual), Self::StructDef(expected)) => match Self::struct_nominal_match(actual, expected) {
        Some(true) => Proven,
        Some(false) => Mismatch,
        None => NeedsBoundary(Boundary::UnresolvedNominalIdentity),
      },
      (Self::EnumDef(actual), Self::EnumDef(expected)) => match Self::enum_nominal_match(actual, expected) {
        Some(true) => Proven,
        Some(false) => Mismatch,
        None => NeedsBoundary(Boundary::UnresolvedNominalIdentity),
      },
      (Self::Fn(actual), Self::Fn(expected)) => actual.prove_signature_with_bindings_in_fresh(expected, bindings, bind_never_vars),
      (Self::Fn(actual), Self::DynFn) => {
        if actual.is_pass_callback() {
          Mismatch
        } else {
          Proven
        }
      }
      (Self::DynFn, Self::Fn(_)) => NeedsBoundary(Boundary::UnknownCallable),
      (Self::Tag, Self::DynFn) | (Self::Tag, Self::Fn(_)) => NeedsBoundary(Boundary::TagCallable),
      // A trait name reference and its resolved trait denote the same nominal
      // type; a trait is not a schema alias, so the TypeRef fallback below
      // would otherwise report a mismatch (for example inside Fn arguments).
      (Self::TypeRef(name, args), Self::Trait(trait_def))
        if args.is_empty()
          && (Self::type_ref_matches_trait(name, trait_def.as_ref())
            || self.resolve_to_external_object_trait_with_ref().is_some_and(|(actual_trait, _)| {
              actual_trait.validate_reachable_method_schemas().is_ok() && Self::trait_annotation_proves(&actual_trait, trait_def)
            })) =>
      {
        Proven
      }
      (Self::Trait(trait_def), Self::TypeRef(name, args))
        if args.is_empty()
          && trait_def.validate_reachable_method_schemas().is_ok()
          && Self::trait_upcasts_to_type_ref(trait_def, name) =>
      {
        Proven
      }
      (Self::TypeSlot(actual), Self::TypeSlot(expected)) if actual == expected => match resolve_type_slot(actual) {
        Some(resolved) => with_type_relation_symbol(&TYPE_RELATION_SLOT_STACK, actual, || {
          let resolved = Self::expand_slot_schema_alias(&resolved);
          resolved.prove_with_staged_bindings_in_fresh(resolved.as_ref(), bindings, bind_never_vars)
        })
        .unwrap_or(NeedsBoundary(Boundary::RecursiveTypeSlot)),
        None => NeedsBoundary(Boundary::UnresolvedTypeSlot),
      },
      (Self::TypeSlot(name), other) => match resolve_type_slot(name) {
        Some(resolved) => with_type_relation_symbol(&TYPE_RELATION_SLOT_STACK, name, || {
          Self::expand_slot_schema_alias(&resolved).prove_with_staged_bindings_in_fresh(other, bindings, bind_never_vars)
        })
        .unwrap_or(NeedsBoundary(Boundary::RecursiveTypeSlot)),
        None => NeedsBoundary(Boundary::UnresolvedTypeSlot),
      },
      (other, Self::TypeSlot(name)) => match resolve_type_slot(name) {
        Some(resolved) => with_type_relation_symbol(&TYPE_RELATION_SLOT_STACK, name, || {
          other.prove_with_staged_bindings_in_fresh(Self::expand_slot_schema_alias(&resolved).as_ref(), bindings, bind_never_vars)
        })
        .unwrap_or(NeedsBoundary(Boundary::RecursiveTypeSlot)),
        None => NeedsBoundary(Boundary::UnresolvedTypeSlot),
      },
      (Self::AssocType(actual_base, actual_assoc), Self::AssocType(expected_base, expected_assoc)) => {
        let actual_proj = self.substitute_type_vars(bindings);
        let expected_proj = expected.substitute_type_vars(bindings);
        if actual_proj.as_ref() != self || expected_proj.as_ref() != expected {
          return actual_proj.prove_with_staged_bindings_in_fresh(expected_proj.as_ref(), bindings, bind_never_vars);
        }
        if actual_assoc == expected_assoc {
          actual_base.prove_with_staged_bindings_in_fresh(expected_base.as_ref(), bindings, bind_never_vars)
        } else {
          Mismatch
        }
      }
      (Self::AssocType(_, _), other) => {
        let actual_proj = self.substitute_type_vars(bindings);
        if actual_proj.as_ref() != self {
          actual_proj.prove_with_staged_bindings_in_fresh(other, bindings, bind_never_vars)
        } else {
          Mismatch
        }
      }
      (other, Self::AssocType(_, _)) => {
        let expected_proj = expected.substitute_type_vars(bindings);
        if expected_proj.as_ref() != expected {
          other.prove_with_staged_bindings_in_fresh(expected_proj.as_ref(), bindings, bind_never_vars)
        } else {
          Mismatch
        }
      }
      (actual, Self::Trait(expected)) if actual.expands_to_union() => {
        if actual.satisfies_trait_bound(expected.as_ref()) {
          Proven
        } else {
          Mismatch
        }
      }
      (actual, Self::TraitSet(expected)) if actual.expands_to_union() => {
        if actual.satisfies_trait_bounds(expected.as_ref()) {
          Proven
        } else {
          Mismatch
        }
      }
      (Self::TypeRef(name, args), other) => match self.resolve_value_or_schema_alias(name, args) {
        Some(resolved) => match enter_alias_relation(name, other, true, true) {
          Ok(_guard) => resolved.prove_with_staged_bindings_in_fresh(other, bindings, bind_never_vars),
          Err(reason) => NeedsBoundary(reason),
        },
        None => Mismatch,
      },
      (other, Self::TypeRef(name, args)) => match expected.resolve_value_or_schema_alias(name, args) {
        Some(resolved) => match enter_alias_relation(name, other, false, true) {
          Ok(_guard) => other.prove_with_staged_bindings_in_fresh(resolved.as_ref(), bindings, bind_never_vars),
          Err(reason) => NeedsBoundary(reason),
        },
        None => Mismatch,
      },
      (actual, Self::Syntax(expected)) => match expected.as_ref() {
        MacroSyntaxType::Syntax => actual.prove_syntax_node_in_fresh(bindings, bind_never_vars),
        MacroSyntaxType::SyntaxSymbol => {
          if matches!(actual, Self::Symbol) {
            Proven
          } else {
            Mismatch
          }
        }
        MacroSyntaxType::SyntaxList => {
          let syntax_elem = Self::Syntax(Arc::new(MacroSyntaxType::Syntax));
          match actual {
            Self::List(inner) => inner.prove_with_staged_bindings_in_fresh(&syntax_elem, bindings, bind_never_vars),
            Self::Tuple(items) => items.iter().fold(Proven, |acc, item| {
              acc.and(item.prove_with_staged_bindings_in_fresh(&syntax_elem, bindings, bind_never_vars))
            }),
            _ => Mismatch,
          }
        }
        MacroSyntaxType::Expr(expected_inner) => actual.prove_with_staged_bindings_in_fresh(expected_inner, bindings, bind_never_vars),
      },
      _ => {
        if self.compatible_with_bindings(expected, &mut bindings.clone()) {
          Proven
        } else {
          Mismatch
        }
      }
    }
  }

  fn prove_syntax_node_in_fresh(&self, bindings: &mut TypeBindings, bind_never_vars: Option<&HashSet<Arc<str>>>) -> TypeProof {
    use TypeProof::{Mismatch, Proven};
    match self {
      Self::Syntax(_)
      | Self::Symbol
      | Self::Tag
      | Self::String
      | Self::Number
      | Self::Numeric(_)
      | Self::Bool
      | Self::Unit
      | Self::Nil
      | Self::CirruQuote => Proven,
      Self::List(inner) => {
        inner.prove_with_staged_bindings_in_fresh(&Self::Syntax(Arc::new(MacroSyntaxType::Syntax)), bindings, bind_never_vars)
      }
      Self::Tuple(items) => {
        let syntax_elem = Self::Syntax(Arc::new(MacroSyntaxType::Syntax));
        items.iter().fold(Proven, |acc, item| {
          acc.and(item.prove_with_staged_bindings_in_fresh(&syntax_elem, bindings, bind_never_vars))
        })
      }
      _ => Mismatch,
    }
  }

  pub(super) fn prove_slices_in_fresh(
    actual: &[Arc<CalcitTypeAnnotation>],
    expected: &[Arc<CalcitTypeAnnotation>],
    bindings: &mut TypeBindings,
    bind_never_vars: Option<&HashSet<Arc<str>>>,
  ) -> TypeProof {
    if actual.len() != expected.len() {
      return TypeProof::Mismatch;
    }
    actual.iter().zip(expected).fold(TypeProof::Proven, |result, (actual, expected)| {
      result.and(actual.prove_with_staged_bindings_in_fresh(expected, bindings, bind_never_vars))
    })
  }
}
