use std::{
  cell::RefCell,
  fmt::Display,
  sync::{
    Arc, OnceLock,
    atomic::{AtomicUsize, Ordering},
  },
};

use crate::Calcit;

use super::{CalcitGenericBound, CalcitLocal, CalcitTypeAnnotation, SchemaKind};

/// Counts the continuous `Option<T>` suffix of a fixed-arity parameter list.
/// Incomplete type metadata is not enough to make any parameter omittable.
pub fn trailing_option_arg_count(arg_types: &[Arc<CalcitTypeAnnotation>], param_len: usize) -> usize {
  if arg_types.len() != param_len {
    return 0;
  }
  arg_types.iter().rev().take_while(|arg| arg.is_option_type()).count()
}

/// Whether `actual_len` is admitted by omitting one or more trailing `Option<T>`
/// parameters of a fixed-arity function.
pub fn accepts_trailing_option_omission(
  arg_types: &[Arc<CalcitTypeAnnotation>],
  param_len: usize,
  has_rest: bool,
  actual_len: usize,
) -> bool {
  if has_rest {
    return false;
  }
  let trailing = trailing_option_arg_count(arg_types, param_len);
  trailing > 0 && (param_len - trailing..=param_len).contains(&actual_len)
}

/// Returns the omitted trailing `Option<T>` parameter slice when `actual_len`
/// falls strictly within `[required_len, param_types.len())`, ready for `Option :none` padding.
pub fn missing_trailing_option_types(
  param_types: &[Arc<CalcitTypeAnnotation>],
  actual_len: usize,
) -> Option<&[Arc<CalcitTypeAnnotation>]> {
  let optional_count = trailing_option_arg_count(param_types, param_types.len());
  let required_len = param_types.len().saturating_sub(optional_count);
  (optional_count > 0 && actual_len >= required_len && actual_len < param_types.len()).then(|| &param_types[actual_len..])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamShapeToken {
  Binding,
  LegacyOptionalMark,
  RestMark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamShape {
  pub required: usize,
  pub optional: usize,
  pub has_rest: bool,
  pub errors: Vec<&'static str>,
}

impl ParamShape {
  pub fn from_tokens(tokens: impl IntoIterator<Item = ParamShapeToken>) -> Self {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Phase {
      Required,
      RestBinding,
      AfterRest,
    }

    let mut shape = Self {
      required: 0,
      optional: 0,
      has_rest: false,
      errors: vec![],
    };
    let mut phase = Phase::Required;

    for token in tokens {
      match token {
        ParamShapeToken::Binding => match phase {
          Phase::Required => shape.required += 1,
          Phase::RestBinding => {
            shape.has_rest = true;
            phase = Phase::AfterRest;
          }
          Phase::AfterRest => shape.errors.push("binding appears after the rest parameter"),
        },
        ParamShapeToken::LegacyOptionalMark => {
          shape
            .errors
            .push("legacy `?` optional parameter marker was removed in 0.48.0; declare trailing Option<T> parameters instead");
        }
        ParamShapeToken::RestMark => match phase {
          Phase::Required => phase = Phase::RestBinding,
          Phase::RestBinding | Phase::AfterRest => shape.errors.push("rest marker appears more than once"),
        },
      }
    }

    if phase == Phase::RestBinding {
      shape.errors.push("rest marker is missing its binding");
    }
    shape
  }

  pub fn from_schema(arg_types: &[Arc<CalcitTypeAnnotation>], has_rest: bool) -> Self {
    let optional = trailing_option_arg_count(arg_types, arg_types.len());
    Self {
      required: arg_types.len() - optional,
      optional,
      has_rest,
      errors: vec![],
    }
  }

  /// Ordinary functions describe every fixed slot directly in their schema
  /// and do not have a separate marker in source parameter lists.
  pub fn as_fixed_arity(&self) -> Self {
    Self {
      required: self.required + self.optional,
      optional: 0,
      has_rest: self.has_rest,
      errors: self.errors.clone(),
    }
  }
}

pub fn compare_param_shapes(owner: &str, code: &ParamShape, schema: &ParamShape) -> Vec<String> {
  let mut issues = code
    .errors
    .iter()
    .map(|detail| format!("[E_DEF_PARAM_SHAPE] {owner}: malformed parameter list: {detail}"))
    .collect::<Vec<_>>();
  if code.required != schema.required {
    issues.push(format!(
      "[E_SCHEMA_REQUIRED_ARGS] {owner}: schema has {} required arg(s) but code has {}",
      schema.required, code.required
    ));
  }
  if code.optional != schema.optional {
    issues.push(format!(
      "[E_SCHEMA_OPTIONAL_ARGS] {owner}: schema has {} optional arg(s) but code has {}",
      schema.optional, code.optional
    ));
  }
  if code.has_rest != schema.has_rest {
    issues.push(if code.has_rest {
      format!("[E_SCHEMA_REST_ARGS] {owner}: code has & rest param but schema has no :rest")
    } else {
      format!("[E_SCHEMA_REST_ARGS] {owner}: schema has :rest but code has no & param")
    });
  }
  issues
}

/// Apply one definition/schema contract to both source inventories and
/// preprocessed definitions. Callers own parsing their respective argument
/// forms into a ParamShape; this function owns kind and arity semantics.
pub fn validate_definition_schema_shape(
  owner: &str,
  code_kind: &str,
  code_shape: &ParamShape,
  schema: &CalcitTypeAnnotation,
) -> Vec<String> {
  match schema {
    CalcitTypeAnnotation::Macro(signature) => {
      if code_kind != "defmacro" {
        return vec![format!("[E_SCHEMA_KIND] {owner}: schema :kind is :macro but code uses {code_kind}")];
      }
      let schema_shape = ParamShape {
        required: signature.required_inputs.len(),
        optional: signature.optional_inputs.len(),
        has_rest: signature.rest_input.is_some(),
        errors: vec![],
      };
      compare_param_shapes(owner, code_shape, &schema_shape)
    }
    CalcitTypeAnnotation::Fn(fn_annot) => {
      let mut issues = vec![];
      match (fn_annot.fn_kind, code_kind) {
        (SchemaKind::Fn, "defmacro") => {
          issues.push(format!("[E_SCHEMA_KIND] {owner}: schema :kind is :fn but code uses defmacro"));
        }
        (SchemaKind::Macro, "defn" | "defwasm-export" | "defwasm-import") => {
          issues.push(format!("[E_SCHEMA_KIND] {owner}: schema :kind is :macro but code uses {code_kind}"));
        }
        _ => {}
      }
      let mut schema_shape = ParamShape::from_schema(&fn_annot.arg_types, fn_annot.rest_type.is_some());
      let mut code_shape = code_shape.clone();
      if code_kind != "defmacro" {
        schema_shape = schema_shape.as_fixed_arity();
        code_shape = code_shape.as_fixed_arity();
      }
      issues.extend(compare_param_shapes(owner, &code_shape, &schema_shape));
      issues
    }
    _ => vec![],
  }
}

/// structure of a function arguments
#[derive(Debug, Clone)]
pub enum CalcitArgLabel {
  /// variable
  Idx(u16),
  /// `&`
  RestMark,
}

impl Display for CalcitArgLabel {
  fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
    match self {
      CalcitArgLabel::Idx(s) => write!(f, "{}", CalcitLocal::read_name(*s)),
      CalcitArgLabel::RestMark => write!(f, "&"),
    }
  }
}

#[derive(Debug, Clone)]
pub enum CalcitFnArgs {
  MarkedArgs(Vec<CalcitArgLabel>),
  Args(Vec<u16>),
}

/// Execution-only callable shape cached after typed preprocessing.
///
/// Native calls should not have to walk argument annotations merely to decide
/// arity and trailing `Option` completion. The full annotations stay on
/// `CalcitFn` for codegen, queries, and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalcitFnCallShape {
  param_len: u16,
  trailing_optionals: u16,
  has_rest: bool,
}

