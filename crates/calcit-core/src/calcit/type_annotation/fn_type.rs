use super::*;

impl fmt::Display for CalcitTypeAnnotation {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}", self.describe())
  }
}

impl Hash for CalcitTypeAnnotation {
  fn hash<H: Hasher>(&self, state: &mut H) {
    match self {
      Self::Never => "never".hash(state),
      Self::Bool => "bool".hash(state),
      Self::Number => "number".hash(state),
      Self::Numeric(kind) => {
        "numeric".hash(state);
        kind.hash(state);
      }
      Self::String => "string".hash(state),
      Self::Symbol => "symbol".hash(state),
      Self::Tag => "tag".hash(state),
      Self::List(inner) => {
        "list".hash(state);
        inner.hash(state);
      }
      Self::Tuple(items) => {
        "tuple".hash(state);
        items.hash(state);
      }
      Self::Map(k, v) => {
        "map".hash(state);
        k.hash(state);
        v.hash(state);
      }
      Self::DynFn => "dynfn".hash(state),
      Self::Method => "method".hash(state),
      Self::Fn(signature) => {
        "function".hash(state);
        signature.generics.hash(state);
        signature.arg_types.hash(state);
        signature.return_type.hash(state);
      }
      Self::Macro(signature) => {
        "macro-signature".hash(state);
        signature.hash(state);
      }
      Self::Syntax(contract) => {
        "syntax".hash(state);
        contract.hash(state);
      }
      Self::Set(inner) => {
        "set".hash(state);
        inner.hash(state);
      }
      Self::Ref(inner, _) => {
        "ref".hash(state);
        inner.hash(state);
      }
      Self::Buffer => "buffer".hash(state),
      Self::BufList => "buf-list".hash(state),
      Self::CirruQuote => "cirru-quote".hash(state),
      Self::Variadic(inner) => {
        "variadic".hash(state);
        inner.hash(state);
      }
      Self::Union(union_def) => {
        "union".hash(state);
        union_def.name.hash(state);
        union_def.definition_ref().hash(state);
        union_def.member_forms.hash(state);
      }
      Self::TraitDef(trait_def) => {
        "trait-def".hash(state);
        trait_def.name.hash(state);
        trait_def.definition_ref.hash(state);
      }
      Self::ImplDef(impl_def) => {
        "impl-def".hash(state);
        impl_def.name.hash(state);
        if let Some(origin) = &impl_def.origin {
          origin.name.hash(state);
          origin.definition_ref.hash(state);
        }
        impl_def.fields.hash(state);
      }
      Self::OpenFamily(family) => {
        "open-family".hash(state);
        family.hash(state);
      }
      Self::Nullable(inner) => {
        "js-nullish".hash(state);
        inner.hash(state);
      }
      Self::Dynamic => "dynamic".hash(state),
      Self::Struct(struct_def, args) => {
        "struct".hash(state);
        struct_def.name.hash(state);
        struct_def.fields.hash(state);
        struct_def.field_types.hash(state);
        struct_def.generics.hash(state);
        args.hash(state);
      }
      Self::StructDef(struct_def) => {
        "struct-def".hash(state);
        struct_def.name.hash(state);
        struct_def.fields.hash(state);
        struct_def.field_types.hash(state);
        struct_def.generics.hash(state);
      }
      Self::TypeVar(name) => {
        "typevar".hash(state);
        name.hash(state);
      }
      Self::TypeRef(name, args) => {
        "typeref".hash(state);
        name.hash(state);
        args.hash(state);
      }
      Self::Enum(enum_def, args) => {
        "enum".hash(state);
        enum_def.name().hash(state);
        args.hash(state);
      }
      Self::EnumDef(enum_def) => {
        "enum-def".hash(state);
        enum_def.name().hash(state);
      }
      Self::DynTrait(trait_def) => {
        "dyn-trait".hash(state);
        trait_def.name.hash(state);
        trait_def.definition_ref.hash(state);
      }
      Self::TraitSet(traits) => {
        "traits".hash(state);
        for t in traits.iter() {
          t.name.hash(state);
        }
      }
      Self::Nil => "nil".hash(state),
      Self::Unit => "unit".hash(state),
      Self::JsObject => "js-object".hash(state),
      Self::FfiResource => "ffi-resource".hash(state),
      Self::Any => "any-box".hash(state),
      Self::TypeSlot(name) => {
        "type-slot".hash(state);
        name.hash(state);
      }
      Self::AssocType(base, assoc, args) => {
        "assoc-type".hash(state);
        base.hash(state);
        assoc.hash(state);
        args.hash(state);
      }
    }
  }
}

