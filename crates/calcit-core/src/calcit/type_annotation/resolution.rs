use super::*;

impl CalcitTypeAnnotation {
  /// Render a concise representation used in warnings or logs
  pub fn to_brief_string(&self) -> String {
    let mut remaining = 128;
    self.to_brief_string_bounded(0, &mut remaining)
  }

  pub(super) fn to_brief_string_bounded(&self, depth: usize, remaining: &mut usize) -> String {
    if depth >= TYPE_DIAGNOSTIC_DEPTH_LIMIT || *remaining == 0 {
      return "…".to_owned();
    }
    *remaining -= 1;
    // Collection tags describe the runtime kind, not their generic contract.
    if !matches!(
      self,
      Self::List(_) | Self::Map(_, _) | Self::Set(_) | Self::Ref(_, _) | Self::BufList(_)
    ) && let Some(tag) = self.builtin_tag_name()
    {
      return format!(":{tag}");
    }

    match self {
      Self::Fn(signature) => signature.render_signature_brief_bounded(depth + 1, remaining),
      Self::Variadic(inner) => format!("&{}", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::List(inner) => format!("list<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::Map(k, v) => format!(
        "map<{},{}>",
        k.to_brief_string_bounded(depth + 1, remaining),
        v.to_brief_string_bounded(depth + 1, remaining)
      ),
      Self::Set(inner) => format!("set<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::Ref(inner, _) => format!("ref<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::BufList(inner) => format!("buf-list<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::Tuple(items) => {
        let rendered = render_bounded_type_list(items, depth + 1, remaining, CalcitTypeAnnotation::to_brief_string_bounded);
        format!("tuple<{rendered}>")
      }
      Self::Union(u) => format!("{}", Calcit::UnionDef(u.clone())),
      Self::TraitDef(t) => format!("{}", Calcit::Trait(t.clone())),
      Self::ImplDef(i) => format!("{}", Calcit::Impl(i.clone())),
      Self::OpenFamily(family) => format!(":{}", family.tag_name()),
      Self::Nullable(inner) => format!("js-nullish<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::Struct(base, args) => {
        if args.is_empty() {
          format!("struct {}", base.name)
        } else {
          let rendered = render_bounded_type_list(args, depth + 1, remaining, CalcitTypeAnnotation::to_brief_string_bounded);
          format!("struct {}<{}>", base.name, rendered)
        }
      }
      Self::DynTrait(trait_def) => format!("dyn {}", trait_def.name),
      Self::TraitSet(traits) => match traits.as_slice() {
        [trait_def] => format!("trait {}", trait_def.name),
        _ => {
          let rendered = traits.iter().map(|t| t.name.to_string()).collect::<Vec<_>>().join(" ");
          format!("traits {rendered}")
        }
      },
      Self::TypeVar(name) => format!("'{}", source_type_variable(name)),
      Self::TypeRef(name, args) => {
        if args.is_empty() {
          format!("'{name}")
        } else {
          let rendered = render_bounded_type_list(args, depth + 1, remaining, CalcitTypeAnnotation::to_brief_string_bounded);
          format!("'{name}<{rendered}>")
        }
      }
      Self::Enum(enum_def, args) => {
        if args.is_empty() {
          format!("enum {}", enum_def.name())
        } else {
          let rendered = render_bounded_type_list(args, depth + 1, remaining, CalcitTypeAnnotation::to_brief_string_bounded);
          format!("enum {}<{}>", enum_def.name(), rendered)
        }
      }
      Self::StructDef(struct_def) => format!("struct-def {}", struct_def.name),
      Self::EnumDef(enum_def) => format!("enum-def {}", enum_def.name()),
      Self::Dynamic => "dynamic".to_string(),
      Self::Syntax(contract) => match contract.as_ref() {
        MacroSyntaxType::Syntax => "Syntax".to_string(),
        MacroSyntaxType::SyntaxSymbol => "SyntaxSymbol".to_string(),
        MacroSyntaxType::SyntaxList => "SyntaxList".to_string(),
        MacroSyntaxType::Expr(inner) => format!("Expr<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      },
      Self::TypeSlot(name) => format!("type-slot({name})"),
      Self::AssocType(base, assoc, args) => {
        let head = format!("{}::{}", base.to_brief_string_bounded(depth + 1, remaining), assoc.ref_str());
        if args.is_empty() {
          head
        } else {
          let rendered_args = args
            .iter()
            .map(|arg| arg.to_brief_string_bounded(depth + 1, remaining))
            .collect::<Vec<_>>()
            .join(", ");
          format!("{head}<{rendered_args}>")
        }
      }
      _ => "unknown".to_string(),
    }
  }

  /// Substitute all `TypeVar` occurrences with their bound types from `bindings`.
  /// Returns a new annotation with variables resolved; unbound variables remain as-is.
  pub fn substitute_type_vars(&self, bindings: &TypeBindings) -> Arc<CalcitTypeAnnotation> {
    self.substitute_scoped_type_vars(bindings, false)
  }

  /// Rename free variables without capturing a nested function's quantifiers.
  pub(crate) fn substitute_free_type_vars(&self, bindings: &TypeBindings) -> Arc<CalcitTypeAnnotation> {
    self.substitute_scoped_type_vars_with_bounds(bindings, true, &[])
  }

  pub fn substitute_type_vars_with_where_bounds(
    &self,
    bindings: &TypeBindings,
    where_bounds: &[CalcitGenericBound],
  ) -> Arc<CalcitTypeAnnotation> {
    self.substitute_scoped_type_vars_with_bounds(bindings, false, where_bounds)
  }

  pub(super) fn substitute_scoped_type_vars(&self, bindings: &TypeBindings, preserve_binders: bool) -> Arc<CalcitTypeAnnotation> {
    self.substitute_scoped_type_vars_with_bounds(bindings, preserve_binders, &[])
  }

  fn resolve_assoc_trait_hint(type_var: &str, assoc: &EdnTag, where_bounds: &[CalcitGenericBound]) -> Option<Arc<str>> {
    if where_bounds.is_empty() {
      return None;
    }
    let var_norm = source_type_variable(type_var.trim_start_matches('\''));
    let mut matching_traits: Vec<&Arc<CalcitTrait>> = Vec::new();
    for bound in where_bounds {
      if source_type_variable(bound.name.trim_start_matches('\'')) == var_norm {
        matching_traits.extend(bound.traits.iter());
      }
    }
    if matching_traits.is_empty() {
      return None;
    }
    // Prefer a bound trait that explicitly declares `assoc` (directly or via supertraits).
    for trait_def in &matching_traits {
      if trait_def.associated_types.iter().any(|t| t.ref_str() == assoc.ref_str()) {
        return Some(
          trait_def
            .definition_ref
            .clone()
            .unwrap_or_else(|| Arc::from(trait_def.name.ref_str())),
        );
      }
      if let Ok(reachable) = trait_def.normalized_reachable_traits()
        && let Some(owner) = reachable
          .iter()
          .find(|t| t.associated_types.iter().any(|a| a.ref_str() == assoc.ref_str()))
      {
        return Some(owner.definition_ref.clone().unwrap_or_else(|| Arc::from(owner.name.ref_str())));
      }
    }
    // Single trait bound fallback (covers placeholder traits without loaded associated_types).
    if matching_traits.len() == 1 {
      let trait_def = matching_traits[0];
      return Some(
        trait_def
          .definition_ref
          .clone()
          .unwrap_or_else(|| Arc::from(trait_def.name.ref_str())),
      );
    }
    None
  }

  pub(super) fn substitute_scoped_type_vars_with_bounds(
    &self,
    bindings: &TypeBindings,
    preserve_binders: bool,
    where_bounds: &[CalcitGenericBound],
  ) -> Arc<CalcitTypeAnnotation> {
    // Fast path for leaf annotations that never contain `TypeVar` or `AssocType`,
    // avoiding heap allocations for `tasks`, `values`, and the memo table.
    match self {
      Self::TypeVar(name) => {
        return bindings.get(name).cloned().unwrap_or_else(|| Arc::new(self.clone()));
      }
      Self::TypeRef(_, args) | Self::Struct(_, args) | Self::Enum(_, args) if args.is_empty() => {
        return Arc::new(self.clone());
      }
      Self::Tuple(items) if items.is_empty() => {
        return Arc::new(self.clone());
      }
      Self::Syntax(contract) if !matches!(contract.as_ref(), MacroSyntaxType::Expr(_)) => {
        return Arc::new(self.clone());
      }
      Self::Bool
      | Self::Number
      | Self::Numeric(_)
      | Self::String
      | Self::Tag
      | Self::Symbol
      | Self::Buffer
      | Self::CirruQuote
      | Self::Method
      | Self::JsObject
      | Self::FfiResource
      | Self::Any
      | Self::Nil
      | Self::Unit
      | Self::Dynamic
      | Self::Never
      | Self::OpenFamily(_)
      | Self::DynTrait(_)
      | Self::TraitSet(_)
      | Self::TraitDef(_)
      | Self::ImplDef(_)
      | Self::Union(_)
      | Self::TypeSlot(_)
      | Self::StructDef(_)
      | Self::EnumDef(_) => {
        return Arc::new(self.clone());
      }
      _ => {}
    }

    enum Unary {
      List,
      Set,
      Ref(FnOpenReasonNote),
      BufList,
      Nullable,
      Variadic,
      SyntaxExpr,
    }

    enum Task<'a> {
      Visit(&'a CalcitTypeAnnotation, usize),
      Cache((usize, usize)),
      BuildUnary(Unary),
      BuildMap,
      BuildTuple(usize),
      BuildTypeRef(Arc<str>, usize),
      BuildStruct(Arc<CalcitStructDef>, usize),
      BuildEnum(Arc<CalcitEnumDef>, usize),
      BuildAssocType(EdnTag, usize, Option<Arc<str>>),
      BuildFn(Arc<CalcitFnTypeAnnotation>, usize, bool),
    }

    let mut tasks = vec![Task::Visit(self, 0)];
    let mut lexical_bindings: Vec<TypeBindings> = vec![];
    let mut values: Vec<Arc<CalcitTypeAnnotation>> = vec![];
    let mut cache: foldhash::HashMap<(usize, usize), Arc<CalcitTypeAnnotation>> = foldhash::HashMap::default();
    while let Some(task) = tasks.pop() {
      match task {
        Task::Visit(annotation, scope) => {
          let current_bindings = if scope == 0 { bindings } else { &lexical_bindings[scope - 1] };
          // Handle leaf variants directly without touching the memo table.
          match annotation {
            Self::TypeVar(name) => {
              values.push(current_bindings.get(name).cloned().unwrap_or_else(|| Arc::new(annotation.clone())));
              continue;
            }
            Self::TypeRef(_, args) | Self::Struct(_, args) | Self::Enum(_, args) if args.is_empty() => {
              values.push(Arc::new(annotation.clone()));
              continue;
            }
            Self::Tuple(items) if items.is_empty() => {
              values.push(Arc::new(annotation.clone()));
              continue;
            }
            Self::Syntax(contract) if !matches!(contract.as_ref(), MacroSyntaxType::Expr(_)) => {
              values.push(Arc::new(annotation.clone()));
              continue;
            }
            Self::Bool
            | Self::Number
            | Self::Numeric(_)
            | Self::String
            | Self::Tag
            | Self::Symbol
            | Self::Buffer
            | Self::CirruQuote
            | Self::Method
            | Self::JsObject
            | Self::FfiResource
            | Self::Any
            | Self::Nil
            | Self::Unit
            | Self::Dynamic
            | Self::Never
            | Self::OpenFamily(_)
            | Self::DynTrait(_)
            | Self::TraitSet(_)
            | Self::TraitDef(_)
            | Self::ImplDef(_)
            | Self::Union(_)
            | Self::TypeSlot(_)
            | Self::StructDef(_)
            | Self::EnumDef(_) => {
              values.push(Arc::new(annotation.clone()));
              continue;
            }
            _ => {}
          }
          let cache_key = (std::ptr::from_ref(annotation) as usize, scope);
          if let Some(cached) = cache.get(&cache_key) {
            values.push(cached.clone());
            continue;
          }
          tasks.push(Task::Cache(cache_key));
          match annotation {
            Self::AssocType(base, assoc, args) => {
              let required_trait = match base.as_ref() {
                Self::TypeVar(name) | Self::TypeSlot(name) => Self::resolve_assoc_trait_hint(name, assoc, where_bounds),
                _ => None,
              };
              tasks.push(Task::BuildAssocType(assoc.clone(), args.len(), required_trait));
              tasks.extend(args.iter().rev().map(|arg| Task::Visit(arg, scope)));
              tasks.push(Task::Visit(base, scope));
            }
            Self::TypeRef(name, args) => {
              tasks.push(Task::BuildTypeRef(name.clone(), args.len()));
              tasks.extend(args.iter().rev().map(|arg| Task::Visit(arg, scope)));
            }
            Self::List(inner) => {
              tasks.push(Task::BuildUnary(Unary::List));
              tasks.push(Task::Visit(inner, scope));
            }
            Self::Set(inner) => {
              tasks.push(Task::BuildUnary(Unary::Set));
              tasks.push(Task::Visit(inner, scope));
            }
            Self::Ref(inner, open_reason) => {
              tasks.push(Task::BuildUnary(Unary::Ref(*open_reason)));
              tasks.push(Task::Visit(inner, scope));
            }
            Self::BufList(inner) => {
              tasks.push(Task::BuildUnary(Unary::BufList));
              tasks.push(Task::Visit(inner, scope));
            }
            Self::Nullable(inner) => {
              tasks.push(Task::BuildUnary(Unary::Nullable));
              tasks.push(Task::Visit(inner, scope));
            }
            Self::Variadic(inner) => {
              tasks.push(Task::BuildUnary(Unary::Variadic));
              tasks.push(Task::Visit(inner, scope));
            }
            Self::Syntax(contract) => match contract.as_ref() {
              MacroSyntaxType::Expr(inner) => {
                tasks.push(Task::BuildUnary(Unary::SyntaxExpr));
                tasks.push(Task::Visit(inner, scope));
              }
              MacroSyntaxType::Syntax | MacroSyntaxType::SyntaxSymbol | MacroSyntaxType::SyntaxList => {
                values.push(Arc::new(annotation.clone()));
              }
            },
            Self::Map(key, value) => {
              tasks.push(Task::BuildMap);
              tasks.push(Task::Visit(value, scope));
              tasks.push(Task::Visit(key, scope));
            }
            Self::Tuple(items) => {
              tasks.push(Task::BuildTuple(items.len()));
              tasks.extend(items.iter().rev().map(|item| Task::Visit(item, scope)));
            }
            Self::Struct(base, args) => {
              tasks.push(Task::BuildStruct(base.clone(), args.len()));
              tasks.extend(args.iter().rev().map(|arg| Task::Visit(arg, scope)));
            }
            Self::Enum(base, args) => {
              tasks.push(Task::BuildEnum(base.clone(), args.len()));
              tasks.extend(args.iter().rev().map(|arg| Task::Visit(arg, scope)));
            }
            Self::Fn(signature) => {
              let scope = if preserve_binders && signature.generics.iter().any(|name| current_bindings.contains_key(name)) {
                let mut nested = current_bindings.clone();
                for name in signature.generics.iter() {
                  nested.remove(name);
                }
                lexical_bindings.push(nested);
                lexical_bindings.len()
              } else {
                scope
              };
              tasks.push(Task::BuildFn(
                signature.clone(),
                signature.arg_types.len(),
                signature.rest_type.is_some(),
              ));
              if let Some(guard) = &signature.guard {
                tasks.push(Task::Visit(guard, scope));
              }
              if let Some(rest) = &signature.rest_type {
                tasks.push(Task::Visit(rest, scope));
              }
              tasks.push(Task::Visit(&signature.return_type, scope));
              tasks.extend(signature.arg_types.iter().rev().map(|arg| Task::Visit(arg, scope)));
            }
            _ => values.push(Arc::new(annotation.clone())),
          }
        }
        Task::Cache(cache_key) => {
          cache.insert(cache_key, values.last().expect("substitution cached result").clone());
        }
        Task::BuildUnary(kind) => {
          let inner = values.pop().expect("substitution unary result");
          values.push(Arc::new(match kind {
            Unary::List => Self::List(inner),
            Unary::Set => Self::Set(inner),
            Unary::Ref(open_reason) => Self::Ref(inner, open_reason),
            Unary::BufList => Self::BufList(inner),
            Unary::Nullable => Self::Nullable(inner),
            Unary::Variadic => Self::Variadic(inner),
            Unary::SyntaxExpr => Self::Syntax(Arc::new(MacroSyntaxType::Expr(inner))),
          }));
        }
        Task::BuildMap => {
          let value = values.pop().expect("substitution map value");
          let key = values.pop().expect("substitution map key");
          values.push(Arc::new(Self::Map(key, value)));
        }
        Task::BuildTuple(count) => {
          let items = values.split_off(values.len() - count);
          values.push(Arc::new(Self::Tuple(Arc::new(items))));
        }
        Task::BuildTypeRef(name, count) => {
          let args = values.split_off(values.len() - count);
          values.push(Arc::new(Self::TypeRef(name, Arc::new(args))));
        }
        Task::BuildStruct(base, count) => {
          let args = values.split_off(values.len() - count);
          values.push(Arc::new(Self::Struct(base, Arc::new(args))));
        }
        Task::BuildEnum(base, count) => {
          let args = values.split_off(values.len() - count);
          values.push(Arc::new(Self::Enum(base, Arc::new(args))));
        }
        Task::BuildAssocType(assoc, arg_count, required_trait) => {
          let assoc_args = values.split_off(values.len() - arg_count);
          let base = values.pop().expect("substitution assoc type base");
          values.push(Self::project_associated_type_for_trait_with_args(
            base,
            assoc,
            Arc::new(assoc_args),
            required_trait.as_deref(),
          ));
        }
        Task::BuildFn(signature, arg_count, has_rest) => {
          let guard = signature.guard.is_some().then(|| values.pop().expect("substituted guard target"));
          let child_count = arg_count + 1 + usize::from(has_rest);
          let mut children = values.split_off(values.len() - child_count);
          let args = children.drain(..arg_count).collect();
          let return_type = children.remove(0);
          let rest_type = has_rest.then(|| children.remove(0));
          let cases = if signature.cases.is_empty() {
            signature.cases.clone()
          } else {
            Arc::new(
              signature
                .cases
                .iter()
                .map(|case| {
                  match Self::Fn(case.clone())
                    .substitute_scoped_type_vars(bindings, preserve_binders)
                    .as_ref()
                  {
                    Self::Fn(updated) => updated.clone(),
                    _ => case.clone(),
                  }
                })
                .collect(),
            )
          };
          values.push(Arc::new(Self::Fn(Arc::new(CalcitFnTypeAnnotation {
            open_reason: signature.open_reason,
            guard,
            cases,
            runtime_arity: signature.runtime_arity,
            generics: signature.generics.clone(),
            where_bounds: signature.where_bounds.clone(),
            arg_types: args,
            return_type,
            fn_kind: signature.fn_kind,
            rest_type,
            features: signature.features.clone(),
          }))));
        }
      }
    }
    values.pop().expect("substitution root result")
  }

  /// Invoke `visit` on every immediate child type annotation in traversal order.
  fn for_each_child<'a>(&'a self, visit: &mut impl FnMut(&'a Self)) {
    match self {
      Self::TypeRef(_, args) | Self::Struct(_, args) | Self::Enum(_, args) | Self::Tuple(args) => {
        args.iter().for_each(|arg| visit(arg));
      }
      Self::List(inner)
      | Self::Set(inner)
      | Self::Ref(inner, _)
      | Self::BufList(inner)
      | Self::Nullable(inner)
      | Self::Variadic(inner) => {
        visit(inner);
      }
      Self::AssocType(base, _, args) => {
        visit(base);
        args.iter().for_each(|arg| visit(arg));
      }
      Self::Map(key, value) => {
        visit(key);
        visit(value);
      }
      Self::Fn(signature) => {
        let mut visit_fn = |sig: &'a CalcitFnTypeAnnotation| {
          sig.arg_types.iter().for_each(|arg| visit(arg));
          if let Some(rest) = &sig.rest_type {
            visit(rest);
          }
          visit(&sig.return_type);
          if let Some(guard) = &sig.guard {
            visit(guard);
          }
        };
        visit_fn(signature);
        for case in signature.cases.iter() {
          visit_fn(case);
        }
      }
      _ => {}
    }
  }

  /// Check whether any nested component (including `self`) satisfies `predicate`.
  pub(crate) fn any_component(&self, predicate: impl Fn(&Self) -> bool) -> bool {
    let mut pending = vec![self];
    while let Some(annotation) = pending.pop() {
      if predicate(annotation) {
        return true;
      }
      annotation.for_each_child(&mut |child| pending.push(child));
    }
    false
  }

  /// Visit components top-down; `visit` returns whether to descend into one.
  /// Children are the same as for `any_component`.
  pub(crate) fn walk_components(&self, visit: &mut impl FnMut(&Self) -> bool) {
    if !visit(self) {
      return;
    }
    self.for_each_child(&mut |child| child.walk_components(visit));
  }

  /// Check whether this annotation contains any `TypeVar`.
  pub fn contains_type_var(&self) -> bool {
    self.any_component(|annotation| matches!(annotation, Self::TypeVar(_)))
  }

  /// Check whether this annotation contains `Never`, e.g. the payload slot
  /// inferred from a payload-free constructor such as `Option :none`.
  pub(crate) fn contains_never(&self) -> bool {
    self.any_component(|annotation| matches!(annotation, Self::Never))
  }

  /// Refine payload-free inference only to a proven closed supertype. The
  /// ordinary relation still controls variance, nominal identity and Ref
  /// invariance; caller-owned variables cannot be inferred in reverse.
  pub(super) fn can_refine_bottom_binding(&self, actual: &Self) -> bool {
    self.contains_never() && !self.contains_type_var() && !actual.contains_type_var() && self.is_proven_for(actual)
  }

  /// Prove `self <: expected` treating all `TypeVar`s as rigid (never
  /// speculatively binding an unbound variable in a temporary map).
  pub(super) fn is_rigidly_proven_for(&self, expected: &Self) -> bool {
    CallTypeProof::default().prove(self, expected).is_proven()
  }

  /// Least upper bound of two types when refining `Never` (bottom) slots
  /// componentwise in covariant positions (for example, `Result<Never, String>`
  /// and `Result<Number, Never>` join to `Result<Number, String>`, and
  /// `Map<Never, Number>` and `Map<Tag, Never>` join to `Map<Tag, Number>`).
  ///
  /// Returns `None` when neither type contains `Never` or when any non-`Never`
  /// position is incompatible (or invariant, such as `Ref`). Never invents
  /// `Dynamic`.
  pub(crate) fn join_never_types(left: &Self, right: &Self) -> Option<Arc<Self>> {
    if !left.contains_never() && !right.contains_never() {
      return None;
    }
    let joined = Self::join_never_inner(left, right)?;
    if joined.as_ref() == left && joined.as_ref() == right {
      return None;
    }
    Some(joined)
  }

  fn join_never_inner(left: &Self, right: &Self) -> Option<Arc<Self>> {
    if matches!(left, Self::Never) {
      return Some(Arc::new(right.clone()));
    }
    if matches!(right, Self::Never) {
      return Some(Arc::new(left.clone()));
    }
    if left == right {
      return Some(Arc::new(left.clone()));
    }
    if !left.contains_never() && !right.contains_never() {
      if !right.mentions_dynamic() && left.is_rigidly_proven_for(right) {
        return Some(Arc::new(right.clone()));
      }
      if !left.mentions_dynamic() && right.is_rigidly_proven_for(left) {
        return Some(Arc::new(left.clone()));
      }
      return None;
    }
    struct JoinNeverCtx;
    impl StructuralJoinContext for JoinNeverCtx {
      fn join_child(
        &self,
        _expected: Option<&Arc<CalcitTypeAnnotation>>,
        left: &Arc<CalcitTypeAnnotation>,
        right: &Arc<CalcitTypeAnnotation>,
      ) -> Option<Arc<CalcitTypeAnnotation>> {
        CalcitTypeAnnotation::join_never_inner(left, right)
      }
      fn join_nominal(
        &self,
        _expected: Option<&Arc<CalcitTypeAnnotation>>,
        left: &Arc<CalcitTypeAnnotation>,
        right: &Arc<CalcitTypeAnnotation>,
      ) -> StructuralJoinOutcome {
        if matches!(
          (left.as_ref(), right.as_ref()),
          (CalcitTypeAnnotation::TypeRef(_, _), CalcitTypeAnnotation::TypeRef(_, _))
        ) {
          return StructuralJoinOutcome::NotApplicable;
        }
        let join_one = |_: Option<&Arc<CalcitTypeAnnotation>>, x: &Arc<CalcitTypeAnnotation>, y: &Arc<CalcitTypeAnnotation>| {
          CalcitTypeAnnotation::join_never_inner(x, y)
        };
        match join_nominal_family(
          None,
          left,
          right,
          |t| match t.as_ref() {
            CalcitTypeAnnotation::Enum(e, a) => Some((e.clone(), a.clone())),
            CalcitTypeAnnotation::TypeRef(_, a) => t.resolve_to_enum().map(|e| (Arc::new(e), a.clone())),
            _ => None,
          },
          |e1, e2| e1 == e2 || e1.same_nominal_definition(e2) || e1.shares_local_definition_storage(e2),
          CalcitTypeAnnotation::Enum,
          join_one,
        ) {
          StructuralJoinOutcome::NotApplicable => join_nominal_family(
            None,
            left,
            right,
            |t| match t.as_ref() {
              CalcitTypeAnnotation::Struct(s, a) => Some((s.clone(), a.clone())),
              CalcitTypeAnnotation::TypeRef(_, a) => t.resolve_to_struct().map(|s| (Arc::new(s), a.clone())),
              _ => None,
            },
            |s1, s2| s1 == s2 || s1.same_nominal_definition(s2) || s1.shares_local_definition_storage(s2),
            CalcitTypeAnnotation::Struct,
            join_one,
          ),
          outcome => outcome,
        }
      }
      fn match_type_ref_names(
        &self,
        _left: &Arc<CalcitTypeAnnotation>,
        n1: &str,
        _right: &Arc<CalcitTypeAnnotation>,
        n2: &str,
      ) -> bool {
        CalcitTypeAnnotation::type_ref_name_matches(n1, n2)
      }
    }
    match join_structural_with(&JoinNeverCtx, None, &Arc::new(left.clone()), &Arc::new(right.clone())) {
      StructuralJoinOutcome::Joined(ty) => Some(ty),
      StructuralJoinOutcome::Incompatible => None,
      StructuralJoinOutcome::NotApplicable => {
        if !right.mentions_dynamic() && left.is_rigidly_proven_for(right) {
          Some(Arc::new(right.clone()))
        } else if !left.mentions_dynamic() && right.is_rigidly_proven_for(left) {
          Some(Arc::new(left.clone()))
        } else {
          None
        }
      }
    }
  }

  /// Check whether this annotation recursively contains one named `TypeVar`.
  ///
  /// Generic matching uses this as an occurs-check before recording a binding,
  /// so a value such as `Optional<T>` cannot bind `T` to a type containing
  /// itself and make later comparisons recurse forever.
  pub(crate) fn contains_type_var_named(&self, name: &str) -> bool {
    self.any_component(|annotation| matches!(annotation, Self::TypeVar(current) if current.as_ref() == name))
  }

  /// Binding-aware occurs-check used before inserting a generic binding.
  ///
  /// Following existing aliases is necessary to reject indirect cycles such
  /// as `T = U` followed by `U = Optional<T>`. `visiting` also keeps this
  /// defensive check finite if it receives an already-cyclic binding graph.
  pub(super) fn contains_type_var_named_with_bindings(&self, name: &str, bindings: &TypeBindings) -> bool {
    if self.contains_type_var_named(name) {
      return true;
    }

    fn walk(annotation: &CalcitTypeAnnotation, name: &str, bindings: &TypeBindings, visiting: &mut HashSet<Arc<str>>) -> bool {
      match annotation {
        CalcitTypeAnnotation::TypeVar(current) => {
          if current.as_ref() == name {
            return true;
          }
          if !visiting.insert(current.clone()) {
            return false;
          }
          let found = bindings
            .get(current)
            .is_some_and(|bound| walk(bound.as_ref(), name, bindings, visiting));
          visiting.remove(current);
          found
        }
        CalcitTypeAnnotation::TypeRef(_, args)
        | CalcitTypeAnnotation::Struct(_, args)
        | CalcitTypeAnnotation::Enum(_, args)
        | CalcitTypeAnnotation::Tuple(args) => args.iter().any(|arg| walk(arg, name, bindings, visiting)),
        CalcitTypeAnnotation::List(inner)
        | CalcitTypeAnnotation::Set(inner)
        | CalcitTypeAnnotation::Ref(inner, _)
        | CalcitTypeAnnotation::BufList(inner)
        | CalcitTypeAnnotation::Nullable(inner)
        | CalcitTypeAnnotation::Variadic(inner) => walk(inner, name, bindings, visiting),
        CalcitTypeAnnotation::Map(key, value) => walk(key, name, bindings, visiting) || walk(value, name, bindings, visiting),
        CalcitTypeAnnotation::Fn(signature) => {
          signature.arg_types.iter().any(|arg| walk(arg, name, bindings, visiting))
            || walk(&signature.return_type, name, bindings, visiting)
            || signature.guard.as_ref().is_some_and(|guard| walk(guard, name, bindings, visiting))
            || signature
              .rest_type
              .as_ref()
              .is_some_and(|rest| walk(rest, name, bindings, visiting))
            || signature
              .cases
              .iter()
              .any(|case| walk(&CalcitTypeAnnotation::Fn(case.clone()), name, bindings, visiting))
        }
        _ => false,
      }
    }

    walk(self, name, bindings, &mut HashSet::new())
  }

  /// Try to resolve this type annotation to a concrete `CalcitStructDef` definition.
  /// Works for `Struct(def, _)` and `TypeRef("ns/name", _)` that can be
  /// looked up from the program registry.
  pub fn resolve_to_struct(&self) -> Option<CalcitStructDef> {
    self.resolve_to_struct_with_ref().map(|(s, _)| s)
  }

  /// Resolve to struct, also returning the (ns, def) path when available from a TypeRef.
  /// The path can be used to construct an Import reference for JS codegen compatibility.
  #[allow(clippy::type_complexity)]
  pub fn resolve_to_struct_with_ref(&self) -> Option<(CalcitStructDef, Option<(Arc<str>, Arc<str>)>)> {
    match self {
      Self::Struct(base, _) => Some((base.as_ref().clone(), split_nominal_definition_ref(base.definition_ref.as_deref()))),
      Self::TypeRef(name, _) => {
        // TypeRef name may be "ns/def" or just "def" — try to split on '/'
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some((ns, def)) = stripped.rsplit_once('/') {
          resolve_struct_from_program(ns, def).map(|s| (s, Some((Arc::from(ns), Arc::from(def)))))
        } else {
          current_type_annotation_namespace()
            .and_then(|ns| resolve_struct_from_program(&ns, stripped).map(|s| (s, Some((ns, Arc::from(stripped))))))
            .or_else(|| resolve_struct_from_program(CORE_NS, stripped).map(|s| (s, Some((Arc::from(CORE_NS), Arc::from(stripped))))))
        }
      }
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.resolve_to_struct_with_ref()),
      _ => None,
    }
  }

  /// Try to resolve this type annotation to a concrete `CalcitEnumDef` definition.
  /// Works for `Enum(def, _)` and `TypeRef("ns/name", _)` that can be
  /// looked up from the program registry.
  pub fn resolve_to_enum(&self) -> Option<CalcitEnumDef> {
    self.resolve_to_enum_with_ref().map(|(e, _)| e)
  }

  /// Resolve to enum, also returning the (ns, def) path when available from a TypeRef.
  /// The path can be used to construct an Import reference for JS codegen compatibility.
  #[allow(clippy::type_complexity)]
  pub fn resolve_to_enum_with_ref(&self) -> Option<(CalcitEnumDef, Option<(Arc<str>, Arc<str>)>)> {
    match self {
      Self::Enum(base, _) => Some((
        base.as_ref().clone(),
        split_nominal_definition_ref(base.definition_ref().map(AsRef::as_ref)),
      )),
      Self::TypeRef(name, _) => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some((ns, def)) = stripped.rsplit_once('/') {
          resolve_enum_from_program(ns, def).map(|e| (e, Some((Arc::from(ns), Arc::from(def)))))
        } else {
          current_type_annotation_namespace()
            .and_then(|ns| resolve_enum_from_program(&ns, stripped).map(|e| (e, Some((ns, Arc::from(stripped))))))
            .or_else(|| {
              // Core named types are commonly written without a namespace in
              // schemas because calcit.core is implicitly available.
              resolve_enum_from_program(CORE_NS, stripped).map(|e| (e, Some((Arc::from(CORE_NS), Arc::from(stripped)))))
            })
        }
      }
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.resolve_to_enum_with_ref()),
      _ => None,
    }
  }

