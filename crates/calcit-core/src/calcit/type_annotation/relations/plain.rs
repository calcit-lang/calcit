use super::super::*;

/// Compare the static data-schema identity of annotations without allowing
/// attached struct/enum impls to change nominal identity. Unlike the display
/// EDN form, this preserves qualified nested nominal definitions. Traversal is
/// iterative and pair-memoized so deep schemas and shared subgraphs are finite.
pub(crate) fn same_data_schema_annotation<'a>(actual: &'a CalcitTypeAnnotation, expected: &'a CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as Type;

  fn push_slices<'a>(worklist: &mut Vec<(&'a Type, &'a Type)>, actual: &'a [Arc<Type>], expected: &'a [Arc<Type>]) -> bool {
    if actual.len() != expected.len() {
      return false;
    }
    worklist.extend(
      actual
        .iter()
        .zip(expected.iter())
        .map(|(actual, expected)| (actual.as_ref(), expected.as_ref())),
    );
    true
  }

  fn push_struct<'a>(worklist: &mut Vec<(&'a Type, &'a Type)>, actual: &'a CalcitStructDef, expected: &'a CalcitStructDef) -> bool {
    if actual.definition_ref.is_none()
      || actual.definition_ref != expected.definition_ref
      || actual.name != expected.name
      || actual.fields != expected.fields
      || actual.generics != expected.generics
      || actual.where_bounds != expected.where_bounds
    {
      return false;
    }
    push_slices(worklist, actual.field_types.as_ref(), expected.field_types.as_ref())
  }

  fn push_enum<'a>(worklist: &mut Vec<(&'a Type, &'a Type)>, actual: &'a CalcitEnumDef, expected: &'a CalcitEnumDef) -> bool {
    if actual.definition_ref().is_none()
      || actual.definition_ref() != expected.definition_ref()
      || actual.name() != expected.name()
      || actual.generics() != expected.generics()
      || actual.where_bounds() != expected.where_bounds()
      || actual.variants().len() != expected.variants().len()
    {
      return false;
    }
    for (actual, expected) in actual.variants().iter().zip(expected.variants().iter()) {
      if actual.tag != expected.tag || !push_slices(worklist, actual.payload_types(), expected.payload_types()) {
        return false;
      }
    }
    true
  }

  fn push_macro_syntax<'a>(
    worklist: &mut Vec<(&'a Type, &'a Type)>,
    actual: &'a MacroSyntaxType,
    expected: &'a MacroSyntaxType,
  ) -> bool {
    match (actual, expected) {
      (MacroSyntaxType::Expr(actual), MacroSyntaxType::Expr(expected)) => {
        worklist.push((actual.as_ref(), expected.as_ref()));
        true
      }
      _ => actual == expected,
    }
  }

  let root_key = (actual as *const Type as usize, expected as *const Type as usize);
  let mut worklist: Vec<(&'a Type, &'a Type)> = Vec::new();
  let mut visited: foldhash::HashSet<(usize, usize)> = foldhash::HashSet::default();
  let mut first = Some((actual, expected));
  let mut visits = 0usize;
  while let Some((actual, expected)) = first.take().or_else(|| worklist.pop()) {
    if visits > 0 {
      let key = (actual as *const Type as usize, expected as *const Type as usize);
      if key == root_key || !visited.insert(key) {
        continue;
      }
    }
    visits += 1;
    if visits > TYPE_RELATION_NODE_LIMIT {
      return false;
    }

    let matches = match (actual, expected) {
      (Type::List(actual), Type::List(expected))
      | (Type::Set(actual), Type::Set(expected))
      | (Type::Ref(actual, _), Type::Ref(expected, _))
      | (Type::BufList(actual), Type::BufList(expected))
      | (Type::Variadic(actual), Type::Variadic(expected))
      | (Type::Nullable(actual), Type::Nullable(expected))
      | (Type::JsPromise(actual), Type::JsPromise(expected)) => {
        worklist.push((actual.as_ref(), expected.as_ref()));
        true
      }
      (Type::Map(actual_key, actual_value), Type::Map(expected_key, expected_value)) => {
        worklist.push((actual_key.as_ref(), expected_key.as_ref()));
        worklist.push((actual_value.as_ref(), expected_value.as_ref()));
        true
      }
      (Type::Tuple(actual), Type::Tuple(expected)) => push_slices(&mut worklist, actual, expected),
      (Type::Struct(actual, actual_args), Type::Struct(expected, expected_args)) => {
        push_struct(&mut worklist, actual, expected) && push_slices(&mut worklist, actual_args, expected_args)
      }
      (Type::Enum(actual, actual_args), Type::Enum(expected, expected_args)) => {
        push_enum(&mut worklist, actual, expected) && push_slices(&mut worklist, actual_args, expected_args)
      }
      (Type::StructDef(actual), Type::StructDef(expected)) => push_struct(&mut worklist, actual, expected),
      (Type::EnumDef(actual), Type::EnumDef(expected)) => push_enum(&mut worklist, actual, expected),
      (Type::TypeRef(actual_name, actual_args), Type::TypeRef(expected_name, expected_args)) => {
        actual_name == expected_name && push_slices(&mut worklist, actual_args, expected_args)
      }
      (Type::Fn(actual), Type::Fn(expected)) => {
        actual.generics == expected.generics
          && actual.where_bounds == expected.where_bounds
          && actual.fn_kind == expected.fn_kind
          && actual.features == expected.features
          && push_slices(&mut worklist, &actual.arg_types, &expected.arg_types)
          && match (&actual.rest_type, &expected.rest_type) {
            (Some(actual), Some(expected)) => {
              worklist.push((actual.as_ref(), expected.as_ref()));
              true
            }
            (None, None) => true,
            _ => false,
          }
          && {
            worklist.push((actual.return_type.as_ref(), expected.return_type.as_ref()));
            true
          }
      }
      (Type::Macro(actual), Type::Macro(expected)) => {
        if actual.generics != expected.generics
          || actual.where_bounds != expected.where_bounds
          || actual.capabilities != expected.capabilities
          || actual.features != expected.features
          || actual.required_inputs.len() != expected.required_inputs.len()
          || actual.optional_inputs.len() != expected.optional_inputs.len()
        {
          false
        } else {
          let required_match = actual
            .required_inputs
            .iter()
            .zip(expected.required_inputs.iter())
            .all(|(actual, expected)| push_macro_syntax(&mut worklist, actual, expected));
          let optional_match = actual
            .optional_inputs
            .iter()
            .zip(expected.optional_inputs.iter())
            .all(|(actual, expected)| push_macro_syntax(&mut worklist, actual, expected));
          let rest_match = match (&actual.rest_input, &expected.rest_input) {
            (Some(actual), Some(expected)) => push_macro_syntax(&mut worklist, actual, expected),
            (None, None) => true,
            _ => false,
          };
          let expansion_match = match (&actual.expansion, &expected.expansion) {
            (MacroExpansionType::Expr(actual), MacroExpansionType::Expr(expected))
            | (MacroExpansionType::Definition(actual), MacroExpansionType::Definition(expected)) => {
              worklist.push((actual.as_ref(), expected.as_ref()));
              true
            }
            (actual, expected) => actual == expected,
          };
          required_match && optional_match && rest_match && expansion_match
        }
      }
      (Type::Syntax(actual), Type::Syntax(expected)) => push_macro_syntax(&mut worklist, actual, expected),
      _ => actual == expected,
    };
    if !matches {
      return false;
    }
  }
  true
}