impl PartialOrd for CalcitTypeAnnotation {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for CalcitTypeAnnotation {
  fn cmp(&self, other: &Self) -> Ordering {
    let kind_cmp = self.variant_order().cmp(&other.variant_order());
    if kind_cmp != Ordering::Equal {
      return kind_cmp;
    }

    match (self, other) {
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
      | (Self::FfiResource, Self::FfiResource)
      | (Self::Any, Self::Any) => Ordering::Equal,
      (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
      (Self::List(a), Self::List(b)) => a.cmp(b),
      (Self::Tuple(a), Self::Tuple(b)) => a.cmp(b),
      (Self::Map(ak, av), Self::Map(bk, bv)) => ak.cmp(bk).then_with(|| av.cmp(bv)),
      (Self::Fn(a), Self::Fn(b)) => a.cmp(b),
      (Self::Macro(a), Self::Macro(b)) => a.cmp(b),
      (Self::Syntax(a), Self::Syntax(b)) => a.cmp(b),
      (Self::Set(a), Self::Set(b)) => a.cmp(b),
      (Self::Ref(a, ao), Self::Ref(b, bo)) => a.cmp(b).then_with(|| ao.cmp(bo)),
      (Self::Variadic(a), Self::Variadic(b)) => a.cmp(b),
      (Self::OpenFamily(a), Self::OpenFamily(b)) => a.cmp(b),
      (Self::Union(a), Self::Union(b)) => a
        .name
        .cmp(&b.name)
        .then_with(|| a.definition_ref().cmp(&b.definition_ref()))
        .then_with(|| a.member_forms.cmp(&b.member_forms)),
      (Self::TraitDef(a), Self::TraitDef(b)) => super::compare::compare_calcit_trait_values(a, b),
      (Self::ImplDef(a), Self::ImplDef(b)) => super::compare::compare_calcit_impl_values(a, b),
      (Self::Nullable(a), Self::Nullable(b)) => a.cmp(b),
      (Self::Dynamic, Self::Dynamic) => Ordering::Equal,
      (Self::TypeVar(a), Self::TypeVar(b)) => a.cmp(b),
      (Self::TypeRef(a_name, a_args), Self::TypeRef(b_name, b_args)) => a_name.cmp(b_name).then_with(|| a_args.cmp(b_args)),
      (Self::Struct(a, a_args), Self::Struct(b, b_args)) => {
        super::compare::compare_calcit_struct_values(a, b).then_with(|| a_args.cmp(b_args))
      }
      (Self::Enum(a, a_args), Self::Enum(b, b_args)) => {
        super::compare::compare_calcit_enum_values(a, b).then_with(|| a_args.cmp(b_args))
      }
      (Self::StructDef(a), Self::StructDef(b)) => super::compare::compare_calcit_struct_values(a, b),
      (Self::EnumDef(a), Self::EnumDef(b)) => super::compare::compare_calcit_enum_values(a, b),
      (Self::DynTrait(a), Self::DynTrait(b)) => super::compare::compare_calcit_trait_values(a, b),
      (Self::TraitSet(a), Self::TraitSet(b)) => super::compare::compare_trait_sequences(a, b),
      (Self::AssocType(ab, aa, a_args), Self::AssocType(bb, ba, b_args)) => {
        ab.cmp(bb).then_with(|| aa.cmp(ba)).then_with(|| a_args.cmp(b_args))
      }
      _ => Ordering::Equal, // other variants already separated by kind order
    }
  }
}

/// Distinguishes fn-kind schemas (`:kind :fn`) from macro-kind schemas (`:kind :macro`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum SchemaKind {
  #[default]
  Fn,
  Macro,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcitFnTypeAnnotation {
  pub generics: Arc<Vec<Arc<str>>>,
  pub where_bounds: Arc<Vec<CalcitGenericBound>>,
  pub arg_types: Vec<Arc<CalcitTypeAnnotation>>,
  pub return_type: Arc<CalcitTypeAnnotation>,
  /// Whether this schema was declared as `:kind :macro` (default: `:kind :fn`).
  pub fn_kind: SchemaKind,
  /// Rest-param type from `:rest` in the schema, if present.
  pub rest_type: Option<Arc<CalcitTypeAnnotation>>,
  /// Feature flags declared in schema, e.g. `:features $ #{} :js-ffi`.
  pub features: Arc<HashSet<EdnTag>>,
  /// Known execution arity, distinct from nullable parameter value types.
  /// Schema-only signatures derive their range from fixed/rest/Option slots.
  pub runtime_arity: Option<super::ProcArity>,
  /// Reviewed reason why this signature keeps open types (`(:open :reflect)`).
  /// It documents intent for open-type accounting; type relations ignore it.
  pub open_reason: FnOpenReasonNote,
  /// Declared type of the first argument on a true result; proof belongs to the definition.
  pub guard: Option<Arc<CalcitTypeAnnotation>>,
  /// Receiver-specialized alternative `Fn` signatures (#2736).
  /// Call sites select the first matching case; otherwise they fall back to the outer signature.
  pub cases: Arc<Vec<Arc<CalcitFnTypeAnnotation>>>,
}

/// Why a function signature deliberately keeps `AnyFn` / `AnyStruct` / `Dynamic`
/// `AnyStruct` / `Dynamic` in its contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FnOpenReason {
  /// Works on any member of the family by inspecting it (show, equality, serialization).
  Reflect,
  /// Accepts data before it is decoded into a concrete type.
  Decode,
  /// Passes host (JS) values through an FFI boundary.
  Host,
  /// A `calcit.core` function whose argument and result types the checker
  /// decides with a built-in rule per receiver kind (#2649). The schema keeps
  /// the open shape that the runtime accepts; project code cannot use it.
  Intrinsic,
}

impl FnOpenReason {
  pub fn as_str(self) -> &'static str {
    match self {
      FnOpenReason::Reflect => "reflect",
      FnOpenReason::Decode => "decode",
      FnOpenReason::Host => "host",
      FnOpenReason::Intrinsic => "intrinsic",
    }
  }

