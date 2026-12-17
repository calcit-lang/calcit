//! Bottom-up expression synthesis, type preservation, annotation checking,
//! and tail-recursion (`recur`) verification.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, CalcitGenericBound, CalcitStructDef, CalcitTypeAnnotation as Ty, canonical_type_hash};
use crate::typed_ir::{TypedExpr, TypedExprKind as Kind, TypedFn, TypedJsHostOp, TypedLiteral, TypedTypeValue};

use super::CoreLintErrorKind as ErrKind;
use super::calls::{CallLintArgs, lookup_global_value_type, proc_forwarder_arity};
use super::defs::{LintCtx, Linter, LocalScope, insert_where_bounds};
use super::env::{CoreLintEnv, def_owner_ns};
use super::generics::bind_generic_vars;
use super::narrowing::{bind_fresh_local, eval_static_type_predicate, join_branches_with_decode_fallback, narrow_scopes_for_if};
use super::subtype::{
  contains_dynamic_type, core_option_type, extract_core_option_payload, fn_has_static_decode_boundary, fn_type_from_typed_fn,
  has_never_type_arg, is_trait_object_safe, same_struct_identity,
};

fn ret_or_never(args: &[Arc<Ty>], ret: Arc<Ty>) -> Arc<Ty> {
  if args.iter().any(|ty| matches!(ty.as_ref(), Ty::Never)) {
    Arc::new(Ty::Never)
  } else {
    ret
  }
}

pub(super) fn qualify_and_subst(
  env: &CoreLintEnv<'_>,
  owner_ns: &str,
  raw_ty: &Arc<Ty>,
  bindings: &HashMap<Arc<str>, Arc<Ty>>,
) -> Arc<Ty> {
  let q = env.qualify_type_refs_in_ns(raw_ty, owner_ns);
  if bindings.is_empty() { q } else { q.substitute_type_vars(bindings) }
}

impl Linter<'_, '_> {
  fn verify_exprs(&mut self, exprs: &[TypedExpr], scope: &LocalScope) -> Option<Vec<Arc<Ty>>> {
    exprs.iter().map(|e| self.verify_expr(e, scope)).collect()
  }
  pub(super) fn verify_seq(&mut self, exprs: &[TypedExpr], scope: &LocalScope) -> Option<Arc<Ty>> {
    if exprs.is_empty() {
      return Some(Arc::new(Ty::Unit));
    }
    exprs.iter().fold(None, |_, item| self.verify_expr(item, scope))
  }
  fn finish_exact(&mut self, site: &str, annotated: &Arc<Ty>, synth: Arc<Ty>, allow_partial: bool) -> Option<Arc<Ty>> {
    self.check_node_annotation(site, annotated, &synth, allow_partial);
    Some(synth)
  }
  pub(super) fn finish_annotated(&mut self, site: &str, annotated: &Arc<Ty>, synth: Arc<Ty>) -> Option<Arc<Ty>> {
    self.check_node_annotation(site, annotated, &synth, true);
    let use_ann = !contains_dynamic_type(annotated) && self.env.is_subtype(&synth, annotated, self.ns);
    Some(if use_ann { annotated.clone() } else { synth })
  }
  pub(super) fn check_recorded_index(&mut self, kind: ErrKind, subject: &str, expected: usize, actual: Option<usize>) {
    if let Some(a) = actual
      && a != expected
    {
      self.err(kind, format!("{subject} has index {expected}, but IR recorded {a}"));
    }
  }
  fn resolve_struct_target(
    &mut self,
    target_ty: &Arc<Ty>,
    desc: &str,
  ) -> Option<(Arc<CalcitStructDef>, crate::calcit::type_annotation::TypeBindings)> {
    let Some((sd, t_args)) = self.env.resolve_struct(target_ty, self.ns) else {
      return self.fail_expect(ErrKind::InvalidStructOp, desc, target_ty, "nominal struct");
    };
    let bindings = sd.generics.iter().cloned().zip(t_args).collect();
    Some((sd, bindings))
  }
  fn resolve_struct_field_ty(
    &mut self,
    sd: &CalcitStructDef,
    bindings: &HashMap<Arc<str>, Arc<Ty>>,
    field: &EdnTag,
    field_index: Option<usize>,
    missing_prefix: &str,
  ) -> Option<Arc<Ty>> {
    let Some(idx) = sd.index_of(field.ref_str()) else {
      return self.fail(
        ErrKind::InvalidStructOp,
        format!("{missing_prefix} `{field}` does not exist on struct `{}`", sd.name),
      );
    };
    self.check_recorded_index(
      ErrKind::InvalidStructOp,
      &format!("struct `{}` field `{field}`", sd.name),
      idx,
      field_index,
    );
    Some(qualify_and_subst(
      self.env,
      def_owner_ns(sd.definition_ref.as_deref()),
      sd.field_types.get(idx)?,
      bindings,
    ))
  }

