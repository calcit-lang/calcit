use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TupleLiteralIndexError {
  NotNonNegativeInt,
  OutOfBounds,
}

impl CalcitTypeAnnotation {
  pub(crate) fn core_impl_list_symbol(&self) -> Option<&'static str> {
    match self {
      Self::List(_) | Self::Tuple(_) => Some("&core-list-impls"),
      Self::String => Some("&core-string-impls"),
      Self::Map(_, _) => Some("&core-map-impls"),
      Self::Set(_) => Some("&core-set-impls"),
      Self::Ref(_, _) => Some("&core-ref-impls"),
      Self::Buffer => Some("&core-buffer-impls"),
      Self::BufList(_) => Some("&core-buf-list-impls"),
      Self::Number => Some("&core-number-impls"),
      Self::Numeric(_) => Some("&core-number-impls"),
      Self::DynFn | Self::Fn(_) => Some("&core-fn-impls"),
      Self::Bool | Self::Tag | Self::Symbol => Some("&core-text-scalar-impls"),
      Self::Unit | Self::Nil => Some("&core-scalar-impls"),
      Self::CirruQuote => Some("&core-cirru-quote-impls"),
      Self::Any => Some("&core-any-box-impls"),
      Self::StructDef(_) | Self::EnumDef(_) | Self::TraitDef(_) | Self::ImplDef(_) | Self::Union(_) | Self::Method => {
        Some("&core-def-impls")
      }
      Self::OpenFamily(family) if family.is_def_meta() => Some("&core-def-impls"),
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
      Self::Struct(struct_def, _) => Some(struct_def.impls.to_vec()),
      Self::Enum(enum_def, _) => Some(enum_def.impls().to_vec()),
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
    imp
      .origin()
      .is_some_and(|origin| Self::trait_annotation_proves(origin, expected_trait))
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
  pub(crate) const BUILTIN_STRUCT_TRAIT_NAMES: &'static [&'static str] = &[
    "Debug",
    "Eq",
    "Hash",
    "Countable",
    "Contains",
    "ContainsKey",
    "ContainsField",
    "EmptyCheck",
  ];