  pub fn parse(name: &str) -> Option<Self> {
    match name.trim_start_matches(':') {
      "reflect" => Some(FnOpenReason::Reflect),
      "decode" => Some(FnOpenReason::Decode),
      "host" => Some(FnOpenReason::Host),
      "intrinsic" => Some(FnOpenReason::Intrinsic),
      _ => None,
    }
  }
}

/// The open reason of a signature. It is schema metadata: it compares and
/// persists like the rest of the schema, but type relations never read it and
/// `CalcitFnTypeAnnotation`'s `Hash` leaves it out, so caches keyed by a type
/// are shared between marked and unmarked signatures.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct FnOpenReasonNote(pub Option<FnOpenReason>);

impl PartialOrd for CalcitFnTypeAnnotation {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for CalcitFnTypeAnnotation {
  fn cmp(&self, other: &Self) -> Ordering {
    self
      .generics
      .cmp(&other.generics)
      .then_with(|| self.where_bounds.cmp(&other.where_bounds))
      .then_with(|| self.arg_types.cmp(&other.arg_types))
      .then_with(|| self.return_type.cmp(&other.return_type))
      .then_with(|| self.fn_kind.cmp(&other.fn_kind))
      .then_with(|| self.rest_type.cmp(&other.rest_type))
      .then_with(|| self.runtime_arity.cmp(&other.runtime_arity))
      .then_with(|| self.is_async_invocation().cmp(&other.is_async_invocation()))
      .then_with(|| {
        if self.features == other.features {
          return Ordering::Equal;
        }
        let mut left: Vec<_> = self.features.iter().collect();
        let mut right: Vec<_> = other.features.iter().collect();
        left.sort_unstable();
        right.sort_unstable();
        left.cmp(&right)
      })
      .then_with(|| self.open_reason.cmp(&other.open_reason))
      .then_with(|| self.guard.cmp(&other.guard))
      .then_with(|| self.cases.cmp(&other.cases))
  }
}

impl Hash for CalcitFnTypeAnnotation {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.generics.hash(state);
    self.where_bounds.hash(state);
    self.arg_types.hash(state);
    self.return_type.hash(state);
    self.fn_kind.hash(state);
    self.rest_type.hash(state);
    self.runtime_arity.hash(state);
    self.is_async_invocation().hash(state);
    self.cases.hash(state);
  }
}

impl CalcitFnTypeAnnotation {
  /// Instantiate a definition's own binders without specializing any captured variable.
  pub(crate) fn with_lexical_binders(&self) -> Self {
    let renaming: TypeBindings = self
      .generics
      .iter()
      .map(|name| {
        (
          name.clone(),
          Arc::new(CalcitTypeAnnotation::TypeVar(fresh_lexical_type_variable(name))),
        )
      })
      .collect();
    self.with_renamed_binders(&renaming)
  }

