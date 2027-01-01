use std::{
  cell::{Cell, RefCell},
  cmp::Ordering,
  collections::{HashMap, HashSet},
  fmt,
  hash::{Hash, Hasher},
  sync::Arc,
};

use std::thread_local;

use cirru_edn::{Edn, EdnListView, EdnMapView, EdnSetView, EdnTag};

use super::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitEnumValue, CalcitFn, CalcitImpl, CalcitImport, CalcitList, CalcitProc, CalcitStructDef,
  CalcitStructValue, CalcitSymbolInfo, CalcitSyntax, CalcitTrait, CalcitUnionDef,
};
use std::sync::LazyLock;
#[cfg(test)]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

mod compatibility;
mod conversion;
mod fn_type;
mod nominal_source;
mod parsing;
mod relations;
mod resolution;
mod runtime;

#[allow(unused_imports)]
use self::{fn_type::*, nominal_source::*, relations::*, runtime::*};
#[allow(unused_imports)]
use super::{CalcitCallKind, ProcArity, compare, trailing_option_arg_count, type_refs};

pub(crate) use self::compatibility::TupleLiteralIndexError;
pub(crate) use self::fn_type::SpreadCallArgsError;
pub use self::fn_type::{CalcitFnTypeAnnotation, FnOpenReason, FnOpenReasonNote, SchemaKind};
pub use self::nominal_source::declared_type_form;
pub use self::nominal_source::resolve_type_def_from_code;
pub(crate) use self::nominal_source::{code_declares_data_definition, code_resolves_to_nominal_type_def, dedup_generic_names};
pub(crate) use self::relations::{
  CallTypeProof, GenericBindContext, OpenPeerJoinOptions, StructuralJoinContext, StructuralJoinOutcome, SubtypeContext,
  TraitImplContext, bind_generic_vars_with, build_type_var_subst, collect_bare_type_var_names, collect_raw_type_var_names,
  collect_template_type_var_names, family_of_bound_trait, finalize_nominal_generic_args, free_type_variable_names,
  insert_type_var_binding, instantiate_nominal_member_type, instantiate_poly_fn_with, is_subtype_with, join_nominal_family,
  join_open_peer_supertype, join_structural_with, join_type_slices_with, lexical_type_variables_in_forms, lookup_type_var_binding,
  lookup_type_var_bounds, mentions_any_type_var, proves_trait_bound, same_data_schema_annotation,
  synthesize_fs_read_dir_type_from_prototypes, synthesize_fs_read_dir_type_with, type_implements_trait_with, types_equivalent_with,
  unsolved_generic_names,
};
pub use self::relations::{TypeBoundaryReason, TypeProof};
pub use self::runtime::{
  brief_type_of_value, collect_runtime_type_bindings, infer_runtime_value_type, validate_runtime_generic_where_bounds,
  value_matches_type_annotation,
};
pub(crate) use self::runtime::{is_native_ffi_resource_ref, is_native_ffi_resource_value};

static LEXICAL_TYPE_BINDER: AtomicU64 = AtomicU64::new(0);

/// Extract the namespace portion of a qualified `ns/def` definition ref.
pub(crate) fn def_ref_ns(def_ref: Option<&str>) -> Option<&str> {
  def_ref
    .and_then(|r| r.rsplit_once('/').map(|(ns, _)| ns))
    .filter(|ns| !ns.is_empty())
}

/// Alpha-renamed binder keys are internal; all public rendering uses the source name.
pub(crate) fn source_type_variable(name: &str) -> &str {
  if name.starts_with("#lexical:") {
    name.split_once('\0').map_or(name, |(_, source)| source)
  } else {
    name
  }
}

fn fresh_lexical_type_variable(name: &str) -> Arc<str> {
  let binder = LEXICAL_TYPE_BINDER.fetch_add(1, AtomicOrdering::Relaxed);
  Arc::from(format!("#lexical:{binder}\0{}", source_type_variable(name)))
}

pub(crate) fn has_lexical_type_variables(types: &[Arc<CalcitTypeAnnotation>]) -> bool {
  free_type_variable_names(types)
    .iter()
    .any(|name| name.starts_with("#lexical:") && name.contains('\0'))
}

#[cfg(test)]
type LookupFn = fn(&str, &str) -> Option<Calcit>;
#[cfg(test)]
static TEST_LOOKUP_DEF_CODE: OnceLock<LookupFn> = OnceLock::new();

#[cfg(test)]
pub(crate) fn set_def_code_lookup_hook_for_test(code_lookup: LookupFn) {
  let _ = TEST_LOOKUP_DEF_CODE.set(code_lookup);
}

thread_local! {
  static TYPE_ANNOTATION_WARNING_CONTEXT: RefCell<Vec<Arc<str>>> = const { RefCell::new(vec![]) };
  /// Global type-slot registry: maps slot names to their bound type annotations.
  /// A slot is declared via `deftype-slot`; the optional value is retained for legacy snapshots.
  static TYPE_SLOTS: RefCell<HashMap<Arc<str>, Option<Arc<CalcitTypeAnnotation>>>> = RefCell::new(HashMap::new());
  /// Entry-level type-slot bindings loaded from the selected `entries.<name>.type-slots` before preprocessing begins.
  static ENTRY_TYPE_SLOTS: RefCell<HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>> = RefCell::new(HashMap::new());
}

pub fn with_type_annotation_warning_context<T>(label: impl Into<Arc<str>>, f: impl FnOnce() -> T) -> T {
  TYPE_ANNOTATION_WARNING_CONTEXT.with(|stack| stack.borrow_mut().push(label.into()));
  let result = f();
  TYPE_ANNOTATION_WARNING_CONTEXT.with(|stack| {
    stack.borrow_mut().pop();
  });
  result
}

fn current_type_annotation_warning_context() -> Option<Arc<str>> {
  TYPE_ANNOTATION_WARNING_CONTEXT.with(|stack| stack.borrow().last().cloned())
}

pub(crate) fn current_type_annotation_namespace() -> Option<Arc<str>> {
  current_type_annotation_warning_context().and_then(|label| label.rsplit_once('/').map(|(namespace, _)| Arc::from(namespace)))
}

// ---------------------------------------------------------------------------
// Type-slot public API
// ---------------------------------------------------------------------------

/// Declare a type slot. Returns Err if the slot name is already declared.
pub fn register_type_slot(name: Arc<str>) -> Result<(), String> {
  TYPE_SLOTS.with(|slots| {
    let mut map = slots.borrow_mut();
    if map.contains_key(&name) {
      return Err(format!("type slot already declared: {name}"));
    }
    map.insert(name, None);
    Ok(())
  })
}

/// Number of currently declared type slots in this thread's registry.
pub(crate) fn declared_type_slots_len() -> usize {
  TYPE_SLOTS.with(|slots| slots.borrow().len())
}

/// Replace entry-level type-slot bindings with a validated configuration map.
/// Values are full `namespace/definition` paths, or `:dynamic` for an explicit opt-out.
pub fn configure_entry_type_slots(bindings: &HashMap<String, String>) -> Result<(), String> {
  let mut configured: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::with_capacity(bindings.len());
  for (raw_name, raw_type_path) in bindings {
    let name = raw_name.trim().trim_start_matches(':');
    if name.is_empty() {
      return Err("type slot name cannot be empty".to_owned());
    }

    let type_path = raw_type_path.trim();
    let annotation = if matches!(type_path, ":dynamic" | "dynamic") {
      crate::calcit::DYNAMIC_TYPE.clone()
    } else {
      let Some((ns, def)) = type_path.rsplit_once('/') else {
        return Err(format!(
          "type slot `{name}` expected a full `namespace/definition` type path, got `{type_path}`"
        ));
      };
      if ns.is_empty() || def.is_empty() {
        return Err(format!(
          "type slot `{name}` expected a full `namespace/definition` type path, got `{type_path}`"
        ));
      }
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(type_path), Arc::new(vec![])))
    };
    configured.insert(Arc::from(name), annotation);
  }

  ENTRY_TYPE_SLOTS.with(|slots| *slots.borrow_mut() = configured);
  super::data_shape::clear_local_field_write_shapes();
  Ok(())
}

/// Entry-level bindings are thread-local; a worker thread that preprocesses the
/// selected entry (such as codegen) reinstalls them with `install_entry_type_slots`.
pub fn entry_type_slots() -> HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> {
  ENTRY_TYPE_SLOTS.with(|slots| slots.borrow().clone())
}

/// Replaces this thread's entry-level bindings with ones captured by `entry_type_slots`.
pub fn install_entry_type_slots(bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>) {
  ENTRY_TYPE_SLOTS.with(|slots| *slots.borrow_mut() = bindings);
  super::data_shape::clear_local_field_write_shapes();
}

/// Look up the type bound to a slot from the selected entry configuration.
pub fn resolve_type_slot(name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let entry_value = ENTRY_TYPE_SLOTS.with(|slots| slots.borrow().get(name).cloned());
  if let Some(binding) = entry_value {
    // Keep nominal declarations and explicit aliases symbolic. Only a value
    // representative without a schema uses ordinary compiled-source inference.
    if let CalcitTypeAnnotation::TypeRef(path, args) = binding.as_ref()
      && args.is_empty()
      && let Some((ns, def)) = path.rsplit_once('/')
      && !is_type_alias_definition(path)
      && crate::snapshot::schema_annotation_is_missing(&crate::program::lookup_def_schema(ns, def))
      && binding.resolve_to_enum().is_none()
      && binding.resolve_to_struct().is_none()
      && let Some(inferred) = crate::runner::preprocess::infer_static_definition_type(ns, def)
      && !matches!(inferred.as_ref(), CalcitTypeAnnotation::Dynamic)
    {
      return Some(inferred);
    }
    return Some(binding);
  }
  TYPE_SLOTS.with(|slots| slots.borrow().get(name).and_then(|v| v.clone()))
}

/// Clear all type slots. Called at program startup/shutdown to avoid stale state across runs.
pub fn clear_type_slots() {
  super::data_shape::clear_local_field_write_shapes();
  TYPE_SLOTS.with(|slots| slots.borrow_mut().clear());
  ENTRY_TYPE_SLOTS.with(|slots| slots.borrow_mut().clear());
}

pub(crate) struct TypeSlotDeclarationsCheckpoint {
  previous: HashMap<Arc<str>, Option<Arc<CalcitTypeAnnotation>>>,
  committed: bool,
}