impl CalcitFnCallShape {
  pub fn fixed(param_len: usize) -> Self {
    Self {
      param_len: u16::try_from(param_len).expect("function parameter count exceeds local index capacity"),
      trailing_optionals: 0,
      has_rest: false,
    }
  }

  pub fn from_parts(args: &CalcitFnArgs, arg_types: &[Arc<CalcitTypeAnnotation>], has_typed_rest: bool) -> Self {
    let param_len = args.param_len();
    let has_marked_rest =
      matches!(args, CalcitFnArgs::MarkedArgs(labels) if labels.iter().any(|label| matches!(label, CalcitArgLabel::RestMark)));
    Self {
      param_len: u16::try_from(param_len).expect("function parameter count exceeds local index capacity"),
      trailing_optionals: u16::try_from(trailing_option_arg_count(arg_types, param_len))
        .expect("optional parameter count exceeds local index capacity"),
      has_rest: has_typed_rest || has_marked_rest,
    }
  }

  pub fn param_len(self) -> usize {
    usize::from(self.param_len)
  }

  pub fn trailing_optionals(self) -> usize {
    usize::from(self.trailing_optionals)
  }

  pub fn has_rest(self) -> bool {
    self.has_rest
  }
}

impl CalcitFnArgs {
  /// Counts positional parameters(either indexed locals or symbols) while ignoring markers.
  pub fn param_len(&self) -> usize {
    match self {
      CalcitFnArgs::MarkedArgs(xs) => xs.iter().filter(|label| matches!(label, CalcitArgLabel::Idx(_))).count(),
      CalcitFnArgs::Args(xs) => xs.len(),
    }
  }