  /// Rename owned quantifiers while retaining independently quantified nested types.
  pub(super) fn with_renamed_binders(&self, renaming: &TypeBindings) -> Self {
    let renamed = |name: &Arc<str>| match renaming.get(name).map(Arc::as_ref) {
      Some(CalcitTypeAnnotation::TypeVar(fresh)) => fresh.clone(),
      _ => name.clone(),
    };
    let mut signature = self.clone();
    signature.generics = Arc::new(self.generics.iter().map(renamed).collect());
    signature.where_bounds = Arc::new(
      self
        .where_bounds
        .iter()
        .map(|bound| {
          let mut bound = bound.clone();
          bound.name = renamed(&bound.name);
          bound
        })
        .collect(),
    );
    signature.arg_types = self.arg_types.iter().map(|ty| ty.substitute_free_type_vars(renaming)).collect();
    signature.return_type = self.return_type.substitute_free_type_vars(renaming);
    signature.guard = self.guard.as_ref().map(|ty| ty.substitute_free_type_vars(renaming));
    signature.rest_type = self.rest_type.as_ref().map(|ty| ty.substitute_free_type_vars(renaming));
    signature
  }

  pub(crate) fn call_arity(&self) -> super::ProcArity {
    self.runtime_arity.unwrap_or_else(|| {
      let optional = if self.rest_type.is_none() {
        super::trailing_option_arg_count(&self.arg_types, self.arg_types.len())
      } else {
        0
      };
      super::ProcArity {
        min: self.arg_types.len() - optional,
        max: self.rest_type.is_none().then_some(self.arg_types.len()),
      }
    })
  }

  /// Every invocation promised by the expected callback must be accepted.
  pub(super) fn accepts_call_range(&self, expected: &Self) -> bool {
    let actual = self.call_arity();
    let expected = expected.call_arity();
    // #2612: a fixed-arity callable may stand in for a variadic contract when it accepts
    // every fixed argument; how many rest values a call supplies is only known at run time.
    if let (Some(actual_max), None) = (actual.max, expected.max) {
      return actual_max >= expected.min;
    }
    actual.min <= expected.min
      && match (actual.max, expected.max) {
        (None, _) => true,
        (Some(actual), Some(expected)) => actual >= expected,
        (Some(_), None) => false,
      }
  }

  pub fn is_async_invocation(&self) -> bool {
    self.features.iter().any(|feature| feature.ref_str() == ASYNC_INVOCATION_FEATURE)
  }

  /// Whether this callable signature carries `:pass` effect forwarding.
  pub(crate) fn is_pass_callback(&self) -> bool {
    self.features.iter().any(|feature| feature.ref_str() == PASS_EFFECTS_FEATURE)
  }

  /// Effect features a callable may carry into a slot of this type (#2726).
  /// A slot marked `:pass` accepts any of them: the callee only calls the
  /// callback while it runs, so the caller that names or creates the callback
  /// is charged for its effects. A `:pass` callback value may only flow into
  /// another `:pass` slot, never escape into a non-`:pass` `Fn` or erased
  /// `AnyFn` field, parameter, or return contract. Any other slot accepts only
  /// the `:state` / `:io` it declares itself.
  pub(crate) fn accepts_effects_of(&self, actual: &CalcitFnTypeAnnotation) -> bool {
    if self.is_pass_callback() {
      return true;
    }
    if actual.is_pass_callback() {
      return false;
    }
    EFFECT_FEATURES.iter().all(|effect| {
      !actual.features.iter().any(|feature| feature.ref_str() == *effect)
        || self.features.iter().any(|feature| feature.ref_str() == *effect)
    })
  }

  pub(crate) fn with_async_invocation(&self) -> Self {
    let mut cloned = self.clone();
    let mut features = cloned.features.as_ref().clone();
    features.insert(EdnTag::from(ASYNC_INVOCATION_FEATURE));
    cloned.features = Arc::new(features);
    cloned
  }

  pub(super) fn where_bounds_to_edn(&self) -> Option<Edn> {
    if self.where_bounds.is_empty() {
      return None;
    }

    let mut map = EdnMapView::default();
    for bound in self.where_bounds.iter() {
      let value = if bound.traits.len() == 1 {
        Edn::Symbol(Arc::from(bound.traits[0].name.ref_str()))
      } else {
        Edn::List(EdnListView(
          bound
            .traits
            .iter()
            .map(|trait_def| Edn::Symbol(Arc::from(trait_def.name.ref_str())))
            .collect(),
        ))
      };
      map.insert(Edn::Symbol(Arc::from(source_type_variable(&bound.name))), value);
    }
    Some(Edn::Map(map))
  }

  pub(crate) fn validate_applied_type_args(&self) -> Result<(), String> {
    for arg in &self.arg_types {
      arg.validate_applied_type_args()?;
    }
    self.return_type.validate_applied_type_args()?;
    if let Some(rest) = &self.rest_type {
      rest.validate_applied_type_args()?;
    }
    for case in self.cases.iter() {
      case.validate_applied_type_args()?;
    }
    Ok(())
  }

