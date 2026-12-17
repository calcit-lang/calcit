//! Top-level definition and function verification entry points.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CalcitFnTypeAnnotation, CalcitGenericBound, CalcitProc, CalcitTrait, CalcitTypeAnnotation as Ty};
use crate::typed_ir::{TypedDef, TypedDefKind, TypedExportKind, TypedExprKind, TypedFn};

use super::env::CoreLintEnv;
use super::expr::{verify_expr, verify_expr_in_case, verify_seq};
use super::methods::lookup_trait_method_type;
use super::narrowing::{bind_fresh_local, set_narrowed_local};
use super::subtype::{
  canonical_type_var_name, contains_dynamic_type, fn_has_static_decode_boundary, fn_has_verified_closed_cases,
  specialize_trait_method_sig,
};
use super::{CoreLintError, CoreLintErrorKind, CoreLintReport};

pub(super) struct FnVerifyCtx<'a, 'b> {
  pub(super) env: &'b CoreLintEnv<'a>,
  pub(super) ns: &'b str,
  pub(super) owner: &'b str,
  pub(super) recur_target: Option<&'b TypedFn>,
  pub(super) type_var_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  pub(super) js_target_mode: bool,
  pub(super) allow_decode_dyn: bool,
}

impl<'a, 'b> FnVerifyCtx<'a, 'b> {
  pub(super) fn new_root(env: &'b CoreLintEnv<'a>, ns: &'b str, owner: &'b str, js_target_mode: bool) -> Self {
    Self {
      env,
      ns,
      owner,
      recur_target: None,
      type_var_bounds: HashMap::new(),
      js_target_mode,
      allow_decode_dyn: false,
    }
  }
  pub(super) fn err(&self, errors: &mut Vec<CoreLintError>, kind: CoreLintErrorKind, message: impl Into<String>) {
    errors.push(CoreLintError {
      owner: self.owner.to_owned(),
      kind,
      message: message.into(),
      location: None,
      location_inherited: false,
    });
  }
  pub(super) fn type_err(&self, errors: &mut Vec<CoreLintError>, msg: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::TypeMismatch, msg);
  }
  pub(super) fn arity_err(&self, errors: &mut Vec<CoreLintError>, msg: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::ArityMismatch, msg);
  }
  pub(super) fn dyn_err(&self, errors: &mut Vec<CoreLintError>, msg: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::DynamicLeakage, msg);
  }
  pub(super) fn struct_err(&self, errors: &mut Vec<CoreLintError>, msg: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::InvalidStructOp, msg);
  }
  pub(super) fn enum_err(&self, errors: &mut Vec<CoreLintError>, msg: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::InvalidEnumOp, msg);
  }
  pub(super) fn trait_err(&self, errors: &mut Vec<CoreLintError>, msg: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::InvalidTraitOp, msg);
  }
  pub(super) fn match_err(&self, errors: &mut Vec<CoreLintError>, msg: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::InvalidMatch, msg);
  }
  pub(super) fn any_err(&self, errors: &mut Vec<CoreLintError>, msg: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::InvalidAnyOp, msg);
  }
  pub(super) fn expect_type(&self, errors: &mut Vec<CoreLintError>, desc: &str, got: &Ty, expected: &str) {
    self.expect_err(errors, CoreLintErrorKind::TypeMismatch, desc, got, expected);
  }
  pub(super) fn expect_err(&self, errors: &mut Vec<CoreLintError>, kind: CoreLintErrorKind, desc: &str, got: &Ty, expected: &str) {
    self.err(errors, kind, format!("{desc} expects {expected}, got `{}`", got.to_brief_string()));
  }
  pub(super) fn expect_ty(&self, errors: &mut Vec<CoreLintError>, kind: CoreLintErrorKind, desc: &str, got: &Ty, expected: &Ty) {
    self.expect_err(errors, kind, desc, got, &format!("`{}`", expected.to_brief_string()));
  }
  pub(super) fn check_arity(
    &self,
    errors: &mut Vec<CoreLintError>,
    label: &str,
    actual: usize,
    min: usize,
    max: Option<usize>,
  ) -> bool {
    if actual < min || max.is_some_and(|m| actual > m) {
      let max_s = max.map_or_else(|| "*".to_owned(), |m| m.to_string());
      self.arity_err(errors, format!("{label} expects {min}..{max_s} argument(s), got {actual}"));
      return false;
    }
    true
  }
  pub(super) fn check_subtype(
    &self,
    errors: &mut Vec<CoreLintError>,
    actual: &Ty,
    expected: &Ty,
    msg: impl FnOnce() -> String,
  ) -> bool {
    if !self.env.is_subtype(actual, expected, self.ns) {
      self.type_err(errors, msg());
      return false;
    }
    true
  }
  pub(super) fn check_subtype_desc(&self, errors: &mut Vec<CoreLintError>, actual: &Ty, expected: &Ty, desc: &str) -> bool {
    self.check_subtype(errors, actual, expected, || {
      format!(
        "{desc} synthesizes `{}`, expected `{}`",
        actual.to_brief_string(),
        expected.to_brief_string()
      )
    })
  }
  pub(super) fn check_no_dynamic(&self, errors: &mut Vec<CoreLintError>, ty: &Ty, allow_decode: bool, desc: &str) -> bool {
    if !allow_decode && contains_dynamic_type(ty) {
      self.dyn_err(errors, format!("{desc} has unsealed dynamic type `{}`", ty.to_brief_string()));
      return false;
    }
    true
  }
}

