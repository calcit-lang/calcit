//! Top-level definition and function verification entry points.

use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::sync::{Arc, LazyLock};

use crate::calcit::{CalcitFnTypeAnnotation, CalcitGenericBound, CalcitProc, CalcitTrait, CalcitTypeAnnotation as Ty};
use crate::typed_ir::{TypedDef, TypedDefKind, TypedExportKind, TypedExprKind, TypedFn};

use super::env::CoreLintEnv;
use super::narrowing::{bind_fresh_local, set_narrowed_local};
use super::subtype::{contains_dynamic_type, fn_has_static_decode_boundary, fn_has_verified_closed_cases, specialize_trait_method_sig};
use super::{CoreLintError, CoreLintErrorKind as ErrKind, CoreLintReport};

pub(super) type LocalScope = HashMap<(Arc<str>, u16), Arc<Ty>>;
pub(super) type TypeVarBounds = HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>;

static EMPTY_BOUNDS: LazyLock<TypeVarBounds> = LazyLock::new(HashMap::new);

#[derive(Clone, Copy)]
pub(super) struct LintCtx<'a, 'b> {
  pub(super) env: &'b CoreLintEnv<'a>,
  pub(super) ns: &'b str,
  pub(super) owner: &'b str,
  pub(super) recur_target: Option<&'b TypedFn>,
  pub(super) type_var_bounds: &'b TypeVarBounds,
  pub(super) js_target_mode: bool,
  pub(super) allow_decode_dyn: bool,
}

impl<'a, 'b> LintCtx<'a, 'b> {
  pub(super) fn new_root(env: &'b CoreLintEnv<'a>, ns: &'b str, owner: &'b str, js_target_mode: bool) -> Self {
    Self {
      env,
      ns,
      owner,
      recur_target: None,
      type_var_bounds: &EMPTY_BOUNDS,
      js_target_mode,
      allow_decode_dyn: false,
    }
  }
}

pub(super) struct Linter<'a, 'b> {
  pub(super) ctx: LintCtx<'a, 'b>,
  pub(super) report: &'b mut CoreLintReport,
  pub(super) errors: &'b mut Vec<CoreLintError>,
}

impl<'a, 'b> Deref for Linter<'a, 'b> {
  type Target = LintCtx<'a, 'b>;
  fn deref(&self) -> &Self::Target {
    &self.ctx
  }
}