  pub(super) fn features_to_edn(&self) -> Option<Edn> {
    let visible_features = self
      .features
      .iter()
      .filter(|feature| feature.ref_str() != ASYNC_INVOCATION_FEATURE)
      .cloned()
      .collect::<Vec<_>>();
    if visible_features.is_empty() {
      return None;
    }
    let mut set = EdnSetView::default();
    for tag in visible_features {
      set.insert(Edn::Tag(tag));
    }
    Some(Edn::Set(set))
  }

  pub(super) fn to_inline_type_schema_edn(&self) -> Edn {
    let args: Vec<Edn> = self.arg_types.iter().map(|t| t.to_type_edn()).collect();
    let mut map = EdnMapView::default();
    if matches!(self.fn_kind, SchemaKind::Macro) {
      map.insert_key("kind", Edn::tag("macro"));
    }
    map.insert_key("args", Edn::List(EdnListView(args)));
    if !matches!(self.fn_kind, SchemaKind::Macro) || !matches!(self.return_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      map.insert_key("return", self.return_type.to_type_edn());
    }
    if !self.generics.is_empty() {
      let generics: Vec<Edn> = self
        .generics
        .iter()
        .map(|s| Edn::Symbol(Arc::from(source_type_variable(s).trim_start_matches('\''))))
        .collect();
      map.insert_key("generics", Edn::List(EdnListView(generics)));
    }
    if let Some(where_bounds) = self.where_bounds_to_edn() {
      map.insert_key("where", where_bounds);
    }
    if let Some(rest) = &self.rest_type {
      map.insert_key("rest", rest.to_type_edn());
    }
    if self.is_async_invocation() {
      map.insert_key("async", Edn::Bool(true));
    }
    if let Some(features) = self.features_to_edn() {
      map.insert_key("features", features);
    }
    if let Some(reason) = self.open_reason.0 {
      map.insert_key("open", Edn::tag(reason.as_str()));
    }
    if let Some(guard) = &self.guard {
      map.insert_key("guard", guard.to_type_edn());
    }
    if !self.cases.is_empty() {
      let cases = self.cases.iter().map(|case| case.to_wrapped_schema_edn()).collect();
      map.insert_key("cases", Edn::List(EdnListView(cases)));
    }
    Edn::Map(map)
  }

  /// Convert this fn-type annotation to a [`Calcit`] map value suitable for hint-fn injection.
  /// The result is compatible with `extract_schema_value` and `extract_arg_types_from_hint_form`.
  pub fn to_schema_calcit(&self) -> Calcit {
    let mut source = self.clone();
    source.arg_types = source.arg_types.iter().map(CalcitTypeAnnotation::for_source_schema).collect();
    source.return_type = CalcitTypeAnnotation::for_source_schema(&source.return_type);
    source.rest_type = source.rest_type.as_ref().map(CalcitTypeAnnotation::for_source_schema);
    source.guard = source.guard.as_ref().map(CalcitTypeAnnotation::for_source_schema);
    if !source.cases.is_empty() {
      source.cases = Arc::new(
        source
          .cases
          .iter()
          .map(|case| {
            let mut c = case.as_ref().clone();
            c.arg_types = c.arg_types.iter().map(CalcitTypeAnnotation::for_source_schema).collect();
            c.return_type = CalcitTypeAnnotation::for_source_schema(&c.return_type);
            c.rest_type = c.rest_type.as_ref().map(CalcitTypeAnnotation::for_source_schema);
            c.guard = c.guard.as_ref().map(CalcitTypeAnnotation::for_source_schema);
            Arc::new(c)
          })
          .collect(),
      );
    }
    CalcitTypeAnnotation::edn_type_to_calcit(&source.to_schema_edn())
  }

  /// Serialize this fn-type annotation to the schema [`Edn`] map format
  /// `{:kind :fn, :args [...], :return ..., :generics [...]}` used in `CodeEntry.schema`.
  pub fn to_schema_edn(&self) -> Edn {
    let args: Vec<Edn> = self.arg_types.iter().map(|t| t.to_type_edn()).collect();
    let mut map = EdnMapView::default();
    let kind_str = match self.fn_kind {
      SchemaKind::Fn => "fn",
      SchemaKind::Macro => "macro",
    };
    map.insert_key("kind", Edn::tag(kind_str));
    map.insert_key("args", Edn::List(EdnListView(args)));
    map.insert_key("return", self.return_type.to_type_edn());
    if !self.generics.is_empty() {
      let generics: Vec<Edn> = self
        .generics
        .iter()
        .map(|s| Edn::Symbol(Arc::from(source_type_variable(s).trim_start_matches('\''))))
        .collect();
      map.insert_key("generics", Edn::List(EdnListView(generics)));
    }
    if let Some(where_bounds) = self.where_bounds_to_edn() {
      map.insert_key("where", where_bounds);
    }
    if let Some(rest) = &self.rest_type {
      map.insert_key("rest", rest.to_type_edn());
    }
    if self.is_async_invocation() {
      map.insert_key("async", Edn::Bool(true));
    }
    if let Some(features) = self.features_to_edn() {
      map.insert_key("features", features);
    }
    if let Some(reason) = self.open_reason.0 {
      map.insert_key("open", Edn::tag(reason.as_str()));
    }
    if let Some(guard) = &self.guard {
      map.insert_key("guard", guard.to_type_edn());
    }
    if !self.cases.is_empty() {
      let cases = self.cases.iter().map(|case| case.to_wrapped_schema_edn()).collect();
      map.insert_key("cases", Edn::List(EdnListView(cases)));
    }
    Edn::Map(map)
  }