pub(super) fn insert_where_bounds(bounds: &mut HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>, where_bounds: &[CalcitGenericBound]) {
  for bound in where_bounds {
    bounds.insert(Arc::from(canonical_type_var_name(&bound.name)), bound.traits.to_vec());
  }
}

pub(super) type LocalScope = HashMap<(Arc<str>, u16), Arc<Ty>>;

fn verify_impl_method_against_trait(
  mctx: &FnVerifyCtx<'_, '_>,
  impl_name: &cirru_edn::EdnTag,
  origin_trait: &Arc<CalcitTrait>,
  method_tag: &cirru_edn::EdnTag,
  synth_ty: Option<&Arc<Ty>>,
  errors: &mut Vec<CoreLintError>,
) {
  let (env, ns) = (mctx.env, mctx.ns);
  let Some(tm_ty) = lookup_trait_method_type(origin_trait, method_tag.ref_str()) else {
    mctx.trait_err(
      errors,
      format!(
        "impl `{impl_name}` defines method `{method_tag}` which does not exist on trait `{}`",
        origin_trait.name
      ),
    );
    return;
  };
  if env.unfold_type_alias(&tm_ty, ns).is_any_fn_family() {
    if synth_ty.and_then(|t| env.resolve_to_fn(t, ns)).is_none() {
      mctx.type_err(
        errors,
        format!(
          "impl method `{method_tag}` must synthesize a callable function for trait `{}`",
          origin_trait.name
        ),
      );
    }
    return;
  }
  let (Some(synth_fn), Some(trait_fn)) = (synth_ty.and_then(|t| env.resolve_to_fn(t, ns)), env.resolve_to_fn(&tm_ty, ns)) else {
    return;
  };
  if synth_fn.arg_types.len() != trait_fn.arg_types.len() || synth_fn.rest_type.is_some() != trait_fn.rest_type.is_some() {
    let (sa, ta) = (synth_fn.arg_types.len(), trait_fn.arg_types.len());
    mctx.arity_err(
      errors,
      format!(
        "impl method `{method_tag}` arity {sa} does not match trait `{}` method arity {ta}",
        origin_trait.name
      ),
    );
    return;
  }
  let Some(recv_ty) = synth_fn.arg_types.first() else { return };
  let recv_generic = matches!(recv_ty.as_ref(), Ty::TypeVar(v) if synth_fn.generics.iter().any(|g| canonical_type_var_name(g) == canonical_type_var_name(v)));
  let mut exp_trait_fn = if recv_generic {
    trait_fn.as_ref().clone()
  } else {
    specialize_trait_method_sig(&trait_fn, recv_ty)
  };
  let synth_fn_ty = if synth_fn.generics.is_empty() && !exp_trait_fn.generics.is_empty() {
    let mut recv_vars = HashSet::new();
    recv_ty.walk_components(&mut |n| {
      if let Ty::TypeVar(v) = n {
        recv_vars.insert(canonical_type_var_name(v).to_owned());
      }
      true
    });
    if !recv_vars.is_empty() {
      Arc::make_mut(&mut exp_trait_fn.generics).retain(|g| !recv_vars.contains(canonical_type_var_name(g)));
    }
    if !exp_trait_fn.generics.is_empty() {
      let mut q = synth_fn.as_ref().clone();
      q.generics = exp_trait_fn.generics.clone();
      q.where_bounds = exp_trait_fn.where_bounds.clone();
      Ty::Fn(Arc::new(q))
    } else {
      Ty::Fn(synth_fn.clone())
    }
  } else {
    Ty::Fn(synth_fn.clone())
  };
  let exp_fn_ty = Ty::Fn(Arc::new(exp_trait_fn));
  mctx.check_subtype(errors, &synth_fn_ty, &exp_fn_ty, || {
    format!(
      "impl method `{method_tag}` signature `{}` does not match trait signature `{}`",
      synth_fn_ty.to_brief_string(),
      exp_fn_ty.to_brief_string()
    )
  });
}