impl TypeSlotDeclarationsCheckpoint {
  pub(crate) fn commit(mut self) {
    let previous = std::mem::take(&mut self.previous);
    if !previous.is_empty() {
      TYPE_SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        for (name, value) in previous {
          slots.entry(name).or_insert(value);
        }
      });
    }
    self.committed = true;
  }
}

impl Drop for TypeSlotDeclarationsCheckpoint {
  fn drop(&mut self) {
    if !self.committed {
      TYPE_SLOTS.with(|slots| *slots.borrow_mut() = std::mem::take(&mut self.previous));
    }
  }
}

/// Rebuild declarations during a source audit, then restore the ordinary registry
/// unless [`TypeSlotDeclarationsCheckpoint::commit`] is called.
/// Entry bindings remain active throughout the audit.
pub(crate) fn checkpoint_type_slot_declarations() -> TypeSlotDeclarationsCheckpoint {
  TypeSlotDeclarationsCheckpoint {
    previous: TYPE_SLOTS.with(|slots| std::mem::take(&mut *slots.borrow_mut())),
    committed: false,
  }
}

fn truncate_type_form_preview(raw: &str) -> String {
  const LIMIT: usize = 160;
  if raw.chars().count() > LIMIT {
    let truncated = raw.chars().take(LIMIT).collect::<String>();
    format!("{truncated}…")
  } else {
    raw.to_owned()
  }
}

fn emit_legacy_fn_type_syntax_warning(schema_hint: &str, form: &Calcit) {
  let preview = truncate_type_form_preview(&form.turn_string());
  if let Some(label) = current_type_annotation_warning_context() {
    eprintln!(
      "[Warn] legacy fn type syntax is no longer supported at {label} for `{preview}`, use `{schema_hint}` schema map form instead"
    );
  } else {
    eprintln!("[Warn] legacy fn type syntax is no longer supported for `{preview}`, use `{schema_hint}` schema map form instead");
  }
}

fn lookup_runtime_ready_registered(ns: &str, def: &str) -> Option<Calcit> {
  crate::program::lookup_runtime_ready(ns, def)
}

fn lookup_def_code_registered(ns: &str, def: &str) -> Option<Calcit> {
  #[cfg(test)]
  if let Some(lookup) = TEST_LOOKUP_DEF_CODE.get() {
    return lookup(ns, def);
  }
  crate::program::lookup_def_code(ns, def)
}

/// Look up a definition's schema type annotation by namespace and definition name.
/// Returns `None` if the schema is `Dynamic`.
fn lookup_schema_registered(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let schema = crate::program::lookup_def_schema(ns, def);
  if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
    None
  } else {
    Some(schema)
  }
}

// `AnyFn` and `AnyStruct` (#2594) are the bare family types written
// on purpose. They parse to these shared nodes, so every relation treats them
// exactly like `Fn` and `Struct`; the node identity keeps the spelling
// for serialization and lets `E_BROAD_TYPE` skip them, as `DYNAMIC_TYPE` does
// for omitted container arguments.
static ANY_FN_TYPE: LazyLock<Arc<CalcitTypeAnnotation>> = LazyLock::new(|| Arc::new(CalcitTypeAnnotation::DynFn));
static ANY_STRUCT_TYPE: LazyLock<Arc<CalcitTypeAnnotation>> =
  LazyLock::new(|| Arc::new(CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::Struct)));

/// Resolve a TypeRef name (formatted as "ns/def") as a type alias.
///
/// A `deftype` definition expands to its declared type, with `args` bound to
/// its generics; missing arguments read as Dynamic (arity is reported by
/// `validate_applied_type_args`). Any other definition with a non-Dynamic
/// schema still serves as a value-style alias for compatibility.
fn resolve_type_ref_as_schema(name: &str, args: &[Arc<CalcitTypeAnnotation>]) -> Option<Arc<CalcitTypeAnnotation>> {
  let (ns, def) = name.split_once('/')?;
  if let Some(alias) = lookup_def_code_registered(ns, def).and_then(|code| type_alias_from_code(&code)) {
    return Some(alias.expand(ns, args));
  }
  let schema = lookup_schema_registered(ns, def)?;
  Some(super::type_refs::qualify_namespace_type_refs(schema, ns))
}

/// A `deftype` declaration read from definition source.
pub(crate) struct TypeAliasDecl {
  pub generics: Vec<Arc<str>>,
  pub body: Calcit,
}

impl TypeAliasDecl {
  /// The aliased type with `args` substituted for the generics.
  pub(crate) fn expand(&self, ns: &str, args: &[Arc<CalcitTypeAnnotation>]) -> Arc<CalcitTypeAnnotation> {
    let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&declared_type_form(&self.body), &self.generics);
    let parsed = super::type_refs::qualify_namespace_type_refs(parsed, ns);
    self.substitute_generics(parsed, args)
  }

  fn substitute_generics(&self, parsed: Arc<CalcitTypeAnnotation>, args: &[Arc<CalcitTypeAnnotation>]) -> Arc<CalcitTypeAnnotation> {
    if self.generics.is_empty() {
      return parsed;
    }
    let bindings: TypeBindings = self
      .generics
      .iter()
      .enumerate()
      .map(|(index, name)| (name.clone(), args.get(index).cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone())))
      .collect();
    parsed.substitute_type_vars(&bindings)
  }
}

/// Whether `name` ("ns/def") is declared with `deftype`.
pub(crate) fn is_type_alias_definition(name: &str) -> bool {
  type_alias_declaration(name).is_some()
}

/// The `deftype` declaration behind `name` ("ns/def"), if any.
pub(crate) fn type_alias_declaration(name: &str) -> Option<TypeAliasDecl> {
  let (ns, def) = name.trim_start_matches('\'').split_once('/')?;
  lookup_def_code_registered(ns, def).and_then(|code| type_alias_from_code(&code))
}

fn is_deftype_head(head: &Calcit) -> bool {
  matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "deftype")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "deftype")
}

/// Read `(deftype Name body)` or `(deftype Name (:generics A B) body)` from
/// definition source without evaluating it; `quote`, thunk and `def`
/// wrappers are peeled as for `defunion`.
pub(crate) fn type_alias_from_code(code: &Calcit) -> Option<TypeAliasDecl> {
  match code {
    Calcit::Thunk(thunk) => type_alias_from_code(thunk.get_code()),
    Calcit::List(items) => {
      let head = items.first()?;
      if matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _)) || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
      {
        return type_alias_from_code(items.get(1)?);
      }
      if is_def_head(head) {
        return type_alias_from_code(items.get(2)?);
      }
      if !is_deftype_head(head) {
        return None;
      }
      match items.len() {
        3 => Some(TypeAliasDecl {
          generics: vec![],
          body: items.get(2)?.to_owned(),
        }),
        4 => Some(TypeAliasDecl {
          generics: deftype_generics(items.get(2)?)?,
          body: items.get(3)?.to_owned(),
        }),
        _ => None,
      }
    }
    _ => None,
  }
}

/// The names in a `(:generics A B)` clause.
fn deftype_generics(form: &Calcit) -> Option<Vec<Arc<str>>> {
  let Calcit::List(items) = form else { return None };
  if !matches!(items.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "generics") {
    return None;
  }
  items
    .iter()
    .skip(1)
    .map(|item| match item {
      Calcit::Symbol { sym, .. } => Some(sym.to_owned()),
      _ => None,
    })
    .collect()
}

thread_local! {
  static IMPORT_RESOLUTION_STACK: RefCell<Vec<(Arc<str>, Arc<str>)>> = const { RefCell::new(vec![]) };
  /// TypeRef arity validation may parse the same nominal definition that is
  /// currently being built (for example, an enum containing itself). Keep the
  /// recursive edge symbolic while still validating the outer application.
  static TYPE_REF_ARITY_RESOLUTION_STACK: RefCell<HashSet<Arc<str>>> = RefCell::new(HashSet::new());
  /// Alias and slot expansion are relation-local. These stacks prevent a
  /// malformed alias graph from recursively re-entering the same symbolic
  /// edge while keeping independent compatibility checks isolated.
  static TYPE_RELATION_SLOT_STACK: RefCell<HashSet<Arc<str>>> = RefCell::new(HashSet::new());
  static COMPATIBILITY_RELATION_VISITS: Cell<Option<usize>> = const { Cell::new(None) };
  /// Union pairs currently being related (#2687). Recursive unions reach the
  /// same `(actual, expected, mode)` pair again through their members; such a
  /// pair is assumed to hold (coinductively), so the relation terminates
  /// instead of recursing until the Rust stack overflows.
  static UNION_RELATION_ASSUMPTIONS: RefCell<HashSet<UnionRelationKey>> = RefCell::new(HashSet::new());
  /// Union/trait pairs currently being checked for closed-union trait propagation.
  static UNION_TRAIT_ASSUMPTIONS: RefCell<HashSet<UnionTraitKey>> = RefCell::new(HashSet::new());
}

pub static DYNAMIC_TYPE: LazyLock<Arc<CalcitTypeAnnotation>> = LazyLock::new(|| Arc::new(CalcitTypeAnnotation::Dynamic));
pub static NEVER_TYPE: LazyLock<Arc<CalcitTypeAnnotation>> = LazyLock::new(|| Arc::new(CalcitTypeAnnotation::Never));
pub static EMPTY_TYPE_ARGS: LazyLock<Arc<Vec<Arc<CalcitTypeAnnotation>>>> = LazyLock::new(|| Arc::new(Vec::new()));

pub type TypeBindings = HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>;

#[derive(Default)]
struct FnSchemaFields<'a> {
  has_any: bool,
  generics: Option<&'a Calcit>,
  where_clause: Option<&'a Calcit>,
  args: Option<&'a Calcit>,
  returns: Option<&'a Calcit>,
  rest: Option<&'a Calcit>,
  kind: Option<&'a Calcit>,
  features: Option<&'a Calcit>,
  async_invocation: Option<&'a Calcit>,
  open: Option<&'a Calcit>,
  guard: Option<&'a Calcit>,
  cases: Option<&'a Calcit>,
}

pub(crate) const ASYNC_INVOCATION_FEATURE: &str = "$async-invocation";
/// Marks a callback slot whose callee calls the callback only while it runs;
/// the slot accepts callables with any effect feature (#2726).
pub const PASS_EFFECTS_FEATURE: &str = "pass";
/// Effect features that follow subtyping between `Fn` types (#2726).
const EFFECT_FEATURES: [&str; 2] = ["state", "io"];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CalcitGenericBound {
  pub name: Arc<str>,
  pub traits: Arc<Vec<Arc<CalcitTrait>>>,
}