  pub fn to_wrapped_schema_edn(&self) -> Edn {
    let args: Vec<Edn> = self.arg_types.iter().map(|t| t.to_type_edn()).collect();
    let mut map = EdnMapView::default();
    map.insert_key("args", Edn::List(EdnListView(args)));
    map.insert_key("return", self.return_type.to_type_edn());
    if !self.generics.is_empty() {
      let generics: Vec<Edn> = self
        .generics
        .iter()
        .map(|s| Edn::Symbol(Arc::from(source_type_variable(s).trim_start_matches('\''))))
        .collect();
      map.insert_key("generics", Edn::List(EdnListView(generics)));
    }
    if let Some(where_bounds) = self.where_bounds_to_edn() {
      map.insert_key("where", where_bounds);
    }
    if let Some(rest) = &self.rest_type {
      map.insert_key("rest", rest.to_type_edn());
    }
    if self.is_async_invocation() {
      map.insert_key("async", Edn::Bool(true));
    }
    if let Some(features) = self.features_to_edn() {
      map.insert_key("features", features);
    }
    if let Some(reason) = self.open_reason.0 {
      map.insert_key("open", Edn::tag(reason.as_str()));
    }
    if let Some(guard) = &self.guard {
      map.insert_key("guard", guard.to_type_edn());
    }
    if !self.cases.is_empty() {
      let cases = self.cases.iter().map(|case| case.to_wrapped_schema_edn()).collect();
      map.insert_key("cases", Edn::List(EdnListView(cases)));
    }

    Edn::enum_value("Fn", vec![Edn::Map(map)])
  }

  pub fn describe(&self) -> String {
    let mut remaining = 128;
    self.describe_bounded(0, &mut remaining)
  }

  pub(super) fn describe_bounded(&self, depth: usize, remaining: &mut usize) -> String {
    if depth >= TYPE_DIAGNOSTIC_DEPTH_LIMIT || *remaining == 0 {
      return "…".to_owned();
    }
    *remaining -= 1;
    let generics = if self.generics.is_empty() {
      "".to_string()
    } else {
      let rendered = self
        .generics
        .iter()
        .map(|name| format!("'{}", source_type_variable(name)))
        .collect::<Vec<_>>()
        .join(", ");
      format!("<{rendered}>")
    };
    let where_clause = if self.where_bounds.is_empty() {
      String::new()
    } else {
      let rendered = self
        .where_bounds
        .iter()
        .map(CalcitGenericBound::to_brief_string)
        .collect::<Vec<_>>()
        .join(", ");
      format!(" where {rendered}")
    };
    let mut rendered_args = vec![];
    for annotation in &self.arg_types {
      if *remaining == 0 {
        rendered_args.push("…".to_owned());
        break;
      }
      rendered_args.push(annotation.describe_bounded(depth + 1, remaining));
    }
    if let Some(rest) = &self.rest_type {
      if *remaining == 0 {
        if rendered_args.last().is_none_or(|part| part != "…") {
          rendered_args.push("…".to_owned());
        }
      } else {
        rendered_args.push(format!("& {}", rest.describe_bounded(depth + 1, remaining)));
      }
    }
    let args = format!("({})", rendered_args.join(", "));
    format!(
      "{}fn{generics}{where_clause}{args} -> {}{}",
      if self.is_async_invocation() { "async " } else { "" },
      self.return_type.describe_bounded(depth + 1, remaining),
      self.effect_features_suffix()
    )
  }

  pub fn render_signature_brief(&self) -> String {
    let mut remaining = 128;
    self.render_signature_brief_bounded(0, &mut remaining)
  }