#[allow(clippy::too_many_arguments)]
fn verify_fn_schema_and_cases(
  ctx: &FnVerifyCtx<'_, '_>,
  func: &TypedFn,
  schema_fn: &CalcitFnTypeAnnotation,
  type_var_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  allow_decode_dyn: bool,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) {
  let (env, ns) = (ctx.env, ctx.ns);
  let check_sig = |sig: &CalcitFnTypeAnnotation, desc: &str, exact: bool, errs: &mut Vec<CoreLintError>| -> bool {
    let (fp, fr, sp, sr) = (
      func.params.len(),
      func.rest_param.is_some(),
      sig.arg_types.len(),
      sig.rest_type.is_some(),
    );
    if fp != sp || fr != sr {
      ctx.arity_err(
        errs,
        format!("function parameter count ({fp}, rest={fr}) disagrees with {desc} ({sp}, rest={sr})"),
      );
      return false;
    }
    for (idx, (p, s_arg)) in func.params.iter().zip(&sig.arg_types).enumerate() {
      if !contains_dynamic_type(&p.ty) && !contains_dynamic_type(s_arg) {
        let ok = if exact {
          env.types_equivalent(&p.ty, s_arg, ns)
        } else {
          env.is_subtype(s_arg, &p.ty, ns)
        };
        if !ok {
          ctx.expect_ty(
            errs,
            CoreLintErrorKind::TypeMismatch,
            &format!("parameter `{}` (#{idx}) for {desc}", p.sym),
            &p.ty,
            s_arg,
          );
        }
      }
    }
    if exact
      && let (Some(rp), Some(sr)) = (&func.rest_param, &sig.rest_type)
      && !contains_dynamic_type(&rp.ty)
      && !contains_dynamic_type(sr)
      && !env.types_equivalent(&rp.ty, &Ty::List(sr.clone()), ns)
      && !env.types_equivalent(&rp.ty, sr, ns)
    {
      ctx.expect_err(
        errs,
        CoreLintErrorKind::TypeMismatch,
        &format!("rest parameter `{}`", rp.sym),
        &rp.ty,
        &format!("`List<{}>`", sr.to_brief_string()),
      );
    }
    if !contains_dynamic_type(&func.return_ty) && !contains_dynamic_type(&sig.return_type) {
      let ok = if exact {
        env.types_equivalent(&func.return_ty, &sig.return_type, ns)
      } else {
        env.is_subtype(&func.return_ty, &sig.return_type, ns)
      };
      if !ok {
        ctx.expect_ty(
          errs,
          CoreLintErrorKind::TypeMismatch,
          &format!("function return_ty for {desc}"),
          &func.return_ty,
          &sig.return_type,
        );
      }
    }
    true
  };

  if schema_fn.cases.is_empty() {
    check_sig(schema_fn, "declared schema", true, errors);
    return;
  }

  for (case_idx, case_sig) in schema_fn.cases.iter().enumerate() {
    if !check_sig(case_sig, &format!("declared `:cases` #{case_idx}"), false, errors)
      || matches!(func.export_kind, TypedExportKind::WasmImport { .. } | TypedExportKind::JsFfi { .. })
    {
      continue;
    }
    let mut case_bounds = type_var_bounds.clone();
    insert_where_bounds(&mut case_bounds, &case_sig.where_bounds);
    let mut case_scope = LocalScope::new();
    for (p, ca) in func.params.iter().zip(&case_sig.arg_types) {
      set_narrowed_local(&mut case_scope, &p.sym, p.idx, ca.clone());
    }
    if let (Some(rp), Some(cr)) = (&func.rest_param, &case_sig.rest_type) {
      set_narrowed_local(&mut case_scope, &rp.sym, rp.idx, Arc::new(Ty::List(cr.clone())));
    }
    let case_ctx = FnVerifyCtx {
      recur_target: Some(func),
      type_var_bounds: case_bounds,
      allow_decode_dyn,
      ..*ctx
    };
    let mut case_errors = Vec::new();
    let mut case_ret = Some(Arc::new(Ty::Unit));
    for e in &func.body {
      case_ret = verify_expr_in_case(&case_ctx, e, &case_scope, report, &mut case_errors);
    }
    if let Some(actual_ret) = case_ret
      && !contains_dynamic_type(&actual_ret)
      && !contains_dynamic_type(&case_sig.return_type)
    {
      ctx.check_subtype_desc(errors, &actual_ret, &case_sig.return_type, &format!("`:cases` #{case_idx} body"));
    }
    errors.extend(case_errors);
  }
}

