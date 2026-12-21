use super::super::*;

impl CalcitTypeAnnotation {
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

  pub(in super::super) fn substitute_scoped_type_vars(
    &self,
    bindings: &TypeBindings,
    preserve_binders: bool,
  ) -> Arc<CalcitTypeAnnotation> {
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

  pub(in super::super) fn substitute_scoped_type_vars_with_bounds(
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
      JsPromise,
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
            Self::JsPromise(inner) => {
              tasks.push(Task::BuildUnary(Unary::JsPromise));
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
            Unary::JsPromise => Self::JsPromise(inner),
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
}