/// Result of asking whether an annotation is strong enough to authorize
/// static inference or unchecked lowering. Compatibility may still accept a
/// boundary that proof deliberately refuses to cross.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeProof {
  Proven,
  NeedsBoundary(TypeBoundaryReason),
  Mismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeBoundaryReason {
  Dynamic,
  UnknownCallable,
  TagCallable,
  UnresolvedTypeSlot,
  UnboundTypeVariable,
  /// A nullable value flows into a position that does not accept nil, either a
  /// plain type or a nullable of a different origin (Calcit vs JS host). The
  /// proof needs a checked nil elimination at the boundary.
  NullableElimination,
  ErasedTypeArguments,
  RecursiveTypeVariable,
  RecursiveTypeAlias,
  RecursiveTypeSlot,
  UnresolvedNominalIdentity,
  TypeComplexityLimit,
  NumericRefinement,
  SyntaxValue,
}

impl TypeProof {
  pub fn is_proven(self) -> bool {
    matches!(self, Self::Proven)
  }

  pub fn is_mismatch(self) -> bool {
    matches!(self, Self::Mismatch)
  }

  pub(in super::super) fn and(self, other: Self) -> Self {
    match (self, other) {
      (Self::Mismatch, _) | (_, Self::Mismatch) => Self::Mismatch,
      (Self::NeedsBoundary(reason), _) | (_, Self::NeedsBoundary(reason)) => Self::NeedsBoundary(reason),
      (Self::Proven, Self::Proven) => Self::Proven,
    }
  }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in super::super) struct TypeRelationStats {
  pub(in super::super) node_visits: usize,
  pub(in super::super) memo_hits: usize,
  pub(in super::super) max_worklist: usize,
  pub(in super::super) max_depth: usize,
}