  /// Returns the source name of the parameter at 0-based `index`, ignoring `&` rest markers.
  pub fn param_name_at(&self, index: usize) -> Option<String> {
    match self {
      CalcitFnArgs::Args(xs) => xs.get(index).map(|idx| CalcitLocal::read_name(*idx)),
      CalcitFnArgs::MarkedArgs(xs) => xs
        .iter()
        .filter_map(|label| match label {
          CalcitArgLabel::Idx(idx) => Some(*idx),
          CalcitArgLabel::RestMark => None,
        })
        .nth(index)
        .map(CalcitLocal::read_name),
    }
  }

  /// Counts the trailing parameters made optional by a legacy `?` marker (always 0 since 0.48.0).
  pub fn marked_optional_count(&self) -> usize {
    0
  }

  /// Produce a Vec<Arc<...>> aligned with current parameter arity for storing type hints.
  pub fn empty_arg_types(&self) -> Vec<Arc<CalcitTypeAnnotation>> {
    vec![super::DYNAMIC_TYPE.clone(); self.param_len()]
  }
}

#[derive(Debug, Clone)]
pub struct CalcitFn {
  pub name: Arc<str>,
  /// where it was defined
  pub def_ns: Arc<str>,
  /// reference to a top-level defn when available
  pub def_ref: Option<CalcitFnDefRef>,
  /// usage metadata for codegen and diagnostics
  pub usage: CalcitFnUsageMeta,
  pub scope: Arc<CalcitScope>,
  pub args: Arc<CalcitFnArgs>,
  /// compact arity facts used by the native call path
  pub call_shape: CalcitFnCallShape,
  pub body: Vec<Calcit>,
  /// generics declared by hint-fn
  pub generics: Arc<Vec<Arc<str>>>,
  /// generic trait bounds declared by hint-fn/:schema :where
  pub where_bounds: Arc<Vec<CalcitGenericBound>>,
  /// return type declared by hint-fn
  pub return_type: Arc<CalcitTypeAnnotation>,
  /// argument types declared by assert-type
  pub arg_types: Vec<Arc<CalcitTypeAnnotation>>,
  /// element type accepted by a `&` rest parameter, when present
  pub rest_type: Option<Arc<CalcitTypeAnnotation>>,
}

#[derive(Debug, Clone)]
pub struct CalcitFnDefRef {
  pub def_ns: Arc<str>,
  pub def_name: Arc<str>,
  pub coord: Option<(u16, u16)>,
  pub is_defn: bool,
  pub is_macro_gen: bool,
}

impl Default for CalcitFnDefRef {
  fn default() -> Self {
    CalcitFnDefRef {
      def_ns: Arc::from(""),
      def_name: Arc::from(""),
      coord: None,
      is_defn: false,
      is_macro_gen: false,
    }
  }
}

/// Generation-tagged cache recording whether a `CalcitFn`'s source definition carries
/// a `:js-ffi` implementation (`(generation << 2) | (1 = no, 2 = yes)`).
#[derive(Debug, Default)]
pub struct CachedJsFfiCheck(AtomicUsize);

impl Clone for CachedJsFfiCheck {
  fn clone(&self) -> Self {
    Self(AtomicUsize::new(self.0.load(Ordering::Relaxed)))
  }
}

impl CachedJsFfiCheck {
  #[inline(always)]
  pub(crate) fn get(&self, generation: usize) -> Option<bool> {
    let raw = self.0.load(Ordering::Relaxed);
    let tag = raw & 0b11;
    if tag != 0 && (raw >> 2) == generation {
      Some(tag == 2)
    } else {
      None
    }
  }