  pub(super) fn render_signature_brief_bounded(&self, depth: usize, remaining: &mut usize) -> String {
    if depth >= TYPE_DIAGNOSTIC_DEPTH_LIMIT || *remaining == 0 {
      return "…".to_owned();
    }
    *remaining -= 1;
    let generics = if self.generics.is_empty() {
      "".to_string()
    } else {
      let rendered = self
        .generics
        .iter()
        .map(|name| format!("'{}", source_type_variable(name)))
        .collect::<Vec<_>>()
        .join(", ");
      format!("<{rendered}>")
    };
    let where_clause = if self.where_bounds.is_empty() {
      String::new()
    } else {
      let rendered = self
        .where_bounds
        .iter()
        .map(CalcitGenericBound::to_brief_string)
        .collect::<Vec<_>>()
        .join(", ");
      format!(" where {rendered}")
    };
    let mut parts = vec![];
    for annotation in &self.arg_types {
      if *remaining == 0 {
        parts.push("…".to_owned());
        break;
      }
      parts.push(annotation.to_brief_string_bounded(depth + 1, remaining));
    }
    if let Some(rest) = &self.rest_type {
      if *remaining == 0 {
        if parts.last().is_none_or(|part| part != "…") {
          parts.push("…".to_owned());
        }
      } else {
        parts.push(format!("& {}", rest.to_brief_string_bounded(depth + 1, remaining)));
      }
    }
    let args_repr = format!("({})", parts.join(", "));

    format!(
      "{}fn{generics}{where_clause}{args_repr} -> {}{}",
      if self.is_async_invocation() { "async " } else { "" },
      self.return_type.to_brief_string_bounded(depth + 1, remaining),
      self.effect_features_suffix()
    )
  }

  /// Render the effect features that take part in `Fn` compatibility, so a
  /// mismatch that only differs in `:state` / `:io` is visible (#2726).
  pub(super) fn effect_features_suffix(&self) -> String {
    let mut shown = self
      .features
      .iter()
      .map(EdnTag::ref_str)
      .filter(|feature| *feature == PASS_EFFECTS_FEATURE || EFFECT_FEATURES.contains(feature))
      .collect::<Vec<_>>();
    if shown.is_empty() {
      return String::new();
    }
    shown.sort_unstable_by_key(|feature| match *feature {
      "state" => 0,
      "io" => 1,
      _ => 2,
    });
    let rendered = shown.iter().map(|feature| format!(":{feature}")).collect::<Vec<_>>().join(" ");
    format!(" (:features {rendered})")
  }

  /// Match a callable signature while preserving bindings from its enclosing
  /// generic call. This lets sibling callbacks share a return type variable,
  /// such as the two branches accepted by `option:fold`.
  pub(crate) fn compatible_signature_with_bindings(&self, other: &CalcitFnTypeAnnotation, bindings: &mut TypeBindings) -> bool {
    if self.is_async_invocation() != other.is_async_invocation() {
      return false;
    }
    if !other.accepts_effects_of(self) {
      return false;
    }
    if !self.accepts_call_range(other) {
      return false;
    }

    // Don't require generics count to match: actual concrete functions don't declare
    // generics even when expected fn type uses TypeVars. Bindings resolve TypeVars below.

    let mut staged_bindings = bindings.clone();

    for idx in 0..self.arg_types.len().max(other.arg_types.len()) {
      let Some(expected) = other.arg_types.get(idx).or(other.rest_type.as_ref()) else {
        continue;
      };
      let actual = self.arg_types.get(idx).or(self.rest_type.as_ref());
      let Some(actual) = actual else {
        return false;
      };
      // Callback parameters are contravariant: every value promised by the expected contract
      // must be accepted by the actual callable. This matters for a function accepting
      // `optional<T>` being used where a callback receives `T`.
      if !expected.compatible_with_bindings(actual, &mut staged_bindings) {
        return false;
      }
    }

    // An expected rest contract may invoke the callback with more values. A rest parameter must
    // accept them all; a fixed-arity callable had its extra parameters checked against the
    // rest element above (#2612).
    if let (Some(expected_rest), Some(actual_rest)) = (&other.rest_type, &self.rest_type)
      && !expected_rest.compatible_with_bindings(actual_rest, &mut staged_bindings)
    {
      return false;
    }

    if !self
      .return_type
      .compatible_with_bindings(other.return_type.as_ref(), &mut staged_bindings)
    {
      return false;
    }
    *bindings = staged_bindings;
    true
  }