pub(super) fn verify_def(
  env: &CoreLintEnv<'_>,
  ns: &str,
  owner: &str,
  def: &TypedDef,
  js_target_mode: bool,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) {
  let ctx = FnVerifyCtx::new_root(env, ns, owner, js_target_mode);
  match &def.kind {
    TypedDefKind::StructDef(sd) => {
      for (tag, ft) in sd.fields.iter().zip(sd.field_types.iter()) {
        ctx.check_no_dynamic(
          errors,
          ft,
          js_target_mode && matches!(ft.as_ref(), Ty::Dynamic),
          &format!("struct `{}` field `{tag}`", sd.name),
        );
      }
    }
    TypedDefKind::EnumDef(ed) => {
      for v in ed.variants() {
        for (idx, pt) in v.payload_types().iter().enumerate() {
          ctx.check_no_dynamic(
            errors,
            pt,
            false,
            &format!("enum `{}` variant `{}` payload #{idx}", ed.name(), v.tag),
          );
        }
      }
    }
    TypedDefKind::TraitDef(td) => {
      for (tag, m_ty) in td.methods.iter().zip(td.method_types.iter()) {
        let open_host =
          js_target_mode && def.effects.js_ffi && m_ty.resolve_to_fn().is_some_and(|s| !contains_dynamic_type(&s.return_type));
        ctx.check_no_dynamic(errors, m_ty, open_host, &format!("trait `{}` method `{tag}`", td.name));
      }
    }
    TypedDefKind::ImplDef(impl_def) => {
      for (method_tag, method_expr) in &impl_def.methods {
        let method_owner = format!("{owner}.{}", method_tag.ref_str());
        let mut type_var_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
        if let Some(origin) = &impl_def.origin
          && let Some(m_ty) = lookup_trait_method_type(origin, method_tag.ref_str())
          && let Some(tf) = env.resolve_to_fn(&m_ty, ns)
        {
          for wb in tf.where_bounds.iter() {
            type_var_bounds
              .entry(Arc::from(canonical_type_var_name(&wb.name)))
              .or_default()
              .extend(wb.traits.iter().cloned());
          }
        }
        let mctx = FnVerifyCtx {
          owner: &method_owner,
          type_var_bounds,
          ..ctx
        };
        let synth_ty = verify_expr(&mctx, method_expr, &LocalScope::new(), report, errors);
        if let Some(origin) = &impl_def.origin {
          verify_impl_method_against_trait(&mctx, &impl_def.name, origin, method_tag, synth_ty.as_ref(), errors);
        }
      }
    }
    TypedDefKind::GlobalRef { init, value_ty } => {
      ctx.check_no_dynamic(errors, &def.schema, false, "global ref schema");
      ctx.check_no_dynamic(errors, value_ty, false, "global ref value_ty");
      if let Ty::Ref(inner, _) = env.unfold_type_alias(&def.schema, ns).as_ref()
        && !contains_dynamic_type(inner)
        && !contains_dynamic_type(value_ty)
        && !env.types_equivalent(value_ty, inner, ns)
      {
        ctx.expect_ty(errors, CoreLintErrorKind::TypeMismatch, "global ref `value_ty`", value_ty, inner);
      }
      if let Some(init_ty) = verify_expr(&ctx, init, &LocalScope::new(), report, errors)
        && !contains_dynamic_type(value_ty)
      {
        ctx.check_subtype_desc(errors, &init_ty, value_ty, "global ref initializer");
      }
    }
    TypedDefKind::Const(expr) => {
      let synth_ty = verify_expr(&ctx, expr, &LocalScope::new(), report, errors);
      if !matches!(def.schema.as_ref(), Ty::Dynamic)
        && ctx.check_no_dynamic(errors, &def.schema, false, "const schema")
        && let Some(actual_ty) = synth_ty
      {
        let fresh_ref_ok = matches!(&expr.kind, TypedExprKind::CallProc { proc: CalcitProc::Ref, .. })
          && matches!((env.unfold_type_alias(&actual_ty, ns).as_ref(), env.unfold_type_alias(&def.schema, ns).as_ref()), (Ty::Ref(a, _), Ty::Ref(b, _)) if env.is_subtype(a, b, ns));
        if !fresh_ref_ok {
          ctx.check_subtype_desc(errors, &actual_ty, &def.schema, "const body");
        }
      }
    }
    TypedDefKind::Function(func) => {
      let allow_closed_cases = js_target_mode && fn_has_verified_closed_cases(env, ns, &def.schema);
      let allow_decode_dyn = js_target_mode && (fn_has_static_decode_boundary(env, ns, &def.schema, func) || allow_closed_cases);
      let mut type_var_bounds = HashMap::new();
      if ctx.check_no_dynamic(errors, &def.schema, allow_decode_dyn, "function schema")
        && let Some(schema_fn) = env.resolve_to_fn(&def.schema, ns)
      {
        insert_where_bounds(&mut type_var_bounds, &schema_fn.where_bounds);
        verify_fn_schema_and_cases(&ctx, func, &schema_fn, &type_var_bounds, allow_decode_dyn, report, errors);
      }
      let _ = verify_typed_fn(
        &FnVerifyCtx {
          type_var_bounds,
          allow_decode_dyn,
          ..ctx
        },
        func,
        &LocalScope::new(),
        allow_closed_cases,
        report,
        errors,
      );
    }
  }
}

