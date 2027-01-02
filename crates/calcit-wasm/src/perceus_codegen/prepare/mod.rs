//! Pre-Perceus `TypedProgram` preparation passes: enum folding, HTTP/realtime scoping,
//! variadic call desugaring, polymorphic monomorphization, core def pulling, and HOF specialization.

use super::*;

mod core_intrinsics;
mod field_hoist;
mod hof_specialize;
mod inline;
mod loop_lift;
mod loop_sroa;
mod mono_helpers;
mod monomorphize;
mod variadic;

pub(super) use core_intrinsics::*;
use field_hoist::hoist_struct_field_projections_in_program;
pub(super) use hof_specialize::*;
use inline::inline_small_helpers_in_program;
use loop_lift::lift_immediate_loop_lambdas_in_program;
use loop_sroa::scalarize_loop_struct_accumulators_in_program;
pub(super) use mono_helpers::*;
pub(super) use monomorphize::*;
pub(super) use variadic::*;

/// Pops the top entry for `key` from a lexical-scope stack map, if present.
fn pop_scoped_env<K: Eq + std::hash::Hash, V>(map: &mut HashMap<K, Vec<V>>, key: &K) {
  if let Some(stack) = map.get_mut(key) {
    stack.pop();
  }
}

/// Merge `If` branch types into `expr.ty` without overwriting an already-concrete
/// supertype (such as a closed `defunion` `TypeRef`) when the branches have distinct
/// concrete member types.
pub(super) fn merge_if_expr_ty(
  cur: &Arc<CalcitTypeAnnotation>,
  then_ty: &Arc<CalcitTypeAnnotation>,
  else_ty: &Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  let cur_incomplete = matches!(
    cur.as_ref(),
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeSlot(_)
  ) || cur.contains_type_var();
  if cur_incomplete || then_ty == else_ty {
    merge_type_evidence(cur, &merge_type_evidence(then_ty, else_ty))
  } else {
    cur.clone()
  }
}