impl<'a, 'b> Linter<'a, 'b> {
  pub(super) fn with_ctx<'c>(&'c mut self, ctx: LintCtx<'a, 'c>) -> Linter<'a, 'c> {
    Linter {
      ctx,
      report: self.report,
      errors: self.errors,
    }
  }
  pub(super) fn with_errors<'c>(&'c mut self, errors: &'c mut Vec<CoreLintError>) -> Linter<'a, 'c> {
    Linter {
      ctx: self.ctx,
      report: self.report,
      errors,
    }
  }
  pub(super) fn err(&mut self, kind: ErrKind, message: impl Into<String>) {
    self.errors.push(CoreLintError {
      owner: self.owner.to_owned(),
      kind,
      message: message.into(),
      location: None,
      location_inherited: false,
    });
  }
  pub(super) fn fail<T>(&mut self, kind: ErrKind, msg: impl Into<String>) -> Option<T> {
    self.err(kind, msg);
    None
  }
  pub(super) fn fail_type<T>(&mut self, msg: impl Into<String>) -> Option<T> {
    self.fail(ErrKind::TypeMismatch, msg)
  }
  pub(super) fn fail_arity<T>(&mut self, msg: impl Into<String>) -> Option<T> {
    self.fail(ErrKind::ArityMismatch, msg)
  }
  pub(super) fn type_err(&mut self, msg: impl Into<String>) {
    self.err(ErrKind::TypeMismatch, msg);
  }
  pub(super) fn arity_err(&mut self, msg: impl Into<String>) {
    self.err(ErrKind::ArityMismatch, msg);
  }
  pub(super) fn dyn_err(&mut self, msg: impl Into<String>) {
    self.err(ErrKind::DynamicLeakage, msg);
  }
  pub(super) fn trait_err(&mut self, msg: impl Into<String>) {
    self.err(ErrKind::InvalidTraitOp, msg);
  }
  pub(super) fn match_err(&mut self, msg: impl Into<String>) {
    self.err(ErrKind::InvalidMatch, msg);
  }
  pub(super) fn expect_type(&mut self, desc: &str, got: &Ty, expected: &str) {
    self.expect_err(ErrKind::TypeMismatch, desc, got, expected);
  }
  pub(super) fn expect_err(&mut self, kind: ErrKind, desc: &str, got: &Ty, expected: &str) {
    self.err(kind, format!("{desc} expects {expected}, got `{}`", got.to_brief_string()));
  }
  pub(super) fn fail_expect<T>(&mut self, kind: ErrKind, desc: &str, got: &Ty, expected: &str) -> Option<T> {
    self.expect_err(kind, desc, got, expected);
    None
  }
  pub(super) fn fail_expect_type<T>(&mut self, desc: &str, got: &Ty, expected: &str) -> Option<T> {
    self.fail_expect(ErrKind::TypeMismatch, desc, got, expected)
  }
  pub(super) fn expect_ty(&mut self, kind: ErrKind, desc: &str, got: &Ty, expected: &Ty) {
    self.expect_err(kind, desc, got, &format!("`{}`", expected.to_brief_string()));
  }
  pub(super) fn check_arity(&mut self, label: &str, actual: usize, min: usize, max: Option<usize>) -> bool {
    if actual < min || max.is_some_and(|m| actual > m) {
      let max_s = max.map_or_else(|| "*".to_owned(), |m| m.to_string());
      self.arity_err(format!("{label} expects {min}..{max_s} argument(s), got {actual}"));
      return false;
    }
    true
  }
  pub(super) fn check_subtype(&mut self, actual: &Ty, expected: &Ty, msg: impl FnOnce() -> String) -> bool {
    if !self.env.is_subtype(actual, expected, self.ns) {
      self.type_err(msg());
      return false;
    }
    true
  }
  pub(super) fn check_subtype_desc(&mut self, actual: &Ty, expected: &Ty, desc: &str) -> bool {
    self.check_subtype(actual, expected, || {
      let (ab, eb) = (actual.to_brief_string(), expected.to_brief_string());
      format!("{desc} synthesizes `{ab}`, expected `{eb}`")
    })
  }
  pub(super) fn check_no_dynamic(&mut self, ty: &Ty, allow_decode: bool, desc: &str) -> bool {
    if !allow_decode && contains_dynamic_type(ty) {
      self.dyn_err(format!("{desc} has unsealed dynamic type `{}`", ty.to_brief_string()));
      return false;
    }
    true
  }

  fn verify_impl_method_against_trait(
    &mut self,
    impl_name: &cirru_edn::EdnTag,
    origin: &Arc<CalcitTrait>,
    mtag: &cirru_edn::EdnTag,
    synth_ty: Option<&Arc<Ty>>,
  ) {
    let (env, ns, oname) = (self.env, self.ns, &origin.name);
    let Some(tm_ty) = origin.lookup_method_type(mtag.ref_str()) else {
      self.trait_err(format!(
        "impl `{impl_name}` defines method `{mtag}` which does not exist on trait `{oname}`"
      ));
      return;
    };
    if env.unfold_type_alias(&tm_ty, ns).is_any_fn_family() {
      if synth_ty.and_then(|t| env.resolve_to_fn(t, ns)).is_none() {
        self.type_err(format!(
          "impl method `{mtag}` must synthesize a callable function for trait `{oname}`"
        ));
      }
      return;
    }
    let (Some(sfn), Some(tfn)) = (synth_ty.and_then(|t| env.resolve_to_fn(t, ns)), env.resolve_to_fn(&tm_ty, ns)) else {
      return;
    };
    if sfn.arg_types.len() != tfn.arg_types.len() || sfn.rest_type.is_some() != tfn.rest_type.is_some() {
      let (sa, ta) = (sfn.arg_types.len(), tfn.arg_types.len());
      self.arity_err(format!(
        "impl method `{mtag}` arity {sa} does not match trait `{oname}` method arity {ta}"
      ));
      return;
    }
    let Some(recv_ty) = sfn.arg_types.first() else { return };
    let recv_gen = matches!(recv_ty.as_ref(), Ty::TypeVar(v) if sfn.generics.iter().any(|g| Ty::canonical_type_var_name(g) == Ty::canonical_type_var_name(v)));
    let mut exp_tfn = if recv_gen {
      tfn.as_ref().clone()
    } else {
      specialize_trait_method_sig(&tfn, recv_ty)
    };
    let synth_fn_ty = if sfn.generics.is_empty() && !exp_tfn.generics.is_empty() {
      let mut recv_vars = HashSet::new();
      recv_ty.walk_components(&mut |n| {
        if let Ty::TypeVar(v) = n {
          recv_vars.insert(Ty::canonical_type_var_name(v).to_owned());
        }
        true
      });
      if !recv_vars.is_empty() {
        Arc::make_mut(&mut exp_tfn.generics).retain(|g| !recv_vars.contains(Ty::canonical_type_var_name(g)));
      }
      if !exp_tfn.generics.is_empty() {
        let mut q = sfn.as_ref().clone();
        q.generics = exp_tfn.generics.clone();
        q.where_bounds = exp_tfn.where_bounds.clone();
        Ty::Fn(Arc::new(q))
      } else {
        Ty::Fn(sfn.clone())
      }
    } else {
      Ty::Fn(sfn.clone())
    };
    let exp_fn_ty = Ty::Fn(Arc::new(exp_tfn));
    self.check_subtype(&synth_fn_ty, &exp_fn_ty, || {
      let (sb, eb) = (synth_fn_ty.to_brief_string(), exp_fn_ty.to_brief_string());
      format!("impl method `{mtag}` signature `{sb}` does not match trait signature `{eb}`")
    });
  }

  fn check_fn_sig_against(&mut self, func: &TypedFn, sig: &CalcitFnTypeAnnotation, desc: &str, exact: bool) -> bool {
    let (env, ns) = (self.env, self.ns);
    let (fp, fr, sp, sr) = (
      func.params.len(),
      func.rest_param.is_some(),
      sig.arg_types.len(),
      sig.rest_type.is_some(),
    );
    if fp != sp || fr != sr {
      self.arity_err(format!(
        "function parameter count ({fp}, rest={fr}) disagrees with {desc} ({sp}, rest={sr})"
      ));
      return false;
    }
    let ok_rel = |a: &Ty, b: &Ty| {
      if exact {
        env.types_equivalent(a, b, ns)
      } else {
        env.is_subtype(a, b, ns)
      }
    };
    for (idx, (p, s_arg)) in func.params.iter().zip(&sig.arg_types).enumerate() {
      if !contains_dynamic_type(&p.ty) && !contains_dynamic_type(s_arg) && !ok_rel(s_arg, &p.ty) {
        self.expect_ty(
          ErrKind::TypeMismatch,
          &format!("parameter `{}` (#{idx}) for {desc}", p.sym),
          &p.ty,
          s_arg,
        );
      }
    }
    if exact
      && let (Some(rp), Some(sr)) = (&func.rest_param, &sig.rest_type)
      && !contains_dynamic_type(&rp.ty)
      && !contains_dynamic_type(sr)
      && !env.types_equivalent(&rp.ty, &Ty::List(sr.clone()), ns)
      && !env.types_equivalent(&rp.ty, sr, ns)
    {
      let exp = format!("`List<{}>`", sr.to_brief_string());
      self.expect_err(ErrKind::TypeMismatch, &format!("rest parameter `{}`", rp.sym), &rp.ty, &exp);
    }
    if !contains_dynamic_type(&func.return_ty) && !contains_dynamic_type(&sig.return_type) && !ok_rel(&func.return_ty, &sig.return_type)
    {
      self.expect_ty(
        ErrKind::TypeMismatch,
        &format!("function return_ty for {desc}"),
        &func.return_ty,
        &sig.return_type,
      );
    }
    true
  }

  fn verify_fn_schema_and_cases(
    &mut self,
    func: &TypedFn,
    schema_fn: &CalcitFnTypeAnnotation,
    type_var_bounds: &TypeVarBounds,
    allow_decode_dyn: bool,
  ) {
    if schema_fn.cases.is_empty() {
      self.check_fn_sig_against(func, schema_fn, "declared schema", true);
      return;
    }
    for (case_idx, case_sig) in schema_fn.cases.iter().enumerate() {
      if !self.check_fn_sig_against(func, case_sig, &format!("declared `:cases` #{case_idx}"), false)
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
      let mut case_errors = Vec::new();
      let case_ctx = LintCtx {
        recur_target: Some(func),
        type_var_bounds: &case_bounds,
        allow_decode_dyn,
        ..self.ctx
      };
      let mut sub = Linter {
        ctx: case_ctx,
        report: self.report,
        errors: &mut case_errors,
      };
      let mut case_ret = Some(Arc::new(Ty::Unit));
      for e in &func.body {
        case_ret = sub.verify_expr_in_case(e, &case_scope);
      }
      if let Some(actual_ret) = case_ret
        && !contains_dynamic_type(&actual_ret)
        && !contains_dynamic_type(&case_sig.return_type)
      {
        self.check_subtype_desc(&actual_ret, &case_sig.return_type, &format!("`:cases` #{case_idx} body"));
      }
      self.errors.extend(case_errors);
    }
  }

  pub(super) fn verify_def(&mut self, def: &TypedDef) {
    let (env, ns, owner, js_mode) = (self.env, self.ns, self.owner, self.js_target_mode);
    match &def.kind {
      TypedDefKind::StructDef(sd) => {
        for (tag, ft) in sd.fields.iter().zip(sd.field_types.iter()) {
          let allow = js_mode && matches!(ft.as_ref(), Ty::Dynamic);
          self.check_no_dynamic(ft, allow, &format!("struct `{}` field `{tag}`", sd.name));
        }
      }
      TypedDefKind::EnumDef(ed) => {
        for v in ed.variants() {
          for (idx, pt) in v.payload_types().iter().enumerate() {
            self.check_no_dynamic(pt, false, &format!("enum `{}` variant `{}` payload #{idx}", ed.name(), v.tag));
          }
        }
      }
      TypedDefKind::TraitDef(td) => {
        for (tag, m_ty) in td.methods.iter().zip(td.method_types.iter()) {
          let open = js_mode && def.effects.js_ffi && m_ty.resolve_to_fn().is_some_and(|s| !contains_dynamic_type(&s.return_type));
          self.check_no_dynamic(m_ty, open, &format!("trait `{}` method `{tag}`", td.name));
        }
      }
      TypedDefKind::ImplDef(impl_def) => {
        for (mtag, mexpr) in &impl_def.methods {
          let m_owner = format!("{owner}.{}", mtag.ref_str());
          let mut bounds = TypeVarBounds::new();
          if let Some(origin) = &impl_def.origin
            && let Some(m_ty) = origin.lookup_method_type(mtag.ref_str())
            && let Some(tf) = env.resolve_to_fn(&m_ty, ns)
          {
            insert_where_bounds(&mut bounds, &tf.where_bounds);
          }
          let mut sub = self.with_ctx(LintCtx {
            owner: &m_owner,
            type_var_bounds: &bounds,
            ..self.ctx
          });
          let synth_ty = sub.verify_expr(mexpr, &LocalScope::new());
          if let Some(origin) = &impl_def.origin {
            sub.verify_impl_method_against_trait(&impl_def.name, origin, mtag, synth_ty.as_ref());
          }
        }
      }
      TypedDefKind::GlobalRef { init, value_ty } => {
        self.check_no_dynamic(&def.schema, false, "global ref schema");
        self.check_no_dynamic(value_ty, false, "global ref value_ty");
        if let Ty::Ref(inner, _) = env.unfold_type_alias(&def.schema, ns).as_ref()
          && !contains_dynamic_type(inner)
          && !contains_dynamic_type(value_ty)
          && !env.types_equivalent(value_ty, inner, ns)
        {
          self.expect_ty(ErrKind::TypeMismatch, "global ref `value_ty`", value_ty, inner);
        }
        if let Some(init_ty) = self.verify_expr(init, &LocalScope::new())
          && !contains_dynamic_type(value_ty)
        {
          self.check_subtype_desc(&init_ty, value_ty, "global ref initializer");
        }
      }
      TypedDefKind::Const(expr) => {
        let synth_ty = self.verify_expr(expr, &LocalScope::new());
        if !matches!(def.schema.as_ref(), Ty::Dynamic)
          && self.check_no_dynamic(&def.schema, false, "const schema")
          && let Some(actual_ty) = synth_ty
        {
          let fresh_ref_ok = matches!(&expr.kind, TypedExprKind::CallProc { proc: CalcitProc::Ref, .. })
            && matches!((env.unfold_type_alias(&actual_ty, ns).as_ref(), env.unfold_type_alias(&def.schema, ns).as_ref()), (Ty::Ref(a, _), Ty::Ref(b, _)) if env.is_subtype(a, b, ns));
          if !fresh_ref_ok {
            self.check_subtype_desc(&actual_ty, &def.schema, "const body");
          }
        }
      }
      TypedDefKind::Function(func) => {
        let allow_closed = js_mode && fn_has_verified_closed_cases(env, ns, &def.schema);
        let allow_decode = js_mode && (fn_has_static_decode_boundary(env, ns, &def.schema, func) || allow_closed);
        let mut bounds = TypeVarBounds::new();
        if self.check_no_dynamic(&def.schema, allow_decode, "function schema")
          && let Some(schema_fn) = env.resolve_to_fn(&def.schema, ns)
        {
          insert_where_bounds(&mut bounds, &schema_fn.where_bounds);
          self.verify_fn_schema_and_cases(func, &schema_fn, &bounds, allow_decode);
        }
        let mut sub = self.with_ctx(LintCtx {
          type_var_bounds: &bounds,
          allow_decode_dyn: allow_decode,
          ..self.ctx
        });
        let _ = sub.verify_typed_fn(func, &LocalScope::new(), allow_closed);
      }
    }
  }

  pub(super) fn verify_typed_fn(&mut self, func: &TypedFn, outer_scope: &LocalScope, allow_dyn_return: bool) -> Option<Arc<Ty>> {
    self.report.functions_checked += 1;
    let mut sub = self.with_ctx(LintCtx {
      recur_target: Some(func),
      ..self.ctx
    });
    let (mut scope, mut seen) = (outer_scope.clone(), HashSet::new());
    for p in func.params.iter().chain(&func.rest_param) {
      sub.check_no_dynamic(&p.ty, sub.allow_decode_dyn, &format!("parameter `{}`", p.sym));
      if !seen.insert((p.sym.clone(), p.idx)) {
        sub.type_err(format!("duplicate parameter binding `{}` (idx {})", p.sym, p.idx));
      }
      bind_fresh_local(&mut scope, &p.sym, p.idx, p.ty.clone());
    }
    sub.check_no_dynamic(&func.return_ty, allow_dyn_return, "function return type");
    match func.export_kind {
      TypedExportKind::WasmImport { .. } => return None,
      TypedExportKind::JsFfi { .. } => {
        if !sub.js_target_mode {
          sub.err(
            ErrKind::JsHostBoundary,
            "`:ffi :js` function definition belongs to `:js-ffi` and is rejected in portable Static Core",
          );
        }
        return None;
      }
      TypedExportKind::Normal | TypedExportKind::WasmExport { .. } => {}
    }
    let body_synth = sub.verify_seq(&func.body, &scope);
    if let Some(actual_ret) = &body_synth
      && !contains_dynamic_type(&func.return_ty)
    {
      sub.check_subtype_desc(actual_ret, &func.return_ty, "function body");
    }
    body_synth
  }
}

pub(super) fn insert_where_bounds(bounds: &mut TypeVarBounds, where_bounds: &[CalcitGenericBound]) {
  for bound in where_bounds {
    bounds.insert(Arc::from(Ty::canonical_type_var_name(&bound.name)), bound.traits.to_vec());
  }
}