#[derive(Debug, Clone, Copy)]
pub(in super::super) enum PlainRelationMode {
  Compatibility,
  Proof,
}

/// Iterative fast path for the high-volume structural part of type relations.
///
/// Returning `None` hands uncommon semantic cases (traits, callable variance,
/// aliases, and generic binding) to the existing matcher. Supported shapes use
/// a per-relation pair memo and a hard node budget, so deep container/nominal
/// arguments and shared DAGs do not consume the Rust call stack.
pub(in super::super) fn bounded_plain_type_relation<'a>(
  actual: &'a CalcitTypeAnnotation,
  expected: &'a CalcitTypeAnnotation,
  mode: PlainRelationMode,
) -> Result<Option<(TypeProof, TypeRelationStats)>, TypeRelationStats> {
  use CalcitTypeAnnotation as Type;
  use TypeBoundaryReason as Boundary;
  use TypeProof::{Mismatch, NeedsBoundary, Proven};

  fn push_pair<'a>(
    worklist: &mut Vec<(&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation, usize)>,
    left: &'a Arc<CalcitTypeAnnotation>,
    right: &'a Arc<CalcitTypeAnnotation>,
    depth: usize,
  ) {
    worklist.push((left.as_ref(), right.as_ref(), depth + 1));
  }

  fn is_plain_mismatch_node(value: &CalcitTypeAnnotation) -> bool {
    matches!(
      value,
      CalcitTypeAnnotation::Bool
        | CalcitTypeAnnotation::Number
        | CalcitTypeAnnotation::Numeric(_)
        | CalcitTypeAnnotation::String
        | CalcitTypeAnnotation::Symbol
        | CalcitTypeAnnotation::Buffer
        | CalcitTypeAnnotation::CirruQuote
        | CalcitTypeAnnotation::Method
        | CalcitTypeAnnotation::JsObject
        | CalcitTypeAnnotation::FfiResource
        | CalcitTypeAnnotation::Any
        | CalcitTypeAnnotation::Nil
        | CalcitTypeAnnotation::Unit
        | CalcitTypeAnnotation::List(_)
        | CalcitTypeAnnotation::Tuple(_)
        | CalcitTypeAnnotation::Map(_, _)
        | CalcitTypeAnnotation::Set(_)
        | CalcitTypeAnnotation::Ref(_, _)
        | CalcitTypeAnnotation::BufList(_)
        | CalcitTypeAnnotation::Variadic(_)
        | CalcitTypeAnnotation::JsPromise(_)
    )
  }

  fn push_nominal_args<'a>(
    worklist: &mut Vec<(&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation, usize)>,
    actual_args: &'a [Arc<CalcitTypeAnnotation>],
    expected_args: &'a [Arc<CalcitTypeAnnotation>],
    depth: usize,
    mode: PlainRelationMode,
    bail_on_compat_erased: bool,
    result: &mut TypeProof,
  ) -> Option<bool> {
    if actual_args.is_empty() != expected_args.is_empty() {
      match mode {
        PlainRelationMode::Compatibility if bail_on_compat_erased => return None,
        PlainRelationMode::Compatibility => return Some(true),
        PlainRelationMode::Proof => {
          *result = result.and(NeedsBoundary(Boundary::ErasedTypeArguments));
          return Some(true);
        }
      }
    }
    if actual_args.len() != expected_args.len() {
      return Some(false);
    }
    for (left, right) in actual_args.iter().zip(expected_args.iter()) {
      push_pair(worklist, left, right, depth);
    }
    Some(true)
  }

  let root_key = (actual as *const Type as usize, expected as *const Type as usize);
  let mut worklist: Vec<(&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation, usize)> = Vec::new();
  let mut visited: foldhash::HashSet<(usize, usize)> = foldhash::HashSet::default();
  let mut first = Some((actual, expected, 0usize));
  let mut result = Proven;
  let mut stats = TypeRelationStats {
    max_worklist: 1,
    ..TypeRelationStats::default()
  };

  while let Some((actual, expected, depth)) = first.take().or_else(|| worklist.pop()) {
    stats.max_depth = stats.max_depth.max(depth);
    if stats.node_visits > 0 {
      let key = (actual as *const Type as usize, expected as *const Type as usize);
      if key == root_key || !visited.insert(key) {
        stats.memo_hits += 1;
        continue;
      }
    }
    stats.node_visits += 1;
    if stats.node_visits > TYPE_RELATION_NODE_LIMIT {
      return Err(stats);
    }
    if matches!(mode, PlainRelationMode::Compatibility) && !consume_compatibility_relation_visit() {
      return Err(stats);
    }

    match (actual, expected) {
      // No inhabitant satisfies any concrete target, while a TypeVar still needs
      // the binding-aware path so fresh call generics retain `Never` (#2942).
      (Type::Never, expected) if !matches!(expected, Type::TypeVar(_)) => {}
      (Type::TypeVar(left), Type::TypeVar(right)) if left == right => {}
      // Other generic-variable relations need the binding-aware path below,
      // including when their exact inferred value is Dynamic.
      (Type::TypeVar(_), _) | (_, Type::TypeVar(_)) => return Ok(None),
      (_, Type::Never) => return Ok(Some((Mismatch, stats))),
      (_, Type::Dynamic) => {}
      (Type::Dynamic, _) => {
        if matches!(mode, PlainRelationMode::Proof) {
          result = result.and(NeedsBoundary(Boundary::Dynamic));
        }
      }
      // Union membership needs the member list; the full matcher owns it.
      _ if !Type::same_zero_arg_type_ref(actual, expected) && (actual.names_union() || expected.names_union()) => return Ok(None),
      (Type::List(left), Type::List(right))
      | (Type::Set(left), Type::Set(right))
      | (Type::Variadic(left), Type::Variadic(right))
      | (Type::Nullable(left), Type::Nullable(right))
      | (Type::JsPromise(left), Type::JsPromise(right)) => push_pair(&mut worklist, left, right, depth),
      (Type::JsPromise(_), Type::JsObject) => {}
      (Type::Ref(left, _), Type::Ref(right, _)) | (Type::BufList(left), Type::BufList(right)) => {
        push_pair(&mut worklist, left, right, depth);
        if matches!(mode, PlainRelationMode::Proof) {
          worklist.push((right.as_ref(), left.as_ref(), depth + 1));
        }
      }
      (Type::Map(actual_key, actual_value), Type::Map(expected_key, expected_value)) => {
        push_pair(&mut worklist, actual_key, expected_key, depth);
        push_pair(&mut worklist, actual_value, expected_value, depth);
      }
      // Positions are fixed: lengths must agree and each slot relates independently.
      (Type::Tuple(left), Type::Tuple(right)) => {
        if left.len() != right.len() {
          return Ok(Some((Mismatch, stats)));
        }
        for (left, right) in left.iter().zip(right.iter()) {
          push_pair(&mut worklist, left, right, depth);
        }
      }
      // Only a homogeneous tuple is also a `List T`; a heterogeneous one never
      // widens to a List, not even `List Dynamic`. A List never narrows to a
      // tuple either: its length is unproven.
      (Type::Tuple(left), Type::List(right)) => match Type::homogeneous_tuple_item(left) {
        Some(item) => push_pair(&mut worklist, item, right, depth),
        None => return Ok(Some((Mismatch, stats))),
      },
      (Type::TypeRef(actual_name, actual_args), Type::TypeRef(expected_name, expected_args)) => {
        if actual_name != expected_name
          && (actual.expand_single_type_alias().is_some()
            || expected.expand_single_type_alias().is_some()
            || (actual.resolve_schema_alias().is_some_and(|a| {
              !matches!(
                a.as_ref(),
                Type::StructDef(_) | Type::EnumDef(_) | Type::TraitDef(_) | Type::ImplDef(_) | Type::OpenFamily(_)
              )
            }) && expected.resolve_schema_alias().is_some_and(|e| {
              !matches!(
                e.as_ref(),
                Type::StructDef(_) | Type::EnumDef(_) | Type::TraitDef(_) | Type::ImplDef(_) | Type::OpenFamily(_)
              )
            })))
        {
          // Let the guarded alias-aware relation compare the expanded shapes.
          return Ok(None);
        }
        if matches!(mode, PlainRelationMode::Compatibility) && !expected_args.is_empty() && expected.resolve_to_struct().is_some() {
          return Ok(None);
        }
        match Type::type_ref_nominal_match(actual_name, expected_name) {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
        match push_nominal_args(&mut worklist, actual_args, expected_args, depth, mode, false, &mut result) {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
      }
      (Type::Struct(actual_def, actual_args), Type::Struct(expected_def, expected_args)) => {
        if matches!(mode, PlainRelationMode::Compatibility) && !expected_args.is_empty() {
          return Ok(None);
        }
        let nominal_match = if Arc::ptr_eq(actual_def, expected_def) {
          Some(true)
        } else {
          Type::struct_nominal_match(actual_def, expected_def)
        };
        match nominal_match {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
        match push_nominal_args(&mut worklist, actual_args, expected_args, depth, mode, true, &mut result) {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
      }
      (Type::Enum(actual_def, actual_args), Type::Enum(expected_def, expected_args)) => {
        let nominal_match = if Arc::ptr_eq(actual_def, expected_def) {
          Some(true)
        } else {
          Type::enum_nominal_match(actual_def, expected_def)
        };
        match nominal_match {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
        match push_nominal_args(&mut worklist, actual_args, expected_args, depth, mode, false, &mut result) {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
      }
      _ if actual.is_same_scalar_leaf(expected) => {}
      (Type::Numeric(actual), Type::Numeric(expected)) if actual == expected => {}
      (Type::Numeric(_), Type::Number) => {}
      (Type::Number | Type::Numeric(_), Type::Numeric(_)) => {
        if matches!(mode, PlainRelationMode::Proof) {
          result = result.and(NeedsBoundary(Boundary::NumericRefinement));
        } else {
          return Ok(Some((Mismatch, stats)));
        }
      }
      // Introducing nullability preserves the payload evidence. Only
      // elimination requires a checked boundary; containers recurse here too.
      (Type::Nil, Type::Nullable(_)) => {}
      (plain, Type::Nullable(inner)) if !matches!(plain, Type::Nullable(_)) => {
        worklist.push((plain, inner.as_ref(), depth + 1));
      }
      (Type::Nullable(inner), plain) if !matches!(plain, Type::Nullable(_)) => {
        if matches!(mode, PlainRelationMode::Proof) {
          result = result.and(NeedsBoundary(Boundary::NullableElimination));
          worklist.push((inner.as_ref(), plain, depth + 1));
        } else {
          return Ok(Some((Mismatch, stats)));
        }
      }
      (Type::Fn(_), _)
      | (_, Type::Fn(_))
      | (Type::Macro(_), _)
      | (_, Type::Macro(_))
      | (Type::Syntax(_), _)
      | (_, Type::Syntax(_))
      | (Type::Union(_), _)
      | (_, Type::Union(_))
      | (Type::TraitDef(_), _)
      | (_, Type::TraitDef(_))
      | (Type::ImplDef(_), _)
      | (_, Type::ImplDef(_))
      | (Type::OpenFamily(_), _)
      | (_, Type::OpenFamily(_))
      | (Type::DynTrait(_), _)
      | (_, Type::DynTrait(_))
      | (Type::TraitSet(_), _)
      | (_, Type::TraitSet(_))
      | (Type::TypeSlot(_), _)
      | (_, Type::TypeSlot(_))
      | (Type::StructDef(_), _)
      | (_, Type::StructDef(_))
      | (Type::EnumDef(_), _)
      | (_, Type::EnumDef(_))
      | (Type::TypeRef(_, _), _)
      | (_, Type::TypeRef(_, _)) => return Ok(None),
      _ if is_plain_mismatch_node(actual) && is_plain_mismatch_node(expected) => return Ok(Some((Mismatch, stats))),
      _ => return Ok(None),
    }
    stats.max_worklist = stats.max_worklist.max(worklist.len());
  }

  Ok(Some((result, stats)))
}