pub(super) fn prepare_typed_program_for_perceus(program: &TypedProgram) -> Result<TypedProgram, PerceusCodegenError> {
  let mut out = program.clone();
  pull_reachable_core_defs_for_perceus(&mut out);
  validate_no_polymorphic_nil_spread_calls(&out)?;

  // Phase 1a: Variadic rest parameter desugaring (`rest_param` -> trailing `List<T>` param)
  // across top-level functions, closures, and trait/impl methods, plus call-site packing
  // (`CallDirect`, `CallDynamic`, `CallMethod`, `TraitCall`, `Recur`) and general
  // `&call-spread` / `apply` lowering (both direct and dynamic callees across all prefix arities).
  let mut ctx = VariadicRewriteCtx::default();

  for (ns, module) in &out.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::TraitDef(ct) = &def.kind {
        let short_trait = ct.name.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
        let owner_keys = [
          format!("{ns}/{def_name}"),
          format!("{ns}/{short_trait}"),
          def_name.to_string(),
          short_trait,
        ];
        for (m_tag, m_ty) in ct.methods.iter().zip(ct.method_types.iter()) {
          if let Some(sig) = m_ty.resolve_to_fn()
            && let Some(rt) = &sig.rest_type
          {
            let clean_m = m_tag.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
            let non_recv_tys: Vec<Arc<CalcitTypeAnnotation>> = sig.arg_types.iter().skip(1).cloned().collect();
            let spec = VariadicFnSpec {
              fixed_arity: non_recv_tys.len(),
              fixed_param_tys: non_recv_tys,
              rest_elem_ty: unwrap_variadic_elem_ty(rt),
            };
            ctx.register_variadic_method(&owner_keys, &clean_m, spec);
          }
        }
      }
    }
  }

  for (ns, module) in &mut out.modules {
    for (def_name, def) in &mut module.defs {
      if let TypedDefKind::Function(tf) = &mut def.kind {
        if let Some(mut rp) = tf.rest_param.take() {
          let elem_ty = extract_rest_elem_ty(rp.ty.as_ref(), def.schema.as_ref());
          let fixed_param_tys: Vec<Arc<CalcitTypeAnnotation>> = tf.params.iter().map(|p| p.ty.clone()).collect();
          let fixed_arity = fixed_param_tys.len();
          let raw_fn_ty = build_or_preserve_raw_variadic_fn_ty(def.schema.as_ref(), &fixed_param_tys, &elem_ty, &tf.return_ty);
          ctx.raw_variadic_fn_tys.insert((ns.clone(), def_name.clone()), raw_fn_ty);
          rp.ty = Arc::new(CalcitTypeAnnotation::List(elem_ty.clone()));
          tf.params.push(rp);
          ctx.variadic_fns.insert(
            (ns.clone(), def_name.clone()),
            VariadicFnSpec {
              fixed_param_tys,
              fixed_arity,
              rest_elem_ty: elem_ty,
            },
          );
        } else if !matches!(tf.export_kind, TypedExportKind::WasmImport { .. } | TypedExportKind::JsFfi { .. }) {
          let param_tys: Vec<Arc<CalcitTypeAnnotation>> = tf.params.iter().map(|p| p.ty.clone()).collect();
          let fn_ty = if def.schema.resolve_to_fn().is_some() {
            def.schema.clone()
          } else {
            make_plain_fn_ty(param_tys.clone(), None, tf.return_ty.clone())
          };
          ctx.fixed_fn_tys.insert((ns.clone(), def_name.clone()), fn_ty);
          ctx.fixed_fn_arities.insert((ns.clone(), def_name.clone()), param_tys);
        } else if let TypedExportKind::WasmImport { module, symbol } = &mut tf.export_kind
          && module.is_empty()
          && let Some(calcit_core::Calcit::List(items)) = calcit_core::program::lookup_def_code(ns, def_name)
        {
          let mut str_args = items.iter().skip(3).filter_map(|it| {
            if let calcit_core::Calcit::Str(s) = it {
              Some(s.to_string())
            } else {
              None
            }
          });
          if let Some(m) = str_args.next() {
            *module = m;
          }
          if let Some(s) = str_args.next() {
            *symbol = s;
          }
        }
      }
    }
  }

  for (ns, module) in &mut out.modules {
    for (def_name, def) in &mut module.defs {
      if let TypedDefKind::ImplDef(impl_def) = &mut def.kind {
        let mut base_owners: Vec<String> = Vec::new();
        if let Some((type_short, trait_short)) = def_name.split_once(':') {
          base_owners.push(type_short.to_owned());
          base_owners.push(format!("{ns}/{type_short}"));
          base_owners.push(trait_short.to_owned());
          base_owners.push(format!("{ns}/{trait_short}"));
        }
        let raw_impl_name = impl_def.name.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
        if !raw_impl_name.is_empty() {
          base_owners.push(format!("{ns}/{raw_impl_name}"));
          base_owners.push(raw_impl_name);
        }
        if let Some(origin) = &impl_def.origin {
          let origin_short = origin.name.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
          base_owners.push(format!("{ns}/{origin_short}"));
          base_owners.push(origin_short);
        }

        for (m_tag, m_expr) in &mut impl_def.methods {
          let clean_m = m_tag.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
          if let Some(origin) = &impl_def.origin
            && let Some((_, trait_m_ty)) = origin
              .methods
              .iter()
              .zip(origin.method_types.iter())
              .find(|(tm, _)| tm.ref_str().trim_start_matches('.').trim_start_matches(':') == clean_m)
            && m_expr.ty.resolve_to_fn().is_none_or(|s| s.rest_type.is_none())
            && trait_m_ty.resolve_to_fn().is_some_and(|s| s.rest_type.is_some())
          {
            m_expr.ty = trait_m_ty.clone();
          }

          let mut owners = base_owners.clone();
          let method_spec = match &m_expr.kind {
            TypedExprKind::Lambda(lfn) => {
              if let Some(recv_p) = lfn.params.first() {
                collect_nominal_owner_keys(ns, recv_p.ty.as_ref(), &mut owners);
              }
              lfn.rest_param.as_ref().map(|rp| {
                let elem_ty = extract_rest_elem_ty(rp.ty.as_ref(), m_expr.ty.as_ref());
                let non_recv_tys: Vec<Arc<CalcitTypeAnnotation>> = lfn.params.iter().skip(1).map(|p| p.ty.clone()).collect();
                VariadicFnSpec {
                  fixed_arity: non_recv_tys.len(),
                  fixed_param_tys: non_recv_tys,
                  rest_elem_ty: elem_ty,
                }
              })
            }
            TypedExprKind::GlobalRef { ns: g_ns, def: g_def, .. } => {
              ctx.variadic_fns.get(&(g_ns.clone(), g_def.clone())).map(|fn_spec| {
                if let Some(recv_ty) = fn_spec.fixed_param_tys.first() {
                  collect_nominal_owner_keys(ns, recv_ty.as_ref(), &mut owners);
                }
                let non_recv_tys: Vec<Arc<CalcitTypeAnnotation>> = fn_spec.fixed_param_tys.iter().skip(1).cloned().collect();
                VariadicFnSpec {
                  fixed_arity: non_recv_tys.len(),
                  fixed_param_tys: non_recv_tys,
                  rest_elem_ty: fn_spec.rest_elem_ty.clone(),
                }
              })
            }
            _ => None,
          };
          if let Some(spec) = method_spec {
            ctx.register_variadic_method(&owners, &clean_m, spec);
          }
        }
      }
    }
  }

  for (ns, module) in &mut out.modules {
    for (def_name, def) in &mut module.defs {
      let mut alloc = calcit_core::typed_ir::FreshLocalAlloc::for_def(def);
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          let self_var = ctx.variadic_fns.get(&(ns.clone(), def_name.clone()));
          rewrite_variadic_calls_in_fn(tf, self_var, &ctx, &mut alloc);
        }
        TypedDefKind::GlobalRef { init, .. } => {
          let mut local_env = TypedLocalEnv::new();
          rewrite_variadic_calls_in_expr(init, None, &ctx, &mut local_env, &mut alloc);
        }
        TypedDefKind::Const(e) => {
          let mut local_env = TypedLocalEnv::new();
          rewrite_variadic_calls_in_expr(e, None, &ctx, &mut local_env, &mut alloc);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            let mut local_env = TypedLocalEnv::new();
            rewrite_variadic_calls_in_expr(m_expr, None, &ctx, &mut local_env, &mut alloc);
          }
        }
        _ => {}
      }
    }
  }

  // Phase 1b: Canonicalize all remaining variadic `Fn` type annotations (`rest_type: Some(...)`
  // -> trailing `List<T>` argument + `rest_type: None`) across definitions, parameters, and
  // expressions, while keeping `TraitDef` `CalcitTrait` signatures untouched so `dyn Trait`
  // continues to reject non-object-safe variadic trait methods.
  // Phase 1b: Canonicalize variadic fn types, and eta-expand concrete `calcit.core` GlobalRefs
  // BEFORE monomorphization so higher-order references like `(filter xs non-nil?)` turn into
  // `(filter xs (fn (x) (non-nil? x)))` and get monomorphized cleanly by `MonoState`.
  canonicalize_variadic_fn_types_in_program(&mut out);
  eta_expand_core_fn_global_refs_in_program(&mut out);

  // Phase 2: Call-site monomorphization of `:generics` / `TypeVar` / `AnyEnum` helper functions
  // and polymorphic `defimpl` methods (such as GAT `Mappable` on generic structs).
  let mut templates: HashMap<(Arc<str>, Arc<str>), TypedDef> = HashMap::new();
  let mut poly_impl_methods: PolyImplMethodMap = HashMap::new();
  for (ns, module) in &out.modules {
    for (def_name, def) in &module.defs {
      match &def.kind {
        TypedDefKind::Function(tf) if is_polymorphic_template_def(def, tf) => {
          templates.insert((ns.clone(), def_name.clone()), def.clone());
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (m_tag, m_expr) in &impl_def.methods {
            if let TypedExprKind::Lambda(lfn) = &m_expr.kind {
              let synth_name: Arc<str> = Arc::from(format!("&impl_method:{def_name}:{}", m_tag.ref_str()));
              let synth_def = TypedDef {
                ns: ns.clone(),
                name: synth_name.clone(),
                schema: m_expr.ty.clone(),
                effects: def.effects,
                kind: TypedDefKind::Function((*lfn).clone()),
              };
              if is_polymorphic_template_def(&synth_def, lfn)
                && let Some(first_param) = lfn.params.first()
              {
                let clean_method = m_tag.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
                let keys = nominal_base_keys_for_ty(first_param.ty.as_ref());
                if !keys.is_empty() {
                  for key in keys {
                    poly_impl_methods.insert((key.clone(), clean_method.clone()), (ns.clone(), synth_name.clone()));
                    if !key.contains('/') {
                      poly_impl_methods.insert((format!("{ns}/{key}"), clean_method.clone()), (ns.clone(), synth_name.clone()));
                    }
                  }
                  templates.insert((ns.clone(), synth_name), synth_def);
                }
              }
            }
          }
        }
        _ => {}
      }
    }
  }
  let empty_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut mono = MonoState {
    templates: &templates,
    poly_impl_methods: &poly_impl_methods,
    specialized: BTreeMap::new(),
    worklist: Vec::new(),
    active_stack: Vec::new(),
    local_generic_lambdas: HashMap::new(),
    local_core_aliases: HashMap::new(),
    local_lambda_depth: 0,
    alloc: calcit_core::typed_ir::FreshLocalAlloc::for_fn(&TypedFn {
      params: Vec::new(),
      rest_param: None,
      return_ty: Arc::new(CalcitTypeAnnotation::Dynamic),
      body: Vec::new(),
      is_async: false,
      export_kind: TypedExportKind::Normal,
    }),
    overflow_error: None,
  };

  for (ns, module) in &mut out.modules {
    for (def_name, def) in &mut module.defs {
      if templates.contains_key(&(ns.clone(), def_name.clone())) {
        continue;
      }
      mono.alloc = calcit_core::typed_ir::FreshLocalAlloc::for_def(def);
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          let mut local_env: HashMap<(u16, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>> = HashMap::new();
          for p in &tf.params {
            local_env.entry((p.idx, p.sym.clone())).or_default().push(p.ty.clone());
          }
          for e in &mut tf.body {
            mono.rewrite_expr(e, &empty_bindings, &mut local_env, None);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          let mut local_env = HashMap::new();
          mono.rewrite_expr(init, &empty_bindings, &mut local_env, None);
        }
        TypedDefKind::Const(e) => {
          let mut local_env = HashMap::new();
          mono.rewrite_expr(e, &empty_bindings, &mut local_env, None);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            let mut local_env = HashMap::new();
            mono.rewrite_expr(m_expr, &empty_bindings, &mut local_env, None);
          }
        }
        _ => {}
      }
    }
  }

  if let Some(err) = mono.overflow_error {
    return Err(err);
  }
  // Drain worklist (already specialized during instantiate_call, kept for completeness).
  mono.worklist.clear();

  // Remove polymorphic templates, prune ImplDef method refs pointing at removed templates,
  // and insert concrete specialized clones.
  for (ns, module) in &mut out.modules {
    module
      .defs
      .retain(|def_name, _| !templates.contains_key(&(ns.clone(), def_name.clone())));
    for def in module.defs.values_mut() {
      if let TypedDefKind::ImplDef(impl_def) = &mut def.kind {
        impl_def.methods.retain(|(_, m_expr)| {
          !matches!(
            &m_expr.kind,
            TypedExprKind::GlobalRef { ns: g_ns, def: g_def, .. }
              if templates.contains_key(&(g_ns.clone(), g_def.clone()))
          )
        });
      }
    }
  }
  for ((ns, spec_name), spec_def) in mono.specialized {
    if let Some(module) = out.modules.get_mut(&ns) {
      module.defs.insert(spec_name, spec_def);
    }
  }

  specialize_hof_lambda_params_in_program(&mut out);
  // Re-run Core IR desugaring on any synthetic `calcit.core` calls introduced by
  // eta-expansion, monomorphization, or HOF specialization before Perceus RC lowering.
  calcit_core::typed_ir::desugar_typed_program(&mut out);
  fold_static_type_predicates_in_program(&mut out);
  let _ = calcit_core::typed_ir_opt::fuse_collection_pipelines_in_program(&mut out);
  inline_small_helpers_in_program(&mut out);
  fold_static_type_predicates_in_program(&mut out);
  hoist_struct_field_projections_in_program(&mut out);
  sink_flat_struct_let_into_assoc_in_program(&mut out);
  scalarize_loop_struct_accumulators_in_program(&mut out);
  lift_immediate_loop_lambdas_in_program(&mut out);
  Ok(out)
}

