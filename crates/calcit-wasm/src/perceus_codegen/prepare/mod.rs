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
mod stream_fusion;
mod variadic;

pub(super) use core_intrinsics::*;
use field_hoist::hoist_struct_field_projections_in_program;
pub(super) use hof_specialize::*;
use inline::inline_small_helpers_in_program;
use loop_lift::lift_immediate_loop_lambdas_in_program;
use loop_sroa::scalarize_loop_struct_accumulators_in_program;
pub(super) use mono_helpers::*;
pub(super) use monomorphize::*;
use stream_fusion::fuse_collection_pipelines_in_program;
pub(super) use variadic::*;

/// Pops the top entry for `key` from a lexical-scope stack map, if present.
fn pop_scoped_env<K: Eq + std::hash::Hash, V>(map: &mut HashMap<K, Vec<V>>, key: &K) {
  if let Some(stack) = map.get_mut(key) {
    stack.pop();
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
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          let self_var = ctx.variadic_fns.get(&(ns.clone(), def_name.clone()));
          rewrite_variadic_calls_in_fn(tf, self_var, &ctx);
        }
        TypedDefKind::GlobalRef { init, .. } => {
          let mut synth = 60_000u16;
          let mut local_env = TypedLocalEnv::new();
          rewrite_variadic_calls_in_expr(init, None, &ctx, &mut local_env, &mut synth);
        }
        TypedDefKind::Const(e) => {
          let mut synth = 60_000u16;
          let mut local_env = TypedLocalEnv::new();
          rewrite_variadic_calls_in_expr(e, None, &ctx, &mut local_env, &mut synth);
        }
        TypedDefKind::ImplDef(impl_def) => {
          let mut synth = 60_000u16;
          for (_, m_expr) in &mut impl_def.methods {
            let mut local_env = TypedLocalEnv::new();
            rewrite_variadic_calls_in_expr(m_expr, None, &ctx, &mut local_env, &mut synth);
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
    overflow_error: None,
  };

  for (ns, module) in &mut out.modules {
    for (def_name, def) in &mut module.defs {
      if templates.contains_key(&(ns.clone(), def_name.clone())) {
        continue;
      }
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

  // Remove polymorphic templates and insert concrete specialized clones.
  for (ns, module) in &mut out.modules {
    module
      .defs
      .retain(|def_name, _| !templates.contains_key(&(ns.clone(), def_name.clone())));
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
  fuse_collection_pipelines_in_program(&mut out);
  inline_small_helpers_in_program(&mut out);
  hoist_struct_field_projections_in_program(&mut out);
  scalarize_loop_struct_accumulators_in_program(&mut out);
  lift_immediate_loop_lambdas_in_program(&mut out);
  Ok(out)
}