pub(super) fn verify_typed_fn(
  parent: &FnVerifyCtx<'_, '_>,
  func: &TypedFn,
  outer_scope: &LocalScope,
  allow_dyn_return: bool,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  report.functions_checked += 1;
  let ctx = FnVerifyCtx {
    recur_target: Some(func),
    type_var_bounds: parent.type_var_bounds.clone(),
    ..*parent
  };
  let (mut scope, mut seen) = (outer_scope.clone(), HashSet::new());
  for param in func.params.iter().chain(func.rest_param.iter()) {
    ctx.check_no_dynamic(errors, &param.ty, ctx.allow_decode_dyn, &format!("parameter `{}`", param.sym));
    if !seen.insert((param.sym.clone(), param.idx)) {
      ctx.type_err(errors, format!("duplicate parameter binding `{}` (idx {})", param.sym, param.idx));
    }
    bind_fresh_local(&mut scope, &param.sym, param.idx, param.ty.clone());
  }
  ctx.check_no_dynamic(errors, &func.return_ty, allow_dyn_return, "function return type");
  match func.export_kind {
    TypedExportKind::WasmImport { .. } => return None,
    TypedExportKind::JsFfi { .. } => {
      if !ctx.js_target_mode {
        ctx.err(
          errors,
          CoreLintErrorKind::JsHostBoundary,
          "`:ffi :js` function definition belongs to `:js-ffi` and is rejected in portable Static Core",
        );
      }
      return None;
    }
    TypedExportKind::Normal | TypedExportKind::WasmExport { .. } => {}
  }
  let body_synth = verify_seq(&ctx, &func.body, &scope, report, errors);
  if let Some(actual_ret) = &body_synth
    && !contains_dynamic_type(&func.return_ty)
  {
    ctx.check_subtype_desc(errors, actual_ret, &func.return_ty, "function body");
  }
  body_synth
}