  #[inline]
  pub(crate) fn set(&self, generation: usize, has_js_ffi: bool) {
    let tag = if has_js_ffi { 2 } else { 1 };
    self.0.store((generation << 2) | tag, Ordering::Relaxed);
  }
}

impl CalcitFn {
  /// Returns the executable legacy `Calcit` body slice for `runner::run_fn` /
  /// `runner::run_fn_owned`, lazily synthesizing it via `OnceLock` on first
  /// legacy execution for closures created by `TypedIrEvaluator`.
  #[inline]
  pub fn runtime_body(&self) -> &[Calcit] {
    if !self.body.is_empty() {
      self.body.as_slice()
    } else if let Some(lazy) = &self.usage.lazy_body {
      lazy.get_or_init()
    } else {
      self.body.as_slice()
    }
  }
}

/// Lazily synthesized legacy `Calcit` body for closures created by `TypedIrEvaluator`.
///
/// Populated on first execution inside `runner::run_fn` / `runner::run_fn_owned` via
/// `OnceLock`, avoiding eager fallback AST allocation while preserving `Arc<CalcitFn>`
/// pointer identity (`identical?`).
pub struct LazyTypedFnBody {
  synth: Box<dyn Fn() -> Vec<Calcit> + Send + Sync>,
  cached: OnceLock<Vec<Calcit>>,
}

impl LazyTypedFnBody {
  pub fn new(synth: impl Fn() -> Vec<Calcit> + Send + Sync + 'static) -> Self {
    Self {
      synth: Box::new(synth),
      cached: OnceLock::new(),
    }
  }

  #[inline]
  pub fn get_or_init(&self) -> &[Calcit] {
    self.cached.get_or_init(|| (self.synth)()).as_slice()
  }
}

impl std::fmt::Debug for LazyTypedFnBody {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("LazyTypedFnBody")
      .field("initialized", &self.cached.get().is_some())
      .finish()
  }
}

#[derive(Debug, Clone, Default)]
pub struct CalcitFnUsageMeta {
  pub used_in_impl: bool,
  /// When set, this function was declared with `defwasm-import` and targets
  /// `(wit_interface, symbol)` on the Native host bridge.
  pub wasm_import: Option<(Arc<str>, Arc<str>)>,
  /// Generation-invalidated cache avoiding per-call `PROGRAM_CODE_DATA` RwLock checks.
  pub js_ffi_check: CachedJsFfiCheck,
  /// Optional lazily-synthesized legacy `Calcit` body for `TypedIrEvaluator` closures.
  pub lazy_body: Option<Arc<LazyTypedFnBody>>,
}

impl CalcitFnUsageMeta {
  pub fn with_lazy_body(synth: impl Fn() -> Vec<Calcit> + Send + Sync + 'static) -> Self {
    Self {
      lazy_body: Some(Arc::new(LazyTypedFnBody::new(synth))),
      ..Self::default()
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn counts_plain_args() {
    let args = CalcitFnArgs::Args(vec![1, 2, 3]);
    assert_eq!(args.param_len(), 3);
    assert_eq!(args.empty_arg_types().len(), 3);
    assert!(
      args
        .empty_arg_types()
        .iter()
        .all(|item| matches!(**item, CalcitTypeAnnotation::Dynamic))
    );
  }

  #[test]
  fn counts_marked_args_only_on_locals() {
    let args = CalcitFnArgs::MarkedArgs(vec![CalcitArgLabel::Idx(1), CalcitArgLabel::Idx(2), CalcitArgLabel::RestMark]);
    assert_eq!(args.param_len(), 2, "only locals should be counted toward arity");
    assert_eq!(args.empty_arg_types().len(), 2);
    assert!(
      args
        .empty_arg_types()
        .iter()
        .all(|item| matches!(**item, CalcitTypeAnnotation::Dynamic))
    );
  }

  #[test]
  fn counts_only_continuous_option_suffix() {
    let option_number = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    ));
    let types = vec![option_number.clone(), Arc::new(CalcitTypeAnnotation::String), option_number.clone()];
    assert_eq!(trailing_option_arg_count(&types, 3), 1);

    let types = vec![Arc::new(CalcitTypeAnnotation::Number), option_number.clone(), option_number];
    assert_eq!(trailing_option_arg_count(&types, 3), 2);
    assert_eq!(trailing_option_arg_count(&types, 4), 0, "partial metadata must keep exact arity");
  }