impl PartialOrd for CalcitGenericBound {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for CalcitGenericBound {
  fn cmp(&self, other: &Self) -> Ordering {
    self
      .name
      .cmp(&other.name)
      .then_with(|| super::compare::compare_trait_sequences(&self.traits, &other.traits))
  }
}

impl CalcitGenericBound {
  pub fn as_type_annotation(&self) -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::TraitSet(self.traits.clone()))
  }

  pub fn to_brief_string(&self) -> String {
    let rendered = self.traits.iter().map(|t| t.name.to_string()).collect::<Vec<_>>().join(" + ");
    format!("'{}: {rendered}", source_type_variable(&self.name))
  }
}

/// Width-specific numeric evidence carried by the type system while runtime values remain numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CalcitNumericRefinement {
  Int8,
  UInt8,
  Int16,
  UInt16,
  Int32,
  UInt32,
  Int64,
  UInt64,
  Float32,
  Float64,
  Char,
}

impl CalcitNumericRefinement {
  pub fn canonical_name(self) -> &'static str {
    match self {
      Self::Int8 => "Int8",
      Self::UInt8 => "UInt8",
      Self::Int16 => "Int16",
      Self::UInt16 => "UInt16",
      Self::Int32 => "Int32",
      Self::UInt32 => "UInt32",
      Self::Int64 => "Int64",
      Self::UInt64 => "UInt64",
      Self::Float32 => "Float32",
      Self::Float64 => "Float64",
      Self::Char => "Char",
    }
  }

  pub fn tag_name(self) -> &'static str {
    match self {
      Self::Int8 => "int8",
      Self::UInt8 => "uint8",
      Self::Int16 => "int16",
      Self::UInt16 => "uint16",
      Self::Int32 => "int32",
      Self::UInt32 => "uint32",
      Self::Int64 => "int64",
      Self::UInt64 => "uint64",
      Self::Float32 => "float32",
      Self::Float64 => "float64",
      Self::Char => "char",
    }
  }

  pub fn from_name(name: &str) -> Option<Self> {
    match name.trim_start_matches(':') {
      "int8" | "Int8" => Some(Self::Int8),
      "uint8" | "UInt8" => Some(Self::UInt8),
      "int16" | "Int16" => Some(Self::Int16),
      "uint16" | "UInt16" => Some(Self::UInt16),
      "int32" | "Int32" => Some(Self::Int32),
      "uint32" | "UInt32" => Some(Self::UInt32),
      "int64" | "Int64" => Some(Self::Int64),
      "uint64" | "UInt64" => Some(Self::UInt64),
      "float32" | "Float32" => Some(Self::Float32),
      "float64" | "Float64" => Some(Self::Float64),
      "char" | "Char" => Some(Self::Char),
      _ => None,
    }
  }

  pub fn accepts(self, value: f64) -> bool {
    match self {
      Self::Int8 => value.is_finite() && value.fract() == 0.0 && (-128.0..=127.0).contains(&value),
      Self::UInt8 => value.is_finite() && value.fract() == 0.0 && (0.0..=255.0).contains(&value),
      Self::Int16 => value.is_finite() && value.fract() == 0.0 && (-32768.0..=32767.0).contains(&value),
      Self::UInt16 => value.is_finite() && value.fract() == 0.0 && (0.0..=65535.0).contains(&value),
      Self::Int32 => value.is_finite() && value.fract() == 0.0 && (-2147483648.0..=2147483647.0).contains(&value),
      Self::UInt32 => value.is_finite() && value.fract() == 0.0 && (0.0..=4294967295.0).contains(&value),
      Self::Int64 => value.is_finite() && value.fract() == 0.0 && (-9007199254740991.0..=9007199254740991.0).contains(&value),
      Self::UInt64 => value.is_finite() && value.fract() == 0.0 && (0.0..=9007199254740991.0).contains(&value),
      Self::Float32 => !value.is_nan() && (value as f32) as f64 == value,
      Self::Float64 => true,
      Self::Char => {
        value.is_finite() && value.fract() == 0.0 && (0.0..=1_114_111.0).contains(&value) && char::from_u32(value as u32).is_some()
      }
    }
  }

  pub fn is_closed_arithmetic(self) -> bool {
    matches!(
      self,
      Self::Int32 | Self::UInt32 | Self::Int64 | Self::UInt64 | Self::Float32 | Self::Float64
    )
  }

  pub fn is_unsigned_integer(self) -> bool {
    matches!(self, Self::UInt8 | Self::UInt16 | Self::UInt32 | Self::UInt64)
  }

  pub fn infer_closed_arithmetic<'a>(
    operands: impl IntoIterator<Item = ClosedNumericOperand<'a>>,
    disallow_unsigned: bool,
  ) -> Option<Self> {
    let mut shared: Option<Self> = None;
    let mut literals: Vec<f64> = Vec::new();
    let mut count = 0usize;

    for operand in operands {
      count += 1;
      match operand {
        ClosedNumericOperand::Literal(n) => literals.push(n),
        ClosedNumericOperand::Typed(ty) => {
          let CalcitTypeAnnotation::Numeric(refinement) = ty else {
            return None;
          };
          if !refinement.is_closed_arithmetic() {
            return None;
          }
          match shared {
            None => shared = Some(*refinement),
            Some(existing) if existing == *refinement => {}
            Some(_) => return None,
          }
        }
      }
    }

    if count == 0 {
      return None;
    }
    let refinement = shared?;
    if disallow_unsigned && refinement.is_unsigned_integer() {
      return None;
    }
    literals.iter().all(|n| refinement.accepts(*n)).then_some(refinement)
  }
}

#[derive(Debug, Clone, Copy)]
pub enum ClosedNumericOperand<'a> {
  Literal(f64),
  Typed(&'a CalcitTypeAnnotation),
}

/// Closed set of open nominal / meta-definition family markers that do not carry
/// a concrete definition payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OpenTypeFamily {
  /// Any nominal struct value (`Struct` / `AnyStruct`).
  Struct,
  /// Any nominal enum value (`Enum`).
  Enum,
  /// Any `defstruct` definition value (`StructDef`).
  StructDef,
  /// Any `defenum` definition value (`EnumDef`).
  EnumDef,
  /// Any `defunion` definition value (`UnionDef`).
  UnionDef,
  /// Any `deftrait` definition value (`Trait`).
  TraitDef,
  /// Any `defimpl` definition value (`Impl`).
  ImplDef,
  /// Recursive closed wire value produced by `encode-map-as` (`:encoded-data`).
  EncodedData,
}

impl OpenTypeFamily {
  /// Lowercase kebab-case tag name used in runtime representations and diagnostics.
  pub const fn tag_name(self) -> &'static str {
    match self {
      Self::Struct => "struct",
      Self::Enum => "enum",
      Self::StructDef => "struct-def",
      Self::EnumDef => "enum-def",
      Self::UnionDef => "union-def",
      Self::TraitDef => "trait",
      Self::ImplDef => "impl",
      Self::EncodedData => "encoded-data",
    }
  }

  /// Canonical PascalCase source type symbol name, when one exists.
  pub const fn symbol_name(self) -> Option<&'static str> {
    match self {
      Self::Struct => Some("Struct"),
      Self::Enum => Some("Enum"),
      Self::StructDef => Some("StructDef"),
      Self::EnumDef => Some("EnumDef"),
      Self::UnionDef => Some("UnionDef"),
      Self::TraitDef => Some("Trait"),
      Self::ImplDef => Some("Impl"),
      Self::EncodedData => None,
    }
  }

  /// Whether this family represents a first-class definition/meta value
  /// (`StructDef`, `EnumDef`, `UnionDef`, `Trait`, `Impl`).
  pub const fn is_def_meta(self) -> bool {
    matches!(
      self,
      Self::StructDef | Self::EnumDef | Self::UnionDef | Self::TraitDef | Self::ImplDef
    )
  }

  /// Parse a lowercase tag spelling into an `OpenTypeFamily`.
  pub fn from_tag_name(name: &str) -> Option<Self> {
    match name.trim_start_matches(':') {
      "struct" | "record" => Some(Self::Struct),
      "enum" => Some(Self::Enum),
      "struct-def" => Some(Self::StructDef),
      "enum-def" => Some(Self::EnumDef),
      "union-def" => Some(Self::UnionDef),
      "trait" => Some(Self::TraitDef),
      "impl" => Some(Self::ImplDef),
      "encoded-data" => Some(Self::EncodedData),
      _ => None,
    }
  }
}