  #[allow(clippy::too_many_arguments)]
  fn check_nominal_constructor_args(
    &mut self,
    err_kind: ErrKind,
    label: &str,
    owner_ns: &str,
    generics: &[Arc<str>],
    where_bounds: &[CalcitGenericBound],
    items: &[(&Arc<Ty>, &Arc<Ty>, String)],
    seed: Option<&[Arc<Ty>]>,
    allow_js_dyn: bool,
  ) -> Vec<Arc<Ty>> {
    let (env, ns) = (self.env, self.ns);
    let mut bindings = HashMap::new();
    for (tmpl, actual, _) in items {
      bind_generic_vars(
        env,
        &env.qualify_type_refs_in_ns(tmpl, owner_ns),
        actual,
        generics,
        &mut bindings,
        ns,
      );
    }
    if let Some(s) = seed {
      generics.iter().zip(s).for_each(|(g, a)| {
        bindings.entry(g.clone()).or_insert_with(|| a.clone());
      });
    }
    for (tmpl, actual, desc) in items {
      let exp = qualify_and_subst(env, owner_ns, tmpl, &bindings);
      if !(allow_js_dyn && self.js_target_mode && matches!(exp.as_ref(), Ty::Dynamic)) && !env.is_subtype(actual, &exp, ns) {
        self.expect_ty(err_kind, desc, actual, &exp);
      }
    }
    self.check_where_bounds(where_bounds, &bindings, label);
    generics
      .iter()
      .map(|g| bindings.get(g).cloned().unwrap_or_else(|| Arc::new(Ty::Never)))
      .collect()
  }

  fn verify_collection_elements(&mut self, kind: &str, elem_ty: &Arc<Ty>, elements: &[TypedExpr], scope: &LocalScope) -> Vec<Arc<Ty>> {
    self.check_no_dynamic(elem_ty, self.allow_decode_dyn, &format!("{kind} literal `elem_ty`"));
    elements
      .iter()
      .enumerate()
      .filter_map(|(idx, el)| {
        let el_ty = self.verify_expr(el, scope)?;
        if !contains_dynamic_type(elem_ty) {
          self.check_subtype_desc(&el_ty, elem_ty, &format!("{kind} literal element #{idx}"));
        }
        Some(el_ty)
      })
      .collect()
  }

  pub(super) fn verify_expr_in_case(&mut self, expr: &TypedExpr, scope: &LocalScope) -> Option<Arc<Ty>> {
    if let Kind::If {
      cond,
      then_branch,
      else_branch,
    } = &expr.kind
      && let Some(decided) = eval_static_type_predicate(self.ctx, cond, scope)
    {
      let (then_sc, else_sc) = narrow_scopes_for_if(self.ctx, cond, scope);
      return self.verify_expr_in_case(
        if decided { then_branch } else { else_branch },
        if decided { &then_sc } else { &else_sc },
      );
    }
    self.verify_expr(expr, scope)
  }

  pub(super) fn verify_expr(&mut self, expr: &TypedExpr, scope: &LocalScope) -> Option<Arc<Ty>> {
    let err_start = self.errors.len();
    let result = self.verify_expr_inner(expr, scope);
    let direct_loc = expr.location.as_deref().filter(|loc| !loc.coord.is_empty());
    for err in &mut self.errors[err_start..] {
      if err.location.is_none() {
        if let Some(loc) = direct_loc {
          err.location = Some(loc.clone());
        } else {
          err.location_inherited = true;
        }
      }
    }
    result
  }