  #[test]
  fn caches_runtime_call_shape_from_typed_arguments() {
    let option_number = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    ));
    let args = CalcitFnArgs::Args(vec![1, 2, 3]);
    let shape = CalcitFnCallShape::from_parts(
      &args,
      &[Arc::new(CalcitTypeAnnotation::Number), option_number.clone(), option_number],
      false,
    );
    assert_eq!(shape.param_len(), 3);
    assert_eq!(shape.trailing_optionals(), 2);
    assert!(!shape.has_rest());
  }

  #[test]
  fn runtime_call_shape_combines_marked_and_typed_rest_evidence() {
    let marked = CalcitFnArgs::MarkedArgs(vec![CalcitArgLabel::Idx(1), CalcitArgLabel::RestMark, CalcitArgLabel::Idx(2)]);
    let marked_shape = CalcitFnCallShape::from_parts(&marked, &[], false);
    assert_eq!(marked_shape.param_len(), 2);
    assert!(marked_shape.has_rest());

    let typed = CalcitFnArgs::Args(vec![1]);
    assert!(CalcitFnCallShape::from_parts(&typed, std::slice::from_ref(&*crate::calcit::DYNAMIC_TYPE), true).has_rest());
  }

  #[test]
  fn restores_call_frame_without_dropping_captured_bindings() {
    let mut scope = CalcitScope::default();
    scope.insert_mut(1, Calcit::Number(42.0));
    let checkpoint = scope.frame_checkpoint();

    for value in 0..100_000 {
      scope.restore_frame(checkpoint);
      scope.insert_mut(2, Calcit::Number(value as f64));
      scope.insert_mut(3, Calcit::Number((value + 1) as f64));
    }

    assert_eq!(scope.0.len(), checkpoint + 2);
    assert_eq!(scope.get(1), Some(&Calcit::Number(42.0)));
    assert_eq!(scope.get(2), Some(&Calcit::Number(99_999.0)));
    assert_eq!(scope.get(3), Some(&Calcit::Number(100_000.0)));
  }

  #[test]
  fn parameter_shapes_track_required_and_rest_bindings() {
    let shape = ParamShape::from_tokens([ParamShapeToken::Binding, ParamShapeToken::RestMark, ParamShapeToken::Binding]);
    assert_eq!(shape.required, 1);
    assert_eq!(shape.optional, 0);
    assert!(shape.has_rest);
    assert!(shape.errors.is_empty());
  }

  #[test]
  fn parameter_shapes_report_malformed_marker_sequences() {
    let cases = [
      (
        vec![ParamShapeToken::LegacyOptionalMark, ParamShapeToken::Binding],
        "legacy `?` optional parameter marker was removed",
      ),
      (vec![ParamShapeToken::RestMark], "rest marker is missing"),
      (
        vec![ParamShapeToken::RestMark, ParamShapeToken::Binding, ParamShapeToken::Binding],
        "binding appears after",
      ),
      (
        vec![ParamShapeToken::RestMark, ParamShapeToken::Binding, ParamShapeToken::RestMark],
        "rest marker appears more than once",
      ),
    ];
    for (tokens, expected) in cases {
      let shape = ParamShape::from_tokens(tokens);
      assert!(shape.errors.iter().any(|error| error.contains(expected)), "{shape:?}");
    }
  }
}

/// Macro variant of Calcit data
#[derive(Debug, Clone)]
pub struct CalcitMacro {
  pub name: Arc<str>,
  /// where it was defined
  pub def_ns: Arc<str>,
  pub args: Arc<Vec<CalcitArgLabel>>,
  pub body: Arc<Vec<Calcit>>,
  pub signature: Arc<crate::calcit::MacroSignature>,
  /// Precomputed structural digest of `body` (0 when `body` is empty and identity falls back to `macro_id`).
  pub(crate) body_hash: Option<u64>,
  /// Precomputed digest of `signature`.
  pub(crate) signature_hash: u64,
  /// Precomputed cache bypass reason (`None` when eligible for call-site expansion caching).
  pub(crate) cache_bypass_reason: Option<&'static str>,
}