/// Unified representation of type annotations propagated through preprocessing
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalcitTypeAnnotation {
  /// Internal bottom evidence: no value occupies this inferred payload slot.
  /// Unlike Dynamic, it supplies no evidence to bind a generic variable.
  Never,
  Bool,
  Number,
  /// A statically checked width/range refinement whose runtime value remains `Calcit::Number`.
  Numeric(CalcitNumericRefinement),
  String,
  Symbol,
  Tag,
  /// List type with element type annotation
  /// `List Dynamic` for dynamic list, `List<T>` for typed list
  List(Arc<CalcitTypeAnnotation>),
  /// Fixed-length list with one type per position, e.g. `Tuple Number String`.
  /// The runtime value stays a plain List.
  Tuple(Arc<Vec<Arc<CalcitTypeAnnotation>>>),
  /// Map type with key and value type annotations
  Map(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>),
  /// function type without a known signature
  DynFn,
  /// A receiver-dependent method selector, without a standalone function signature.
  Method,
  Fn(Arc<CalcitFnTypeAnnotation>),
  /// Compile-time macro contract. Unlike `Fn`, its inputs describe raw syntax
  /// and its output describes the semantic value produced after expansion.
  Macro(Arc<MacroSignature>),
  /// A macro-body local whose value is an unevaluated syntax node.
  Syntax(Arc<MacroSyntaxType>),
  /// Hashset type
  Set(Arc<CalcitTypeAnnotation>),
  Ref(Arc<CalcitTypeAnnotation>, FnOpenReasonNote),
  Buffer,
  /// Mutable append-only list with element type annotation
  /// `BufList Dynamic` for dynamic buf-list, `BufList<T>` for typed buf-list
  BufList(Arc<CalcitTypeAnnotation>),
  CirruQuote,
  /// Variadic parameter type constraint (for & args)
  Variadic(Arc<CalcitTypeAnnotation>),
  /// Closed untagged union value type (`defunion` / `BranchJoin`).
  Union(Arc<CalcitUnionDef>),
  /// Open nominal or meta-definition family marker without a concrete payload.
  OpenFamily(OpenTypeFamily),
  /// No checking at static analaysis time
  Dynamic,
  /// A JavaScript FFI `JsNullish<T>` boundary value (`null`/`undefined` or `T`),
  /// distinct from the nominal Calcit `Option<T>` enum.
  Nullable(Arc<CalcitTypeAnnotation>),
  /// A JavaScript FFI `JsPromise<T>` host handle representing a JS Promise that resolves to `T`.
  /// Restricted to `js-ffi-boundary` and unwrapped to `T` by `calcit.js/js-await`.
  JsPromise(Arc<CalcitTypeAnnotation>),
  /// Struct type definition, optionally with applied generic arguments.
  /// `args` is empty when used as a bare type annotation (no generics applied).
  Struct(Arc<CalcitStructDef>, Arc<Vec<Arc<CalcitTypeAnnotation>>>),
  /// Enum type definition, optionally with applied generic arguments.
  Enum(Arc<CalcitEnumDef>, Arc<Vec<Arc<CalcitTypeAnnotation>>>),
  /// First-class definition value produced by `defstruct`.
  StructDef(Arc<CalcitStructDef>),
  /// First-class definition value produced by `defenum`.
  EnumDef(Arc<CalcitEnumDef>),
  /// First-class trait definition value produced by `deftrait` (distinct from `TraitSet` capability bounds).
  TraitDef(Arc<CalcitTrait>),
  /// First-class impl definition value produced by `defimpl`.
  ImplDef(Arc<CalcitImpl>),
  /// Generic type variable, e.g. 'T
  TypeVar(Arc<str>),
  /// Named type reference kept as source-level syntax, e.g. `'Result` or `(:: 'Result 'T 'E)`.
  ///
  /// This is used when a schema references another named definition but the annotation should
  /// remain a symbolic reference instead of collapsing into a generic variable or eagerly
  /// resolving into a concrete struct/enum definition.
  TypeRef(Arc<str>, Arc<Vec<Arc<CalcitTypeAnnotation>>>),
  /// Object-safe fat-pointer trait object `(Dyn Trait)`
  DynTrait(Arc<CalcitTrait>),
  /// One or more trait constraints recorded in order (single-trait constraints are a 1-element `TraitSet`)
  TraitSet(Arc<Vec<Arc<CalcitTrait>>>),
  /// Legacy nil sentinel. New APIs should prefer Option/Result or Unit.
  Nil,
  /// Unit type for side-effectful functions without a domain value.
  Unit,
  /// JavaScript FFI host value (opaque to the Calcit type system)
  JsObject,
  /// Opaque native FFI resource handle managed by the `resource-v1` lease protocol.
  /// Non-serializable, checked at `decode-map-as` / `try-decode-map-as` and field-write
  /// boundaries, and released automatically when the final host lease drops.
  FfiResource,
  /// Closed existential box carrying a compile-time canonical `TypeId` + typed payload.
  /// Unlike `Dynamic`, concrete types never widen to `Any` implicitly (`any:box` / `any:downcast`).
  Any,
  /// A type slot reference declared via `deftype-slot` and bound via `bind-type`.
  /// At type-checking time, this is resolved by looking up the global TYPE_SLOTS registry.
  TypeSlot(Arc<str>),
  /// Associated type projection on a type or type variable, e.g. `Self::Item`, `T::Item`, or `Self::Mapped<B>`.
  AssocType(Arc<CalcitTypeAnnotation>, EdnTag, Arc<Vec<Arc<CalcitTypeAnnotation>>>),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MacroSyntaxType {
  Syntax,
  SyntaxSymbol,
  SyntaxList,
  Expr(Arc<CalcitTypeAnnotation>),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MacroExpansionType {
  Dynamic,
  Expr(Arc<CalcitTypeAnnotation>),
  Definition(Arc<CalcitTypeAnnotation>),
  Declarations,
}

/// Effects that may be performed while a macro is expanding. These are
/// deliberately separate from ordinary function `:features`: capabilities
/// are an executable compile-time policy, not documentation or a runtime
/// backend marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MacroCapability {
  EnvRead,
  FsRead,
  PlatformRead,
  ClockRead,
  Log,
  MutableState,
  DynamicEval,
  FsWrite,
  Process,
  HostFfi,
}

impl MacroCapability {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::EnvRead => "env-read",
      Self::FsRead => "fs-read",
      Self::PlatformRead => "platform-read",
      Self::ClockRead => "clock-read",
      Self::Log => "log",
      Self::MutableState => "mutable-state",
      Self::DynamicEval => "dynamic-eval",
      Self::FsWrite => "fs-write",
      Self::Process => "process",
      Self::HostFfi => "host-ffi",
    }
  }

  pub fn parse(name: &str) -> Option<Self> {
    match name.trim_start_matches(':') {
      "env-read" => Some(Self::EnvRead),
      "fs-read" => Some(Self::FsRead),
      "platform-read" => Some(Self::PlatformRead),
      "clock-read" => Some(Self::ClockRead),
      "log" => Some(Self::Log),
      "mutable-state" => Some(Self::MutableState),
      "dynamic-eval" => Some(Self::DynamicEval),
      "fs-write" => Some(Self::FsWrite),
      "process" => Some(Self::Process),
      "host-ffi" => Some(Self::HostFfi),
      _ => None,
    }
  }

  /// Only deterministic target inspection (`:platform-read`) and compile-time
  /// diagnostics (`:log`) are permitted during macro expansion. Host IO,
  /// environment/clock reads, mutable state, dynamic eval, process control,
  /// and FFI remain in the enum for structured diagnostics (`E_MACRO_CAPABILITY`)
  /// but cannot be enabled via `:capabilities`.
  pub fn is_allowed(self) -> bool {
    matches!(self, Self::PlatformRead | Self::Log)
  }

  pub fn is_cache_safe(self) -> bool {
    false
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroSignature {
  pub generics: Arc<Vec<Arc<str>>>,
  pub where_bounds: Arc<Vec<CalcitGenericBound>>,
  pub required_inputs: Arc<Vec<MacroSyntaxType>>,
  pub optional_inputs: Arc<Vec<MacroSyntaxType>>,
  pub rest_input: Option<MacroSyntaxType>,
  pub expansion: MacroExpansionType,
  pub capabilities: Arc<HashSet<MacroCapability>>,
  pub features: Arc<HashSet<EdnTag>>,
}

impl PartialOrd for MacroSignature {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for MacroSignature {
  fn cmp(&self, other: &Self) -> Ordering {
    let mut self_features = self.features.iter().map(EdnTag::ref_str).collect::<Vec<_>>();
    let mut other_features = other.features.iter().map(EdnTag::ref_str).collect::<Vec<_>>();
    self_features.sort_unstable();
    other_features.sort_unstable();
    self
      .generics
      .cmp(&other.generics)
      .then_with(|| self.where_bounds.cmp(&other.where_bounds))
      .then_with(|| self.required_inputs.cmp(&other.required_inputs))
      .then_with(|| self.optional_inputs.cmp(&other.optional_inputs))
      .then_with(|| self.rest_input.cmp(&other.rest_input))
      .then_with(|| self.expansion.cmp(&other.expansion))
      .then_with(|| {
        let mut a = self.capabilities.iter().copied().collect::<Vec<_>>();
        let mut b = other.capabilities.iter().copied().collect::<Vec<_>>();
        a.sort_unstable();
        b.sort_unstable();
        a.cmp(&b)
      })
      .then_with(|| self_features.cmp(&other_features))
  }
}

impl Hash for MacroSignature {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.generics.hash(state);
    self.where_bounds.hash(state);
    self.required_inputs.hash(state);
    self.optional_inputs.hash(state);
    self.rest_input.hash(state);
    self.expansion.hash(state);
    let mut capabilities = self.capabilities.iter().copied().collect::<Vec<_>>();
    capabilities.sort_unstable();
    capabilities.hash(state);
    let mut features = self.features.iter().map(EdnTag::ref_str).collect::<Vec<_>>();
    features.sort_unstable();
    features.hash(state);
  }
}

impl MacroSignature {
  /// Runtime macro signatures are phase-aware contracts. The method remains
  /// as a query helper for callers that report the contract mode.
  pub fn is_strict(&self) -> bool {
    true
  }

  /// Expansion caching may only trust macros whose compile-time execution has
  /// no declared effects. All runtime macros use this strict signature.
  pub fn is_cache_eligible(&self) -> bool {
    self.capabilities.iter().all(|capability| capability.is_cache_safe())
  }

  fn parse_contract(form: &Edn, generics: &[Arc<str>]) -> Option<MacroSyntaxType> {
    match form {
      Edn::Symbol(name) | Edn::Quote(cirru_parser::Cirru::Leaf(name)) => match name.as_ref() {
        "Syntax" => Some(MacroSyntaxType::Syntax),
        "SyntaxSymbol" => Some(MacroSyntaxType::SyntaxSymbol),
        "SyntaxList" => Some(MacroSyntaxType::SyntaxList),
        _ => None,
      },
      Edn::Enum(view) if view.variant.as_ref() == "Expr" && view.extra.len() == 1 => {
        let semantic = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
          &CalcitTypeAnnotation::edn_type_to_unscoped_calcit(&view.extra[0]),
          generics,
        );
        Some(MacroSyntaxType::Expr(semantic))
      }
      _ => None,
    }
  }

  fn parse_expansion(form: Option<&Edn>, generics: &[Arc<str>]) -> Option<MacroExpansionType> {
    let form = form?;
    match form {
      Edn::Symbol(name) | Edn::Quote(cirru_parser::Cirru::Leaf(name)) if name.as_ref() == "Declarations" => {
        Some(MacroExpansionType::Declarations)
      }
      Edn::Enum(view) if view.variant.as_ref() == "Declarations" && view.extra.is_empty() => Some(MacroExpansionType::Declarations),
      Edn::Enum(view) if matches!(view.variant.as_ref(), "Expr" | "Definition") && view.extra.len() == 1 => {
        let semantic = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
          &CalcitTypeAnnotation::edn_type_to_unscoped_calcit(&view.extra[0]),
          generics,
        );
        if view.variant.as_ref() == "Expr" {
          Some(MacroExpansionType::Expr(semantic))
        } else {
          Some(MacroExpansionType::Definition(semantic))
        }
      }
      _ => None,
    }
  }

  fn contract_to_edn(contract: &MacroSyntaxType) -> Edn {
    match contract {
      MacroSyntaxType::Syntax => Edn::Symbol(Arc::from("Syntax")),
      MacroSyntaxType::SyntaxSymbol => Edn::Symbol(Arc::from("SyntaxSymbol")),
      MacroSyntaxType::SyntaxList => Edn::Symbol(Arc::from("SyntaxList")),
      MacroSyntaxType::Expr(semantic) => Edn::enum_value("Expr", vec![semantic.to_type_edn()]),
    }
  }

  fn expansion_to_edn(expansion: &MacroExpansionType) -> Option<Edn> {
    match expansion {
      MacroExpansionType::Dynamic => None,
      MacroExpansionType::Expr(semantic) => Some(Edn::enum_value("Expr", vec![semantic.to_type_edn()])),
      MacroExpansionType::Definition(semantic) => Some(Edn::enum_value("Definition", vec![semantic.to_type_edn()])),
      MacroExpansionType::Declarations => Some(Edn::enum_value("Declarations", vec![])),
    }
  }

  pub fn to_wrapped_schema_edn(&self) -> Edn {
    let mut map = EdnMapView::default();
    map.insert_key(
      "required",
      Edn::List(EdnListView(self.required_inputs.iter().map(Self::contract_to_edn).collect())),
    );
    if !self.optional_inputs.is_empty() {
      map.insert_key(
        "optional",
        Edn::List(EdnListView(self.optional_inputs.iter().map(Self::contract_to_edn).collect())),
      );
    }
    if let Some(rest) = &self.rest_input {
      map.insert_key("rest", Self::contract_to_edn(rest));
    }
    if let Some(expansion) = Self::expansion_to_edn(&self.expansion) {
      map.insert_key("expansion", expansion);
    }
    let mut set = EdnSetView::default();
    let mut capabilities = self.capabilities.iter().copied().collect::<Vec<_>>();
    capabilities.sort_unstable();
    for capability in capabilities {
      set.insert(Edn::Tag(EdnTag::new(capability.as_str())));
    }
    map.insert_key("capabilities", Edn::Set(set));
    if !self.generics.is_empty() {
      map.insert_key(
        "generics",
        Edn::List(EdnListView(self.generics.iter().map(|name| Edn::Symbol(name.clone())).collect())),
      );
    }
    if let Some(where_bounds) = (CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: self.generics.clone(),
      where_bounds: self.where_bounds.clone(),
      arg_types: vec![],
      return_type: crate::calcit::DYNAMIC_TYPE.clone(),
      fn_kind: SchemaKind::Macro,
      rest_type: None,
      features: self.features.clone(),
    })
    .where_bounds_to_edn()
    {
      map.insert_key("where", where_bounds);
    }
    if !self.features.is_empty() {
      let mut set = EdnSetView::default();
      for feature in self.features.iter() {
        set.insert(Edn::Tag(feature.clone()));
      }
      map.insert_key("features", Edn::Set(set));
    }
    Edn::enum_value("Macro", vec![Edn::Map(map)])
  }
}