/// Sink single-use scalar-only `StructConstruct` `Let`-bindings directly into `List.assoc`
/// value positions while hoisting their field expressions at the original `Let` site so
/// evaluation order and aliasing (`i == j`) are 100% preserved. This exposes the
/// `StructConstruct` directly to `emit_list_assoc` for zero-allocation in-place slot overwrite.
fn sink_flat_struct_let_into_assoc_in_program(program: &mut TypedProgram) {
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      let mut alloc = calcit_core::typed_ir::FreshLocalAlloc::for_def(def);
      if let TypedDefKind::Function(tf) = &mut def.kind {
        sink_flat_struct_lets_in_block(&mut tf.body, &mut alloc);
      }
    }
  }
}

fn is_scalar_field_struct_construct(expr: &TypedExpr) -> bool {
  let TypedExprKind::StructConstruct { fields, .. } = &expr.kind else {
    return false;
  };
  !fields.is_empty()
    && fields.iter().all(|(_, v)| {
      !calcit_core::perceus_rc::classify_ownership(v.ty.as_ref()).is_heap_managed()
        && !matches!(
          v.ty.as_ref(),
          CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Any
        )
    })
}

fn count_local_refs_typed(expr: &TypedExpr, sym: &Arc<str>, idx: u16) -> (usize, usize) {
  // Returns `(total_refs, assoc_val_refs)`.
  match &expr.kind {
    TypedExprKind::Local { sym: s, idx: i } => {
      if s == sym && *i == idx {
        (1, 0)
      } else {
        (0, 0)
      }
    }
    TypedExprKind::CallMethod { receiver, method, args } if method.as_ref() == "assoc" && args.len() == 2 => {
      let (t0, a0) = count_local_refs_typed(receiver, sym, idx);
      let (t1, a1) = count_local_refs_typed(&args[0], sym, idx);
      let (t2, a2) = if matches!(&args[1].kind, TypedExprKind::Local { sym: s, idx: i } if s == sym && *i == idx) {
        (1, 1)
      } else {
        count_local_refs_typed(&args[1], sym, idx)
      };
      (t0 + t1 + t2, a0 + a1 + a2)
    }
    TypedExprKind::TraitCall {
      trait_ref,
      receiver,
      method,
      args,
      ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "assoc" && args.len() == 2 => {
      let (t_tr, a_tr) = count_local_refs_typed(trait_ref, sym, idx);
      let (t0, a0) = count_local_refs_typed(receiver, sym, idx);
      let (t1, a1) = count_local_refs_typed(&args[0], sym, idx);
      let (t2, a2) = if matches!(&args[1].kind, TypedExprKind::Local { sym: s, idx: i } if s == sym && *i == idx) {
        (1, 1)
      } else {
        count_local_refs_typed(&args[1], sym, idx)
      };
      (t_tr + t0 + t1 + t2, a_tr + a0 + a1 + a2)
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListAssoc,
      args,
    } if args.len() == 3 => {
      let (t0, a0) = count_local_refs_typed(&args[0], sym, idx);
      let (t1, a1) = count_local_refs_typed(&args[1], sym, idx);
      let (t2, a2) = if matches!(&args[2].kind, TypedExprKind::Local { sym: s, idx: i } if s == sym && *i == idx) {
        (1, 1)
      } else {
        count_local_refs_typed(&args[2], sym, idx)
      };
      (t0 + t1 + t2, a0 + a1 + a2)
    }
    TypedExprKind::Let { binding, init, body } => {
      let (mut t, mut a) = count_local_refs_typed(init, sym, idx);
      if binding.sym != *sym || binding.idx != idx {
        for e in body {
          let (te, ae) = count_local_refs_typed(e, sym, idx);
          t += te;
          a += ae;
        }
      }
      (t, a)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let (t0, a0) = count_local_refs_typed(cond, sym, idx);
      let (t1, a1) = count_local_refs_typed(then_branch, sym, idx);
      let (t2, a2) = count_local_refs_typed(else_branch, sym, idx);
      (t0 + t1 + t2, a0 + a1 + a2)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().fold((0, 0), |(t, a), x| {
      let (tx, ax) = count_local_refs_typed(x, sym, idx);
      (t + tx, a + ax)
    }),
    TypedExprKind::CallDynamic { callee, args } => {
      let (t0, a0) = count_local_refs_typed(callee, sym, idx);
      args.iter().fold((t0, a0), |(t, a), x| {
        let (tx, ax) = count_local_refs_typed(x, sym, idx);
        (t + tx, a + ax)
      })
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      let (t0, a0) = count_local_refs_typed(receiver, sym, idx);
      args.iter().fold((t0, a0), |(t, a), x| {
        let (tx, ax) = count_local_refs_typed(x, sym, idx);
        (t + tx, a + ax)
      })
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      let (t0, a0) = count_local_refs_typed(trait_ref, sym, idx);
      let (t1, a1) = count_local_refs_typed(receiver, sym, idx);
      args.iter().fold((t0 + t1, a0 + a1), |(t, a), x| {
        let (tx, ax) = count_local_refs_typed(x, sym, idx);
        (t + tx, a + ax)
      })
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().fold((0, 0), |(t, a), (_, v)| {
      let (tv, av) = count_local_refs_typed(v, sym, idx);
      (t + tv, a + av)
    }),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => count_local_refs_typed(target, sym, idx),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      let (t0, a0) = count_local_refs_typed(target, sym, idx);
      updates.iter().fold((t0, a0), |(t, a), u| {
        let (tu, au) = count_local_refs_typed(&u.value, sym, idx);
        (t + tu, a + au)
      })
    }
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().fold((0, 0), |(t, a), (k, v)| {
      let (tk, ak) = count_local_refs_typed(k, sym, idx);
      let (tv, av) = count_local_refs_typed(v, sym, idx);
      (t + tk + tv, a + ak + av)
    }),
    TypedExprKind::ResetRef { target, value } => {
      let (t0, a0) = count_local_refs_typed(target, sym, idx);
      let (t1, a1) = count_local_refs_typed(value, sym, idx);
      (t0 + t1, a0 + a1)
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let (t0, a0) = count_local_refs_typed(scrutinee, sym, idx);
      arms.iter().fold((t0, a0), |(t, a), arm| {
        let shadowed =
          matches!(&arm.pattern, TypedMatchPattern::Variant { bindings, .. } if bindings.iter().any(|b| b.sym == *sym && b.idx == idx));
        if shadowed {
          (t, a)
        } else {
          let (tb, ab) = count_local_refs_typed(&arm.body, sym, idx);
          (t + tb, a + ab)
        }
      })
    }
    TypedExprKind::Lambda(f) => {
      let shadowed = f.params.iter().chain(f.rest_param.iter()).any(|p| p.sym == *sym && p.idx == idx);
      if shadowed {
        (0, 0)
      } else {
        // Never sink across a lambda boundary (mark as non-assoc ref).
        let (t, _) = f.body.iter().fold((0, 0), |(t, a), e| {
          let (te, ae) = count_local_refs_typed(e, sym, idx);
          (t + te, a + ae)
        });
        (t, 0)
      }
    }
    _ => (0, 0),
  }
}

fn replace_assoc_val_local_typed(expr: &mut TypedExpr, sym: &Arc<str>, idx: u16, replacement: &TypedExpr) -> bool {
  match &mut expr.kind {
    TypedExprKind::CallMethod { receiver, method, args } if method.as_ref() == "assoc" && args.len() == 2 => {
      if matches!(&args[1].kind, TypedExprKind::Local { sym: s, idx: i } if s == sym && *i == idx) {
        args[1] = replacement.clone();
        return true;
      }
      replace_assoc_val_local_typed(receiver, sym, idx, replacement)
        || replace_assoc_val_local_typed(&mut args[0], sym, idx, replacement)
        || replace_assoc_val_local_typed(&mut args[1], sym, idx, replacement)
    }
    TypedExprKind::TraitCall {
      receiver, method, args, ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "assoc" && args.len() == 2 => {
      if matches!(&args[1].kind, TypedExprKind::Local { sym: s, idx: i } if s == sym && *i == idx) {
        args[1] = replacement.clone();
        return true;
      }
      replace_assoc_val_local_typed(receiver, sym, idx, replacement)
        || replace_assoc_val_local_typed(&mut args[0], sym, idx, replacement)
        || replace_assoc_val_local_typed(&mut args[1], sym, idx, replacement)
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListAssoc,
      args,
    } if args.len() == 3 => {
      if matches!(&args[2].kind, TypedExprKind::Local { sym: s, idx: i } if s == sym && *i == idx) {
        args[2] = replacement.clone();
        return true;
      }
      replace_assoc_val_local_typed(&mut args[0], sym, idx, replacement)
        || replace_assoc_val_local_typed(&mut args[1], sym, idx, replacement)
        || replace_assoc_val_local_typed(&mut args[2], sym, idx, replacement)
    }
    TypedExprKind::Let { binding, init, body } => {
      if replace_assoc_val_local_typed(init, sym, idx, replacement) {
        return true;
      }
      if binding.sym != *sym || binding.idx != idx {
        for e in body {
          if replace_assoc_val_local_typed(e, sym, idx, replacement) {
            return true;
          }
        }
      }
      false
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      replace_assoc_val_local_typed(cond, sym, idx, replacement)
        || replace_assoc_val_local_typed(then_branch, sym, idx, replacement)
        || replace_assoc_val_local_typed(else_branch, sym, idx, replacement)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. } => xs.iter_mut().any(|x| replace_assoc_val_local_typed(x, sym, idx, replacement)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      replace_assoc_val_local_typed(scrutinee, sym, idx, replacement) || arms.iter_mut().any(|arm| {
        let shadowed =
          matches!(&arm.pattern, TypedMatchPattern::Variant { bindings, .. } if bindings.iter().any(|b| b.sym == *sym && b.idx == idx));
        !shadowed && replace_assoc_val_local_typed(&mut arm.body, sym, idx, replacement)
      })
    }
    _ => false,
  }
}

fn sink_flat_struct_lets_in_block(block: &mut [TypedExpr], alloc: &mut calcit_core::typed_ir::FreshLocalAlloc) {
  for e in block {
    sink_flat_struct_lets_in_expr(e, alloc);
  }
}

fn sink_flat_struct_lets_in_expr(expr: &mut TypedExpr, alloc: &mut calcit_core::typed_ir::FreshLocalAlloc) {
  match &mut expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      sink_flat_struct_lets_in_expr(init, alloc);
      sink_flat_struct_lets_in_block(body, alloc);
      if binding.sym.as_ref() != "_" && is_scalar_field_struct_construct(init) {
        let (total_refs, assoc_refs) = body.iter().fold((0, 0), |(t, a), e| {
          let (te, ae) = count_local_refs_typed(e, &binding.sym, binding.idx);
          (t + te, a + ae)
        });
        if total_refs == 1 && assoc_refs == 1 {
          let TypedExprKind::StructConstruct { struct_def, fields } = &init.kind else {
            unreachable!();
          };
          let needed = fields
            .iter()
            .filter(|(_, f_expr)| !matches!(f_expr.kind, TypedExprKind::Literal(_) | TypedExprKind::Local { .. }))
            .count();
          if !alloc.has_capacity(needed) {
            return;
          }
          let mut hoisted_bindings: Vec<(TypedParam, TypedExpr)> = Vec::with_capacity(fields.len());
          let mut new_fields: Vec<(EdnTag, TypedExpr)> = Vec::with_capacity(fields.len());
          for (tag, f_expr) in fields {
            if matches!(f_expr.kind, TypedExprKind::Literal(_) | TypedExprKind::Local { .. }) {
              new_fields.push((tag.clone(), f_expr.clone()));
            } else {
              let f_idx = alloc.alloc().expect("pre-checked fresh local capacity");
              let f_sym: Arc<str> = Arc::from(format!("&sf_{f_idx}"));
              let f_param = TypedParam {
                sym: f_sym.clone(),
                idx: f_idx,
                ty: f_expr.ty.clone(),
              };
              hoisted_bindings.push((f_param, f_expr.clone()));
              new_fields.push((
                tag.clone(),
                TypedExpr::new(f_expr.ty.clone(), TypedExprKind::Local { sym: f_sym, idx: f_idx }),
              ));
            }
          }
          let replacement = TypedExpr::new(
            init.ty.clone(),
            TypedExprKind::StructConstruct {
              struct_def: struct_def.clone(),
              fields: new_fields,
            },
          );
          let mut replaced = false;
          for e in body.iter_mut() {
            if replace_assoc_val_local_typed(e, &binding.sym, binding.idx, &replacement) {
              replaced = true;
              break;
            }
          }
          if replaced {
            let mut inner_body = std::mem::take(body);
            for (f_param, f_init) in hoisted_bindings.into_iter().rev() {
              let wrapped = TypedExpr::new(
                expr.ty.clone(),
                TypedExprKind::Let {
                  binding: f_param,
                  init: Box::new(f_init),
                  body: inner_body,
                },
              );
              inner_body = vec![wrapped];
            }
            if inner_body.len() == 1 {
              *expr = inner_body.pop().expect("single");
            } else {
              expr.kind = TypedExprKind::Do(inner_body);
            }
          }
        }
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      sink_flat_struct_lets_in_expr(cond, alloc);
      sink_flat_struct_lets_in_expr(then_branch, alloc);
      sink_flat_struct_lets_in_expr(else_branch, alloc);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => sink_flat_struct_lets_in_block(xs, alloc),
    TypedExprKind::CallDynamic { callee, args } => {
      sink_flat_struct_lets_in_expr(callee, alloc);
      sink_flat_struct_lets_in_block(args, alloc);
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      sink_flat_struct_lets_in_expr(receiver, alloc);
      sink_flat_struct_lets_in_block(args, alloc);
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      sink_flat_struct_lets_in_expr(trait_ref, alloc);
      sink_flat_struct_lets_in_expr(receiver, alloc);
      sink_flat_struct_lets_in_block(args, alloc);
    }
    TypedExprKind::Lambda(f) => sink_flat_struct_lets_in_block(&mut f.body, alloc),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      sink_flat_struct_lets_in_expr(scrutinee, alloc);
      for arm in arms {
        sink_flat_struct_lets_in_expr(&mut arm.body, alloc);
      }
    }
    _ => {}
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn sink_flat_struct_let_uses_per_def_fresh_local_alloc_without_52000_collision() {
    let num_ty = Arc::new(CalcitTypeAnnotation::Number);
    let list_ty = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic)));
    let struct_def = Arc::new(calcit_core::calcit::CalcitStructDef {
      name: EdnTag::new("Pt"),
      fields: Arc::new(vec![EdnTag::new("x")]),
      declaration_fields: Some(Arc::new(vec![EdnTag::new("x")])),
      field_types: Arc::new(vec![num_ty.clone()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      definition_ref: Some(Arc::from("app.main/Pt")),
      impls: vec![],
      field_defaults: Arc::new(vec![None]),
    });
    let pt_ty = Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), Arc::new(vec![])));

    // Existing param already occupies slot 52_000 (the old hardcoded counter start).
    let def = TypedDef {
      ns: Arc::from("app.main"),
      name: Arc::from("f"),
      schema: list_ty.clone(),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![
          TypedParam {
            sym: Arc::from("xs"),
            idx: 52_000,
            ty: list_ty.clone(),
          },
          TypedParam {
            sym: Arc::from("n"),
            idx: 52_001,
            ty: num_ty.clone(),
          },
        ],
        rest_param: None,
        return_ty: list_ty.clone(),
        body: vec![TypedExpr::new(
          list_ty.clone(),
          TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("pt"),
              idx: 52_002,
              ty: pt_ty.clone(),
            },
            init: Box::new(TypedExpr::new(
              pt_ty.clone(),
              TypedExprKind::StructConstruct {
                struct_def: Some(struct_def),
                fields: vec![(
                  EdnTag::new("x"),
                  TypedExpr::new(
                    num_ty.clone(),
                    TypedExprKind::CallProc {
                      proc: CalcitProc::NativeAdd,
                      args: vec![
                        TypedExpr::new(
                          num_ty.clone(),
                          TypedExprKind::Local {
                            sym: Arc::from("n"),
                            idx: 52_001,
                          },
                        ),
                        TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(1.0))),
                      ],
                    },
                  ),
                )],
              },
            )),
            body: vec![TypedExpr::new(
              list_ty,
              TypedExprKind::CallProc {
                proc: CalcitProc::NativeListAssoc,
                args: vec![
                  TypedExpr::new(
                    Arc::new(CalcitTypeAnnotation::List(pt_ty.clone())),
                    TypedExprKind::Local {
                      sym: Arc::from("xs"),
                      idx: 52_000,
                    },
                  ),
                  TypedExpr::new(num_ty, TypedExprKind::Literal(TypedLiteral::Number(0.0))),
                  TypedExpr::new(
                    pt_ty,
                    TypedExprKind::Local {
                      sym: Arc::from("pt"),
                      idx: 52_002,
                    },
                  ),
                ],
              },
            )],
          },
        )],
        is_async: false,
        export_kind: TypedExportKind::Normal,
      }),
    };

    let mut defs = BTreeMap::new();
    defs.insert(Arc::from("f"), def);
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from("app.main"),
      calcit_core::typed_ir::TypedModule {
        namespace: Arc::from("app.main"),
        defs,
      },
    );
    let mut prog = TypedProgram {
      modules,
      ..Default::default()
    };

    sink_flat_struct_let_into_assoc_in_program(&mut prog);

    let TypedDefKind::Function(tf) = &prog.modules["app.main"].defs["f"].kind else {
      panic!("expected function");
    };
    let TypedExprKind::Let { binding, .. } = &tf.body[0].kind else {
      panic!("expected hoisted field let, got {:?}", tf.body[0].kind);
    };
    assert!(
      binding.idx > 52_002,
      "hoisted field local must allocate strictly above existing max idx 52_002, got {}",
      binding.idx
    );
  }
}