impl CalcitMacro {
  pub fn new(
    name: Arc<str>,
    def_ns: Arc<str>,
    args: Arc<Vec<CalcitArgLabel>>,
    body: Arc<Vec<Calcit>>,
    signature: Arc<crate::calcit::MacroSignature>,
  ) -> Self {
    let (body_hash, signature_hash, cache_bypass_reason) =
      crate::runner::macro_cache::precompute_macro_metadata(body.as_slice(), signature.as_ref());
    Self {
      name,
      def_ns,
      args,
      body,
      signature,
      body_hash,
      signature_hash,
      cache_bypass_reason,
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopePair {
  pub key: u16,
  pub value: Calcit,
}

impl Display for ScopePair {
  fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
    write!(f, "{}: {}", self.key, self.value)
  }
}

/// scope backed by a contiguous Vec for cache-friendly reverse linear scan
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CalcitScope(Vec<ScopePair>);

const MAX_POOLED_SCOPES: usize = 128;
const MAX_POOLED_SCOPE_CAPACITY: usize = 256;

thread_local! {
  static SCOPE_VEC_POOL: RefCell<Vec<Vec<ScopePair>>> = RefCell::new(Vec::with_capacity(32));
}

/// RAII wrapper returning a `CalcitScope`'s backing `Vec<ScopePair>` to the thread-local pool on drop.
pub(crate) struct PooledScope(CalcitScope);

impl PooledScope {
  #[inline]
  pub(crate) fn checkout_from_parent(parent: &CalcitScope, extra_capacity: usize) -> Self {
    let needed = parent.0.len() + extra_capacity;
    let mut vars = SCOPE_VEC_POOL
      .with(|pool| pool.borrow_mut().pop())
      .unwrap_or_else(|| Vec::with_capacity(needed.max(8)));
    vars.clear();
    if vars.capacity() < needed {
      vars.reserve(needed - vars.capacity());
    }
    vars.extend_from_slice(&parent.0);
    Self(CalcitScope(vars))
  }
}

impl std::ops::Deref for PooledScope {
  type Target = CalcitScope;

  #[inline(always)]
  fn deref(&self) -> &Self::Target {
    &self.0
  }
}

impl std::ops::DerefMut for PooledScope {
  #[inline(always)]
  fn deref_mut(&mut self) -> &mut Self::Target {
    &mut self.0
  }
}

impl Drop for PooledScope {
  #[inline]
  fn drop(&mut self) {
    let mut vars = std::mem::take(&mut self.0.0);
    if vars.capacity() > 0 && vars.capacity() <= MAX_POOLED_SCOPE_CAPACITY {
      vars.clear();
      SCOPE_VEC_POOL.with(|pool| {
        let mut p = pool.borrow_mut();
        if p.len() < MAX_POOLED_SCOPES {
          p.push(vars);
        }
      });
    }
  }
}

impl CalcitScope {
  #[inline(always)]
  pub fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  #[inline(always)]
  pub(crate) fn as_slice(&self) -> &[ScopePair] {
    &self.0
  }

  pub(crate) fn from_slice(pairs: &[ScopePair]) -> Self {
    Self(pairs.to_vec())
  }

  /// Capture the current end of a lexical frame before adding call-local bindings.
  #[inline(always)]
  pub(crate) fn frame_checkpoint(&self) -> usize {
    self.0.len()
  }

  /// Drop bindings added after a frame checkpoint while preserving captured scope.
  #[inline(always)]
  pub(crate) fn restore_frame(&mut self, checkpoint: usize) {
    self.0.truncate(checkpoint);
  }

  /// Overwrite the value of an existing binding slot in place (used on `recur`).
  #[inline(always)]
  pub(crate) fn overwrite_value_at(&mut self, slot: usize, value: Calcit) {
    self.0[slot].value = value;
  }

  /// load value of a symbol from the scope (reverse scan for shadowing)
  #[inline(always)]
  pub fn get(&self, key: u16) -> Option<&Calcit> {
    for pair in self.0.iter().rev() {
      if pair.key == key {
        return Some(&pair.value);
      }
    }
    None
  }

  pub fn from_parent(parent: &Self, extra_capacity: usize) -> Self {
    let mut vars = Vec::with_capacity(parent.0.len() + extra_capacity);
    vars.extend_from_slice(&parent.0);
    Self(vars)
  }

  pub fn get_by_name(&self, s: &str) -> Option<&Calcit> {
    if self.0.is_empty() {
      return None;
    }
    self.get(CalcitLocal::lookup_sym(s)?)
  }

  /// mutable insertion of variable
  #[inline(always)]
  pub fn insert_mut(&mut self, key: u16, value: Calcit) {
    self.0.push(ScopePair { key, value });
  }

  pub fn get_names(&self) -> String {
    CalcitLocal::format_names(self.0.iter().map(|pair| pair.key))
  }
}