  /// Resolve this type annotation to a source-backed `CalcitTrait` definition and its `(ns, def)` path.
  #[allow(clippy::type_complexity)]
  pub fn resolve_to_source_trait_with_ref(&self) -> Option<(Arc<CalcitTrait>, (Arc<str>, Arc<str>))> {
    let resolve_ns_def = |ns: &str, def: &str| {
      let resolved = crate::runner::preprocess::resolve_source_trait_instance_type(ns, def)?;
      resolved
        .single_trait()
        .map(|trait_def| (trait_def.clone(), (Arc::from(ns), Arc::from(def))))
    };
    match self {
      Self::TraitSet(traits) if traits.len() == 1 => {
        let trait_def = &traits[0];
        let (ns, def) = split_nominal_definition_ref(trait_def.definition_ref.as_deref())?;
        Some((trait_def.clone(), (ns, def)))
      }
      Self::TypeRef(name, args) if args.is_empty() => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some((ns, def)) = stripped.rsplit_once('/') {
          resolve_ns_def(ns, def)
        } else {
          current_type_annotation_namespace()
            .and_then(|ns| resolve_ns_def(&ns, stripped))
            .or_else(|| resolve_ns_def(CORE_NS, stripped))
        }
      }
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.resolve_to_source_trait_with_ref()),
      _ => None,
    }
  }

  /// Resolve this type annotation to a declared external-object host trait (`defexternal` or `deftrait` with `:ffi {:kind :external-object}`).
  #[allow(clippy::type_complexity)]
  pub fn resolve_to_external_object_trait_with_ref(&self) -> Option<(Arc<CalcitTrait>, (Arc<str>, Arc<str>))> {
    let (trait_def, (ns, def)) = self.resolve_to_source_trait_with_ref()?;
    let ffi = crate::program::lookup_def_ffi(&ns, &def)?;
    crate::snapshot::ffi_metadata_is_external_object(&ffi).then_some((trait_def, (ns, def)))
  }

  /// Whether this is a zero-argument reference naming a `defunion`.
  pub(crate) fn names_union(&self) -> bool {
    matches!(self, Self::TypeRef(_, args) if args.is_empty()) && self.resolve_to_union().is_some()
  }

  pub(super) fn same_zero_arg_type_ref(left: &Self, right: &Self) -> bool {
    matches!((left, right), (Self::TypeRef(a, a_args), Self::TypeRef(b, b_args))
      if a_args.is_empty() && b_args.is_empty() && a.trim_start_matches('\'') == b.trim_start_matches('\''))
  }

  /// Relation rules for `defunion` types, or `None` when neither side is a union.
  ///
  /// A member type flows into its union, and a union flows into a union that
  /// has all of its members. A union also flows into a nullable destination
  /// of a type it flows into (`JsNullish<U>`). It flows nowhere else except
  /// Dynamic and unconstrained type variables: its value must be taken apart
  /// with `match`.
  #[inline]
  pub(super) fn union_relation(&self, expected: &Self, bindings: &mut TypeBindings, mode: PlainRelationMode) -> Option<TypeProof> {
    // Cheap shape check first: only zero-argument references can name a union.
    // The full check lives out of line so relation recursion keeps small frames.
    let zero_arg_ref = |annotation: &Self| matches!(annotation, Self::TypeRef(_, args) if args.is_empty());
    if !zero_arg_ref(self) && !zero_arg_ref(expected) {
      return None;
    }
    self.union_relation_slow(expected, bindings, mode)
  }

  #[inline(never)]
  pub(super) fn union_relation_slow(&self, expected: &Self, bindings: &mut TypeBindings, mode: PlainRelationMode) -> Option<TypeProof> {
    use TypeProof::{Mismatch, NeedsBoundary, Proven};
    let as_union = |annotation: &Self| match annotation {
      Self::TypeRef(_, args) if args.is_empty() => annotation.resolve_to_union(),
      _ => None,
    };
    let expected_union = as_union(expected);
    let actual_union = as_union(self);
    if expected_union.is_none() && actual_union.is_none() {
      return None;
    }
    match (self, expected) {
      (Self::Never, _) => return Some(Proven),
      (_, Self::Dynamic) => return Some(Proven),
      (Self::Dynamic, _) => {
        return Some(match mode {
          PlainRelationMode::Proof => NeedsBoundary(TypeBoundaryReason::Dynamic),
          PlainRelationMode::Compatibility => Proven,
        });
      }
      (Self::TypeVar(_), _) | (_, Self::TypeVar(_)) => return None,
      (_, Self::TypeSlot(_)) => return None,
      // An actual slot relates as its bound type, so a slot bound to this union
      // relates as the union itself (#2642) and one bound to a member as that
      // member. A recursive binding defers to the slot's own relation arm.
      (Self::TypeSlot(name), _) => {
        let bound = resolve_type_slot(name)?;
        return with_type_relation_symbol(&TYPE_RELATION_SLOT_STACK, name, || match mode {
          PlainRelationMode::Proof => bound.prove_with_bindings(expected, bindings),
          PlainRelationMode::Compatibility => {
            if bound.compatible_with_bindings(expected, bindings) {
              Proven
            } else {
              Mismatch
            }
          }
        });
      }
      _ => {}
    }
    let relate = |actual: &Self, expected: &Self, bindings: &mut TypeBindings| match mode {
      PlainRelationMode::Proof => actual.prove_with_bindings(expected, bindings),
      PlainRelationMode::Compatibility => {
        if actual.compatible_with_bindings(expected, bindings) {
          Proven
        } else {
          Mismatch
        }
      }
    };
    // Relate one actual type to a union: the first member that admits it wins.
    let into_union = |actual: &Self, union_def: &CalcitUnionDef, bindings: &mut TypeBindings| {
      let Ok(members) = union_def.checked_members() else {
        return Mismatch;
      };
      let mut best = Mismatch;
      for member in members {
        match relate(actual, member.annotation.as_ref(), bindings) {
          Proven => return Proven,
          boundary @ NeedsBoundary(_) if best.is_mismatch() => best = boundary,
          _ => {}
        }
      }
      best
    };
    Some(match (actual_union, expected_union) {
      (Some(actual), Some(expected)) if actual.same_definition(&expected) => Proven,
      (Some(actual), Some(expected)) => {
        let Ok(members) = actual.checked_members() else {
          return Some(Mismatch);
        };
        // Recursive unions come back to this same pair through their members.
        // Assume the pair holds while it is being checked, so the cycle closes
        // here instead of overflowing the stack (#2687).
        let Some(_assumption) = enter_union_relation_assumption(&actual, &expected, mode) else {
          return Some(Proven);
        };
        let mut result = Proven;
        for member in members {
          result = result.and(into_union(member.annotation.as_ref(), &expected, bindings));
          if result.is_mismatch() {
            break;
          }
        }
        result
      }
      // A union value is a value of its own type, so it lifts into a nullable
      // destination of that type like any other `T` into `JsNullish<T>`.
      (Some(_), None) => match expected {
        Self::Nullable(inner) => relate(self, inner.as_ref(), bindings),
        // Trait bounds are satisfied when every closed union member satisfies the bound.
        Self::TraitSet(_) => return None,
        _ => Mismatch,
      },
      (None, Some(expected)) => into_union(self, &expected, bindings),
      (None, None) => unreachable!("checked above"),
    })
  }

  /// Resolve a named reference to a `defunion` definition.
  pub fn resolve_to_union(&self) -> Option<Arc<CalcitUnionDef>> {
    match self {
      Self::TypeRef(name, args) if args.is_empty() => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some((ns, def)) = stripped.rsplit_once('/') {
          resolve_union_from_program(ns, def)
        } else {
          current_type_annotation_namespace()
            .and_then(|ns| resolve_union_from_program(&ns, stripped))
            .or_else(|| resolve_union_from_program(CORE_NS, stripped))
        }
      }
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.resolve_to_union()),
      _ => None,
    }
  }

  /// Whether this type resolves directly or through `deftype`/non-constructor aliases to a closed union.
  pub(super) fn expands_to_union(&self) -> bool {
    self.resolve_to_union().is_some()
      || (matches!(self, Self::TypeRef(_, _) | Self::TypeSlot(_))
        && Self::expand_value_type_aliases(&Arc::new(self.clone()))
          .resolve_to_union()
          .is_some())
  }

  /// Resolve a `TypeRef` via value aliases first so nominal definitions keep their value semantics
  /// instead of collapsing to constructor `:schema` metadata (`StructDef`/`EnumDef`/`Custom`).
  pub(super) fn resolve_value_or_schema_alias(&self, name: &str, args: &[Arc<Self>]) -> Option<Arc<Self>> {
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

  pub(super) fn resolve_fn_with_optionality(&self) -> Option<(Arc<CalcitFnTypeAnnotation>, bool)> {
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
  pub(super) fn expand_slot_schema_alias(type_value: &Arc<Self>) -> Arc<Self> {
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
    Some(super::type_refs::qualify_namespace_type_refs(schema, &ns))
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

  pub(super) fn normalize_any_downcast_target_inner(type_value: &Arc<Self>, visiting: &mut Vec<Arc<Self>>, depth: usize) -> Arc<Self> {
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

  /// Resolve an associated type projection `Base::Assoc` when `Base` is a concrete type
  /// whose attached trait implementation binds `Assoc`. When `Base` is an unbound type
  /// variable (such as `T` in a `:where`-bounded generic function) or no binding is
  /// statically available, preserves `AssocType(Base, Assoc, [])`.
  pub fn project_associated_type(base: Arc<Self>, assoc: EdnTag) -> Arc<Self> {
    Self::project_associated_type_for_trait_with_args(base, assoc, Arc::new(vec![]), None)
  }

  /// Resolve an associated type or GAT projection `Base::Assoc<Args...>`.
  pub fn project_associated_type_with_args(base: Arc<Self>, assoc: EdnTag, assoc_args: Arc<Vec<Arc<Self>>>) -> Arc<Self> {
    Self::project_associated_type_for_trait_with_args(base, assoc, assoc_args, None)
  }

  /// Trait-scoped associated type projection (`<Base as Trait>::Assoc`).
  /// When `required_trait` is `Some`, only impls for that trait are considered,
  /// preventing colliding associated type names (e.g. `Lookup::Key` vs
  /// `Updatable::Key`) from resolving from the wrong impl depending on attachment order.
  pub fn project_associated_type_for_trait(base: Arc<Self>, assoc: EdnTag, required_trait: Option<&str>) -> Arc<Self> {
    Self::project_associated_type_for_trait_with_args(base, assoc, Arc::new(vec![]), required_trait)
  }

  /// Trait-scoped associated type / GAT projection (`<Base as Trait>::Assoc<Args...>`).
  pub fn project_associated_type_for_trait_with_args(
    base: Arc<Self>,
    assoc: EdnTag,
    assoc_args: Arc<Vec<Arc<Self>>>,
    required_trait: Option<&str>,
  ) -> Arc<Self> {
    fn trait_name_matches(actual_name: &str, actual_def_ref: Option<&str>, required: &str) -> bool {
      let req = required.trim_start_matches('\'').trim_start_matches(':');
      if let Some(def_ref) = actual_def_ref
        && def_ref == req
      {
        return true;
      }
      if req.contains('/') && actual_def_ref.is_some() {
        return false;
      }
      let req_short = req.rsplit_once('/').map_or(req, |(_, name)| name);
      let act_short = actual_name.rsplit_once('/').map_or(actual_name, |(_, name)| name);
      act_short == req_short
    }

    fn impl_matches_trait(imp: &CalcitImpl, required_trait: Option<&str>) -> bool {
      let Some(req) = required_trait else {
        return true;
      };
      imp
        .origin()
        .is_some_and(|origin| trait_name_matches(origin.name.ref_str(), origin.definition_ref.as_deref(), req))
    }

    fn instantiate_binding(
      binding: &crate::calcit::CalcitAssociatedTypeBinding,
      base_generics: &[Arc<str>],
      base_args: &[Arc<CalcitTypeAnnotation>],
      assoc_args: &[Arc<CalcitTypeAnnotation>],
    ) -> Option<Arc<CalcitTypeAnnotation>> {
      if binding.params.len() != assoc_args.len() {
        return None;
      }
      let mut bindings: TypeBindings = TypeBindings::new();
      if !base_generics.is_empty() && base_generics.len() == base_args.len() {
        for (g, arg) in base_generics.iter().zip(base_args.iter()) {
          bindings.insert(g.clone(), arg.clone());
          let stripped = source_type_variable(g.trim_start_matches('\''));
          bindings.insert(Arc::from(stripped), arg.clone());
          bindings.insert(Arc::from(format!("'{stripped}")), arg.clone());
        }
      }
      for (p, arg) in binding.params.iter().zip(assoc_args.iter()) {
        bindings.insert(p.clone(), arg.clone());
        let stripped = source_type_variable(p.trim_start_matches('\''));
        bindings.insert(Arc::from(stripped), arg.clone());
        bindings.insert(Arc::from(format!("'{stripped}")), arg.clone());
      }
      if bindings.is_empty() {
        Some(binding.ty.clone())
      } else {
        Some(binding.ty.substitute_type_vars(&bindings))
      }
    }

    fn lookup_in_impls(
      impls: &[Arc<CalcitImpl>],
      assoc: &EdnTag,
      generics: &[Arc<str>],
      args: &[Arc<CalcitTypeAnnotation>],
      assoc_args: &[Arc<CalcitTypeAnnotation>],
      required_trait: Option<&str>,
    ) -> Option<Arc<CalcitTypeAnnotation>> {
      for imp in impls {
        if !impl_matches_trait(imp, required_trait) {
          continue;
        }
        if let Some(binding) = imp.associated_type(assoc.ref_str())
          && let Some(projected) = instantiate_binding(binding, generics, args, assoc_args)
        {
          return Some(projected);
        }
      }
      None
    }

    fn unwrap_code_to_impl_traits(code: &Calcit) -> Option<&CalcitList> {
      let mut current = code;
      loop {
        match current {
          Calcit::Thunk(thunk) => current = thunk.get_code(),
          Calcit::List(items) => {
            let head = items.first()?;
            if matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _))
              || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
              || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "quote")
            {
              current = items.get(1)?;
              continue;
            }
            if matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "def")
              || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "def")
            {
              current = items.get(2)?;
              continue;
            }
            if matches!(
              head,
              Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)
            ) {
              return Some(items.as_ref());
            }
            return None;
          }
          _ => return None,
        }
      }
    }

    fn lookup_in_attached_source(
      definition_ref: Option<&str>,
      assoc: &EdnTag,
      generics: &[Arc<str>],
      args: &[Arc<CalcitTypeAnnotation>],
      assoc_args: &[Arc<CalcitTypeAnnotation>],
      required_trait: Option<&str>,
    ) -> Option<Arc<CalcitTypeAnnotation>> {
      let (ns, def) = definition_ref?.rsplit_once('/')?;
      if let Some(runtime_val) = lookup_runtime_ready_registered(ns, def) {
        let impls = match &runtime_val {
          Calcit::StructDef(s) => Some(s.impls.as_slice()),
          Calcit::EnumDef(e) => Some(e.impls()),
          _ => None,
        };
        if let Some(impls) = impls
          && let Some(found) = lookup_in_impls(impls, assoc, generics, args, assoc_args, required_trait)
        {
          return Some(found);
        }
      }
      let code = lookup_def_code_registered(ns, def)?;
      let impl_traits = unwrap_code_to_impl_traits(&code)?;
      for impl_ref in impl_traits.iter().skip(2) {
        let (impl_ns, impl_def) = match impl_ref {
          Calcit::Import(import) => (import.ns.as_ref(), import.def.as_ref()),
          Calcit::Symbol { sym, info, .. } => match sym.rsplit_once('/') {
            Some((target_ns, target_def)) => (target_ns, target_def),
            None => (info.at_ns.as_ref(), sym.as_ref()),
          },
          _ => continue,
        };
        if let Some(Calcit::Impl(imp)) = lookup_runtime_ready_registered(impl_ns, impl_def)
          && impl_matches_trait(&imp, required_trait)
          && let Some(binding) = imp.associated_type(assoc.ref_str())
          && let Some(projected) = instantiate_binding(binding, generics, args, assoc_args)
        {
          return Some(projected);
        }
        if let Some(impl_code) = lookup_def_code_registered(impl_ns, impl_def)
          && let Some(assoc_bindings) =
            CalcitTypeAnnotation::extract_associated_types_from_impl_code_for_trait(&impl_code, generics, required_trait)
        {
          for binding in assoc_bindings {
            if binding.name.ref_str() == assoc.ref_str()
              && let Some(projected) = instantiate_binding(&binding, generics, args, assoc_args)
            {
              return Some(projected);
            }
          }
        }
      }
      None
    }

    fn lookup_in_core_impl_list(
      symbol: &str,
      assoc: &EdnTag,
      generics: &[Arc<str>],
      args: &[Arc<CalcitTypeAnnotation>],
      assoc_args: &[Arc<CalcitTypeAnnotation>],
      required_trait: Option<&str>,
    ) -> Option<Arc<CalcitTypeAnnotation>> {
      if let Some(value) = lookup_runtime_ready_registered(CORE_NS, symbol)
        && let Some(impls) = CalcitTypeAnnotation::collect_impls_from_value(&value)
        && let Some(found) = lookup_in_impls(&impls, assoc, generics, args, assoc_args, required_trait)
      {
        return Some(found);
      }
      // Bootstrap fallback before `&core-*-impls` has been evaluated at runtime:
      // inspect the raw `def &core-*-impls ([] ... (&impl::new ...))` code directly.
      if let Some(code) = lookup_def_code_registered(CORE_NS, symbol)
        && let Some(Calcit::List(items)) = CalcitTypeAnnotation::extract_def_value_from_code(&code)
      {
        for item in items.iter() {
          if let Some(assoc_bindings) =
            CalcitTypeAnnotation::extract_associated_types_from_impl_code_for_trait(item, generics, required_trait)
          {
            for binding in assoc_bindings {
              if binding.name.ref_str() == assoc.ref_str()
                && let Some(projected) = instantiate_binding(&binding, generics, args, assoc_args)
              {
                return Some(projected);
              }
            }
          }
        }
        return None;
      }
      // Isolated unit tests without a loaded core snapshot still resolve core
      // associated types consistently with `builtin_core_trait_names`.
      let builtin = match (symbol, assoc.ref_str()) {
        ("&core-list-impls", "Item" | "Value" | "Member") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
        )),
        ("&core-list-impls", "Output") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))))),
        )),
        ("&core-list-impls", "Mapped") => Some(crate::calcit::CalcitAssociatedTypeBinding::generic(
          assoc.clone(),
          vec![Arc::from("B")],
          Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("B"))))),
        )),
        ("&core-list-impls", "Key") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Number),
        )),
        ("&core-string-impls", "Item" | "Value" | "Member") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::String),
        )),
        ("&core-string-impls", "Key") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Number),
        )),
        ("&core-enum-impls", "Item" | "Value") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          crate::calcit::DYNAMIC_TYPE.clone(),
        )),
        ("&core-enum-impls", "Key") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Number),
        )),
        ("&core-struct-impls", "Key") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Tag),
        )),
        ("&core-set-impls", "Item" | "Member") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
        )),
        ("&core-set-impls", "Output") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))))),
        )),
        ("&core-set-impls", "Mapped") => Some(crate::calcit::CalcitAssociatedTypeBinding::generic(
          assoc.clone(),
          vec![Arc::from("B")],
          Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("B"))))),
        )),
        ("&core-map-impls", "Key") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("K"))),
        )),
        ("&core-map-impls", "Value" | "Member") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V"))),
        )),
        ("&core-map-impls", "Output") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Map(
            Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("K"))),
            Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V"))),
          )),
        )),
        ("&core-map-impls", "Mapped") => Some(crate::calcit::CalcitAssociatedTypeBinding::generic(
          assoc.clone(),
          vec![Arc::from("B")],
          Arc::new(CalcitTypeAnnotation::Map(
            crate::calcit::DYNAMIC_TYPE.clone(),
            crate::calcit::DYNAMIC_TYPE.clone(),
          )),
        )),
        ("&core-map-impls", "Item") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
            Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("K"))),
            Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V"))),
          ]))),
        )),
        _ => None,
      };
      builtin.and_then(|binding| instantiate_binding(&binding, generics, args, assoc_args))
    }

    let resolved_base = match base.as_ref() {
      Self::TypeSlot(slot) => resolve_type_slot(slot).unwrap_or_else(|| base.clone()),
      Self::TypeRef(_, _) => {
        if base.resolve_to_struct().is_none() && base.resolve_to_enum().is_none() {
          Self::expand_value_type_aliases(&base)
        } else {
          base.clone()
        }
      }
      _ => base.clone(),
    };

    match resolved_base.as_ref() {
      Self::Dynamic => return crate::calcit::DYNAMIC_TYPE.clone(),
      Self::Never => {
        return if matches!(assoc.ref_str(), "Member" | "Key") {
          crate::calcit::DYNAMIC_TYPE.clone()
        } else {
          Arc::new(Self::Never)
        };
      }
      Self::Struct(struct_def, args) => {
        if let Some(found) = lookup_in_impls(&struct_def.impls, &assoc, &struct_def.generics, args, &assoc_args, required_trait) {
          return found;
        }
        if let Some(found) = lookup_in_attached_source(
          struct_def.definition_ref.as_deref(),
          &assoc,
          &struct_def.generics,
          args,
          &assoc_args,
          required_trait,
        ) {
          return found;
        }
        if let Some(found) = lookup_in_core_impl_list("&core-struct-impls", &assoc, &[], &[], &assoc_args, required_trait) {
          return found;
        }
      }
      Self::Enum(enum_def, args) => {
        if let Some(found) = lookup_in_impls(enum_def.impls(), &assoc, enum_def.generics(), args, &assoc_args, required_trait) {
          return found;
        }
        if let Some(found) = lookup_in_attached_source(
          enum_def.definition_ref().map(AsRef::as_ref),
          &assoc,
          enum_def.generics(),
          args,
          &assoc_args,
          required_trait,
        ) {
          return found;
        }
        if let Some(found) = lookup_in_core_impl_list("&core-enum-impls", &assoc, &[], &[], &assoc_args, required_trait) {
          return found;
        }
      }
      Self::TypeRef(_, args) => {
        if let Some(struct_def) = resolved_base.resolve_to_struct() {
          if let Some(found) = lookup_in_impls(&struct_def.impls, &assoc, &struct_def.generics, args, &assoc_args, required_trait) {
            return found;
          }
          if let Some(found) = lookup_in_attached_source(
            struct_def.definition_ref.as_deref(),
            &assoc,
            &struct_def.generics,
            args,
            &assoc_args,
            required_trait,
          ) {
            return found;
          }
          if let Some(found) = lookup_in_core_impl_list("&core-struct-impls", &assoc, &[], &[], &assoc_args, required_trait) {
            return found;
          }
        } else if let Some(enum_def) = resolved_base.resolve_to_enum() {
          if let Some(found) = lookup_in_impls(enum_def.impls(), &assoc, enum_def.generics(), args, &assoc_args, required_trait) {
            return found;
          }
          if let Some(found) = lookup_in_attached_source(
            enum_def.definition_ref().map(AsRef::as_ref),
            &assoc,
            enum_def.generics(),
            args,
            &assoc_args,
            required_trait,
          ) {
            return found;
          }
          if let Some(found) = lookup_in_core_impl_list("&core-enum-impls", &assoc, &[], &[], &assoc_args, required_trait) {
            return found;
          }
        }
      }
      Self::List(elem) => {
        let generics = [Arc::from("T")];
        let found = resolved_base
          .collect_static_impls()
          .and_then(|impls| lookup_in_impls(&impls, &assoc, &generics, std::slice::from_ref(elem), &assoc_args, required_trait))
          .or_else(|| {
            lookup_in_core_impl_list(
              "&core-list-impls",
              &assoc,
              &generics,
              std::slice::from_ref(elem),
              &assoc_args,
              required_trait,
            )
          });
        if let Some(found) = found {
          // Empty collections (`List<Never>`) accept any searched `Member` and return `false`.
          return if assoc.ref_str() == "Member" && matches!(found.as_ref(), Self::Never) {
            crate::calcit::DYNAMIC_TYPE.clone()
          } else {
            found
          };
        }
      }
      Self::Tuple(slots) => {
        if assoc.ref_str() == "Key"
          && required_trait.is_some_and(|req| trait_name_matches("ContainsKey", Some("calcit.core/ContainsKey"), req))
        {
          return Arc::new(Self::Number);
        }
        if let Some(elem) = Self::homogeneous_tuple_item(slots) {
          if assoc.ref_str() == "Mapped"
            && let [mapped_elem] = assoc_args.as_slice()
          {
            return Arc::new(Self::Tuple(Arc::new(vec![mapped_elem.clone(); slots.len()])));
          }
          let generics = [Arc::from("T")];
          if let Some(found) = lookup_in_core_impl_list(
            "&core-list-impls",
            &assoc,
            &generics,
            std::slice::from_ref(elem),
            &assoc_args,
            required_trait,
          ) {
            return found;
          }
        }
      }
      Self::Set(elem) => {
        let generics = [Arc::from("T")];
        let found = resolved_base
          .collect_static_impls()
          .and_then(|impls| lookup_in_impls(&impls, &assoc, &generics, std::slice::from_ref(elem), &assoc_args, required_trait))
          .or_else(|| {
            lookup_in_core_impl_list(
              "&core-set-impls",
              &assoc,
              &generics,
              std::slice::from_ref(elem),
              &assoc_args,
              required_trait,
            )
          });
        if let Some(found) = found {
          return if matches!(assoc.ref_str(), "Member" | "Key") && matches!(found.as_ref(), Self::Never) {
            crate::calcit::DYNAMIC_TYPE.clone()
          } else {
            found
          };
        }
      }
      Self::Map(k, v) => {
        let generics = [Arc::from("K"), Arc::from("V")];
        let args = [k.clone(), v.clone()];
        let found = resolved_base
          .collect_static_impls()
          .and_then(|impls| lookup_in_impls(&impls, &assoc, &generics, &args, &assoc_args, required_trait))
          .or_else(|| lookup_in_core_impl_list("&core-map-impls", &assoc, &generics, &args, &assoc_args, required_trait));
        if let Some(found) = found {
          return if matches!(assoc.ref_str(), "Member" | "Key") && matches!(found.as_ref(), Self::Never) {
            crate::calcit::DYNAMIC_TYPE.clone()
          } else {
            found
          };
        }
      }
      Self::OpenFamily(OpenTypeFamily::Struct) => {
        if let Some(found) = lookup_in_core_impl_list("&core-struct-impls", &assoc, &[], &[], &assoc_args, required_trait) {
          return found;
        }
      }
      _ => {
        if let Some(impls) = resolved_base.collect_static_impls()
          && let Some(found) = lookup_in_impls(&impls, &assoc, &[], &[], &assoc_args, required_trait)
        {
          return found;
        }
        if let Some(symbol) = resolved_base.core_impl_list_symbol()
          && let Some(found) = lookup_in_core_impl_list(symbol, &assoc, &[], &[], &assoc_args, required_trait)
        {
          return found;
        }
      }
    }

    Arc::new(Self::AssocType(base, assoc, assoc_args))
  }

  /// Extract `(:types (Name Type) ...)` / `(:types ((Name Param...) Type) ...)` or `(:&associated-types ...)` bindings from raw `defimpl`/`&impl::new` code.
  pub(crate) fn extract_associated_types_from_impl_code_for_trait(
    code: &Calcit,
    generics: &[Arc<str>],
    required_trait: Option<&str>,
  ) -> Option<Vec<crate::calcit::CalcitAssociatedTypeBinding>> {
    fn trait_form_matches(form: Option<&Calcit>, required_trait: Option<&str>) -> bool {
      let Some(req) = required_trait else {
        return true;
      };
      let Some(form) = form else {
        return false;
      };
      let req = req.trim_start_matches('\'').trim_start_matches(':');
      let req_short = req.rsplit_once('/').map_or(req, |(_, name)| name);
      match form {
        Calcit::Import(import) => {
          let full = format!("{}/{}", import.ns, import.def);
          if req.contains('/') {
            full == req
          } else {
            import.def.as_ref() == req_short
          }
        }
        Calcit::Symbol { sym, info, .. } => {
          let s = sym.trim_start_matches('\'');
          if let Some((ns, def)) = s.rsplit_once('/') {
            if req.contains('/') {
              format!("{ns}/{def}") == req
            } else {
              def == req_short
            }
          } else if req.contains('/') {
            format!("{}/{s}", info.at_ns) == req || s == req_short
          } else {
            s == req_short
          }
        }
        Calcit::Trait(trait_def) => {
          if let Some(def_ref) = trait_def.definition_ref.as_deref() {
            if req.contains('/') {
              def_ref == req
            } else {
              trait_def.name.ref_str() == req_short
            }
          } else {
            trait_def.name.ref_str() == req_short
          }
        }
        Calcit::Tag(tag) => tag.ref_str() == req_short,
        _ => false,
      }
    }
    fn peel(form: &Calcit) -> Option<&CalcitList> {
      let mut current = form;
      loop {
        match current {
          Calcit::Thunk(thunk) => current = thunk.get_code(),
          Calcit::List(items) => {
            let head = items.first()?;
            if matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _))
              || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
              || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "quote")
            {
              current = items.get(1)?;
              continue;
            }
            if matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "def")
              || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "def")
            {
              current = items.get(2)?;
              continue;
            }
            return Some(items.as_ref());
          }
          _ => return None,
        }
      }
    }

    fn parse_assoc_header(form: &Calcit) -> Option<(EdnTag, Vec<Arc<str>>)> {
      match form {
        Calcit::Symbol { sym, .. } => Some((EdnTag::new(sym.trim_start_matches('\'')), vec![])),
        Calcit::Tag(tag) => Some((tag.clone(), vec![])),
        Calcit::Str(s) => Some((EdnTag::new(s.as_ref()), vec![])),
        Calcit::List(items) => {
          let offset = usize::from(
            matches!(items.first(), Some(Calcit::Proc(CalcitProc::List)))
              || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "[]")
              || matches!(items.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == CORE_NS && &**def == "[]"),
          );
          let head = items.get(offset)?;
          let name = match head {
            Calcit::Symbol { sym, .. } => EdnTag::new(sym.trim_start_matches('\'')),
            Calcit::Tag(tag) => tag.clone(),
            Calcit::Str(s) => EdnTag::new(s.as_ref()),
            _ => return None,
          };
          let mut params = Vec::new();
          for param in items.iter().skip(offset + 1) {
            let unwrapped = match param {
              Calcit::List(inner)
                if inner.len() == 2
                  && (matches!(inner.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
                    || matches!(inner.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")) =>
              {
                inner.get(1).unwrap_or(param)
              }
              _ => param,
            };
            let param_name = match unwrapped {
              Calcit::Symbol { sym, .. } => sym.trim_start_matches('\'').to_owned(),
              Calcit::Tag(tag) => tag.ref_str().to_owned(),
              Calcit::Str(s) => s.to_string(),
              _ => return None,
            };
            params.push(Arc::from(param_name));
          }
          Some((name, params))
        }
        _ => None,
      }
    }

    fn parse_pair_list(pairs: &[Calcit], generics: &[Arc<str>]) -> Option<Vec<crate::calcit::CalcitAssociatedTypeBinding>> {
      let mut out = Vec::new();
      for item in pairs {
        let Calcit::List(pair) = item else { continue };
        let offset = usize::from(
          matches!(pair.first(), Some(Calcit::Proc(CalcitProc::List | CalcitProc::NativeEnum)))
            || matches!(pair.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "[]" | "::"))
            || matches!(pair.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == CORE_NS && matches!(&**def, "[]" | "::")),
        );
        let (Some(raw_name), Some(raw_type)) = (pair.get(offset), pair.get(offset + 1)) else {
          continue;
        };
        let (name, params) = parse_assoc_header(raw_name)?;
        let mut combined_generics = generics.to_vec();
        combined_generics.extend(params.iter().cloned());
        let ty = crate::builtins::structs::parse_impl_associated_type_form(raw_type, &combined_generics);
        out.push(crate::calcit::CalcitAssociatedTypeBinding::generic(name, params, ty));
      }
      Some(out)
    }

    let items = peel(code)?;
    let head = items.first()?;
    let is_defimpl = matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "defimpl")
      || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "defimpl");
    let is_impl_new = matches!(head, Calcit::Proc(CalcitProc::NativeImplNew))
      || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "&impl::new")
      || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "&impl::new");

    if is_defimpl {
      if !trait_form_matches(items.get(2), required_trait) {
        return None;
      }
      let mut out = Vec::new();
      for clause in items.iter().skip(3) {
        let Calcit::List(list) = clause else { continue };
        if matches!(list.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "types") {
          let rest: Vec<Calcit> = list.iter().skip(1).cloned().collect();
          out.extend(parse_pair_list(&rest, generics)?);
        }
      }
      return (!out.is_empty()).then_some(out);
    }

    if is_impl_new {
      if !trait_form_matches(items.get(1), required_trait) {
        return None;
      }
      let mut out = Vec::new();
      for entry in items.iter().skip(2) {
        let Calcit::List(list) = entry else { continue };
        let offset = usize::from(
          matches!(list.first(), Some(Calcit::Proc(CalcitProc::List | CalcitProc::NativeEnum)))
            || matches!(list.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "[]" | "::"))
            || matches!(list.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == CORE_NS && matches!(&**def, "[]" | "::")),
        );
        if matches!(list.get(offset), Some(Calcit::Tag(tag)) if tag.ref_str() == "&associated-types")
          && let Some(raw_bindings) = list.get(offset + 1)
          && let Some(bindings_list) = peel(raw_bindings)
        {
          let start = usize::from(
            matches!(bindings_list.first(), Some(Calcit::Proc(CalcitProc::List)))
              || matches!(bindings_list.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "[]")
              || matches!(bindings_list.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == CORE_NS && &**def == "[]"),
          );
          let rest: Vec<Calcit> = bindings_list.iter().skip(start).cloned().collect();
          out.extend(parse_pair_list(&rest, generics)?);
        }
      }
      return (!out.is_empty()).then_some(out);
    }

    None
  }
}