impl CalcitTypeAnnotation {
  /// Construct a single-trait constraint annotation.
  pub fn trait_bound(trait_def: Arc<CalcitTrait>) -> Self {
    Self::TraitSet(Arc::new(vec![trait_def]))
  }

  /// Return the single trait if this is a 1-element `TraitSet`.
  pub fn single_trait(&self) -> Option<&Arc<CalcitTrait>> {
    match self {
      Self::TraitSet(traits) if traits.len() == 1 => Some(&traits[0]),
      _ => None,
    }
  }

  /// Return the trait slice if this is a `TraitSet`.
  pub fn trait_bounds(&self) -> Option<&[Arc<CalcitTrait>]> {
    match self {
      Self::TraitSet(traits) => Some(traits.as_slice()),
      _ => None,
    }
  }

  /// Construct the canonical `calcit.core/Option<T>` annotation.
  pub fn core_option_type(inner: Arc<Self>) -> Arc<Self> {
    Arc::new(Self::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner])))
  }

  /// Construct the canonical `calcit.core/Result<Ok, Err>` annotation.
  pub fn core_result_type(ok_ty: Arc<Self>, err_ty: Arc<Self>) -> Arc<Self> {
    Arc::new(Self::TypeRef(Arc::from("calcit.core/Result"), Arc::new(vec![ok_ty, err_ty])))
  }

  /// Construct the canonical `calcit.core/&fold-step<Acc, Ret>` annotation.
  pub fn core_fold_step_type(acc_ty: Arc<Self>, ret_ty: Arc<Self>) -> Arc<Self> {
    Arc::new(Self::TypeRef(Arc::from("calcit.core/&fold-step"), Arc::new(vec![acc_ty, ret_ty])))
  }

  /// Canonical variadic IO schema shared by `println`, `eprintln`, and `echo`.
  pub(crate) fn core_io_print_schema() -> Arc<Self> {
    let t_var = Arc::new(Self::TypeVar(Arc::from("T")));
    let features = HashSet::from([EdnTag::new("io")]);
    Arc::new(Self::Fn(Arc::new(CalcitFnTypeAnnotation::simple(
      vec![Arc::from("T")],
      vec![],
      Some(t_var),
      Arc::new(Self::Unit),
      features,
    ))))
  }

  /// Whether a bare or qualified `TypeRef` name denotes `calcit.core/Option`.
  pub(crate) fn is_core_option_ref_name(name: &str) -> bool {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    matches!(stripped, "Option" | "calcit.core/Option")
  }

  /// Whether a bare or qualified `TypeRef` name denotes `calcit.core/Result`.
  pub(crate) fn is_core_result_ref_name(name: &str) -> bool {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    matches!(stripped, "Result" | "calcit.core/Result")
  }

  /// Whether a bare or qualified `TypeRef` name denotes `calcit.core/&fold-step`.
  pub(crate) fn is_core_fold_step_ref_name(name: &str) -> bool {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    matches!(stripped, "&fold-step" | "calcit.core/&fold-step")
  }

  /// Extract the payload type of a nominal `calcit.core/Option<T>` annotation
  /// (either an applied `TypeRef` or a resolved `Enum`), without treating
  /// legacy `Nullable` wrappers as `Option`.
  pub fn core_option_payload(&self) -> Option<&Arc<Self>> {
    match self {
      Self::TypeRef(name, args) if args.len() == 1 && Self::is_core_option_ref_name(name) => Some(&args[0]),
      Self::Enum(base, args) if args.len() == 1 && base.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/Option") => {
        Some(&args[0])
      }
      _ => None,
    }
  }

  /// Extract `(Ok, Err)` payload types of a nominal `calcit.core/Result<Ok, Err>` annotation.
  pub(crate) fn core_result_payloads(&self) -> Option<(&Arc<Self>, &Arc<Self>)> {
    match self {
      Self::TypeRef(name, args) if args.len() == 2 && Self::is_core_result_ref_name(name) => Some((&args[0], &args[1])),
      Self::Enum(base, args) if args.len() == 2 && base.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/Result") => {
        Some((&args[0], &args[1]))
      }
      _ => None,
    }
  }

  /// Extract owned `(Acc, Ret)` payload types of `calcit.core/&fold-step<Acc, Ret>`,
  /// following type aliases.
  pub fn extract_fold_step_inners(&self) -> Option<(Arc<Self>, Arc<Self>)> {
    match self {
      Self::TypeRef(name, args) if args.len() == 2 && Self::is_core_fold_step_ref_name(name) => {
        Some((args[0].clone(), args[1].clone()))
      }
      Self::Enum(base, args)
        if base.definition_ref().map(AsRef::as_ref) == Some("calcit.core/&fold-step") || base.name().ref_str() == "&fold-step" =>
      {
        match args.as_slice() {
          [acc, ret] => Some((acc.clone(), ret.clone())),
          [] => Some((Arc::new(Self::Never), Arc::new(Self::Never))),
          _ => None,
        }
      }
      _ => {
        let expanded = Self::expand_schema_alias(&Arc::new(self.clone()));
        if expanded.as_ref() == self {
          return None;
        }
        expanded.extract_fold_step_inners()
      }
    }
  }

  /// Extract the inner payload type of `Option<T>`, treating an unparameterized
  /// `Option` enum annotation as `Never`.
  pub(crate) fn extract_option_inner(&self) -> Option<Arc<Self>> {
    if let Some(inner) = self.core_option_payload() {
      return Some(inner.clone());
    }
    match self {
      Self::Enum(def, args)
        if def.definition_ref().map(AsRef::as_ref) == Some("calcit.core/Option") || def.name().ref_str() == "Option" =>
      {
        match args.as_slice() {
          [inner] => Some(inner.clone()),
          [] => Some(Arc::new(Self::Never)),
          _ => None,
        }
      }
      _ => None,
    }
  }

  /// Extract `(Ok, Err)` inner types of `Result<Ok, Err>`, treating an
  /// unparameterized `Result` enum annotation as `(Never, Never)`.
  pub(crate) fn extract_result_inners(&self) -> Option<(Arc<Self>, Arc<Self>)> {
    if let Some((ok, err)) = self.core_result_payloads() {
      return Some((ok.clone(), err.clone()));
    }
    match self {
      Self::Enum(def, args)
        if def.definition_ref().map(AsRef::as_ref) == Some("calcit.core/Result") || def.name().ref_str() == "Result" =>
      {
        match args.as_slice() {
          [ok, err] => Some((ok.clone(), err.clone())),
          [] => {
            let never = Arc::new(Self::Never);
            Some((never.clone(), never))
          }
          _ => None,
        }
      }
      _ => None,
    }
  }

  /// Applied generic type arguments on a `Struct`, `Enum`, or `TypeRef` annotation.
  pub(crate) fn applied_nominal_args(&self) -> &[Arc<Self>] {
    match self {
      Self::Struct(_, args) | Self::Enum(_, args) | Self::TypeRef(_, args) => args.as_slice(),
      _ => &[],
    }
  }

  /// Canonical element type yielded when iterating or folding a collection
  /// (`List<T>` / `Set<T>` -> `T`, `Map<K, V>` -> `Tuple<K, V>`).
  pub(crate) fn collection_fold_item_type(&self) -> Option<Arc<Self>> {
    match self {
      Self::List(e) | Self::Set(e) => Some(e.clone()),
      Self::Map(k, v) => Some(Arc::new(Self::Tuple(Arc::new(vec![k.clone(), v.clone()])))),
      Self::Tuple(slots) => Self::homogeneous_tuple_item(slots).cloned(),
      _ => None,
    }
  }

  /// Substitute type variables only when `subst` is non-empty, avoiding cloning/rebuilding.
  pub(crate) fn subst_type_vars_opt(ty: &Arc<Self>, subst: &TypeBindings) -> Arc<Self> {
    if subst.is_empty() {
      ty.clone()
    } else {
      ty.substitute_type_vars(subst)
    }
  }

  /// Substitute type variables with `where`-bound awareness only when `subst` is non-empty.
  pub(crate) fn subst_type_vars_with_bounds_opt(ty: &Arc<Self>, subst: &TypeBindings, bounds: &[CalcitGenericBound]) -> Arc<Self> {
    if subst.is_empty() {
      ty.clone()
    } else {
      ty.substitute_type_vars_with_where_bounds(subst, bounds)
    }
  }

  /// Join a non-`Never` type with `Nil`, avoiding double-wrapping `Nullable` or `Nil`.
  pub(crate) fn lift_with_nil(ty: &Arc<Self>) -> Arc<Self> {
    match ty.as_ref() {
      Self::Nullable(_) | Self::Nil => ty.clone(),
      _ => Arc::new(Self::Nullable(ty.clone())),
    }
  }

  /// Return the cached canonical `calcit.core/AnonymousEnum` type annotation.
  pub(crate) fn anonymous_enum_type() -> Arc<Self> {
    static ANON_ENUM_TYPE: LazyLock<Arc<CalcitTypeAnnotation>> =
      LazyLock::new(|| Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())));
    ANON_ENUM_TYPE.clone()
  }

  /// Clone a `Fn` annotation with `runtime_arity` populated when currently unset.
  pub(crate) fn with_runtime_arity_if_unset(ty: &Arc<Self>, arity: Option<ProcArity>) -> Option<Arc<Self>> {
    let arity = arity?;
    let Self::Fn(sig) = ty.as_ref() else {
      return None;
    };
    if sig.runtime_arity.is_some() {
      return None;
    }
    let mut updated = sig.as_ref().clone();
    updated.runtime_arity = Some(arity);
    Some(Arc::new(Self::Fn(Arc::new(updated))))
  }

  /// Whether this annotation denotes the nominal `calcit.core/Option` type.
  ///
  /// This intentionally does not treat legacy `Optional<T>` as `Option<T>`:
  /// the former uses `nil`, while the latter uses the named `:none` variant. A resolved enum
  /// matches only when its `definition_ref` proves it is `calcit.core/Option`: a user enum named
  /// `Option` must not acquire core `Option`'s omitted-argument behavior.
  pub fn is_option_type(&self) -> bool {
    if self.core_option_payload().is_some() {
      return true;
    }
    match self {
      Self::TypeSlot(name) => resolve_type_slot(name).is_some_and(|bound| bound.is_option_type()),
      Self::AssocType(base, assoc, args) => {
        let projected = Self::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
        projected.as_ref() != self && projected.is_option_type()
      }
      _ => false,
    }
  }

  /// Returns the payload annotation of `calcit.core/Option<T>`. Non-option types return `None`.
  pub fn option_payload(&self) -> Option<Arc<CalcitTypeAnnotation>> {
    if let Some(payload) = self.core_option_payload() {
      return Some(payload.clone());
    }
    match self {
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.option_payload()),
      Self::AssocType(base, assoc, args) => {
        let projected = Self::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
        if projected.as_ref() == self {
          None
        } else {
          projected.option_payload()
        }
      }
      _ => None,
    }
  }

  fn bind_declared_generics_from_applied_args(
    declared_generics: &[Arc<str>],
    applied_args: &[Arc<CalcitTypeAnnotation>],
    bindings: &mut TypeBindings,
  ) -> bool {
    for (idx, arg) in applied_args.iter().enumerate() {
      let Some(var_name) = declared_generics.get(idx) else {
        return false;
      };
      let var = Arc::new(CalcitTypeAnnotation::TypeVar(var_name.to_owned()));
      if !arg.compatible_with_bindings(var.as_ref(), bindings) {
        return false;
      }
    }
    true
  }

  pub(crate) fn validate_applied_type_args(&self) -> Result<(), String> {
    match self {
      Self::List(inner)
      | Self::Set(inner)
      | Self::Ref(inner, _)
      | Self::BufList(inner)
      | Self::Variadic(inner)
      | Self::Nullable(inner)
      | Self::JsPromise(inner) => inner.validate_applied_type_args(),
      Self::Map(key, value) => {
        key.validate_applied_type_args()?;
        value.validate_applied_type_args()
      }
      Self::Tuple(items) => items.iter().try_for_each(|item| item.validate_applied_type_args()),
      Self::Fn(signature) => signature.validate_applied_type_args(),
      Self::Macro(signature) => {
        for contract in signature.required_inputs.iter().chain(signature.optional_inputs.iter()) {
          if let MacroSyntaxType::Expr(semantic) = contract {
            semantic.validate_applied_type_args()?;
          }
        }
        if let Some(MacroSyntaxType::Expr(semantic)) = &signature.rest_input {
          semantic.validate_applied_type_args()?;
        }
        match &signature.expansion {
          MacroExpansionType::Expr(semantic) | MacroExpansionType::Definition(semantic) => semantic.validate_applied_type_args(),
          MacroExpansionType::Dynamic | MacroExpansionType::Declarations => Ok(()),
        }
      }
      Self::Syntax(contract) => match contract.as_ref() {
        MacroSyntaxType::Expr(semantic) => semantic.validate_applied_type_args(),
        MacroSyntaxType::Syntax | MacroSyntaxType::SyntaxSymbol | MacroSyntaxType::SyntaxList => Ok(()),
      },
      Self::Struct(base, args) => {
        for arg in args.iter() {
          arg.validate_applied_type_args()?;
        }

        let expected = base.generics.len();
        let actual = args.len();
        if expected == 0 {
          if actual > 0 {
            return Err(format!(
              "struct `{}` is not generic but received {actual} type argument(s)",
              base.name
            ));
          }
        } else if actual != expected {
          return Err(format!(
            "struct `{}` expects {expected} type argument(s), but received {actual}",
            base.name
          ));
        }

        Ok(())
      }
      Self::Enum(enum_def, args) => {
        for arg in args.iter() {
          arg.validate_applied_type_args()?;
        }

        let expected = enum_def.generics().len();
        let actual = args.len();
        if expected == 0 {
          if actual > 0 {
            return Err(format!(
              "enum `{}` is not generic but received {} type argument(s)",
              enum_def.name(),
              actual
            ));
          }
        } else if actual != expected {
          return Err(format!(
            "enum `{}` expects {expected} type argument(s), but received {actual}",
            enum_def.name(),
          ));
        }

        Ok(())
      }
      Self::TypeRef(name, args) => {
        for arg in args.iter() {
          arg.validate_applied_type_args()?;
        }

        let resolution_key = type_ref_arity_resolution_key(name);
        let entered = TYPE_REF_ARITY_RESOLUTION_STACK.with(|active| active.borrow_mut().insert(resolution_key.clone()));
        if !entered {
          return Ok(());
        }
        let declared_arity = type_alias_declaration(name)
          .map(|alias| ("type alias", name.trim_start_matches('\'').to_string(), alias.generics.len()))
          .or_else(|| {
            self
              .resolve_to_struct()
              .map(|definition| ("struct", definition.name.to_string(), definition.generics.len()))
          })
          .or_else(|| {
            self
              .resolve_to_enum()
              .map(|definition| ("enum", definition.name().to_string(), definition.generics().len()))
          });
        TYPE_REF_ARITY_RESOLUTION_STACK.with(|active| {
          active.borrow_mut().remove(&resolution_key);
        });
        if let Some((kind, definition, expected)) = declared_arity
          && args.len() != expected
        {
          return Err(format!(
            "{kind} `{definition}` referenced by `{}` expects {expected} type argument(s), but received {}; apply every declared argument or use a context that can infer them",
            name.trim_start_matches('\''),
            args.len()
          ));
        }
        Ok(())
      }
      Self::AssocType(base, _, args) => {
        base.validate_applied_type_args()?;
        for arg in args.iter() {
          arg.validate_applied_type_args()?;
        }
        Ok(())
      }
      Self::StructDef(_)
      | Self::EnumDef(_)
      | Self::TraitDef(_)
      | Self::ImplDef(_)
      | Self::Union(_)
      | Self::OpenFamily(_)
      | Self::DynTrait(_)
      | Self::TraitSet(_) => Ok(()),
      Self::Bool
      | Self::Never
      | Self::Number
      | Self::Numeric(_)
      | Self::String
      | Self::Symbol
      | Self::Tag
      | Self::DynFn
      | Self::Buffer
      | Self::CirruQuote
      | Self::Method
      | Self::Dynamic
      | Self::TypeVar(_)
      | Self::Nil
      | Self::Unit
      | Self::JsObject
      | Self::FfiResource
      | Self::Any
      | Self::TypeSlot(_) => Ok(()),
    }
  }

  pub(crate) fn builtin_type_from_tag_name(name: &str) -> Option<Self> {
    match name {
      // Keep the canonical EDN spelling used by compiler-generated hints.
      "never" => Some(Self::Never),
      "bool" => Some(Self::Bool),
      "number" => Some(Self::Number),
      "string" => Some(Self::String),
      "symbol" => Some(Self::Symbol),
      "tag" => Some(Self::Tag),
      "list" => Some(Self::List(DYNAMIC_TYPE.clone())),
      "map" => Some(Self::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone())),
      "set" => Some(Self::Set(DYNAMIC_TYPE.clone())),
      "fn" => Some(Self::DynFn),
      "method" => Some(Self::Method),
      "ref" => Some(Self::Ref(DYNAMIC_TYPE.clone(), FnOpenReasonNote(None))),
      "buffer" => Some(Self::Buffer),
      "buf-list" => Some(Self::BufList(DYNAMIC_TYPE.clone())),
      "cirru-quote" => Some(Self::CirruQuote),
      "nil" => Some(Self::Nil),
      "unit" => Some(Self::Unit),
      "js-object" => Some(Self::JsObject),
      "ffi-resource" => Some(Self::FfiResource),
      "any-box" => Some(Self::Any),
      other => CalcitNumericRefinement::from_name(other).map(Self::Numeric),
    }
  }

  pub(crate) fn builtin_tag_name(&self) -> Option<&'static str> {
    match self {
      Self::Never => Some("never"),
      Self::Bool => Some("bool"),
      Self::Number => Some("number"),
      Self::Numeric(kind) => Some(kind.tag_name()),
      Self::String => Some("string"),
      Self::Symbol => Some("symbol"),
      Self::Tag => Some("tag"),
      Self::List(_) => Some("list"),
      Self::Map(_, _) => Some("map"),
      Self::DynFn => Some("fn"),
      Self::Method => Some("method"),
      Self::Set(_) => Some("set"),
      Self::Ref(_, _) => Some("ref"),
      Self::Buffer => Some("buffer"),
      Self::BufList(_) => Some("buf-list"),
      Self::CirruQuote => Some("cirru-quote"),
      Self::Nil => Some("nil"),
      Self::Unit => Some("unit"),
      Self::JsObject => Some("js-object"),
      Self::FfiResource => Some("ffi-resource"),
      Self::Any => Some("any-box"),
      _ => None,
    }
  }

  /// Canonical schema spelling for built-in types. Snapshot EDN renders symbols
  /// as quoted Cirru forms, so `String` becomes source-level `'String`.
  ///
  /// Lowercase tags remain accepted at every parsing boundary for compatibility,
  /// but writers use these nominal-looking symbols to keep type syntax distinct
  /// from ordinary keyword/tag data.
  pub fn canonical_type_symbol_name(name: &str) -> Option<&'static str> {
    match name.trim_start_matches(':') {
      "dynamic" | "Dynamic" => Some("Dynamic"),
      "nil" | "Nil" => Some("Nil"),
      "unit" | "Unit" => Some("Unit"),
      "bool" | "Bool" => Some("Bool"),
      "number" | "Number" => Some("Number"),
      "never" | "Never" => Some("Never"),
      other if CalcitNumericRefinement::from_name(other).is_some() => Some(
        CalcitNumericRefinement::from_name(other)
          .expect("guarded numeric refinement")
          .canonical_name(),
      ),
      "string" | "String" => Some("String"),
      "symbol" | "Symbol" => Some("Symbol"),
      "tag" | "Tag" => Some("Tag"),
      "list" | "List" => Some("List"),
      "map" | "Map" => Some("Map"),
      "set" | "Set" => Some("Set"),
      "fn" | "Fn" => Some("Fn"),
      "macro" | "Macro" => Some("Macro"),
      "Syntax" => Some("Syntax"),
      "Tuple" => Some("Tuple"),
      "Dyn" => Some("Dyn"),
      "ref" | "Ref" => Some("Ref"),
      "buffer" | "Buffer" => Some("Buffer"),
      "buf-list" | "BufList" => Some("BufList"),
      "cirru-quote" | "CirruQuote" => Some("CirruQuote"),
      "method" | "Method" => Some("Method"),
      "js-object" | "JsObject" => Some("JsObject"),
      "ffi-resource" | "FfiResource" => Some("FfiResource"),
      "any-box" | "Any" => Some("Any"),
      "js-nullish" | "JsNullish" => Some("JsNullish"),
      "js-promise" | "JsPromise" => Some("JsPromise"),
      "&" | "variadic" | "Variadic" => Some("Variadic"),
      "record" | "Record" | "struct" | "Struct" => Some("Struct"),
      "struct-def" | "StructDef" => Some("StructDef"),
      "enum-def" | "EnumDef" => Some("EnumDef"),
      "union-def" | "UnionDef" => Some("UnionDef"),
      "trait" | "Trait" => Some("Trait"),
      "impl" | "Impl" => Some("Impl"),
      _ => None,
    }
  }

  /// The shared node for `AnyFn` or `AnyStruct`, quoted or not.
  pub(crate) fn open_family_type(name: &str) -> Option<Arc<Self>> {
    match name.trim_start_matches('\'') {
      "AnyFn" => Some(ANY_FN_TYPE.clone()),
      "AnyStruct" => Some(ANY_STRUCT_TYPE.clone()),
      _ => None,
    }
  }

  /// The source spelling when this node was written as `AnyFn` or `AnyStruct`;
  /// the type itself equals the bare family.
  pub fn open_family_name(&self) -> Option<&'static str> {
    if std::ptr::eq(self, ANY_FN_TYPE.as_ref()) {
      Some("AnyFn")
    } else if std::ptr::eq(self, ANY_STRUCT_TYPE.as_ref()) {
      Some("AnyStruct")
    } else {
      None
    }
  }

  /// `::` tuples are typed as `calcit.core/AnonymousEnum`, whose variants and payloads are open.
  pub fn is_anonymous_enum_def(def: &CalcitEnumDef) -> bool {
    def.definition_ref().map(AsRef::as_ref) == Some("calcit.core/AnonymousEnum")
  }

  /// Whether this annotation denotes the open `AnyStruct` family header.
  pub fn is_any_struct_family(&self) -> bool {
    self.open_family_name() == Some("AnyStruct") || matches!(self, Self::OpenFamily(OpenTypeFamily::Struct))
  }

  /// Construct an unapplied nominal struct value type (`Struct(def, [])`).
  pub fn struct_type(def: Arc<CalcitStructDef>) -> Self {
    Self::Struct(def, EMPTY_TYPE_ARGS.clone())
  }

  /// Construct an unapplied nominal enum value type (`Enum(def, [])`).
  pub fn enum_type(def: Arc<CalcitEnumDef>) -> Self {
    Self::Enum(def, EMPTY_TYPE_ARGS.clone())
  }

  /// Whether this annotation denotes the open `AnyEnum` family header.
  pub fn is_any_enum_family(&self) -> bool {
    matches!(self, Self::OpenFamily(OpenTypeFamily::Enum))
      || matches!(self, Self::Enum(def, args) if args.is_empty() && Self::is_anonymous_enum_def(def) && def.variants().is_empty())
  }

  /// Whether this annotation denotes the open `AnyFn` / `DynFn` family header.
  pub fn is_any_fn_family(&self) -> bool {
    self.open_family_name() == Some("AnyFn") || matches!(self, Self::DynFn)
  }

  /// Canonical source-level type variable name (without surrounding quotes or binder tags).
  pub(crate) fn canonical_type_var_name(name: &str) -> &str {
    source_type_variable(name).trim_start_matches('\'')
  }

  /// Symmetric qualified/unqualified `TypeRef` name match shared by surface
  /// elaboration and CoreLint.
  pub(crate) fn type_ref_names_match_symmetric(a: &str, b: &str) -> bool {
    let na = a.trim_start_matches('\'').trim_start_matches(':');
    let nb = b.trim_start_matches('\'').trim_start_matches(':');
    if na == nb {
      return true;
    }
    match (na.contains('/'), nb.contains('/')) {
      (true, false) => na.rsplit_once('/').is_some_and(|(_, short)| short == nb),
      (false, true) => nb.rsplit_once('/').is_some_and(|(_, short)| short == na),
      _ => false,
    }
  }

  /// Recursively check whether `Dynamic` appears anywhere in this type annotation.
  /// Memoizes visited `Arc` nodes so shared DAG schemas run in O(N).
  pub fn contains_dynamic(&self) -> bool {
    let mut visited = HashSet::new();
    self.contains_dynamic_memo(&mut visited)
  }

  fn contains_dynamic_arc(ty: &Arc<Self>, visited: &mut HashSet<usize>) -> bool {
    if !visited.insert(Arc::as_ptr(ty) as usize) {
      return false;
    }
    ty.contains_dynamic_memo(visited)
  }

  fn contains_dynamic_memo(&self, visited: &mut HashSet<usize>) -> bool {
    match self {
      Self::Dynamic => true,
      Self::List(inner)
      | Self::Set(inner)
      | Self::Ref(inner, _)
      | Self::BufList(inner)
      | Self::Variadic(inner)
      | Self::Nullable(inner) => Self::contains_dynamic_arc(inner, visited),
      Self::Map(k, v) => Self::contains_dynamic_arc(k, visited) || Self::contains_dynamic_arc(v, visited),
      Self::AssocType(base, _, args) => {
        Self::contains_dynamic_arc(base, visited) || args.iter().any(|item| Self::contains_dynamic_arc(item, visited))
      }
      Self::Tuple(items) | Self::Struct(_, items) | Self::Enum(_, items) | Self::TypeRef(_, items) => {
        items.iter().any(|item| Self::contains_dynamic_arc(item, visited))
      }
      Self::Fn(sig) => {
        // Overloaded callables (e.g. `&list:sort-by`) use `Dynamic` in their outer
        // dispatch signature while every concrete `:cases` overload is static; only
        // inspect the active overload cases when present.
        if sig.cases.is_empty() {
          sig.arg_types.iter().any(|a| Self::contains_dynamic_arc(a, visited))
            || sig.rest_type.as_ref().is_some_and(|t| Self::contains_dynamic_arc(t, visited))
            || Self::contains_dynamic_arc(&sig.return_type, visited)
            || sig.guard.as_ref().is_some_and(|t| Self::contains_dynamic_arc(t, visited))
        } else {
          sig.cases.iter().any(|c| {
            c.arg_types.iter().any(|a| Self::contains_dynamic_arc(a, visited))
              || c.rest_type.as_ref().is_some_and(|t| Self::contains_dynamic_arc(t, visited))
              || Self::contains_dynamic_arc(&c.return_type, visited)
              || c.guard.as_ref().is_some_and(|t| Self::contains_dynamic_arc(t, visited))
          })
        }
      }
      Self::Union(u) => u.members().iter().any(|m| Self::contains_dynamic_arc(m, visited)),
      _ => false,
    }
  }

  /// Whether `Dynamic` or an erased callable (`DynFn`) appears anywhere in this type annotation.
  pub(crate) fn mentions_dynamic(&self) -> bool {
    self.any_component(|annotation| matches!(annotation, Self::Dynamic | Self::DynFn))
  }

  /// Whether a bare type name denotes a builtin type rather than a nominal reference.
  pub(crate) fn is_builtin_type_symbol_name(name: &str) -> bool {
    Self::builtin_type_from_symbol_name(name).is_some()
  }

  fn builtin_type_from_symbol_name(name: &str) -> Option<Self> {
    match Self::canonical_type_symbol_name(name)? {
      "Dynamic" => Some(Self::Dynamic),
      "Never" => Some(Self::Never),
      "Nil" => Some(Self::Nil),
      "Unit" => Some(Self::Unit),
      "Bool" => Some(Self::Bool),
      "Number" => Some(Self::Number),
      name if CalcitNumericRefinement::from_name(name).is_some() => Some(Self::Numeric(
        CalcitNumericRefinement::from_name(name).expect("guarded numeric refinement"),
      )),
      "String" => Some(Self::String),
      "Symbol" => Some(Self::Symbol),
      "Tag" => Some(Self::Tag),
      "List" => Some(Self::List(DYNAMIC_TYPE.clone())),
      "Map" => Some(Self::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone())),
      "Set" => Some(Self::Set(DYNAMIC_TYPE.clone())),
      "Fn" | "Macro" => Some(Self::DynFn),
      "Syntax" => Some(Self::Syntax(Arc::new(MacroSyntaxType::Syntax))),
      "Ref" => Some(Self::Ref(DYNAMIC_TYPE.clone(), FnOpenReasonNote(None))),
      "Buffer" => Some(Self::Buffer),
      "BufList" => Some(Self::BufList(DYNAMIC_TYPE.clone())),
      "CirruQuote" => Some(Self::CirruQuote),
      "Method" => Some(Self::Method),
      "JsObject" => Some(Self::JsObject),
      "FfiResource" => Some(Self::FfiResource),
      "Any" => Some(Self::Any),
      "Struct" => Some(Self::OpenFamily(OpenTypeFamily::Struct)),
      "StructDef" => Some(Self::OpenFamily(OpenTypeFamily::StructDef)),
      "EnumDef" => Some(Self::OpenFamily(OpenTypeFamily::EnumDef)),
      "UnionDef" => Some(Self::OpenFamily(OpenTypeFamily::UnionDef)),
      "Trait" => Some(Self::OpenFamily(OpenTypeFamily::TraitDef)),
      "Impl" => Some(Self::OpenFamily(OpenTypeFamily::ImplDef)),
      // These forms require a payload and are handled by the type-expression parser.
      "JsNullish" | "JsPromise" | "Variadic" | "Tuple" | "Dyn" => None,
      _ => None,
    }
  }

  fn canonical_type_form_name(form: &Calcit) -> Option<&'static str> {
    match form {
      Calcit::Tag(tag) => Self::canonical_type_symbol_name(tag.ref_str()),
      Calcit::Symbol { sym, .. } => Self::canonical_type_symbol_name(sym),
      _ => Self::parse_type_var_form(form).and_then(|name| Self::canonical_type_symbol_name(&name)),
    }
  }

  fn parse_type_var_form(form: &Calcit) -> Option<Arc<str>> {
    let Calcit::List(list) = form else {
      return None;
    };

    let head = list.first()?;
    let is_quote_head = matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _))
      || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
      || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "quote");

    if !is_quote_head {
      return None;
    }

    match list.get(1) {
      Some(Calcit::Symbol { sym, .. }) => {
        let stripped = sym.trim_start_matches('\'');
        let n_quotes = sym.len() - stripped.len();
        if n_quotes > 0 {
          eprintln!(
            "[Error] Type variable `'{sym}` has excess leading quotes — expected a plain uppercase symbol like `'T`, got `'{sym}`"
          );
        }
        Some(Arc::from(stripped))
      }
      Some(Calcit::List(_)) => Self::parse_type_var_form(list.get(1)?),
      _ => None,
    }
  }

  fn generics_contains(generics: &[Arc<str>], name: &str) -> bool {
    Self::generic_in_scope(generics, name).is_some()
  }

  fn generic_in_scope(generics: &[Arc<str>], name: &str) -> Option<Arc<str>> {
    let stripped = name.trim_start_matches('\'');
    generics
      .iter()
      .rev()
      .find(|g| source_type_variable(g) == stripped || g.as_ref() == stripped)
      .cloned()
  }

  fn extend_generics_scope(outer: &[Arc<str>], inner: &[Arc<str>]) -> Vec<Arc<str>> {
    let mut scope = outer.to_vec();
    for item in inner {
      if !scope.iter().any(|existing| existing.as_ref() == item.as_ref()) {
        scope.push(item.to_owned());
      }
    }
    scope
  }

  fn normalize_type_ref_name(name: &str) -> Arc<str> {
    Arc::from(name.trim_start_matches('\''))
  }

  pub fn extract_type_ref_name(form: &Calcit) -> Option<Arc<str>> {
    match form {
      Calcit::Symbol { sym, info, .. } => {
        let normalized = Self::normalize_type_ref_name(sym);
        if normalized.contains('/') || info.at_ns.is_empty() {
          Some(normalized)
        } else if lookup_def_code_registered(&info.at_ns, &normalized).is_some() {
          Some(Arc::from(format!("{}/{}", info.at_ns, normalized)))
        } else if lookup_def_code_registered(CORE_NS, &normalized).is_some() {
          Some(Arc::from(format!("{CORE_NS}/{normalized}")))
        } else {
          Some(normalized)
        }
      }
      Calcit::Import(import) => Some(Arc::from(format!("{}/{}", import.ns, import.def))),
      _ => Self::parse_type_var_form(form),
    }
  }

  fn type_ref_name_matches(name: &str, target: &str) -> bool {
    let left = name.trim_start_matches('\'').trim_start_matches(':');
    let right = target.trim_start_matches(':');
    left == right || left.rsplit('/').next().is_some_and(|segment| segment == right)
  }

  fn type_ref_resolves_to_struct_name(name: &str, target: &str) -> bool {
    Self::TypeRef(Arc::from(name), Arc::new(vec![]))
      .resolve_to_struct()
      .is_some_and(|resolved| resolved.name.ref_str() == target)
  }

  fn type_ref_resolves_to_enum_name(name: &str, target: &str) -> bool {
    Self::TypeRef(Arc::from(name), Arc::new(vec![]))
      .resolve_to_enum()
      .is_some_and(|resolved| resolved.name().ref_str() == target)
  }

  fn struct_nominal_match(actual: &Arc<CalcitStructDef>, expected: &Arc<CalcitStructDef>) -> Option<bool> {
    if Arc::ptr_eq(actual, expected) {
      return Some(true);
    }
    if actual.definition_ref.is_some() && expected.definition_ref.is_some() {
      Some(actual.same_nominal_definition(expected))
    } else if actual.shares_local_definition_storage(expected) {
      Some(true)
    } else {
      None
    }
  }

  fn enum_nominal_match(actual: &Arc<CalcitEnumDef>, expected: &Arc<CalcitEnumDef>) -> Option<bool> {
    if Arc::ptr_eq(actual, expected) {
      return Some(true);
    }
    if actual.definition_ref().is_some() && expected.definition_ref().is_some() {
      Some(actual.same_nominal_definition(expected))
    } else if actual.shares_local_definition_storage(expected) {
      Some(true)
    } else {
      None
    }
  }

  fn type_ref_matches_struct_definition(name: &str, expected: &Arc<CalcitStructDef>) -> Option<bool> {
    let normalized = name.trim_start_matches('\'').trim_start_matches(':');
    let probe = Self::TypeRef(Arc::from(normalized), Arc::new(vec![]));
    if let Some(actual) = probe.resolve_to_struct().map(Arc::new)
      && let Some(matches) = Self::struct_nominal_match(&actual, expected)
    {
      return Some(matches);
    }
    if probe.resolve_to_enum().is_some() {
      return Some(false);
    }
    expected
      .definition_ref
      .as_deref()
      .filter(|_| normalized.contains('/'))
      .map(|definition_ref| definition_ref == normalized)
  }

  fn type_ref_matches_enum_definition(name: &str, expected: &Arc<CalcitEnumDef>) -> Option<bool> {
    let normalized = name.trim_start_matches('\'').trim_start_matches(':');
    let probe = Self::TypeRef(Arc::from(normalized), Arc::new(vec![]));
    if let Some(actual) = probe.resolve_to_enum().map(Arc::new)
      && let Some(matches) = Self::enum_nominal_match(&actual, expected)
    {
      return Some(matches);
    }
    if probe.resolve_to_struct().is_some() {
      return Some(false);
    }
    expected
      .definition_ref()
      .map(AsRef::as_ref)
      .filter(|_| normalized.contains('/'))
      .map(|definition_ref| definition_ref == normalized)
  }

  fn type_ref_nominal_match(actual: &str, expected: &str) -> Option<bool> {
    let actual = actual.trim_start_matches('\'').trim_start_matches(':');
    let expected = expected.trim_start_matches('\'').trim_start_matches(':');
    if actual == expected && actual.contains('/') {
      return Some(true);
    }
    let actual_ref = Self::TypeRef(Arc::from(actual), Arc::new(vec![]));
    let expected_ref = Self::TypeRef(Arc::from(expected), Arc::new(vec![]));

    if let Some(actual_def) = actual_ref.resolve_to_struct().map(Arc::new)
      && let Some(expected_def) = expected_ref.resolve_to_struct().map(Arc::new)
      && let Some(matches) = Self::struct_nominal_match(&actual_def, &expected_def)
    {
      return Some(matches);
    }
    if let Some(actual_def) = actual_ref.resolve_to_enum().map(Arc::new)
      && let Some(expected_def) = expected_ref.resolve_to_enum().map(Arc::new)
      && let Some(matches) = Self::enum_nominal_match(&actual_def, &expected_def)
    {
      return Some(matches);
    }
    if actual.contains('/') && expected.contains('/') {
      return Some(actual == expected);
    }
    None
  }

  fn type_ref_matches_trait(name: &str, target: &CalcitTrait) -> bool {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    if target
      .definition_ref
      .as_deref()
      .is_some_and(|definition_ref| definition_ref == stripped)
    {
      return true;
    }
    if resolve_type_ref_as_schema(stripped, &[]).is_some_and(|resolved| {
      resolved
        .single_trait()
        .is_some_and(|resolved_trait| Self::trait_references_match(resolved_trait, target))
    }) {
      return true;
    }
    target.definition_ref.is_none() && target.runtime_id.is_none() && Self::type_ref_name_matches(stripped, target.name.ref_str())
  }

  /// Match an actual trait reference against an expected one without letting
  /// an unqualified placeholder erase runtime identity in the reverse direction.
  /// A trait value also has every trait it transitively requires, so it
  /// may flow into a position that names one of them.
  fn trait_upcasts_to_type_ref(actual: &CalcitTrait, name: &str) -> bool {
    if Self::type_ref_matches_trait(name, actual) {
      return true;
    }
    if actual.requires.is_empty() || actual.validate_reachable_method_schemas().is_err() {
      return false;
    }
    actual
      .normalized_reachable_traits()
      .is_ok_and(|traits| traits.iter().any(|required| Self::type_ref_matches_trait(name, required)))
  }

  pub(crate) fn trait_references_match(actual: &CalcitTrait, expected: &CalcitTrait) -> bool {
    actual.matches_reference(expected)
      || (actual.definition_ref.is_some() && expected.definition_ref.is_some() && expected.matches_reference(actual))
  }
}

#[cfg(test)]
mod tests;