  pub(super) fn prove_signature_with_bindings_in_fresh(
    &self,
    other: &CalcitFnTypeAnnotation,
    bindings: &mut TypeBindings,
    bind_never_vars: Option<&HashSet<Arc<str>>>,
  ) -> TypeProof {
    /// Follows aliases, bound type variables and type slots to the type the
    /// proof below would compare. `None` means the walk revisited a name, a
    /// cycle that cannot settle on any type.
    /// Resolves bindings and removes every nullable layer, however they
    /// alternate (`JsNullish (JsNullish AnyFn)`, `T?` with `T` bound to a
    /// nullable type). A walk that keeps finding new layers, such as a
    /// variable bound to a nullable of itself, is unsettled: `None`.
    fn resolve_through_nullable(annotation: &Arc<CalcitTypeAnnotation>, bindings: &TypeBindings) -> Option<Arc<CalcitTypeAnnotation>> {
      const MAX_LAYERS: usize = 64;
      let mut current = resolve_bound(annotation, bindings)?;
      for _ in 0..MAX_LAYERS {
        match current.as_ref() {
          CalcitTypeAnnotation::Nullable(inner) => current = resolve_bound(inner, bindings)?,
          _ => return Some(current),
        }
      }
      None
    }
    fn resolve_bound(annotation: &Arc<CalcitTypeAnnotation>, bindings: &TypeBindings) -> Option<Arc<CalcitTypeAnnotation>> {
      let mut current = CalcitTypeAnnotation::expand_schema_alias(annotation);
      let mut visited: HashSet<(bool, Arc<str>)> = HashSet::new();
      loop {
        let (next, key) = match current.as_ref() {
          CalcitTypeAnnotation::TypeVar(name) => (bindings.get(name).cloned(), (false, name.clone())),
          CalcitTypeAnnotation::TypeSlot(name) => (resolve_type_slot(name), (true, name.clone())),
          _ => return Some(current),
        };
        let Some(next) = next else { return Some(current) };
        if !visited.insert(key) {
          return None;
        }
        current = CalcitTypeAnnotation::expand_schema_alias(&next);
      }
    }

    if self.is_async_invocation() != other.is_async_invocation() {
      return TypeProof::Mismatch;
    }
    if !other.accepts_effects_of(self) {
      return TypeProof::Mismatch;
    }
    if !self.accepts_call_range(other) {
      return TypeProof::Mismatch;
    }

    let mut staged = bindings.clone();
    let mut result = TypeProof::Proven;
    let mut prove_parameter = |actual: &Arc<CalcitTypeAnnotation>, expected: &Arc<CalcitTypeAnnotation>| {
      // An erased callable parameter can be invoked without validating its
      // arguments. It cannot stand in for a parameter with a known signature.
      // An unsettled walk cannot vouch for a signature on either side.
      // A nullable wrapper (`JsNullish AnyFn`, inferred `T?`) does not change
      // that: when the value is present it is still an erased callable, so
      // both sides are compared without their nullable wrappers.
      let erased = resolve_through_nullable(actual, &staged).is_none_or(|inner| matches!(inner.as_ref(), CalcitTypeAnnotation::DynFn));
      let requires_signature =
        resolve_through_nullable(expected, &staged).is_none_or(|inner| inner.resolve_to_nonoptional_fn().is_some());
      if erased && requires_signature {
        return TypeProof::Mismatch;
      }
      expected.prove_with_staged_bindings_in_fresh(actual, &mut staged, bind_never_vars)
    };
    for idx in 0..self.arg_types.len().max(other.arg_types.len()) {
      let Some(expected) = other.arg_types.get(idx).or(other.rest_type.as_ref()) else {
        continue;
      };
      let Some(actual) = self.arg_types.get(idx).or(self.rest_type.as_ref()) else {
        return TypeProof::Mismatch;
      };
      result = result.and(prove_parameter(actual, expected));
    }
    // #2612: a fixed-arity callable had its extra parameters proven against the rest element above.
    if let (Some(actual), Some(expected)) = (&self.rest_type, &other.rest_type) {
      result = result.and(prove_parameter(actual, expected));
    }
    result = result.and(
      self
        .return_type
        .prove_with_staged_bindings_in_fresh(&other.return_type, &mut staged, bind_never_vars),
    );
    if result.is_proven() {
      // Re-validate callback parameter obligations against the final bindings
      // (with `bind_never_vars` disabled) so a return-type refinement such as
      // `Never -> Number` cannot invalidate an earlier contravariant check.
      let mut recheck = staged.clone();
      for idx in 0..self.arg_types.len().max(other.arg_types.len()) {
        let Some(expected) = other.arg_types.get(idx).or(other.rest_type.as_ref()) else {
          continue;
        };
        let Some(actual) = self.arg_types.get(idx).or(self.rest_type.as_ref()) else {
          return TypeProof::Mismatch;
        };
        result = result.and(expected.prove_with_staged_bindings_in_fresh(actual, &mut recheck, None));
      }
      if let (Some(actual), Some(expected)) = (&self.rest_type, &other.rest_type) {
        result = result.and(expected.prove_with_staged_bindings_in_fresh(actual, &mut recheck, None));
      }
      if result.is_proven() {
        *bindings = recheck;
      }
    }
    result
  }
}
