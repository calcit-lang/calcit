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
      Self::BufList(inner) => {
        "buf-list".hash(state);
        inner.hash(state);
      }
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
      Self::JsPromise(inner) => {
        "js-promise".hash(state);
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
      (Self::BufList(a), Self::BufList(b)) => a.cmp(b),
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
      (Self::JsPromise(a), Self::JsPromise(b)) => a.cmp(b),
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

/// Failure reason when synthesizing spread call arguments against a `CalcitFnTypeAnnotation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpreadCallArgsError {
  ExceedsOverloadCases { fixed: usize, cases: usize },
  ExceedsMaxFixed { fixed: usize, max: usize },
  InvalidSpreadTail,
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
    actual.subsumes(&expected)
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

  /// Effect features carried by `actual` that `self` does not allow (#3746).
  /// Returns an empty list when `self.accepts_effects_of(actual)` is `true`.
  pub(crate) fn unaccepted_effects_of(&self, actual: &CalcitFnTypeAnnotation) -> Vec<&'static str> {
    if self.is_pass_callback() {
      return Vec::new();
    }
    let mut missing = Vec::new();
    if actual.is_pass_callback() {
      missing.push(PASS_EFFECTS_FEATURE);
    }
    for effect in EFFECT_FEATURES {
      if actual.features.iter().any(|feature| feature.ref_str() == effect)
        && !self.features.iter().any(|feature| feature.ref_str() == effect)
      {
        missing.push(effect);
      }
    }
    missing
  }

  /// Concrete effect features `self` would need to declare to accept `actual`'s effects (#3746).
  /// Preserves deterministic order (`:state`, `:io`).
  pub(crate) fn combined_effect_features_with(&self, actual: &CalcitFnTypeAnnotation) -> Vec<&'static str> {
    EFFECT_FEATURES
      .iter()
      .copied()
      .filter(|effect| {
        self.features.iter().any(|feature| feature.ref_str() == *effect)
          || actual.features.iter().any(|feature| feature.ref_str() == *effect)
      })
      .collect()
  }

  pub(crate) fn with_async_invocation(&self) -> Self {
    let mut cloned = self.clone();
    let mut features = cloned.features.as_ref().clone();
    features.insert(EdnTag::from(ASYNC_INVOCATION_FEATURE));
    cloned.features = Arc::new(features);
    cloned
  }

  /// Construct a plain function signature without `:cases`, `:guard`, or `:where` bounds.
  pub(crate) fn simple(
    generics: Vec<Arc<str>>,
    arg_types: Vec<Arc<CalcitTypeAnnotation>>,
    rest_type: Option<Arc<CalcitTypeAnnotation>>,
    return_type: Arc<CalcitTypeAnnotation>,
    features: HashSet<EdnTag>,
  ) -> Self {
    Self {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(generics),
      where_bounds: Arc::new(vec![]),
      arg_types,
      return_type,
      fn_kind: SchemaKind::Fn,
      rest_type,
      features: Arc::new(features),
    }
  }

  /// Whether this signature is marked `:open :decode`.
  pub(crate) fn is_decode_open(&self) -> bool {
    self.open_reason.0 == Some(FnOpenReason::Decode)
  }

  /// Whether this signature declares non-empty `:cases` overloads and every case is free of `Dynamic`.
  pub(crate) fn has_verified_closed_cases(&self) -> bool {
    !self.cases.is_empty()
      && self.cases.iter().all(|c| {
        !c.arg_types
          .iter()
          .chain(&c.rest_type)
          .chain([&c.return_type])
          .any(|t| t.contains_dynamic())
      })
  }

  /// Substitute type variables across `arg_types`, `rest_type`, and `return_type`.
  pub(crate) fn substitute_types(&self, subst: &TypeBindings, free_only: bool) -> Self {
    let apply = |t: &Arc<CalcitTypeAnnotation>| {
      if free_only {
        t.substitute_free_type_vars(subst)
      } else {
        t.substitute_type_vars(subst)
      }
    };
    let mut out = self.clone();
    out.arg_types = self.arg_types.iter().map(apply).collect();
    out.rest_type = self.rest_type.as_ref().map(apply);
    out.return_type = apply(&self.return_type);
    out
  }

  /// Freshen all declared generic parameters on `self` with `prefix`, updating `generics` and `where_bounds`.
  pub(crate) fn freshen_generics(&self, prefix: &str, indexed: bool, free_only: bool) -> (Self, Vec<Arc<str>>) {
    let mut raw_vars = Vec::new();
    for ty in self.arg_types.iter().chain([&self.return_type]).chain(&self.rest_type) {
      ty.walk_components(&mut |node| {
        if let CalcitTypeAnnotation::TypeVar(v) = node {
          raw_vars.push(v.clone());
        }
        true
      });
    }
    let mut ren = TypeBindings::new();
    let fresh_names: Vec<Arc<str>> = self
      .generics
      .iter()
      .enumerate()
      .map(|(i, g)| {
        let bare = CalcitTypeAnnotation::canonical_type_var_name(g);
        let fresh: Arc<str> = Arc::from(if indexed {
          format!("{prefix}{i}_{bare}")
        } else {
          format!("{prefix}{bare}")
        });
        let tv = Arc::new(CalcitTypeAnnotation::TypeVar(fresh.clone()));
        insert_type_var_binding(&mut ren, g, tv.clone());
        for rv in raw_vars
          .iter()
          .filter(|rv| CalcitTypeAnnotation::canonical_type_var_name(rv) == bare)
        {
          ren.insert(rv.clone(), tv.clone());
        }
        fresh
      })
      .collect();
    let fresh_bounds = self
      .where_bounds
      .iter()
      .map(|wb| {
        let mut cloned = wb.clone();
        if let Some(CalcitTypeAnnotation::TypeVar(fg)) =
          ren.get(CalcitTypeAnnotation::canonical_type_var_name(&wb.name)).map(Arc::as_ref)
        {
          cloned.name = fg.clone();
        }
        cloned
      })
      .collect();
    let mut out = self.substitute_types(&ren, free_only);
    out.generics = Arc::new(fresh_names.clone());
    out.where_bounds = Arc::new(fresh_bounds);
    (out, fresh_names)
  }

  /// Expected parameter type at call-site position `idx`, falling back to `rest_type`.
  pub(crate) fn expected_arg_type(&self, idx: usize) -> Option<&Arc<CalcitTypeAnnotation>> {
    self.arg_types.get(idx).or(self.rest_type.as_ref())
  }

  /// Whether this fixed-arity signature has at least one omittable trailing `Option<T>` parameter.
  pub(crate) fn has_trailing_optional_params(&self) -> bool {
    self.rest_type.is_none() && super::trailing_option_arg_count(&self.arg_types, self.arg_types.len()) > 0
  }

  /// Synthesize effective argument types for a spread call `(f fixed... & spread_ty)`.
  pub(crate) fn synthesize_spread_call_args(
    &self,
    fixed: &[Arc<CalcitTypeAnnotation>],
    spread_ty: &CalcitTypeAnnotation,
  ) -> Result<Vec<Arc<CalcitTypeAnnotation>>, SpreadCallArgsError> {
    match spread_ty {
      CalcitTypeAnnotation::Tuple(slots) => Ok(fixed.iter().chain(slots.iter()).cloned().collect()),
      CalcitTypeAnnotation::List(elem) => {
        let has_rest = if !self.cases.is_empty() {
          if !self.cases.iter().any(|c| c.rest_type.is_some() || fixed.len() <= c.arg_types.len()) {
            return Err(SpreadCallArgsError::ExceedsOverloadCases {
              fixed: fixed.len(),
              cases: self.cases.len(),
            });
          }
          true
        } else {
          if self.rest_type.is_none() && fixed.len() > self.arg_types.len() {
            return Err(SpreadCallArgsError::ExceedsMaxFixed {
              fixed: fixed.len(),
              max: self.arg_types.len(),
            });
          }
          self.rest_type.is_some()
        };
        let mut args = fixed.to_vec();
        if self.cases.is_empty() {
          args.extend(std::iter::repeat_n(elem.clone(), self.arg_types.len().saturating_sub(fixed.len())));
        }
        if has_rest && !matches!(elem.as_ref(), CalcitTypeAnnotation::Never) {
          args.push(elem.clone());
        }
        Ok(args)
      }
      _ => Err(SpreadCallArgsError::InvalidSpreadTail),
    }
  }

  /// Specialize a trait method signature for a concrete receiver type by binding
  /// `Self` (and any leading receiver type variable) to `recv_ty`.
  pub(crate) fn specialize_for_receiver(&self, recv_ty: &Arc<CalcitTypeAnnotation>) -> Self {
    let mut sub = TypeBindings::new();
    insert_type_var_binding(&mut sub, &Arc::from("Self"), recv_ty.clone());
    let bound_recv = match self.arg_types.first().map(AsRef::as_ref) {
      Some(CalcitTypeAnnotation::TypeVar(tv)) => {
        insert_type_var_binding(&mut sub, tv, recv_ty.clone());
        Some(CalcitTypeAnnotation::canonical_type_var_name(tv).to_owned())
      }
      _ => None,
    };
    let mut out = self.substitute_types(&sub, false);
    if let Some(canon) = bound_recv.as_deref() {
      Arc::make_mut(&mut out.generics).retain(|g| CalcitTypeAnnotation::canonical_type_var_name(g) != canon);
      Arc::make_mut(&mut out.where_bounds).retain(|wb| CalcitTypeAnnotation::canonical_type_var_name(&wb.name) != canon);
    }
    out
  }

  /// Skolemize all declared generic parameters on `self` with `prefix`:
  /// returns the monomorphized signature (with `generics` and `where_bounds`
  /// cleared) alongside the map of skolemized type-var `where`-bounds.
  pub(crate) fn skolemize_generics(&self, prefix: &str, free_only: bool) -> (Self, HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>) {
    let (mut fresh, _) = self.freshen_generics(prefix, true, free_only);
    let mut skolem_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
    for wb in fresh.where_bounds.iter() {
      skolem_bounds.entry(wb.name.clone()).or_default().extend(wb.traits.iter().cloned());
    }
    fresh.generics = Arc::new(vec![]);
    fresh.where_bounds = Arc::new(vec![]);
    (fresh, skolem_bounds)
  }

  /// Re-generalize a returned monomorphic `Fn` type when it still mentions
  /// fresh internal generic placeholders (`#cb*`, `#hint_gen_*`, or unsolved
  /// `#callee_gen_*`), alpha-renaming them cleanly and preserving any matching
  /// `where`-bounds from `self`.
  pub(crate) fn generalize_returned_fn(
    &self,
    ret_ty: Arc<CalcitTypeAnnotation>,
    bindings: &TypeBindings,
    phase1_unsolved: &HashSet<String>,
  ) -> Arc<CalcitTypeAnnotation> {
    if !matches!(ret_ty.as_ref(), CalcitTypeAnnotation::Fn(rf) if rf.generics.is_empty()) {
      return ret_ty;
    }
    let (mut used, mut raw_gen) = (HashSet::new(), Vec::new());
    ret_ty.walk_components(&mut |node| {
      if let CalcitTypeAnnotation::TypeVar(v) = node {
        let bare = CalcitTypeAnnotation::canonical_type_var_name(v);
        let is_gen = bare.starts_with("#cb")
          || bare.starts_with("#hint_gen_")
          || (bare.starts_with("#callee_gen_") && phase1_unsolved.contains(bare));
        if is_gen {
          let arc: Arc<str> = Arc::from(bare);
          if !raw_gen.contains(&arc) {
            raw_gen.push(arc);
          }
        } else {
          used.insert(bare.to_owned());
        }
      }
      true
    });
    if raw_gen.is_empty() {
      return ret_ty;
    }
    let (mut alpha_map, mut clean_gens, mut gen_bounds) = (HashMap::new(), Vec::with_capacity(raw_gen.len()), Vec::new());
    for (idx, raw_v) in raw_gen.into_iter().enumerate() {
      let bare = CalcitTypeAnnotation::canonical_type_var_name(&raw_v);
      let pref = ["#callee_gen_", "#hint_gen_", "#cb"]
        .iter()
        .find_map(|p| bare.strip_prefix(p).and_then(|s| s.split_once('_')).map(|(_, o)| o))
        .unwrap_or(bare);
      let chosen = if !pref.starts_with('#') && !used.contains(pref) {
        pref.to_owned()
      } else {
        (idx..)
          .map(|n| format!("__gen_{n}"))
          .find(|c| !used.contains(c))
          .expect("unbounded")
      };
      used.insert(chosen.clone());
      let chosen_arc: Arc<str> = Arc::from(chosen.as_str());
      if chosen != bare {
        insert_type_var_binding(&mut alpha_map, &raw_v, Arc::new(CalcitTypeAnnotation::TypeVar(chosen_arc.clone())));
      }
      for b in self.where_bounds.iter() {
        let bname = CalcitTypeAnnotation::canonical_type_var_name(&b.name);
        let hit = match bindings.get(bname).map(Arc::as_ref) {
          Some(CalcitTypeAnnotation::TypeVar(v)) => CalcitTypeAnnotation::canonical_type_var_name(v) == bare,
          Some(_) => false,
          None => bname == bare,
        };
        if hit {
          gen_bounds.push(CalcitGenericBound {
            name: chosen_arc.clone(),
            traits: b.traits.clone(),
          });
        }
      }
      clean_gens.push(chosen_arc);
    }
    let renamed = if alpha_map.is_empty() {
      ret_ty
    } else {
      ret_ty.substitute_type_vars(&alpha_map)
    };
    let CalcitTypeAnnotation::Fn(rf) = renamed.as_ref() else {
      return renamed;
    };
    let mut poly = rf.as_ref().clone();
    poly.generics = Arc::new(clean_gens);
    Arc::make_mut(&mut poly.where_bounds).extend(gen_bounds);
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(poly)))
  }

  /// Specialize trait method signature `self` against a concrete impl method
  /// signature `impl_fn`, returning `(impl_fn_ty, expected_trait_fn_ty)` ready
  /// for subtype verification.
  pub(crate) fn specialize_for_impl_method_check(&self, impl_fn: &Arc<Self>) -> Option<(CalcitTypeAnnotation, CalcitTypeAnnotation)> {
    let recv_ty = impl_fn.arg_types.first()?;
    let recv_gen = matches!(
      recv_ty.as_ref(),
      CalcitTypeAnnotation::TypeVar(v)
        if impl_fn
          .generics
          .iter()
          .any(|g| CalcitTypeAnnotation::canonical_type_var_name(g) == CalcitTypeAnnotation::canonical_type_var_name(v))
    );
    let mut exp_tfn = if recv_gen {
      self.clone()
    } else {
      self.specialize_for_receiver(recv_ty)
    };
    let synth_fn_ty = if impl_fn.generics.is_empty() && !exp_tfn.generics.is_empty() {
      let mut rvars = HashSet::new();
      collect_bare_type_var_names(recv_ty, &mut rvars);
      Arc::make_mut(&mut exp_tfn.generics).retain(|g| !rvars.contains(CalcitTypeAnnotation::canonical_type_var_name(g)));
      if !exp_tfn.generics.is_empty() {
        let mut q = impl_fn.as_ref().clone();
        (q.generics, q.where_bounds) = (exp_tfn.generics.clone(), exp_tfn.where_bounds.clone());
        CalcitTypeAnnotation::Fn(Arc::new(q))
      } else {
        CalcitTypeAnnotation::Fn(impl_fn.clone())
      }
    } else {
      CalcitTypeAnnotation::Fn(impl_fn.clone())
    };
    Some((synth_fn_ty, CalcitTypeAnnotation::Fn(Arc::new(exp_tfn))))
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

  fn build_schema_edn_map(&self, include_kind: bool, omit_dynamic_macro_return: bool) -> EdnMapView {
    let args: Vec<Edn> = self.arg_types.iter().map(|t| t.to_type_edn()).collect();
    let mut map = EdnMapView::default();
    if include_kind {
      let kind_str = match self.fn_kind {
        SchemaKind::Fn => "fn",
        SchemaKind::Macro => "macro",
      };
      map.insert_key("kind", Edn::tag(kind_str));
    } else if omit_dynamic_macro_return && matches!(self.fn_kind, SchemaKind::Macro) {
      map.insert_key("kind", Edn::tag("macro"));
    }
    map.insert_key("args", Edn::List(EdnListView(args)));
    if !omit_dynamic_macro_return
      || !matches!(self.fn_kind, SchemaKind::Macro)
      || !matches!(self.return_type.as_ref(), CalcitTypeAnnotation::Dynamic)
    {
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
    map
  }

  pub(super) fn to_inline_type_schema_edn(&self) -> Edn {
    Edn::Map(self.build_schema_edn_map(false, true))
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
    Edn::Map(self.build_schema_edn_map(true, false))
  }

  pub fn to_wrapped_schema_edn(&self) -> Edn {
    Edn::enum_value("Fn", vec![Edn::Map(self.build_schema_edn_map(false, false))])
  }

  fn render_bounded(
    &self,
    depth: usize,
    remaining: &mut usize,
    render_child: fn(&CalcitTypeAnnotation, usize, &mut usize) -> String,
  ) -> String {
    if depth >= TYPE_DIAGNOSTIC_DEPTH_LIMIT || *remaining == 0 {
      return "…".to_owned();
    }
    *remaining -= 1;
    let generics = if self.generics.is_empty() {
      String::new()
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
      rendered_args.push(render_child(annotation, depth + 1, remaining));
    }
    if let Some(rest) = &self.rest_type {
      if *remaining == 0 {
        if rendered_args.last().is_none_or(|part| part != "…") {
          rendered_args.push("…".to_owned());
        }
      } else {
        rendered_args.push(format!("& {}", render_child(rest, depth + 1, remaining)));
      }
    }
    let args = format!("({})", rendered_args.join(", "));
    format!(
      "{}fn{generics}{where_clause}{args} -> {}{}",
      if self.is_async_invocation() { "async " } else { "" },
      render_child(&self.return_type, depth + 1, remaining),
      self.effect_features_suffix()
    )
  }

  pub fn describe(&self) -> String {
    let mut remaining = 128;
    self.describe_bounded(0, &mut remaining)
  }

  pub(super) fn describe_bounded(&self, depth: usize, remaining: &mut usize) -> String {
    self.render_bounded(depth, remaining, CalcitTypeAnnotation::describe_bounded)
  }

  pub fn render_signature_brief(&self) -> String {
    let mut remaining = 128;
    self.render_signature_brief_bounded(0, &mut remaining)
  }

  pub(super) fn render_signature_brief_bounded(&self, depth: usize, remaining: &mut usize) -> String {
    self.render_bounded(depth, remaining, CalcitTypeAnnotation::to_brief_string_bounded)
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
  #[cfg(test)]
  pub(crate) fn compatible_signature_with_bindings(&self, other: &CalcitFnTypeAnnotation, bindings: &mut TypeBindings) -> bool {
    !self
      .relate_signature_with_bindings(other, bindings, PlainRelationMode::Compatibility, None)
      .is_mismatch()
  }

  fn check_param_pairs(
    &self,
    other: &CalcitFnTypeAnnotation,
    mut check: impl FnMut(&Arc<CalcitTypeAnnotation>, &Arc<CalcitTypeAnnotation>) -> TypeProof,
  ) -> TypeProof {
    let mut result = TypeProof::Proven;
    for idx in 0..self.arg_types.len().max(other.arg_types.len()) {
      let Some(expected) = other.expected_arg_type(idx) else {
        continue;
      };
      let Some(actual) = self.expected_arg_type(idx) else {
        return TypeProof::Mismatch;
      };
      result = result.and(check(actual, expected));
      if result.is_mismatch() {
        return TypeProof::Mismatch;
      }
    }
    // #2612: a fixed-arity callable had its extra parameters checked against the rest element above.
    if let (Some(actual), Some(expected)) = (&self.rest_type, &other.rest_type) {
      result = result.and(check(actual, expected));
    }
    result
  }

  /// Boolean counterpart of [`Self::check_param_pairs`] shared by function subtyping.
  pub(crate) fn all_param_pairs(
    &self,
    other: &CalcitFnTypeAnnotation,
    mut check: impl FnMut(&Arc<CalcitTypeAnnotation>, &Arc<CalcitTypeAnnotation>) -> bool,
  ) -> bool {
    self
      .check_param_pairs(other, |a, e| if check(a, e) { TypeProof::Proven } else { TypeProof::Mismatch })
      .is_proven()
  }

  pub(super) fn relate_signature_with_bindings(
    &self,
    other: &CalcitFnTypeAnnotation,
    bindings: &mut TypeBindings,
    mode: PlainRelationMode,
    bind_never_vars: Option<&HashSet<Arc<str>>>,
  ) -> TypeProof {
    /// Resolves bindings and removes every nullable layer, however they
    /// alternate (`JsNullish (JsNullish AnyFn)`, `T?` with `T` bound to a
    /// nullable type). A cycle or unbounded nesting is unsettled: `None`.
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

    if self.is_async_invocation() != other.is_async_invocation() || !other.accepts_effects_of(self) || !self.accepts_call_range(other) {
      return TypeProof::Mismatch;
    }

    let is_proof = matches!(mode, PlainRelationMode::Proof);
    let mut staged = bindings.clone();
    let mut result = self.check_param_pairs(other, |actual, expected| {
      if is_proof {
        // An erased callable parameter can be invoked without validating its
        // arguments. It cannot stand in for a parameter with a known signature.
        let erased =
          resolve_through_nullable(actual, &staged).is_none_or(|inner| matches!(inner.as_ref(), CalcitTypeAnnotation::DynFn));
        let requires_signature =
          resolve_through_nullable(expected, &staged).is_none_or(|inner| inner.resolve_to_nonoptional_fn().is_some());
        if erased && requires_signature {
          return TypeProof::Mismatch;
        }
      }
      // Callback parameters are contravariant: every value promised by the expected contract
      // must be accepted by the actual callable.
      expected.relate_child(actual, &mut staged, mode, bind_never_vars)
    });
    result = result.and(
      self
        .return_type
        .relate_child(&other.return_type, &mut staged, mode, bind_never_vars),
    );
    if result.is_proven() {
      if is_proof {
        // Re-validate callback parameter obligations against the final bindings
        // (with `bind_never_vars` disabled) so a return-type refinement such as
        // `Never -> Number` cannot invalidate an earlier contravariant check.
        let mut recheck = staged.clone();
        result = result.and(self.check_param_pairs(other, |actual, expected| {
          expected.relate_one_with_bindings(actual, &mut recheck, PlainRelationMode::Proof, None)
        }));
        if result.is_proven() {
          *bindings = recheck;
        }
      } else {
        *bindings = staged;
      }
    }
    result
  }
}
