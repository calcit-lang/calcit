//! Top-level definition and function verification entry points.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CalcitGenericBound, CalcitProc, CalcitTrait, CalcitTypeAnnotation};
use crate::typed_ir::{TypedDef, TypedDefKind, TypedExportKind, TypedExprKind, TypedFn};

use super::env::CoreLintEnv;
use super::expr::{verify_expr, verify_expr_in_case, verify_seq};
use super::methods::lookup_trait_method_type;
use super::narrowing::{bind_fresh_local, set_narrowed_local};
use super::subtype::{
  canonical_type_var_name, collect_free_type_var_names, contains_dynamic_type, fn_has_static_decode_boundary,
  fn_has_verified_closed_cases, specialize_trait_method_sig,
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
    push_err(errors, self.owner, kind, message);
  }

  pub(super) fn type_err(&self, errors: &mut Vec<CoreLintError>, message: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::TypeMismatch, message);
  }

  pub(super) fn arity_err(&self, errors: &mut Vec<CoreLintError>, message: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::ArityMismatch, message);
  }

  pub(super) fn dyn_err(&self, errors: &mut Vec<CoreLintError>, message: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::DynamicLeakage, message);
  }

  pub(super) fn struct_err(&self, errors: &mut Vec<CoreLintError>, message: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::InvalidStructOp, message);
  }

  pub(super) fn enum_err(&self, errors: &mut Vec<CoreLintError>, message: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::InvalidEnumOp, message);
  }

  pub(super) fn trait_err(&self, errors: &mut Vec<CoreLintError>, message: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::InvalidTraitOp, message);
  }

  pub(super) fn match_err(&self, errors: &mut Vec<CoreLintError>, message: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::InvalidMatch, message);
  }

  pub(super) fn any_err(&self, errors: &mut Vec<CoreLintError>, message: impl Into<String>) {
    self.err(errors, CoreLintErrorKind::InvalidAnyOp, message);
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
    actual: &CalcitTypeAnnotation,
    expected: &CalcitTypeAnnotation,
    msg: impl FnOnce() -> String,
  ) -> bool {
    if !self.env.is_subtype(actual, expected, self.ns) {
      self.type_err(errors, msg());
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

pub(super) type LocalScope = HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>;

pub(super) fn push_err(errors: &mut Vec<CoreLintError>, owner: &str, kind: CoreLintErrorKind, message: impl Into<String>) {
  errors.push(CoreLintError {
    owner: owner.to_owned(),
    kind,
    message: message.into(),
    location: None,
    location_inherited: false,
  });
}

fn verify_impl_method_against_trait(
  mctx: &FnVerifyCtx<'_, '_>,
  impl_name: &cirru_edn::EdnTag,
  origin_trait: &Arc<CalcitTrait>,
  method_tag: &cirru_edn::EdnTag,
  synth_ty: Option<&Arc<CalcitTypeAnnotation>>,
  errors: &mut Vec<CoreLintError>,
) {
  let (env, ns) = (mctx.env, mctx.ns);
  let Some(trait_method_ty) = lookup_trait_method_type(origin_trait, method_tag.ref_str()) else {
    mctx.trait_err(
      errors,
      format!(
        "impl `{impl_name}` defines method `{method_tag}` which does not exist on trait `{}`",
        origin_trait.name
      ),
    );
    return;
  };
  if env.unfold_type_alias(&trait_method_ty, ns).is_any_fn_family() {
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
  let (Some(synth_fn), Some(trait_fn)) = (
    synth_ty.and_then(|t| env.resolve_to_fn(t, ns)),
    env.resolve_to_fn(&trait_method_ty, ns),
  ) else {
    return;
  };
  if synth_fn.arg_types.len() != trait_fn.arg_types.len() || synth_fn.rest_type.is_some() != trait_fn.rest_type.is_some() {
    mctx.arity_err(
      errors,
      format!(
        "impl method `{method_tag}` arity {} does not match trait `{}` method arity {}",
        synth_fn.arg_types.len(),
        origin_trait.name,
        trait_fn.arg_types.len()
      ),
    );
    return;
  }
  let Some(recv_ty) = synth_fn.arg_types.first() else {
    return;
  };
  let mut expected_trait_fn = if matches!(
    recv_ty.as_ref(),
    CalcitTypeAnnotation::TypeVar(v) if synth_fn.generics.iter().any(|g| canonical_type_var_name(g) == canonical_type_var_name(v))
  ) {
    trait_fn.as_ref().clone()
  } else {
    specialize_trait_method_sig(&trait_fn, recv_ty)
  };
  if synth_fn.generics.is_empty() && !expected_trait_fn.generics.is_empty() {
    let mut recv_vars = HashSet::new();
    collect_free_type_var_names(recv_ty, &mut recv_vars);
    if !recv_vars.is_empty() {
      Arc::make_mut(&mut expected_trait_fn.generics).retain(|g| !recv_vars.contains(canonical_type_var_name(g)));
    }
  }
  let synth_fn_ty = if synth_fn.generics.is_empty() && !expected_trait_fn.generics.is_empty() {
    let mut quantified = synth_fn.as_ref().clone();
    quantified.generics = expected_trait_fn.generics.clone();
    quantified.where_bounds = expected_trait_fn.where_bounds.clone();
    CalcitTypeAnnotation::Fn(Arc::new(quantified))
  } else {
    CalcitTypeAnnotation::Fn(synth_fn.clone())
  };
  let expected_fn_ty = CalcitTypeAnnotation::Fn(Arc::new(expected_trait_fn.clone()));
  if env.is_subtype(&synth_fn_ty, &expected_fn_ty, ns) {
    return;
  }
  let mut reported = false;
  if synth_fn.generics.is_empty() && expected_trait_fn.generics.is_empty() {
    for (idx, (a, e)) in synth_fn.arg_types.iter().zip(expected_trait_fn.arg_types.iter()).enumerate() {
      if !env.types_equivalent(a, e, ns) {
        mctx.type_err(
          errors,
          format!(
            "impl method `{method_tag}` param #{idx} has type `{}`, expected `{}`",
            a.to_brief_string(),
            e.to_brief_string()
          ),
        );
        reported = true;
      }
    }
    if !env.is_subtype(&synth_fn.return_type, &expected_trait_fn.return_type, ns) {
      mctx.type_err(
        errors,
        format!(
          "impl method `{method_tag}` return type `{}` does not match trait return type `{}`",
          synth_fn.return_type.to_brief_string(),
          expected_trait_fn.return_type.to_brief_string()
        ),
      );
      reported = true;
    }
  }
  if !reported {
    mctx.type_err(
      errors,
      format!(
        "impl method `{method_tag}` signature `{}` does not match trait signature `{}`",
        synth_fn_ty.to_brief_string(),
        expected_fn_ty.to_brief_string()
      ),
    );
  }
}

#[allow(clippy::too_many_arguments)]
fn verify_fn_schema_and_cases(
  ctx: &FnVerifyCtx<'_, '_>,
  func: &TypedFn,
  schema_fn: &crate::calcit::CalcitFnTypeAnnotation,
  type_var_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  allow_decode_dyn: bool,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) {
  let (env, ns) = (ctx.env, ctx.ns);
  let check_arity = |sig: &crate::calcit::CalcitFnTypeAnnotation, target_desc: &str, errors: &mut Vec<CoreLintError>| -> bool {
    if func.params.len() != sig.arg_types.len() || func.rest_param.is_some() != sig.rest_type.is_some() {
      ctx.arity_err(
        errors,
        format!(
          "function parameter count ({}, rest={}) disagrees with {target_desc} ({}, rest={})",
          func.params.len(),
          func.rest_param.is_some(),
          sig.arg_types.len(),
          sig.rest_type.is_some()
        ),
      );
      return false;
    }
    true
  };

  if schema_fn.cases.is_empty() {
    if !check_arity(schema_fn, "declared schema", errors) {
      return;
    }
    for (idx, (param, schema_arg)) in func.params.iter().zip(schema_fn.arg_types.iter()).enumerate() {
      if !contains_dynamic_type(&param.ty) && !contains_dynamic_type(schema_arg) && !env.types_equivalent(&param.ty, schema_arg, ns) {
        ctx.type_err(
          errors,
          format!(
            "parameter `{}` (#{idx}) has type `{}`, disagreeing with schema parameter `{}`",
            param.sym,
            param.ty.to_brief_string(),
            schema_arg.to_brief_string()
          ),
        );
      }
    }
    if let (Some(rp), Some(schema_rest)) = (&func.rest_param, &schema_fn.rest_type) {
      let expected_rest_list = CalcitTypeAnnotation::List(schema_rest.clone());
      if !contains_dynamic_type(&rp.ty)
        && !contains_dynamic_type(schema_rest)
        && !env.types_equivalent(&rp.ty, &expected_rest_list, ns)
        && !env.types_equivalent(&rp.ty, schema_rest, ns)
      {
        ctx.type_err(
          errors,
          format!(
            "rest parameter `{}` has type `{}`, expected `List<{}>`",
            rp.sym,
            rp.ty.to_brief_string(),
            schema_rest.to_brief_string()
          ),
        );
      }
    }
    if !contains_dynamic_type(&func.return_ty)
      && !contains_dynamic_type(&schema_fn.return_type)
      && !env.types_equivalent(&func.return_ty, &schema_fn.return_type, ns)
    {
      ctx.type_err(
        errors,
        format!(
          "function return_ty `{}` disagrees with schema return type `{}`",
          func.return_ty.to_brief_string(),
          schema_fn.return_type.to_brief_string()
        ),
      );
    }
    return;
  }

  for (case_idx, case_sig) in schema_fn.cases.iter().enumerate() {
    if !check_arity(case_sig, &format!("declared `:cases` #{case_idx}"), errors) {
      continue;
    }
    for (idx, (param, case_arg)) in func.params.iter().zip(case_sig.arg_types.iter()).enumerate() {
      if !contains_dynamic_type(&param.ty) && !contains_dynamic_type(case_arg) {
        ctx.check_subtype(errors, case_arg, &param.ty, || {
          format!(
            "parameter `{}` (#{idx}) has type `{}`, which cannot accept `:cases` #{case_idx} argument `{}`",
            param.sym,
            param.ty.to_brief_string(),
            case_arg.to_brief_string()
          )
        });
      }
    }
    if !contains_dynamic_type(&func.return_ty) && !contains_dynamic_type(&case_sig.return_type) {
      ctx.check_subtype(errors, &func.return_ty, &case_sig.return_type, || {
        format!(
          "function return_ty `{}` disagrees with `:cases` #{case_idx} return type `{}`",
          func.return_ty.to_brief_string(),
          case_sig.return_type.to_brief_string()
        )
      });
    }
    if matches!(func.export_kind, TypedExportKind::WasmImport { .. } | TypedExportKind::JsFfi { .. }) {
      continue;
    }
    let mut case_bounds = type_var_bounds.clone();
    insert_where_bounds(&mut case_bounds, &case_sig.where_bounds);
    let mut case_scope = LocalScope::new();
    for (param, case_arg) in func.params.iter().zip(case_sig.arg_types.iter()) {
      set_narrowed_local(&mut case_scope, &param.sym, param.idx, case_arg.clone());
    }
    if let (Some(rp), Some(case_rest)) = (&func.rest_param, &case_sig.rest_type) {
      set_narrowed_local(
        &mut case_scope,
        &rp.sym,
        rp.idx,
        Arc::new(CalcitTypeAnnotation::List(case_rest.clone())),
      );
    }
    let case_ctx = FnVerifyCtx {
      env,
      ns,
      owner: ctx.owner,
      recur_target: Some(func),
      type_var_bounds: case_bounds,
      js_target_mode: ctx.js_target_mode,
      allow_decode_dyn,
    };
    let mut case_errors = Vec::new();
    let mut case_ret = Some(Arc::new(CalcitTypeAnnotation::Unit));
    for expr in &func.body {
      case_ret = verify_expr_in_case(&case_ctx, expr, &case_scope, report, &mut case_errors);
    }
    if let Some(actual_case_ret) = case_ret
      && !contains_dynamic_type(&actual_case_ret)
      && !contains_dynamic_type(&case_sig.return_type)
    {
      ctx.check_subtype(errors, &actual_case_ret, &case_sig.return_type, || {
        format!(
          "`:cases` #{case_idx} body synthesizes `{}`, expected `{}`",
          actual_case_ret.to_brief_string(),
          case_sig.return_type.to_brief_string()
        )
      });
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
    TypedDefKind::StructDef(struct_def) => {
      for (field_tag, field_ty) in struct_def.fields.iter().zip(struct_def.field_types.iter()) {
        // On the JS target an untyped field is open storage, as in the JS target audit; reading it
        // still synthesizes `Dynamic` and is rejected at the use site.
        let open_js_field = js_target_mode && matches!(field_ty.as_ref(), CalcitTypeAnnotation::Dynamic);
        if contains_dynamic_type(field_ty) && !open_js_field {
          ctx.dyn_err(
            errors,
            format!(
              "struct `{}` field `{field_tag}` has unsealed dynamic type `{}`",
              struct_def.name,
              field_ty.to_brief_string()
            ),
          );
        }
      }
    }

    TypedDefKind::EnumDef(enum_def) => {
      for variant in enum_def.variants() {
        for (idx, payload_ty) in variant.payload_types().iter().enumerate() {
          if contains_dynamic_type(payload_ty) {
            ctx.dyn_err(
              errors,
              format!(
                "enum `{}` variant `{}` payload #{idx} has unsealed dynamic type `{}`",
                enum_def.name(),
                variant.tag,
                payload_ty.to_brief_string()
              ),
            );
          }
        }
      }
    }

    TypedDefKind::TraitDef(trait_def) => {
      for (method_tag, method_ty) in trait_def.methods.iter().zip(trait_def.method_types.iter()) {
        // JS external-object host traits may accept open host values as method parameters,
        // matching the JS target audit, as long as the method result stays closed.
        let open_host_params_ok = js_target_mode
          && def.effects.js_ffi
          && method_ty
            .resolve_to_fn()
            .is_some_and(|sig| !contains_dynamic_type(&sig.return_type));
        if contains_dynamic_type(method_ty) && !open_host_params_ok {
          ctx.dyn_err(
            errors,
            format!(
              "trait `{}` method `{method_tag}` has unsealed dynamic signature `{}`",
              trait_def.name,
              method_ty.to_brief_string()
            ),
          );
        }
      }
    }

    TypedDefKind::ImplDef(impl_def) => {
      for (method_tag, method_expr) in &impl_def.methods {
        let method_owner = format!("{owner}.{}", method_tag.ref_str());
        let mut type_var_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
        if let Some(origin_trait) = &impl_def.origin
          && let Some(trait_method_ty) = lookup_trait_method_type(origin_trait, method_tag.ref_str())
          && let Some(trait_fn) = env.resolve_to_fn(&trait_method_ty, ns)
        {
          for wb in trait_fn.where_bounds.iter() {
            type_var_bounds
              .entry(Arc::from(canonical_type_var_name(&wb.name)))
              .or_default()
              .extend(wb.traits.iter().cloned());
          }
        }
        let mctx = FnVerifyCtx {
          env,
          ns,
          owner: &method_owner,
          recur_target: None,
          type_var_bounds,
          js_target_mode,
          allow_decode_dyn: false,
        };
        let synth_ty = verify_expr(&mctx, method_expr, &LocalScope::new(), report, errors);

        if let Some(origin_trait) = &impl_def.origin {
          verify_impl_method_against_trait(&mctx, &impl_def.name, origin_trait, method_tag, synth_ty.as_ref(), errors);
        }
      }
    }

    TypedDefKind::GlobalRef { init, value_ty } => {
      if contains_dynamic_type(&def.schema) {
        ctx.dyn_err(
          errors,
          format!("global ref schema `{}` contains `Dynamic`", def.schema.to_brief_string()),
        );
      }
      if contains_dynamic_type(value_ty) {
        ctx.dyn_err(
          errors,
          format!("global ref value_ty `{}` contains `Dynamic`", value_ty.to_brief_string()),
        );
      }
      if let CalcitTypeAnnotation::Ref(schema_inner, _) = env.unfold_type_alias(&def.schema, ns).as_ref()
        && !contains_dynamic_type(schema_inner)
        && !contains_dynamic_type(value_ty)
        && !env.types_equivalent(value_ty, schema_inner, ns)
      {
        ctx.type_err(
          errors,
          format!(
            "global ref `value_ty` `{}` disagrees with `Ref` schema inner type `{}`",
            value_ty.to_brief_string(),
            schema_inner.to_brief_string()
          ),
        );
      }
      if let Some(init_ty) = verify_expr(&ctx, init, &LocalScope::new(), report, errors)
        && !contains_dynamic_type(value_ty)
      {
        ctx.check_subtype(errors, &init_ty, value_ty, || {
          format!(
            "global ref initializer synthesizes `{}`, which is not assignable to `{}`",
            init_ty.to_brief_string(),
            value_ty.to_brief_string()
          )
        });
      }
    }

    TypedDefKind::Const(expr) => {
      let synth_ty = verify_expr(&ctx, expr, &LocalScope::new(), report, errors);
      if !matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
        if contains_dynamic_type(&def.schema) {
          ctx.dyn_err(
            errors,
            format!("const schema `{}` contains `Dynamic`", def.schema.to_brief_string()),
          );
        } else if let Some(actual_ty) = synth_ty {
          let fresh_ref_ok = matches!(&expr.kind, TypedExprKind::CallProc { proc: CalcitProc::Ref, .. })
            && matches!(
              (
                env.unfold_type_alias(&actual_ty, ns).as_ref(),
                env.unfold_type_alias(&def.schema, ns).as_ref()
              ),
              (CalcitTypeAnnotation::Ref(a, _), CalcitTypeAnnotation::Ref(b, _)) if env.is_subtype(a, b, ns)
            );
          if !fresh_ref_ok {
            ctx.check_subtype(errors, &actual_ty, &def.schema, || {
              format!(
                "const body synthesizes `{}`, expected declared schema `{}`",
                actual_ty.to_brief_string(),
                def.schema.to_brief_string()
              )
            });
          }
        }
      }
    }

    TypedDefKind::Function(func) => {
      let allow_closed_cases = js_target_mode && fn_has_verified_closed_cases(env, ns, &def.schema);
      let allow_decode_dyn = js_target_mode && (fn_has_static_decode_boundary(env, ns, &def.schema, func) || allow_closed_cases);
      let mut type_var_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
      if !allow_decode_dyn && contains_dynamic_type(&def.schema) {
        ctx.dyn_err(
          errors,
          format!("function schema `{}` contains unsealed `Dynamic`", def.schema.to_brief_string()),
        );
      } else if let Some(schema_fn) = env.resolve_to_fn(&def.schema, ns) {
        insert_where_bounds(&mut type_var_bounds, &schema_fn.where_bounds);
        verify_fn_schema_and_cases(&ctx, func, &schema_fn, &type_var_bounds, allow_decode_dyn, report, errors);
      }

      let _ = verify_typed_fn(
        env,
        ns,
        owner,
        func,
        &LocalScope::new(),
        type_var_bounds,
        js_target_mode,
        allow_decode_dyn,
        allow_closed_cases,
        report,
        errors,
      );
    }
  }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn verify_typed_fn(
  env: &CoreLintEnv<'_>,
  ns: &str,
  owner: &str,
  func: &TypedFn,
  outer_scope: &LocalScope,
  type_var_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  js_target_mode: bool,
  allow_decode_dyn: bool,
  allow_dyn_return: bool,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  report.functions_checked += 1;
  let ctx = FnVerifyCtx {
    env,
    ns,
    owner,
    recur_target: Some(func),
    type_var_bounds,
    js_target_mode,
    allow_decode_dyn,
  };
  let mut scope = outer_scope.clone();
  let mut seen_params = HashSet::new();

  for param in func.params.iter().chain(func.rest_param.iter()) {
    if !allow_decode_dyn && contains_dynamic_type(&param.ty) {
      ctx.dyn_err(
        errors,
        format!(
          "parameter `{}` has unsealed dynamic type `{}`",
          param.sym,
          param.ty.to_brief_string()
        ),
      );
    }
    if !seen_params.insert((param.sym.clone(), param.idx)) {
      ctx.type_err(errors, format!("duplicate parameter binding `{}` (idx {})", param.sym, param.idx));
    }
    bind_fresh_local(&mut scope, &param.sym, param.idx, param.ty.clone());
  }

  if !allow_dyn_return && contains_dynamic_type(&func.return_ty) {
    ctx.dyn_err(
      errors,
      format!(
        "function return type `{}` contains unsealed `Dynamic`",
        func.return_ty.to_brief_string()
      ),
    );
  }

  if matches!(func.export_kind, TypedExportKind::WasmImport { .. }) {
    return None;
  }

  if matches!(func.export_kind, TypedExportKind::JsFfi { .. }) {
    if !js_target_mode {
      ctx.err(
        errors,
        CoreLintErrorKind::JsHostBoundary,
        "`:ffi :js` function definition belongs to `:js-ffi` and is rejected in portable Static Core",
      );
    }
    return None;
  }

  let body_synth = verify_seq(&ctx, &func.body, &scope, report, errors);

  if let Some(actual_ret) = &body_synth
    && !contains_dynamic_type(&func.return_ty)
  {
    ctx.check_subtype(errors, actual_ret, &func.return_ty, || {
      format!(
        "function body synthesizes `{}`, which is not assignable to declared return type `{}`",
        actual_ret.to_brief_string(),
        func.return_ty.to_brief_string()
      )
    });
  }
  body_synth
}