  /// Shared builtin core trait names for nominal enums (used by both frontend
  /// type checking and Core Lint so both layers agree on one table).
  pub(crate) const BUILTIN_ENUM_TRAIT_NAMES: &'static [&'static str] = &[
    "Debug",
    "Eq",
    "Hash",
    "Countable",
    "Contains",
    "ContainsKey",
    "ContainsIndex",
    "EmptyCheck",
    "Sequence",
    "Lookup",
    "Updatable",
    "Associable",
  ];

  /// Shared builtin core trait names for heterogeneous tuples (used by both
  /// frontend type checking and Core Lint).
  pub(crate) const BUILTIN_TUPLE_TRAIT_NAMES: &'static [&'static str] =
    &["Debug", "Eq", "Hash", "Countable", "Len", "ContainsKey", "EmptyCheck"];

  /// Shared builtin core trait names for homogeneous tuples (used by both
  /// frontend type checking and Core Lint).
  pub(crate) const BUILTIN_HOMOGENEOUS_TUPLE_TRAIT_NAMES: &'static [&'static str] = &[
    "Debug",
    "Eq",
    "Hash",
    "Countable",
    "Len",
    "ContainsKey",
    "EmptyCheck",
    "Mappable",
    "Sequence",
    "Lookup",
    "Iterable",
    "Filterable",
    "Foldable",
    "Searchable",
    "Updatable",
    "Associable",
    "Dissociable",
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

  /// Whether `expected_trait` is a `calcit.core` trait whose short name appears in `names`.
  pub(crate) fn has_core_trait_name(names: &[&str], expected_trait: &CalcitTrait) -> bool {
    names.contains(&expected_trait.name.ref_str()) && Self::trait_is_core_ref(expected_trait)
  }

  /// Canonical lookup of a runtime `type-of` tag string in [`Self::RUNTIME_TYPE_KIND_TAGS`].
  pub(crate) fn runtime_type_kind_tag(tag: &str) -> Option<&'static str> {
    Self::RUNTIME_TYPE_KIND_TAGS.iter().copied().find(|&kind| kind == tag)
  }

  /// Whether a runtime type-kind tag supports static predicate evaluation
  /// (`list?`, `string?`, `number?`, `map?`, `set?`, `nil?`, `bool?`, `tag?`, `symbol?`, `fn?`).
  pub(crate) fn is_static_eval_predicate_kind(kind: &str) -> bool {
    matches!(
      kind,
      "list" | "string" | "number" | "map" | "set" | "nil" | "bool" | "tag" | "symbol" | "fn"
    )
  }

  /// Whether an already-unfolded non-union type is valid as the head operand of `&impl:new`.
  pub(crate) fn is_valid_impl_head_leaf(&self) -> bool {
    matches!(
      self,
      Self::TraitSet(_)
        | Self::TraitDef(_)
        | Self::OpenFamily(OpenTypeFamily::TraitDef)
        | Self::Tag
        | Self::Symbol
        | Self::String
        | Self::Never
    )
  }

  /// Whether this type refers to a specific `calcit.core/<short_name>` nominal struct,
  /// given an optional already-resolved struct definition.
  pub(crate) fn matches_core_struct(&self, resolved: Option<&CalcitStructDef>, short_name: &str) -> bool {
    let qualified = format!("{CORE_NS}/{short_name}");
    if let Some(sd) = resolved {
      return sd.definition_ref.as_deref() == Some(qualified.as_str())
        || (sd.definition_ref.is_none() && sd.name.ref_str() == short_name);
    }
    matches!(self, Self::TypeRef(name, _) if name.as_ref() == qualified)
  }

  /// Find the unique union member matching `pred` up to type equivalence `equiv`.
  /// Returns `None` when zero or multiple distinct members match.
  pub(crate) fn find_unique_union_member(
    members: impl IntoIterator<Item = (Arc<Self>, Arc<Self>)>,
    mut pred: impl FnMut(&Self) -> bool,
    mut equiv: impl FnMut(&Self, &Self) -> bool,
  ) -> Option<Arc<Self>> {
    let mut found: Vec<Arc<Self>> = Vec::new();
    for (unfolded, original) in members {
      if pred(&unfolded) && !found.iter().any(|existing| equiv(existing, &original)) {
        found.push(original);
      }
    }
    (found.len() == 1).then(|| found.pop().expect("len == 1"))
  }

  /// Given closed union `members` and previously `excluded` member types, return
  /// the sole remaining distinct member (up to `equiv`) if exactly one remains.
  pub(crate) fn narrow_union_complement(
    members: impl IntoIterator<Item = Arc<Self>>,
    excluded: &[Arc<Self>],
    mut equiv: impl FnMut(&Self, &Self) -> bool,
  ) -> Option<Arc<Self>> {
    let mut remaining: Vec<Arc<Self>> = Vec::new();
    for member in members {
      if !excluded.iter().any(|ex| equiv(ex, &member)) && !remaining.iter().any(|r| equiv(r, &member)) {
        remaining.push(member);
      }
    }
    (remaining.len() == 1).then(|| remaining.pop().expect("len == 1"))
  }

  /// Complete list of runtime `type-of` kind tags shared by predicate narrowing
  /// and static predicate evaluation across preprocess and CoreLint.
  pub(crate) const RUNTIME_TYPE_KIND_TAGS: &'static [&'static str] = &[
    "bool",
    "number",
    "string",
    "symbol",
    "tag",
    "list",
    "map",
    "set",
    "fn",
    "macro",
    "nil",
    "unit",
    "ref",
    "buffer",
    "buf-list",
    "cirru-quote",
    "struct",
    "struct-def",
    "enum",
    "enum-def",
  ];

  /// Map a runtime `type-of` tag name to its narrowable primitive type
  /// (`Tag`, `String`, `Number`, `Bool`, `Symbol`, `Nil`, `Buffer`, `CirruQuote`).
  pub(crate) fn builtin_narrowable_primitive_from_tag(tag: &str) -> Option<Self> {
    let prim = Self::builtin_type_from_tag_name(tag)?;
    matches!(
      prim,
      Self::Tag | Self::String | Self::Number | Self::Bool | Self::Symbol | Self::Nil | Self::Buffer | Self::CirruQuote
    )
    .then_some(prim)
  }

  /// Map a built-in runtime type predicate name (`list?`, `string?`, etc.) to
  /// its canonical runtime type-kind tag (`"list"`, `"string"`, etc.).
  pub(crate) fn predicate_target_kind(pred_name: &str) -> Option<&'static str> {
    match pred_name {
      "list?" => Some("list"),
      "map?" => Some("map"),
      "set?" => Some("set"),
      "string?" => Some("string"),
      "number?" => Some("number"),
      "bool?" => Some("bool"),
      "nil?" => Some("nil"),
      "tag?" => Some("tag"),
      "symbol?" => Some("symbol"),
      "fn?" => Some("fn"),
      "struct?" => Some("struct"),
      "enum?" => Some("enum"),
      "struct-def?" => Some("struct-def"),
      "enum-def?" => Some("enum-def"),
      "ref?" => Some("ref"),
      "cirru-quote?" => Some("cirru-quote"),
      "buffer?" => Some("buffer"),
      "macro?" => Some("macro"),
      _ => None,
    }
  }

  /// Canonical narrowable type predicate name (`nil?`, `bool?`, `list?`, ...,
  /// plus `struct?` / `enum?` when `allow_nominal` is true).
  pub(crate) fn narrowable_type_predicate(name: &str, allow_nominal: bool) -> Option<&'static str> {
    match name {
      "nil?" => Some("nil?"),
      "ref?" => Some("ref?"),
      "buffer?" => Some("buffer?"),
      "cirru-quote?" => Some("cirru-quote?"),
      "list?" => Some("list?"),
      "bool?" => Some("bool?"),
      "number?" => Some("number?"),
      "string?" => Some("string?"),
      "tag?" => Some("tag?"),
      "symbol?" => Some("symbol?"),
      "map?" => Some("map?"),
      "set?" => Some("set?"),
      "fn?" => Some("fn?"),
      "struct?" if allow_nominal => Some("struct?"),
      "enum?" if allow_nominal => Some("enum?"),
      _ => None,
    }
  }

  /// Canonical runtime type-kind tag for a concrete (already unfolded) type annotation.
  pub(crate) fn runtime_type_kind(&self) -> Option<&'static str> {
    match self {
      Self::Bool => Some("bool"),
      Self::Number | Self::Numeric(_) => Some("number"),
      Self::String => Some("string"),
      Self::Symbol => Some("symbol"),
      Self::Tag => Some("tag"),
      Self::List(_) | Self::Tuple(_) => Some("list"),
      Self::Map(_, _) => Some("map"),
      Self::Set(_) => Some("set"),
      Self::Fn(_) | Self::DynFn => Some("fn"),
      Self::Macro(_) => Some("macro"),
      Self::Nil => Some("nil"),
      Self::Unit => Some("unit"),
      Self::Ref(_, _) => Some("ref"),
      Self::Buffer => Some("buffer"),
      Self::BufList(_) => Some("buf-list"),
      Self::CirruQuote => Some("cirru-quote"),
      Self::Struct(_, _) => Some("struct"),
      Self::StructDef(_) => Some("struct-def"),
      Self::Enum(_, _) => Some("enum"),
      Self::EnumDef(_) => Some("enum-def"),
      _ => None,
    }
  }

  /// Whether both annotations are identical atomic scalar/builtin leaf types.
  pub(crate) fn is_same_scalar_leaf(&self, expected: &Self) -> bool {
    matches!(
      (self, expected),
      (Self::Bool, Self::Bool)
        | (Self::Number, Self::Number)
        | (Self::String, Self::String)
        | (Self::Symbol, Self::Symbol)
        | (Self::Tag, Self::Tag)
        | (Self::DynFn, Self::DynFn)
        | (Self::Buffer, Self::Buffer)
        | (Self::CirruQuote, Self::CirruQuote)
        | (Self::Method, Self::Method)
        | (Self::JsObject, Self::JsObject)
        | (Self::FfiResource, Self::FfiResource)
        | (Self::Any, Self::Any)
        | (Self::Nil, Self::Nil)
        | (Self::Unit, Self::Unit)
    )
  }

  /// Non-recursive leaf subtyping rules shared by surface elaboration and CoreLint:
  /// numeric refinements, `Nil <: Nullable`, and metadata descriptor tags.
  pub(crate) fn leaf_subtype_relation(&self, expected: &Self) -> Option<bool> {
    match (self, expected) {
      (Self::Numeric(w1), Self::Numeric(w2)) => Some(w1 == w2),
      (Self::Numeric(_), Self::Number) => Some(true),
      (Self::Nil, Self::Nullable(_)) => Some(true),
      (Self::JsPromise(_), Self::JsObject) => Some(true),
      (Self::StructDef(_), Self::OpenFamily(OpenTypeFamily::StructDef)) => Some(true),
      (Self::EnumDef(_), Self::OpenFamily(OpenTypeFamily::EnumDef)) => Some(true),
      (Self::TraitSet(traits), Self::OpenFamily(OpenTypeFamily::TraitDef)) if traits.len() == 1 => Some(true),
      (Self::TraitDef(_), Self::OpenFamily(OpenTypeFamily::TraitDef)) => Some(true),
      (Self::ImplDef(_), Self::OpenFamily(OpenTypeFamily::ImplDef)) => Some(true),
      (Self::Union(u), Self::OpenFamily(OpenTypeFamily::UnionDef)) if u.name.ref_str() != "BranchJoin" => Some(true),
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
        "EmptyCheck",
        "ContainsKey",
        "Sequence",
        "Lookup",
        "Iterable",
        "Filterable",
        "Foldable",
        "Searchable",
        "Updatable",
        "Associable",
        "Dissociable",
      ],
      "&core-map-impls" => &[
        "Debug",
        "Eq",
        "Hash",
        "Len",
        "Mappable",
        "Countable",
        "Emptyable",
        "EmptyCheck",
        "ContainsKey",
        "Lookup",
        "Iterable",
        "Filterable",
        "Foldable",
        "Searchable",
        "Updatable",
        "Associable",
        "Dissociable",
      ],
      "&core-set-impls" => &[
        "Debug",
        "Eq",
        "Hash",
        "Len",
        "Mappable",
        "Countable",
        "Emptyable",
        "EmptyCheck",
        "ContainsKey",
        "Iterable",
        "Filterable",
        "Foldable",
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
        "EmptyCheck",
        "ContainsKey",
        "Sequence",
        "Lookup",
        "Searchable",
      ],
      "&core-number-impls" => &["Debug", "Eq", "Hash", "Add", "Multiply", "Compare", "ToString", "Emptyable"],
      "&core-fn-impls" => &["Debug"],
      "&core-any-box-impls" => &["Debug"],
      "&core-ref-impls" => &["Debug"],
      "&core-buffer-impls" => &["Debug", "Eq", "Hash", "Len", "Countable", "Lookup", "Sliceable", "EmptyCheck"],
      "&core-buf-list-impls" => &["Debug"],
      "&core-def-impls" => &["Debug", "Eq", "Hash"],
      "&core-scalar-impls" => &["Debug", "Eq", "Hash", "Compare"],
      "&core-cirru-quote-impls" => &["Debug", "Eq", "Hash"],
      "&core-text-scalar-impls" => &["Debug", "Eq", "Hash", "Compare", "ToString"],
      _ => &[],
    }
  }

  /// Shared mapping from a core impl-list symbol to its inherent methods symbol.
  pub(crate) fn core_methods_symbol_for_impl_list(impl_list: &str) -> Option<&'static str> {
    match impl_list {
      "&core-list-impls" => Some("&core-list-methods"),
      "&core-string-impls" => Some("&core-string-methods"),
      "&core-map-impls" => Some("&core-map-methods"),
      "&core-set-impls" => Some("&core-set-methods"),
      "&core-ref-impls" => Some("&core-ref-methods"),
      "&core-buffer-impls" => Some("&core-buffer-methods"),
      "&core-buf-list-impls" => Some("&core-buf-list-methods"),
      "&core-number-impls" => Some("&core-number-methods"),
      "&core-fn-impls" => Some("&core-fn-methods"),
      "&core-text-scalar-impls" => Some("&core-text-scalar-methods"),
      "&core-scalar-impls" => Some("&core-scalar-methods"),
      "&core-cirru-quote-impls" => Some("&core-cirru-quote-methods"),
      "&core-any-box-impls" => Some("&core-any-box-methods"),
      "&core-def-impls" => Some("&core-def-methods"),
      _ => None,
    }
  }

  /// Inherent core methods symbol for primitive collection/scalar types without
  /// consulting mutable global program caches.
  pub(crate) fn primitive_methods_symbol(&self) -> Option<&'static str> {
    match self {
      Self::List(_) | Self::Tuple(_) => Some("&core-list-methods"),
      Self::Map(_, _) => Some("&core-map-methods"),
      Self::Set(_) => Some("&core-set-methods"),
      Self::String => Some("&core-string-methods"),
      Self::Number | Self::Numeric(_) => Some("&core-number-methods"),
      Self::Buffer => Some("&core-buffer-methods"),
      _ => None,
    }
  }

  /// Builtin core trait names for any already-unfolded primitive/meta type
  /// without consulting mutable global program caches.
  pub(crate) fn builtin_primitive_traits(&self) -> &'static [&'static str] {
    match self {
      Self::OpenFamily(OpenTypeFamily::Struct) => Self::BUILTIN_STRUCT_TRAIT_NAMES,
      Self::Tuple(slots) => Self::builtin_tuple_trait_names(slots),
      Self::Fn(_) | Self::DynFn => &["Debug", "Eq", "Hash"],
      Self::Any | Self::BufList(_) => Self::builtin_core_trait_names_for_impl_list("&core-ref-impls"),
      Self::Union(u) if u.name.ref_str() == "BranchJoin" => &[],
      Self::StructDef(_) | Self::EnumDef(_) | Self::TraitDef(_) | Self::ImplDef(_) | Self::TraitSet(_) | Self::Union(_) => {
        &["Debug", "Eq", "Hash", "Compare"]
      }
      Self::OpenFamily(f) if f.is_def_meta() => &["Debug", "Eq", "Hash", "Compare"],
      _ => self
        .core_impl_list_symbol()
        .map(Self::builtin_core_trait_names_for_impl_list)
        .unwrap_or(&[]),
    }
  }

  /// Bootstrap metadata used only before a core impl list has been evaluated.
  /// Runtime dispatch and evaluated static metadata both use the real impl
  /// origins from calcit-core; this table prevents preprocessing order from
  /// changing whether an otherwise identical core call emits a warning.
  pub(super) fn builtin_core_trait_names(&self) -> &'static [&'static str] {
    if matches!(self, Self::Struct(_, _) | Self::OpenFamily(OpenTypeFamily::Struct)) {
      return Self::BUILTIN_STRUCT_TRAIT_NAMES;
    }
    if matches!(self, Self::Enum(_, _)) {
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
      Self::Struct(struct_def, _) => struct_def.impls.iter().any(|imp| Self::impl_matches_trait(imp, expected_trait)),
      Self::Enum(enum_def, _) => enum_def.impls().iter().any(|imp| Self::impl_matches_trait(imp, expected_trait)),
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
      Self::DynTrait(actual_trait) if Self::trait_annotation_proves(actual_trait, expected_trait) => {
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
    let is_option_foldable = matches!(self, Self::Enum(enum_def, _) if enum_def.core_helper_prefix() == Some("option"))
      && expected_trait.name.ref_str() == "Foldable";
    if !is_option_foldable && !self.builtin_core_trait_names().contains(&expected_trait.name.ref_str()) {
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

  /// The length of a homogeneous `Tuple`, or `None` if this type is not a homogeneous tuple.
  pub(crate) fn homogeneous_tuple_len(&self) -> Option<usize> {
    match self {
      Self::Tuple(slots) if Self::homogeneous_tuple_item(slots).is_some() => Some(slots.len()),
      _ => None,
    }
  }

  /// View a homogeneous `Tuple<T, ...>` as `List<T>`, returning `None` for other types.
  pub(crate) fn homogeneous_tuple_as_list(&self) -> Option<Arc<Self>> {
    match self {
      Self::Tuple(slots) => Self::homogeneous_tuple_item(slots).map(|item| Arc::new(Self::List(item.clone()))),
      _ => None,
    }
  }

  /// Whether this type is a `List` or a homogeneous `Tuple` (viewed as a list).
  pub(crate) fn is_list_or_homogeneous_tuple(&self) -> bool {
    matches!(self, Self::List(_)) || self.homogeneous_tuple_len().is_some()
  }

  /// Validate a numeric literal tuple index against `arity`.
  pub(crate) fn validate_tuple_literal_index(n: f64, arity: usize) -> Result<usize, TupleLiteralIndexError> {
    if n < 0.0 || n.fract() != 0.0 {
      return Err(TupleLiteralIndexError::NotNonNegativeInt);
    }
    let idx = n as usize;
    if idx < arity {
      Ok(idx)
    } else {
      Err(TupleLiteralIndexError::OutOfBounds)
    }
  }

  /// Synthesize a length-preserving homogeneous `Tuple` return type for core
  /// `map` / `&list:map` / `map-indexed` / `zip-with` when the collection
  /// input(s) are homogeneous tuples.
  pub(crate) fn homogeneous_tuple_map_return(
    def_name: &str,
    input_lens: &[Option<usize>],
    elem_ty: &Arc<Self>,
    require_equal_zip: bool,
  ) -> Option<Arc<Self>> {
    let out_len = match (def_name, input_lens) {
      ("map" | "&list:map" | "map-indexed", [Some(len)]) => Some(*len),
      ("zip-with", [Some(a), Some(b)]) => {
        if require_equal_zip {
          (*a == *b).then_some(*a)
        } else {
          Some((*a).min(*b))
        }
      }
      _ => None,
    }?;
    Some(Arc::new(Self::Tuple(Arc::new(vec![elem_ty.clone(); out_len]))))
  }

  /// Synthesize a length-preserving homogeneous `Tuple` return type directly from
  /// core collection call arguments, unfolding each input type via `unfold`.
  pub(crate) fn homogeneous_tuple_map_return_for_args(
    def_name: &str,
    arg_tys: &[Arc<Self>],
    elem_ty: &Arc<Self>,
    require_equal_zip: bool,
    unfold: impl Fn(&Arc<Self>) -> Arc<Self>,
  ) -> Option<Arc<Self>> {
    let homo = |ty: &Arc<Self>| unfold(ty).homogeneous_tuple_len();
    match (def_name, arg_tys) {
      ("map" | "&list:map" | "map-indexed", [xs, _]) => {
        Self::homogeneous_tuple_map_return(def_name, &[homo(xs)], elem_ty, require_equal_zip)
      }
      ("zip-with", [xs, ys, _]) => Self::homogeneous_tuple_map_return("zip-with", &[homo(xs), homo(ys)], elem_ty, require_equal_zip),
      _ => None,
    }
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
    if matches!(self, Self::AssocType(_, _, _)) || matches!(expected, Self::AssocType(_, _, _)) {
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
        | (Self::BufList(actual), Self::BufList(expected))
        | (Self::Variadic(actual), Self::Variadic(expected))
        | (Self::Nullable(actual), Self::Nullable(expected))
        | (Self::JsPromise(actual), Self::JsPromise(expected)) => {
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
        _ if !actual
          .relate_one_with_bindings(expected, bindings, PlainRelationMode::Compatibility, None)
          .is_mismatch() => {}
        _ => return false,
      }
    }
    true
  }

  /// Prove that `self` satisfies `expected` using only concrete static
  /// evidence. Bindings are committed atomically only for a complete proof.
  /// Legacy compatibility boundaries remain observable as `NeedsBoundary`.
  pub fn prove_with_bindings(&self, expected: &CalcitTypeAnnotation, bindings: &mut TypeBindings) -> TypeProof {
    let mut staged = bindings.clone();
    let result = self.relate_one_with_bindings(expected, &mut staged, PlainRelationMode::Proof, None);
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
    let result = self.relate_one_with_bindings(expected, &mut staged, PlainRelationMode::Proof, Some(fresh_names));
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
    let result = self.relate_one_with_bindings(expected, &mut staged, PlainRelationMode::Proof, None);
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
    let result = self.relate_one_with_bindings(expected, &mut staged, PlainRelationMode::Proof, Some(fresh_names));
    if !result.is_mismatch() {
      *bindings = staged;
    }
    result
  }

  #[inline]
  pub(super) fn relate_child(
    &self,
    expected: &CalcitTypeAnnotation,
    bindings: &mut TypeBindings,
    mode: PlainRelationMode,
    bind_never_vars: Option<&HashSet<Arc<str>>>,
  ) -> TypeProof {
    match mode {
      PlainRelationMode::Compatibility => {
        if self.compatible_with_bindings(expected, bindings) {
          TypeProof::Proven
        } else {
          TypeProof::Mismatch
        }
      }
      PlainRelationMode::Proof => self.relate_one_with_bindings(expected, bindings, mode, bind_never_vars),
    }
  }

  /// Unified type relation engine shared by both `Compatibility` and `Proof`
  /// modes. Mode-specific boundary policies (such as `Dynamic`, `Nullable`
  /// elimination, `Ref` invariance, and erased generic arguments) are handled
  /// explicitly at each decision point rather than duplicating the matcher.
  pub(super) fn relate_one_with_bindings(
    &self,
    expected: &CalcitTypeAnnotation,
    bindings: &mut TypeBindings,
    mode: PlainRelationMode,
    bind_never_vars: Option<&HashSet<Arc<str>>>,
  ) -> TypeProof {
    use TypeBoundaryReason as Boundary;
    use TypeProof::{Mismatch, NeedsBoundary, Proven};

    let is_proof = matches!(mode, PlainRelationMode::Proof);
    let proof_of = |ok: bool| if ok { Proven } else { Mismatch };

    if matches!(self, Self::Never) {
      if is_proof
        && let Self::TypeVar(var) = expected
        && bind_never_vars.is_some_and(|vars| vars.contains(var))
        && !bindings.contains_key(var)
      {
        bindings.insert(var.clone(), Arc::new(Self::Never));
      }
      return Proven;
    }
    if !is_proof && matches!(expected, Self::Never) {
      return Mismatch;
    }
    if matches!(self, Self::AssocType(_, _, _)) || matches!(expected, Self::AssocType(_, _, _)) {
      let actual_proj = self.substitute_type_vars(bindings);
      let expected_proj = expected.substitute_type_vars(bindings);
      if actual_proj.as_ref() != self || expected_proj.as_ref() != expected {
        return actual_proj.relate_one_with_bindings(expected_proj.as_ref(), bindings, mode, bind_never_vars);
      }
    }
    if let Some(proof) = self.union_relation(expected, bindings, mode) {
      return proof;
    }
    if is_proof {
      match bounded_plain_type_relation(self, expected, PlainRelationMode::Proof) {
        Ok(Some((result, _))) => return result,
        Err(_) => return NeedsBoundary(Boundary::TypeComplexityLimit),
        Ok(None) => {}
      }
      if matches!(expected, Self::TraitSet(_))
        && let Some(instance) = self.resolve_nominal_instance_type()
      {
        return instance.relate_one_with_bindings(expected, bindings, mode, bind_never_vars);
      }
    } else if matches!(self, Self::Struct(_, _) | Self::TypeRef(_, _))
      && matches!(expected, Self::Struct(_, args) | Self::TypeRef(_, args) if !args.is_empty())
      && expected.resolve_to_struct().is_some()
    {
      // Applied Struct arguments are a payload contract, not a nominal wildcard.
      // Reuse proof so a bare instance or Dynamic argument cannot borrow concrete
      // evidence from the destination declaration, including nested call types.
      return proof_of(self.prove_with_bindings(expected, bindings).is_proven());
    }

    match (self, expected) {
      (Self::TypeVar(actual), Self::TypeVar(expected)) if actual == expected => Proven,
      // Macro-expanded callback hints may carry an outer generic as an
      // unresolved zero-argument TypeRef because the generated local function
      // does not redeclare the enclosing schema's generic list. When the
      // expected contract names the same generic, it refers to that binding.
      (Self::TypeRef(actual, args), Self::TypeVar(expected))
        if !is_proof && args.is_empty() && Self::type_ref_name_matches(actual, expected) =>
      {
        Proven
      }
      (Self::TypeVar(actual), Self::TypeRef(expected, args))
        if !is_proof && args.is_empty() && Self::type_ref_name_matches(expected, actual) =>
      {
        Proven
      }
      // Invariant and contravariant relations can revisit an inferred variable
      // as actual evidence. Resolve it before binding an expected variable.
      (Self::TypeVar(var), _) if is_proof && bindings.contains_key(var) => {
        let bound = bindings.get(var).expect("checked binding").clone();
        if bound.contains_type_var_named_with_bindings(var, bindings) {
          return NeedsBoundary(Boundary::RecursiveTypeVariable);
        }
        bound.relate_one_with_bindings(expected, bindings, mode, bind_never_vars)
      }
      (actual, Self::TypeVar(var)) => match bindings.get(var).cloned() {
        Some(bound) if !is_proof && bound.as_ref() == actual => Proven,
        Some(bound) if bound.can_refine_bottom_binding(actual) => {
          bindings.insert(var.clone(), Arc::new(actual.clone()));
          Proven
        }
        Some(bound) => {
          if let Some(joined) = Self::join_never_types(bound.as_ref(), actual)
            && !joined.contains_type_var_named_with_bindings(var, bindings)
            && bound.is_rigidly_proven_for(joined.as_ref())
            && actual.is_rigidly_proven_for(joined.as_ref())
          {
            bindings.insert(var.clone(), joined);
            Proven
          } else {
            actual.relate_child(bound.as_ref(), bindings, mode, bind_never_vars)
          }
        }
        None if actual.contains_type_var_named_with_bindings(var, bindings) => {
          if is_proof {
            NeedsBoundary(Boundary::RecursiveTypeVariable)
          } else {
            Proven
          }
        }
        None => {
          bindings.insert(var.clone(), Arc::new(actual.clone()));
          Proven
        }
      },
      (_, Self::Dynamic) => Proven,
      (Self::Dynamic, _) if !is_proof => Proven,
      (Self::Nil, Self::Nullable(_)) => Proven,
      // Compare the whole binding before unwrapping an explicit nullable
      // destination in compatibility mode. A Nil binding satisfies it without
      // changing the binding.
      (Self::TypeVar(var), Self::Nullable(_)) if !is_proof && bindings.contains_key(var) => {
        let bound = bindings.get(var).cloned().expect("bound type var");
        if bound.as_ref() == expected {
          Proven
        } else {
          bound.relate_child(expected, bindings, mode, bind_never_vars)
        }
      }
      (Self::Nullable(actual), Self::Nullable(expected)) => actual.relate_child(expected, bindings, mode, bind_never_vars),
      // Lift the expected payload before handling an unbound actual variable:
      // T proves JsNullish<T>, but still cannot prove an unrelated concrete type.
      (actual, Self::Nullable(expected)) => actual.relate_child(expected, bindings, mode, bind_never_vars),
      (Self::TypeVar(var), expected_type) => match bindings.get(var).cloned() {
        Some(bound) if !is_proof && bound.as_ref() == expected_type => Proven,
        Some(bound) => bound.relate_child(expected_type, bindings, mode, bind_never_vars),
        None if expected_type.contains_type_var_named_with_bindings(var, bindings) => {
          if is_proof {
            NeedsBoundary(Boundary::RecursiveTypeVariable)
          } else {
            Proven
          }
        }
        // Expected variables can be inferred from actual evidence. In proof mode
        // the reverse direction cannot turn an arbitrary actual T into a concrete value.
        None if is_proof => NeedsBoundary(Boundary::UnboundTypeVariable),
        None => {
          bindings.insert(var.clone(), Arc::new(expected_type.clone()));
          Proven
        }
      },
      (Self::Dynamic, _) => NeedsBoundary(Boundary::Dynamic),
      (Self::Nullable(actual), expected) => {
        if is_proof {
          actual
            .relate_child(expected, bindings, mode, bind_never_vars)
            .and(NeedsBoundary(Boundary::NullableElimination))
        } else {
          Mismatch
        }
      }
      (Self::Syntax(_), expected) if is_proof && !matches!(expected, Self::Syntax(_)) => NeedsBoundary(Boundary::SyntaxValue),
      (Self::Syntax(actual), Self::Syntax(expected)) => match (actual.as_ref(), expected.as_ref()) {
        (MacroSyntaxType::Expr(a), MacroSyntaxType::Expr(e)) => a.relate_child(e, bindings, mode, bind_never_vars),
        (_, MacroSyntaxType::Syntax) => Proven,
        _ if actual == expected => Proven,
        (MacroSyntaxType::Syntax, _) if is_proof => NeedsBoundary(Boundary::SyntaxValue),
        _ => Mismatch,
      },
      (Self::Macro(actual), Self::Macro(expected)) => proof_of(actual == expected),
      _ if self.is_same_scalar_leaf(expected) => Proven,
      (Self::Numeric(actual), Self::Numeric(expected)) => proof_of(actual == expected),
      (Self::Numeric(_), Self::Number) => Proven,
      (Self::TypeRef(a_name, a_args), Self::TypeRef(b_name, b_args)) => {
        if a_name != b_name {
          if let Some(actual) = self.resolve_non_constructor_type_alias() {
            return Self::with_guarded_alias(a_name, expected, true, is_proof, || {
              actual.relate_child(expected, bindings, mode, bind_never_vars)
            });
          }
          if let Some(expected_expanded) = expected.resolve_non_constructor_type_alias() {
            return Self::with_guarded_alias(b_name, self, false, is_proof, || {
              self.relate_child(expected_expanded.as_ref(), bindings, mode, bind_never_vars)
            });
          }
          if let (Some(actual), Some(expected)) = (self.resolve_schema_alias(), expected.resolve_schema_alias())
            && !matches!(
              actual.as_ref(),
              Self::StructDef(_) | Self::EnumDef(_) | Self::TraitDef(_) | Self::ImplDef(_) | Self::OpenFamily(_)
            )
            && !matches!(
              expected.as_ref(),
              Self::StructDef(_) | Self::EnumDef(_) | Self::TraitDef(_) | Self::ImplDef(_) | Self::OpenFamily(_)
            )
          {
            return Self::with_guarded_alias(a_name, expected.as_ref(), true, is_proof, || {
              Self::with_guarded_alias(b_name, actual.as_ref(), false, is_proof, || {
                actual.relate_child(expected.as_ref(), bindings, mode, bind_never_vars)
              })
            });
          }
        }
        let check = Self::check_nominal_match(
          Self::type_ref_nominal_match(a_name, b_name),
          || Self::type_ref_name_matches(a_name, b_name) || Self::type_ref_name_matches(b_name, a_name),
          is_proof,
        );
        if !check.is_proven() {
          return check;
        }
        if a_args.is_empty() != b_args.is_empty() {
          return if is_proof {
            NeedsBoundary(Boundary::ErasedTypeArguments)
          } else {
            Proven
          };
        }
        Self::relate_slices(a_args, b_args, bindings, mode, bind_never_vars)
      }
      (Self::List(actual), Self::List(expected))
      | (Self::Set(actual), Self::Set(expected))
      | (Self::Variadic(actual), Self::Variadic(expected))
      | (Self::JsPromise(actual), Self::JsPromise(expected)) => actual.relate_child(expected, bindings, mode, bind_never_vars),
      (Self::JsPromise(_), Self::JsObject) => Proven,
      (Self::Tuple(actual), Self::Tuple(expected)) => Self::relate_slices(actual, expected, bindings, mode, bind_never_vars),
      (Self::Tuple(actual), Self::List(expected)) => match Self::homogeneous_tuple_item(actual) {
        Some(item) => item.relate_child(expected, bindings, mode, bind_never_vars),
        None => Mismatch,
      },
      (Self::Map(actual_key, actual_value), Self::Map(expected_key, expected_value)) => actual_key
        .relate_child(expected_key, bindings, mode, bind_never_vars)
        .and(actual_value.relate_child(expected_value, bindings, mode, bind_never_vars)),
      (Self::Ref(actual, _), Self::Ref(expected, _)) | (Self::BufList(actual), Self::BufList(expected)) => {
        if is_proof {
          let mut invariant_bindings = bindings.clone();
          let result = actual
            .relate_child(expected, &mut invariant_bindings, mode, bind_never_vars)
            .and(expected.relate_child(actual, &mut invariant_bindings, mode, bind_never_vars));
          if result.is_proven() {
            *bindings = invariant_bindings;
          }
          result
        } else {
          actual.relate_child(expected, bindings, mode, bind_never_vars)
        }
      }
      (Self::TypeRef(name, args), Self::Struct(base, other_args)) | (Self::Struct(base, other_args), Self::TypeRef(name, args)) => {
        let self_is_type_ref = matches!(self, Self::TypeRef(_, _));
        if let Some(proof) = self.relate_via_non_constructor_alias(name, expected, self_is_type_ref, bindings, mode, bind_never_vars) {
          return proof;
        }
        // Structs are structurally map-like (field name -> value), so procs typed as
        // accepting a generic "map" (e.g. `to-pairs`/`keys`) accept structs in
        // compatibility mode, in addition to matching the struct's own type name.
        if !is_proof && Self::type_ref_name_matches(name, "map") {
          return Proven;
        }
        let nominal_match = Self::type_ref_matches_struct_definition(name, base);
        let fallback_name_match = || {
          Self::type_ref_name_matches(name, base.name.ref_str()) || Self::type_ref_resolves_to_struct_name(name, base.name.ref_str())
        };
        let (actual_args, expected_args) = if self_is_type_ref { (args, other_args) } else { (other_args, args) };
        Self::relate_nominal_applied_args(
          nominal_match,
          fallback_name_match,
          base.generics.as_ref(),
          actual_args,
          expected_args,
          bindings,
          mode,
          bind_never_vars,
        )
      }
      (Self::TypeRef(name, args), Self::Enum(base, other_args)) | (Self::Enum(base, other_args), Self::TypeRef(name, args)) => {
        let self_is_type_ref = matches!(self, Self::TypeRef(_, _));
        if let Some(proof) = self.relate_via_non_constructor_alias(name, expected, self_is_type_ref, bindings, mode, bind_never_vars) {
          return proof;
        }
        let nominal_match = Self::type_ref_matches_enum_definition(name, base);
        let fallback_name_match = || {
          Self::type_ref_name_matches(name, base.name().ref_str()) || Self::type_ref_resolves_to_enum_name(name, base.name().ref_str())
        };
        let (actual_args, expected_args) = if self_is_type_ref { (args, other_args) } else { (other_args, args) };
        Self::relate_nominal_applied_args(
          nominal_match,
          fallback_name_match,
          base.generics(),
          actual_args,
          expected_args,
          bindings,
          mode,
          bind_never_vars,
        )
      }
      (Self::Struct(a, a_args), Self::Struct(b, b_args)) => Self::relate_nominal_applied_args(
        Self::struct_nominal_match(a, b),
        || a.name == b.name,
        a.generics.as_ref(),
        a_args,
        b_args,
        bindings,
        mode,
        bind_never_vars,
      ),
      (Self::Enum(a, a_args), Self::Enum(b, b_args)) => {
        let check = Self::check_nominal_match(Self::enum_nominal_match(a, b), || a.name() == b.name(), is_proof);
        if !check.is_proven() {
          return check;
        }
        if a_args.is_empty() != b_args.is_empty() {
          return if is_proof {
            NeedsBoundary(Boundary::ErasedTypeArguments)
          } else {
            Proven
          };
        }
        Self::relate_slices(a_args, b_args, bindings, mode, bind_never_vars)
      }
      (Self::TypeRef(name, args), Self::TraitSet(traits)) => {
        if is_proof {
          if args.is_empty()
            && !traits.is_empty()
            && traits.iter().all(|trait_def| {
              Self::type_ref_matches_trait(name, trait_def.as_ref())
                || self.resolve_to_external_object_trait_with_ref().is_some_and(|(actual_trait, _)| {
                  actual_trait.validate_reachable_method_schemas().is_ok() && Self::trait_annotation_proves(&actual_trait, trait_def)
                })
            })
          {
            return Proven;
          }
          if self.expands_to_union() {
            return proof_of(self.satisfies_trait_bounds(traits.as_ref()));
          }
          if let Some(resolved) = self.resolve_value_or_schema_alias(name, args) {
            return Self::with_guarded_alias(name, expected, true, true, || {
              resolved.relate_one_with_bindings(expected, bindings, mode, bind_never_vars)
            });
          }
          return Mismatch;
        }
        proof_of(traits.iter().all(|trait_def| {
          args.is_empty()
            && (Self::type_ref_matches_trait(name, trait_def.as_ref())
              || self
                .resolve_to_external_object_trait_with_ref()
                .is_some_and(|(actual_trait, _)| Self::trait_annotation_proves(&actual_trait, trait_def)))
            || self
              .resolve_nominal_instance_type()
              .is_some_and(|instance| instance.satisfies_trait_bound(trait_def.as_ref()))
            || self.satisfies_trait_bound(trait_def.as_ref())
        }))
      }
      (Self::TraitSet(actual), Self::TypeRef(name, args)) => {
        if is_proof {
          if args.is_empty()
            && actual.iter().any(|trait_def| {
              trait_def.validate_reachable_method_schemas().is_ok() && Self::trait_upcasts_to_type_ref(trait_def, name)
            })
          {
            return Proven;
          }
          if let Some(resolved) = expected.resolve_value_or_schema_alias(name, args) {
            return Self::with_guarded_alias(name, self, false, true, || {
              self.relate_one_with_bindings(resolved.as_ref(), bindings, mode, bind_never_vars)
            });
          }
        }
        proof_of(args.is_empty() && actual.iter().any(|trait_def| Self::trait_upcasts_to_type_ref(trait_def, name)))
      }
      (Self::DynTrait(a), Self::DynTrait(b)) => proof_of(Self::trait_references_match(a, b)),
      (Self::TraitSet(actual), Self::TraitSet(expected)) => proof_of(expected.iter().all(|expected_trait| {
        actual.iter().any(|actual_trait| {
          Self::trait_references_match(actual_trait, expected_trait) || Self::trait_annotation_proves(actual_trait, expected_trait)
        })
      })),
      (actual, Self::TraitSet(expected)) => proof_of(actual.satisfies_trait_bounds(expected.as_ref())),
      (Self::Struct(_, _), Self::OpenFamily(OpenTypeFamily::Struct)) => Proven,
      (Self::Enum(_, _), Self::OpenFamily(OpenTypeFamily::Enum)) => Proven,
      (Self::TypeRef(_, _), Self::OpenFamily(OpenTypeFamily::Struct)) => {
        if self.resolve_to_struct().is_some() {
          Proven
        } else if is_proof {
          NeedsBoundary(Boundary::UnresolvedNominalIdentity)
        } else {
          Mismatch
        }
      }
      // A broad runtime family does not contradict a particular nominal
      // identity, but it cannot prove that identity without a checked boundary.
      (Self::OpenFamily(OpenTypeFamily::Struct), expected)
        if matches!(expected, Self::Struct(_, _) | Self::TypeRef(_, _)) && expected.resolve_to_struct().is_some() =>
      {
        if is_proof {
          NeedsBoundary(Boundary::UnresolvedNominalIdentity)
        } else {
          proof_of(matches!(expected, Self::TypeRef(_, _)))
        }
      }
      (Self::TypeRef(_, _), Self::OpenFamily(OpenTypeFamily::StructDef)) => proof_of(self.resolve_to_struct().is_some()),
      (Self::TypeRef(_, _), Self::OpenFamily(OpenTypeFamily::EnumDef)) => proof_of(self.resolve_to_enum().is_some()),
      (Self::StructDef(actual), Self::StructDef(expected)) => Self::check_nominal_match(
        Self::struct_nominal_match(actual, expected),
        || actual.name == expected.name,
        is_proof,
      ),
      (Self::EnumDef(actual), Self::EnumDef(expected)) => Self::check_nominal_match(
        Self::enum_nominal_match(actual, expected),
        || actual.name() == expected.name(),
        is_proof,
      ),
      (Self::StructDef(_), Self::OpenFamily(OpenTypeFamily::StructDef))
      | (Self::EnumDef(_), Self::OpenFamily(OpenTypeFamily::EnumDef))
      | (Self::ImplDef(_), Self::OpenFamily(OpenTypeFamily::ImplDef))
      | (Self::TraitDef(_), Self::OpenFamily(OpenTypeFamily::TraitDef)) => Proven,
      // Function type matching: DynFn accepts non-`:pass` functions and satisfies concrete signatures;
      // a `:pass` callback cannot escape into an erased `AnyFn` (`DynFn`) contract (#2841).
      (Self::Fn(actual), Self::DynFn) => proof_of(!actual.is_pass_callback()),
      (Self::DynFn, Self::Fn(_)) => {
        if is_proof {
          NeedsBoundary(Boundary::UnknownCallable)
        } else {
          Proven
        }
      }
      // Tags are callable in Calcit (as map key accessors), so they satisfy :fn requirements
      (Self::Tag, Self::DynFn) | (Self::Tag, Self::Fn(_)) => {
        if is_proof {
          NeedsBoundary(Boundary::TagCallable)
        } else {
          Proven
        }
      }
      (Self::Fn(actual), Self::Fn(expected)) => actual.relate_signature_with_bindings(expected, bindings, mode, bind_never_vars),
      (Self::TraitDef(actual), Self::TraitDef(expected)) => {
        // The shared relation preserves qualified source placeholders and
        // keeps two evaluated nominal identities distinct.
        proof_of(Self::trait_references_match(actual, expected))
      }
      (Self::ImplDef(actual), Self::ImplDef(expected)) => proof_of(Self::impl_references_match(actual, expected)),
      (Self::Union(a), Self::Union(b)) => proof_of(a == b),
      (Self::OpenFamily(a), Self::OpenFamily(b)) => proof_of(a == b),
      // Expand a shared binding on both sides before entering the recursion
      // guard, so an acyclic slot is not mistaken for its own recursive alias.
      (Self::TypeSlot(actual), Self::TypeSlot(expected)) if actual == expected => Self::relate_type_slot(actual, mode, |resolved| {
        resolved.relate_child(resolved.as_ref(), bindings, mode, bind_never_vars)
      }),
      // TypeSlot: resolve the bound type from the global registry and delegate,
      // keeping the slot on its own side of the relation.
      (Self::TypeSlot(name), other) => {
        Self::relate_type_slot(name, mode, |resolved| resolved.relate_child(other, bindings, mode, bind_never_vars))
      }
      (other, Self::TypeSlot(name)) => Self::relate_type_slot(name, mode, |resolved| {
        other.relate_child(resolved.as_ref(), bindings, mode, bind_never_vars)
      }),
      (Self::AssocType(actual_base, actual_assoc, actual_args), Self::AssocType(expected_base, expected_assoc, expected_args)) => {
        let actual_proj = self.substitute_type_vars(bindings);
        let expected_proj = expected.substitute_type_vars(bindings);
        if actual_proj.as_ref() != self || expected_proj.as_ref() != expected {
          return actual_proj.relate_child(expected_proj.as_ref(), bindings, mode, bind_never_vars);
        }
        if actual_assoc == expected_assoc && actual_args.len() == expected_args.len() {
          actual_base
            .relate_child(expected_base.as_ref(), bindings, mode, bind_never_vars)
            .and(Self::relate_slices(actual_args, expected_args, bindings, mode, bind_never_vars))
        } else {
          Mismatch
        }
      }
      (Self::AssocType(_, _, _), other) => {
        let actual_proj = self.substitute_type_vars(bindings);
        if actual_proj.as_ref() != self {
          actual_proj.relate_child(other, bindings, mode, bind_never_vars)
        } else {
          Mismatch
        }
      }
      (other, Self::AssocType(_, _, _)) => {
        let expected_proj = expected.substitute_type_vars(bindings);
        if expected_proj.as_ref() != expected {
          other.relate_child(expected_proj.as_ref(), bindings, mode, bind_never_vars)
        } else {
          Mismatch
        }
      }
      // TypeRef schema resolution: when a TypeRef doesn't match any concrete type above,
      // try to resolve it as a type alias by looking up the definition's schema.
      (Self::TypeRef(name, args), other) => {
        let resolved = if is_proof {
          self.resolve_value_or_schema_alias(name, args)
        } else {
          self.resolve_schema_alias().or_else(|| resolve_type_ref_as_schema(name, args))
        };
        resolved.map_or(Mismatch, |resolved| {
          Self::with_guarded_alias(name, other, true, is_proof, || {
            resolved.relate_child(other, bindings, mode, bind_never_vars)
          })
        })
      }
      (other, Self::TypeRef(name, args)) => {
        let resolved = if is_proof {
          expected.resolve_value_or_schema_alias(name, args)
        } else {
          expected.resolve_schema_alias().or_else(|| resolve_type_ref_as_schema(name, args))
        };
        resolved.map_or(Mismatch, |resolved| {
          Self::with_guarded_alias(name, other, false, is_proof, || {
            other.relate_child(resolved.as_ref(), bindings, mode, bind_never_vars)
          })
        })
      }
      (actual, Self::Syntax(expected)) => match expected.as_ref() {
        MacroSyntaxType::Syntax => actual.relate_syntax_node(bindings, mode, bind_never_vars),
        MacroSyntaxType::SyntaxSymbol => proof_of(matches!(actual, Self::Symbol)),
        MacroSyntaxType::SyntaxList => {
          let syntax_elem = Self::Syntax(Arc::new(MacroSyntaxType::Syntax));
          match actual {
            Self::List(inner) => inner.relate_child(&syntax_elem, bindings, mode, bind_never_vars),
            Self::Tuple(items) => items.iter().fold(Proven, |acc, item| {
              acc.and(item.relate_child(&syntax_elem, bindings, mode, bind_never_vars))
            }),
            _ => Mismatch,
          }
        }
        MacroSyntaxType::Expr(expected_inner) => actual.relate_child(expected_inner, bindings, mode, bind_never_vars),
      },
      _ => Mismatch,
    }
  }

  fn relate_type_slot(name: &Arc<str>, mode: PlainRelationMode, f: impl FnOnce(Arc<CalcitTypeAnnotation>) -> TypeProof) -> TypeProof {
    use TypeBoundaryReason as Boundary;
    use TypeProof::{Mismatch, NeedsBoundary, Proven};

    let is_proof = matches!(mode, PlainRelationMode::Proof);
    match resolve_type_slot(name) {
      Some(resolved) => with_type_relation_symbol(&TYPE_RELATION_SLOT_STACK, name, || f(Self::expand_slot_schema_alias(&resolved)))
        .unwrap_or(if is_proof {
          NeedsBoundary(Boundary::RecursiveTypeSlot)
        } else {
          Mismatch
        }),
      None => {
        if is_proof {
          NeedsBoundary(Boundary::UnresolvedTypeSlot)
        } else {
          // Slot not yet bound — treat as Dynamic in compatibility mode.
          Proven
        }
      }
    }
  }

  fn relate_syntax_node(
    &self,
    bindings: &mut TypeBindings,
    mode: PlainRelationMode,
    bind_never_vars: Option<&HashSet<Arc<str>>>,
  ) -> TypeProof {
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
      Self::List(inner) => inner.relate_child(&Self::Syntax(Arc::new(MacroSyntaxType::Syntax)), bindings, mode, bind_never_vars),
      Self::Tuple(items) => {
        let syntax_elem = Self::Syntax(Arc::new(MacroSyntaxType::Syntax));
        items.iter().fold(Proven, |acc, item| {
          acc.and(item.relate_child(&syntax_elem, bindings, mode, bind_never_vars))
        })
      }
      _ => Mismatch,
    }
  }

  fn relate_slices(
    actual: &[Arc<CalcitTypeAnnotation>],
    expected: &[Arc<CalcitTypeAnnotation>],
    bindings: &mut TypeBindings,
    mode: PlainRelationMode,
    bind_never_vars: Option<&HashSet<Arc<str>>>,
  ) -> TypeProof {
    if actual.len() != expected.len() {
      return TypeProof::Mismatch;
    }
    actual.iter().zip(expected).fold(TypeProof::Proven, |result, (actual, expected)| {
      result.and(actual.relate_child(expected, bindings, mode, bind_never_vars))
    })
  }

  fn with_guarded_alias(name: &Arc<str>, other: &Self, is_actual: bool, is_proof: bool, f: impl FnOnce() -> TypeProof) -> TypeProof {
    match enter_alias_relation(name, other, is_actual, is_proof) {
      Ok(_guard) => f(),
      Err(reason) => {
        if is_proof {
          TypeProof::NeedsBoundary(reason)
        } else {
          TypeProof::Mismatch
        }
      }
    }
  }

  fn check_nominal_match(nominal_match: Option<bool>, fallback: impl FnOnce() -> bool, is_proof: bool) -> TypeProof {
    match nominal_match {
      Some(true) => TypeProof::Proven,
      Some(false) => TypeProof::Mismatch,
      None if is_proof => TypeProof::NeedsBoundary(TypeBoundaryReason::UnresolvedNominalIdentity),
      None => {
        if fallback() {
          TypeProof::Proven
        } else {
          TypeProof::Mismatch
        }
      }
    }
  }

  fn relate_via_non_constructor_alias(
    &self,
    name: &Arc<str>,
    expected: &Self,
    self_is_type_ref: bool,
    bindings: &mut TypeBindings,
    mode: PlainRelationMode,
    bind_never_vars: Option<&HashSet<Arc<str>>>,
  ) -> Option<TypeProof> {
    let is_proof = matches!(mode, PlainRelationMode::Proof);
    if self_is_type_ref {
      let actual = self.resolve_non_constructor_type_alias()?;
      Some(Self::with_guarded_alias(name, expected, true, is_proof, || {
        actual.relate_child(expected, bindings, mode, bind_never_vars)
      }))
    } else {
      let expected_expanded = expected.resolve_non_constructor_type_alias()?;
      Some(Self::with_guarded_alias(name, self, false, is_proof, || {
        self.relate_child(expected_expanded.as_ref(), bindings, mode, bind_never_vars)
      }))
    }
  }

  #[allow(clippy::too_many_arguments)]
  fn relate_nominal_applied_args(
    nominal_match: Option<bool>,
    fallback_name_match: impl FnOnce() -> bool,
    generics: &[Arc<str>],
    actual_args: &[Arc<CalcitTypeAnnotation>],
    expected_args: &[Arc<CalcitTypeAnnotation>],
    bindings: &mut TypeBindings,
    mode: PlainRelationMode,
    bind_never_vars: Option<&HashSet<Arc<str>>>,
  ) -> TypeProof {
    let is_proof = matches!(mode, PlainRelationMode::Proof);
    let check = Self::check_nominal_match(nominal_match, fallback_name_match, is_proof);
    if !check.is_proven() {
      return check;
    }
    if actual_args.is_empty() != expected_args.is_empty() {
      if is_proof {
        return TypeProof::NeedsBoundary(TypeBoundaryReason::ErasedTypeArguments);
      }
      let applied = if !actual_args.is_empty() { actual_args } else { expected_args };
      return if Self::bind_declared_generics_from_applied_args(generics, applied, bindings) {
        TypeProof::Proven
      } else {
        TypeProof::Mismatch
      };
    }
    Self::relate_slices(actual_args, expected_args, bindings, mode, bind_never_vars)
  }
}