  fn verify_expr_inner(&mut self, expr: &TypedExpr, scope: &LocalScope) -> Option<Arc<Ty>> {
    self.report.expressions_checked += 1;
    let (env, ns, owner) = (self.env, self.ns, self.owner);
    self.check_no_dynamic(&expr.ty, self.allow_decode_dyn, "expression");

    match &expr.kind {
      Kind::Opaque(raw) => self.fail(ErrKind::OpaqueNode, format!("unlowered `Opaque` form in Typed Core IR: {raw}")),
      Kind::Literal(lit) => {
        let synth = match lit {
          TypedLiteral::Unit => Arc::new(Ty::Unit),
          TypedLiteral::Nil => Arc::new(Ty::Nil),
          TypedLiteral::Bool(_) => Arc::new(Ty::Bool),
          TypedLiteral::Number(n) => match expr.ty.as_ref() {
            Ty::Numeric(r) if r.accepts(*n) => expr.ty.clone(),
            _ => Arc::new(Ty::Number),
          },
          TypedLiteral::Str(_) => Arc::new(Ty::String),
          TypedLiteral::Tag(_) => Arc::new(Ty::Tag),
          TypedLiteral::Buffer(_) => Arc::new(Ty::Buffer),
        };
        self.finish_exact("literal", &expr.ty, synth, false)
      }
      Kind::Local { sym, idx } => {
        let Some(bound_ty) = scope.get(&(sym.clone(), *idx)) else {
          return self.fail(ErrKind::UnboundLocal, format!("unbound local variable `{sym}` (idx {idx})"));
        };
        if !scope.contains_key(&(Arc::from(format!("#narrowed:{sym}")), *idx)) {
          self.check_node_annotation(&format!("local `{sym}`"), &expr.ty, bound_ty, false);
        }
        Some(bound_ty.clone())
      }
      Kind::GlobalRef {
        ns: ref_ns, def: ref_def, ..
      } => {
        let Some(global_ty) = lookup_global_value_type(env, ref_ns, ref_def) else {
          return self.fail(
            ErrKind::UnresolvedGlobal,
            format!("unresolved global reference `{ref_ns}/{ref_def}`"),
          );
        };
        self.finish_exact(&format!("global `{ref_ns}/{ref_def}`"), &expr.ty, global_ty, false)
      }
      Kind::TypeValue(tv) => {
        let synth = Arc::new(match tv {
          TypedTypeValue::StructDef(s) => Ty::StructDef(s.clone()),
          TypedTypeValue::EnumDef(e) => Ty::EnumDef(e.clone()),
          TypedTypeValue::Trait(t) => Ty::trait_bound(t.clone()),
          TypedTypeValue::Impl(i) => Ty::ImplDef(i.clone()),
        });
        self.finish_exact("type value", &expr.ty, synth, false)
      }
      Kind::Let { binding, init, body } => {
        self.check_no_dynamic(&binding.ty, self.allow_decode_dyn, &format!("`let` binding `{}`", binding.sym));
        let init_ty = self.verify_expr(init, scope);
        let unannot_decode = self.allow_decode_dyn && matches!(binding.ty.as_ref(), Ty::Never);
        if let Some(actual) = &init_ty
          && !contains_dynamic_type(&binding.ty)
          && !unannot_decode
        {
          self.check_subtype_desc(actual, &binding.ty, &format!("`let` binding `{}` initializer", binding.sym));
        }
        let mut inner_scope = scope.clone();
        let refine = init_ty
          .as_ref()
          .and_then(|t| env.resolve_to_fn(t, ns))
          .is_some_and(|s| matches!(s.return_type.as_ref(), Ty::Never))
          || matches!(binding.ty.as_ref(), Ty::OpenFamily(f) if f.is_def_meta());
        let scope_ty = match &init_ty {
          Some(a) if unannot_decode || (refine && !contains_dynamic_type(a) && env.is_subtype(a, &binding.ty, ns)) => a.clone(),
          _ => binding.ty.clone(),
        };
        bind_fresh_local(&mut inner_scope, &binding.sym, binding.idx, scope_ty);
        let body_ty = self.verify_seq(body, &inner_scope)?;
        self.finish_exact("`let` expression", &expr.ty, body_ty, true)
      }
      Kind::Do(items) => {
        let synth = self.verify_seq(items, scope)?;
        self.finish_exact(
          if items.is_empty() { "empty `do`" } else { "`do` block" },
          &expr.ty,
          synth,
          !items.is_empty(),
        )
      }
      Kind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        if let Some(cond_ty) = self.verify_expr(cond, scope) {
          self.check_subtype_desc(&cond_ty, &Ty::Bool, "`if` condition");
        }
        let (then_sc, else_sc) = narrow_scopes_for_if(self.ctx, cond, scope);
        let (Some(t1), Some(t2)) = (self.verify_expr(then_branch, &then_sc), self.verify_expr(else_branch, &else_sc)) else {
          return None;
        };
        let Some(joined) = join_branches_with_decode_fallback(self.ctx, &expr.ty, &t1, &t2) else {
          let (b1, b2) = (t1.to_brief_string(), t2.to_brief_string());
          return self.fail_type(format!("incompatible `if` branch types: then `{b1}`, else `{b2}`"));
        };
        self.finish_annotated("`if` expression", &expr.ty, joined)
      }
      Kind::Recur(args) => {
        let arg_tys: Vec<_> = args.iter().map(|a| self.verify_expr(a, scope)).collect();
        let Some(target_fn) = self.recur_target else {
          return self.fail(ErrKind::InvalidRecur, "`recur` used outside of a function or lambda body");
        };
        self.check_recur_args(target_fn, &arg_tys);
        if !matches!(expr.ty.as_ref(), Ty::Never) {
          self.expect_err(ErrKind::InvalidRecur, "`recur` node", &expr.ty, "`Never`");
        }
        Some(Arc::new(Ty::Never))
      }
      Kind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        let is_core = callee_ns.as_ref() == CORE_NS;
        let inline_try = is_core && callee_def.as_ref() == "&try-catch";
        let checked_js = self.js_target_mode
          && is_core
          && matches!(callee_def.as_ref(), "decode-map-as" | "try-decode-map-as")
          && !contains_dynamic_type(&expr.ty);
        let mut arg_tys = Vec::with_capacity(args.len());
        for (idx, arg) in args.iter().enumerate() {
          let ty = if inline_try
            && idx == 0
            && let Kind::Lambda(b) = &arg.kind
            && b.params.is_empty()
            && b.rest_param.is_none()
            && let [inner] = b.body.as_slice()
          {
            self.report.expressions_checked += 1;
            let actual = self.verify_expr(inner, scope)?;
            self.check_node_annotation("inlined try body", &b.return_ty, &actual, true);
            self.finish_exact("inlined try thunk", &arg.ty, fn_type_from_typed_fn(b), false)?
          } else if checked_js
            && idx == 0
            && let Kind::JsHostBoundary(op @ (TypedJsHostOp::ToCalcitData { .. } | TypedJsHostOp::ExtractCirruEdn { .. })) = &arg.kind
          {
            self.report.expressions_checked += 1;
            let mut valid = true;
            op.for_each_child(|c| valid &= self.verify_expr(c, scope).is_some());
            if !valid {
              return None;
            }
            Arc::new(Ty::Dynamic)
          } else {
            self.verify_expr(arg, scope)?
          };
          arg_tys.push(ty);
        }
        let label = format!("direct call `{callee_ns}/{callee_def}`");
        let ret = self.verify_direct_call(
          callee_ns,
          callee_def,
          CallLintArgs::new(Some(args), &arg_tys, scope),
          &expr.ty,
          &label,
        )?;
        self.finish_exact(&label, &expr.ty, ret, true)
      }
      Kind::CallProc { proc, args } => {
        let resolved = self.verify_exprs(args, scope)?;
        let label = format!("proc call `{}`", proc.as_ref());
        let ret = self.verify_proc_call(*proc, CallLintArgs::new(Some(args), &resolved, scope), &expr.ty, &label)?;
        self.finish_exact(&label, &expr.ty, ret_or_never(&resolved, ret), true)
      }
      Kind::CallDynamic { callee, args } => {
        let callee_ty = self.verify_expr(callee, scope)?;
        let resolved = self.verify_exprs(args, scope)?;
        let unfolded = env.unfold_type_alias(&callee_ty, ns);
        let is_open_fn = matches!(unfolded.as_ref(), Ty::DynFn)
          && matches!(&callee.kind, Kind::Local { sym, idx } if scope.contains_key(&(Arc::from(format!("#narrowed_open_fn:{sym}")), *idx)));
        if self.allow_decode_dyn
          && (matches!(unfolded.as_ref(), Ty::Dynamic)
            || (self.js_target_mode && matches!(unfolded.as_ref(), Ty::JsObject))
            || is_open_fn)
        {
          return Some(ret_or_never(&resolved, Arc::new(Ty::Dynamic)));
        }
        let Some(fn_sig) = env.resolve_to_fn(&callee_ty, ns) else {
          let is_js = matches!(unfolded.as_ref(), Ty::JsObject)
            || env
              .resolve_struct(unfolded.as_ref(), ns)
              .is_some_and(|(s, _)| s.definition_ref.as_deref() == Some("calcit.core/JsCallable"));
          let hint = if is_js {
            " (narrow JS host functions with `js-cast` / `try-js-cast` to a closed `Fn` signature inside a `:features :js-ffi` adapter, or declare a `defexternal` host trait / `:ffi :js` binding)"
          } else {
            ""
          };
          let b = callee_ty.to_brief_string();
          return self.fail_type(format!("dynamic call target must have a closed `Fn` type, got `{b}`{hint}"));
        };
        let ret = self.check_fn_signature_call(&fn_sig, None, false, &resolved, &expr.ty, "higher-order function call")?;
        self.finish_exact("higher-order function call", &expr.ty, ret_or_never(&resolved, ret), true)
      }
      Kind::CallMethod { receiver, method, args } => {
        let recv_ty = self.verify_expr(receiver, scope)?;
        let resolved = self.verify_exprs(args, scope)?;
        let ret = self.verify_method_call(&recv_ty, method.as_ref(), &resolved, &expr.ty)?;
        self.finish_exact(&format!("method call `.{method}`"), &expr.ty, ret, true)
      }
      Kind::TraitCall {
        trait_def,
        trait_ref,
        method,
        receiver,
        args,
      } => {
        let trait_ref_ty = self.verify_expr(trait_ref, scope);
        let recv_ty = self.verify_expr(receiver, scope)?;
        let resolved = self.verify_exprs(args, scope)?;
        let Some(target) = trait_def
          .clone()
          .or_else(|| trait_ref_ty.as_ref().and_then(|t| env.resolve_trait(t, ns)))
        else {
          return self.fail(
            ErrKind::InvalidTraitOp,
            format!("`&trait-call` for `:{method}` could not resolve target trait definition"),
          );
        };
        let tname = &target.name;
        if !env.type_implements_trait(&recv_ty, &target, ns, self.type_var_bounds) {
          let rb = recv_ty.to_brief_string();
          self.trait_err(format!(
            "receiver `{rb}` does not implement trait `{tname}` in `&trait-call :{method}`"
          ));
        }
        let Some(m_ty) = target.lookup_method_type(method.ref_str()) else {
          return self.fail(
            ErrKind::InvalidTraitOp,
            format!("method `:{method}` does not exist on trait `{tname}`"),
          );
        };
        let Some(sig) = env.resolve_to_fn(&m_ty, ns) else {
          return self.fail(
            ErrKind::InvalidTraitOp,
            format!("trait `{tname}` member `:{method}` has no callable `Fn` signature"),
          );
        };
        let label = format!("trait call `{tname}/{method}`");
        let ret = self.verify_specialized_trait_method_call(&sig, &recv_ty, &resolved, &expr.ty, true, false, &label)?;
        self.finish_exact(&label, &expr.ty, ret, true)
      }
      Kind::StructConstruct { struct_def, fields } => {
        let field_tys: Vec<_> = fields.iter().map(|(tag, val)| (tag, self.verify_expr(val, scope))).collect();
        let Some(def) = struct_def.as_ref() else {
          return self.fail(
            ErrKind::InvalidStructOp,
            "anonymous struct construction without nominal `struct_def` is forbidden in Typed Core",
          );
        };
        let (mut seen, mut items) = (HashSet::<EdnTag>::new(), Vec::new());
        for (tag, maybe_ty) in &field_tys {
          if !seen.insert((*tag).clone()) {
            self.err(
              ErrKind::InvalidStructOp,
              format!("duplicate field `{tag}` in `{}` struct construction", def.name),
            );
          } else if let Some(fidx) = def.index_of(tag.ref_str()) {
            if let (Some(tmpl), Some(val_ty)) = (def.field_types.get(fidx), maybe_ty) {
              items.push((tmpl, val_ty, format!("struct `{}` field `{tag}`", def.name)));
            }
          } else {
            self.err(ErrKind::InvalidStructOp, format!("unknown field `{tag}` in struct `{}`", def.name));
          }
        }
        for (idx, req) in def.fields.iter().enumerate() {
          if !seen.contains(req) && def.field_default(idx).is_none() {
            self.err(
              ErrKind::InvalidStructOp,
              format!("missing required field `{req}` in struct `{}`", def.name),
            );
          }
        }
        let seed = (!def.generics.is_empty())
          .then(|| env.resolve_struct(&expr.ty, ns))
          .flatten()
          .filter(|(s, a)| same_struct_identity(def, s) && a.len() == def.generics.len())
          .map(|(_, a)| a);
        let label = format!("struct `{}`", def.name);
        let ons = def_owner_ns(def.definition_ref.as_deref());
        let args = self.check_nominal_constructor_args(
          ErrKind::InvalidStructOp,
          &label,
          ons,
          &def.generics,
          &def.where_bounds,
          &items,
          seed.as_deref(),
          true,
        );
        self.finish_exact(
          &format!("{label} construct"),
          &expr.ty,
          Arc::new(Ty::Struct(def.clone(), Arc::new(args))),
          true,
        )
      }
      Kind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        let target_ty = self.verify_expr(target, scope)?;
        let (sd, bindings) = self.resolve_struct_target(&target_ty, &format!("struct field access `{field}`"))?;
        let synth = self.resolve_struct_field_ty(&sd, &bindings, field, *field_index, "field")?;
        self.finish_exact(&format!("struct field `{}.{field}`", sd.name), &expr.ty, synth, false)
      }
      Kind::StructFieldUpdate { target, updates } => {
        let target_ty = self.verify_expr(target, scope)?;
        if self.allow_decode_dyn && env.unfold_type_alias(&target_ty, ns).is_any_struct_family() {
          updates.iter().for_each(|u| {
            let _ = self.verify_expr(&u.value, scope);
          });
          return Some(target_ty);
        }
        let (sd, bindings) = self.resolve_struct_target(&target_ty, "struct field update")?;
        for upd in updates {
          let val_ty = self.verify_expr(&upd.value, scope);
          let Some(exp_ty) = self.resolve_struct_field_ty(&sd, &bindings, &upd.field, upd.field_index, "updated field") else {
            continue;
          };
          if let Some(actual) = val_ty
            && !(self.js_target_mode && matches!(exp_ty.as_ref(), Ty::Dynamic))
            && !env.is_subtype(&actual, &exp_ty, ns)
          {
            self.expect_ty(
              ErrKind::InvalidStructOp,
              &format!("struct `{}` field `{}` update", sd.name, upd.field),
              &actual,
              &exp_ty,
            );
          }
        }
        self.finish_exact(&format!("struct `{}` field update", sd.name), &expr.ty, target_ty, true)
      }
      Kind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } => {
        let payload_tys: Vec<_> = payloads.iter().map(|p| self.verify_expr(p, scope)).collect();
        let Some(def) = enum_def.as_ref() else {
          return self.fail(
            ErrKind::InvalidEnumOp,
            format!("anonymous enum construction `:{variant}` without nominal `enum_def` is forbidden in Typed Core"),
          );
        };
        if Ty::is_anonymous_enum_def(def) {
          let resolved: Vec<_> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
          for (idx, pt) in resolved.iter().enumerate() {
            self.check_no_dynamic(pt, self.allow_decode_dyn, &format!("anonymous enum `:{variant}` payload #{idx}"));
          }
          let adhoc = env.resolve_enum(&expr.ty, ns).is_some_and(|(e, _)| Ty::is_anonymous_enum_def(&e));
          return Some(if adhoc && !contains_dynamic_type(&expr.ty) {
            expr.ty.clone()
          } else {
            Arc::new(Ty::enum_type(def.clone()))
          });
        }
        let en = def.name();
        let Some(exp_idx) = def.variants().iter().position(|v| v.tag == *variant) else {
          return self.fail(
            ErrKind::InvalidEnumOp,
            format!("variant `:{variant}` does not exist on enum `{en}`"),
          );
        };
        self.check_recorded_index(
          ErrKind::InvalidEnumOp,
          &format!("enum `{en}` variant `:{variant}`"),
          exp_idx,
          *variant_index,
        );
        let var_def = &def.variants()[exp_idx];
        if payloads.len() != var_def.arity() {
          let (va, pl) = (var_def.arity(), payloads.len());
          return self.fail(
            ErrKind::InvalidEnumOp,
            format!("enum `{en}` variant `:{variant}` expects {va} payload(s), got {pl}"),
          );
        }
        let resolved: Vec<_> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
        let items: Vec<_> = var_def
          .payload_types()
          .iter()
          .zip(&resolved)
          .enumerate()
          .map(|(idx, (t, a))| (t, a, format!("enum `{en}` variant `:{variant}` payload #{idx}")))
          .collect();
        let ons = def_owner_ns(def.definition_ref().map(AsRef::as_ref));
        let args = self.check_nominal_constructor_args(
          ErrKind::InvalidEnumOp,
          &format!("enum `{en}`"),
          ons,
          def.generics(),
          def.where_bounds(),
          &items,
          None,
          false,
        );
        self.finish_annotated(
          &format!("enum `{en}` `:{variant}` construct"),
          &expr.ty,
          Arc::new(Ty::Enum(def.clone(), Arc::new(args))),
        )
      }
      Kind::Match { scrutinee, enum_def, arms } => self.verify_match_expr(expr, scrutinee, enum_def.as_ref(), arms, scope),
      Kind::ListLiteral { elem_ty, elements } => {
        let resolved = self.verify_collection_elements("list", elem_ty, elements, scope);
        if let Ty::Tuple(slots) = env.unfold_type_alias(&expr.ty, ns).as_ref()
          && slots.len() == resolved.len()
          && resolved.iter().zip(slots.iter()).all(|(a, s)| env.is_subtype(a, s, ns))
        {
          return Some(expr.ty.clone());
        }
        self.finish_annotated("list literal", &expr.ty, Arc::new(Ty::List(elem_ty.clone())))
      }
      Kind::TupleLiteral { elements } => {
        let synth = Arc::new(Ty::Tuple(Arc::new(self.verify_exprs(elements, scope)?)));
        self.finish_annotated("tuple literal", &expr.ty, synth)
      }
      Kind::TupleNth { tuple, index } => {
        let tuple_ty = self.verify_expr(tuple, scope)?;
        let expanded = env.unfold_type_alias(&tuple_ty, ns);
        let Ty::Tuple(slots) = expanded.as_ref() else {
          return self.fail_expect_type("tuple projection", &tuple_ty, "`Tuple`");
        };
        let Some(slot_ty) = slots.get(*index) else {
          return self.fail_type(format!("tuple projection index {index} out of bounds for len {}", slots.len()));
        };
        self.finish_exact("tuple projection", &expr.ty, slot_ty.clone(), true)
      }
      Kind::SetLiteral { elem_ty, elements } => {
        let _ = self.verify_collection_elements("set", elem_ty, elements, scope);
        self.finish_annotated("set literal", &expr.ty, Arc::new(Ty::Set(elem_ty.clone())))
      }
      Kind::MapLiteral { key_ty, val_ty, entries } => {
        self.check_no_dynamic(key_ty, self.allow_decode_dyn, "map literal key type");
        self.check_no_dynamic(val_ty, self.allow_decode_dyn, "map literal value type");
        for (idx, (k, v)) in entries.iter().enumerate() {
          for (item, expected, role) in [(k, key_ty, "key"), (v, val_ty, "value")] {
            if let Some(actual) = self.verify_expr(item, scope)
              && !contains_dynamic_type(expected)
            {
              self.check_subtype_desc(&actual, expected, &format!("map literal entry #{idx} {role}"));
            }
          }
        }
        self.finish_annotated("map literal", &expr.ty, Arc::new(Ty::Map(key_ty.clone(), val_ty.clone())))
      }
      Kind::DynBox { value, trait_def } => {
        let val_ty = self.verify_expr(value, scope)?;
        if !is_trait_object_safe(trait_def) {
          self.trait_err(format!(
            "`dyn:box` requires object-safe trait, `{}` is not object-safe",
            trait_def.name
          ));
        }
        if !env.type_implements_trait(&val_ty, trait_def, ns, self.type_var_bounds) {
          let vb = val_ty.to_brief_string();
          self.trait_err(format!("`dyn:box` value `{vb}` does not implement trait `{}`", trait_def.name));
        }
        self.finish_exact("`dyn:box`", &expr.ty, Arc::new(Ty::DynTrait(trait_def.clone())), false)
      }
      Kind::AnyBox {
        value,
        type_key,
        type_hash,
      } => {
        let val_ty = self.verify_expr(value, scope)?;
        let eff = if !contains_dynamic_type(&value.ty) && env.is_subtype(&val_ty, &value.ty, ns) {
          &value.ty
        } else {
          &val_ty
        };
        self.verify_any_type_key_and_hash("`any:box`", "operand", eff, type_key, *type_hash);
        if !matches!(expr.ty.as_ref(), Ty::Any) {
          self.expect_err(ErrKind::InvalidAnyOp, "`any:box`", &expr.ty, "`Any`");
        }
        Some(Arc::new(Ty::Any))
      }
      Kind::AnyDowncast {
        boxed,
        target_ty,
        type_key,
        type_hash,
      } => {
        self.check_no_dynamic(target_ty, false, "`any:downcast` target type");
        let boxed_ty = self.verify_expr(boxed, scope)?;
        if !env.is_subtype(&boxed_ty, &Ty::Any, ns) {
          self.expect_err(ErrKind::InvalidAnyOp, "`any:downcast` operand", &boxed_ty, "`Any`");
        }
        self.verify_any_type_key_and_hash("`any:downcast`", "target", target_ty, type_key, *type_hash);
        match extract_core_option_payload(env, &expr.ty, ns) {
          None => {
            let exp = format!("`calcit.core/Option<{}>`", target_ty.to_brief_string());
            self.expect_err(ErrKind::InvalidAnyOp, "`any:downcast` (non-Option)", &expr.ty, &exp);
          }
          Some(inner) if !env.types_equivalent(inner, target_ty, ns) => {
            self.expect_ty(ErrKind::InvalidAnyOp, "`any:downcast` Option payload", inner, target_ty);
          }
          Some(_) => {}
        }
        Some(core_option_type(target_ty.clone()))
      }
      Kind::Lambda(func) => {
        let lambda_owner = format!("{owner}/<lambda>");
        let allow_decode = self.allow_decode_dyn || (self.js_target_mode && fn_has_static_decode_boundary(env, ns, &expr.ty, func));
        let mut lambda_bounds = self.type_var_bounds.clone();
        let expr_fn_sig = env.resolve_to_fn(&expr.ty, ns);
        if let Some(sig) = &expr_fn_sig {
          insert_where_bounds(&mut lambda_bounds, &sig.where_bounds);
        }
        let parent_allow = self.allow_decode_dyn;
        let lctx = LintCtx {
          owner: &lambda_owner,
          type_var_bounds: &lambda_bounds,
          allow_decode_dyn: allow_decode,
          ..self.ctx
        };
        let body_type = self.with_ctx(lctx).verify_typed_fn(func, scope, parent_allow);
        let mut synth = fn_type_from_typed_fn(func);
        if let Ty::Fn(synth_sig) = synth.as_ref() {
          let diverge = body_type.as_ref().is_some_and(|t| matches!(t.as_ref(), Ty::Never));
          let fwd_arity = proc_forwarder_arity(func);
          let poly = expr_fn_sig.as_ref().filter(|s| !s.generics.is_empty());
          if diverge || fwd_arity.is_some() || poly.is_some() {
            let mut upd = synth_sig.as_ref().clone();
            if diverge {
              upd.return_type = Arc::new(Ty::Never);
            }
            if let Some(a) = fwd_arity {
              upd.runtime_arity = Some(a);
            }
            if let Some(s) = poly {
              upd.generics = s.generics.clone();
              upd.where_bounds = s.where_bounds.clone();
              upd.features = s.features.clone();
            }
            synth = Arc::new(Ty::Fn(Arc::new(upd)));
          }
        }
        if !allow_decode {
          self.check_node_annotation("lambda", &expr.ty, &synth, false);
        }
        Some(synth)
      }
      Kind::ResetRef { target, value } => {
        let (target_ty, val_ty) = (self.verify_expr(target, scope)?, self.verify_expr(value, scope)?);
        let u_target = env.unfold_type_alias(&target_ty, ns);
        if matches!(u_target.as_ref(), Ty::Never) || matches!(env.unfold_type_alias(&val_ty, ns).as_ref(), Ty::Never) {
          return self.finish_exact("`reset!`", &expr.ty, Arc::new(Ty::Never), true);
        }
        match u_target.as_ref() {
          Ty::Ref(inner, _) => {
            self.check_subtype_desc(&val_ty, inner, "`reset!` value");
          }
          _ => self.expect_type("`reset!` target", &target_ty, "`Ref<T>`"),
        }
        self.finish_annotated("`reset!`", &expr.ty, val_ty)
      }
      Kind::JsHostBoundary(op) => {
        if !self.js_target_mode {
          self.err(
            ErrKind::JsHostBoundary,
            "`JsHostBoundary` expression belongs to `:js-ffi` and is rejected in portable Static Core",
          );
        }
        op.for_each_child(|c| {
          let _ = self.verify_expr(c, scope);
        });
        (self.js_target_mode && (!contains_dynamic_type(&expr.ty) || self.allow_decode_dyn)).then(|| expr.ty.clone())
      }
    }
  }

  fn verify_any_type_key_and_hash(&mut self, op: &str, role: &str, ty: &Arc<Ty>, type_key: &str, type_hash: u64) {
    match self.env.canonical_type_key(ty, self.ns) {
      Err(err) => {
        let tb = ty.to_brief_string();
        self.err(
          ErrKind::InvalidAnyOp,
          format!("{op} {role} type `{tb}` is not closed/monomorphic: {}", err.message),
        );
      }
      Ok(_) if type_key.is_empty() => self.err(ErrKind::InvalidAnyOp, format!("{op} is missing compile-time canonical `type_key`")),
      Ok(exp) if type_key != exp => self.err(
        ErrKind::InvalidAnyOp,
        format!("{op} type_key `{type_key}` disagrees with {role} canonical key `{exp}`"),
      ),
      Ok(_) if canonical_type_hash(type_key) != type_hash => {
        let h = canonical_type_hash(type_key);
        self.err(
          ErrKind::InvalidAnyOp,
          format!("{op} type_hash {type_hash:#x} disagrees with FNV-1a hash of `{type_key}` ({h:#x})"),
        );
      }
      Ok(_) => {}
    }
  }

  pub(super) fn check_node_annotation(&mut self, site: &str, annotated: &Arc<Ty>, synthesized: &Arc<Ty>, allow_partial: bool) {
    if contains_dynamic_type(annotated) {
      return;
    }
    let (sb, ab) = (synthesized.to_brief_string(), annotated.to_brief_string());
    if contains_dynamic_type(synthesized) {
      if !self.allow_decode_dyn {
        self.err(
          ErrKind::DynamicLeakage,
          format!("{site} synthesizes unsealed dynamic type `{sb}` despite static annotation `{ab}`"),
        );
      }
      return;
    }
    if matches!(annotated.as_ref(), Ty::Never) && !matches!(synthesized.as_ref(), Ty::Never) {
      self.type_err(format!("{site} is annotated as `Never`, but bottom-up synthesis yields `{sb}`"));
      return;
    }
    if self.env.is_subtype(synthesized, annotated, self.ns)
      || (allow_partial && has_never_type_arg(annotated) && self.env.is_subtype(annotated, synthesized, self.ns))
    {
      return;
    }
    self.type_err(format!("{site} synthesizes `{sb}`, which disagrees with node annotation `{ab}`"));
  }

  fn check_recur_args(&mut self, target_fn: &TypedFn, arg_tys: &[Option<Arc<Ty>>]) {
    let fixed = target_fn.params.len();
    if !self.check_arity("`recur`", arg_tys.len(), fixed, target_fn.rest_param.is_none().then_some(fixed)) {
      return;
    }
    for (idx, (maybe_arg, param)) in arg_tys[..fixed].iter().zip(&target_fn.params).enumerate() {
      if let Some(arg_ty) = maybe_arg
        && !contains_dynamic_type(&param.ty)
      {
        self.check_subtype_desc(arg_ty, &param.ty, &format!("`recur` argument #{idx} (`{}`)", param.sym));
      }
    }
    let Some(rest_param) = &target_fn.rest_param else { return };
    if arg_tys.len() == fixed + 1
      && arg_tys[fixed]
        .as_ref()
        .is_some_and(|s| self.env.is_subtype(s, &rest_param.ty, self.ns))
    {
      return;
    }
    let rest_elem = match rest_param.ty.as_ref() {
      Ty::List(inner) => inner.as_ref(),
      other => other,
    };
    for (offset, maybe_extra) in arg_tys[fixed..].iter().enumerate() {
      if let Some(extra) = maybe_extra
        && !contains_dynamic_type(rest_elem)
      {
        self.check_subtype_desc(extra, rest_elem, &format!("`recur` variadic argument #{}", fixed + offset));
      }
    }
  }
}
