//! Static-core and JS-target IR audit, reachability analysis, and target validation.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, Calcit, CalcitTypeAnnotation, DYNAMIC_TYPE};
use crate::program;

use super::ast::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedIrAudit, TypedJsHostOp, TypedModule, TypedProgram,
};

pub(super) fn is_dynamic_expr_type(ty: &CalcitTypeAnnotation) -> bool {
  let mut visited = HashSet::new();
  is_dynamic_expr_type_memo(ty, &mut visited)
}

fn is_dynamic_expr_type_arc(ty: &Arc<CalcitTypeAnnotation>, visited: &mut HashSet<usize>) -> bool {
  if !visited.insert(Arc::as_ptr(ty) as usize) {
    return false;
  }
  is_dynamic_expr_type_memo(ty.as_ref(), visited)
}

fn is_dynamic_expr_type_memo(ty: &CalcitTypeAnnotation, visited: &mut HashSet<usize>) -> bool {
  match ty {
    CalcitTypeAnnotation::Dynamic => true,
    CalcitTypeAnnotation::List(elem)
    | CalcitTypeAnnotation::Set(elem)
    | CalcitTypeAnnotation::Ref(elem, _)
    | CalcitTypeAnnotation::Nullable(elem, _)
    | CalcitTypeAnnotation::Variadic(elem) => is_dynamic_expr_type_arc(elem, visited),
    CalcitTypeAnnotation::Map(k, v) => is_dynamic_expr_type_arc(k, visited) || is_dynamic_expr_type_arc(v, visited),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|t| is_dynamic_expr_type_arc(t, visited)),
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      args.iter().any(|t| is_dynamic_expr_type_arc(t, visited))
    }
    CalcitTypeAnnotation::Fn(sig) => {
      if sig.cases.is_empty() {
        sig.arg_types.iter().any(|t| is_dynamic_expr_type_arc(t, visited))
          || sig.rest_type.as_ref().is_some_and(|t| is_dynamic_expr_type_arc(t, visited))
          || is_dynamic_expr_type_arc(&sig.return_type, visited)
      } else {
        sig.cases.iter().any(|c| {
          c.arg_types.iter().any(|t| is_dynamic_expr_type_arc(t, visited))
            || c.rest_type.as_ref().is_some_and(|t| is_dynamic_expr_type_arc(t, visited))
            || is_dynamic_expr_type_arc(&c.return_type, visited)
        })
      }
    }
    _ => false,
  }
}

fn is_strict_static_core_dynamic(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|t| is_strict_static_core_dynamic(t))
        || sig.rest_type.as_ref().is_some_and(|t| is_strict_static_core_dynamic(t))
        || is_strict_static_core_dynamic(&sig.return_type)
        || sig.cases.iter().any(|c| {
          c.arg_types.iter().any(|t| is_strict_static_core_dynamic(t))
            || c.rest_type.as_ref().is_some_and(|t| is_strict_static_core_dynamic(t))
            || is_strict_static_core_dynamic(&c.return_type)
        })
    }
    _ => is_dynamic_expr_type(ty),
  }
}

/// Audit a [`TypedProgram`] for pure Static Core compliance: rejects any
/// `Dynamic` types, `Opaque` nodes, or `:js-ffi` [`TypedExprKind::JsHostBoundary`]
/// / [`TypedExportKind::JsFfi`] host bindings.
pub fn audit_static_core_ir(program: &TypedProgram) -> TypedIrAudit {
  audit_program_internal(program, false)
}

/// Audit a [`TypedProgram`] for Typed Core JS codegen: strictly rejects `Dynamic`
/// types and `Opaque` nodes everywhere, while allowing [`TypedExprKind::JsHostBoundary`]
/// and [`TypedExportKind::JsFfi`] inside definitions (or entries with `:js-ffi :allow`)
/// that explicitly authorize `:js-ffi`.
pub fn audit_typed_js_target_ir(program: &TypedProgram) -> TypedIrAudit {
  audit_program_internal(program, true)
}

fn fn_has_static_decode_boundary(schema: &CalcitTypeAnnotation, f: &TypedFn) -> bool {
  let has_decode_open = schema
    .resolve_to_fn()
    .is_some_and(|sig| sig.open_reason.0 == Some(crate::calcit::FnOpenReason::Decode));
  has_decode_open && !is_dynamic_expr_type(&f.return_ty)
}

fn fn_has_verified_closed_cases(schema: &CalcitTypeAnnotation) -> bool {
  schema.resolve_to_fn().is_some_and(|sig| {
    !sig.cases.is_empty()
      && sig.cases.iter().all(|c| {
        !c.arg_types.iter().any(|t| is_dynamic_expr_type(t))
          && !c.rest_type.as_ref().is_some_and(|t| is_dynamic_expr_type(t))
          && !is_dynamic_expr_type(&c.return_type)
      })
  })
}

fn summarize_elem_types<'a>(types: impl Iterator<Item = &'a CalcitTypeAnnotation>) -> String {
  let mut uniq = Vec::new();
  for t in types {
    let s = t.to_brief_string();
    if !uniq.contains(&s) {
      uniq.push(s);
    }
    if uniq.len() >= 4 {
      break;
    }
  }
  if uniq.is_empty() { "empty".to_owned() } else { uniq.join(" | ") }
}

fn describe_js_host_op_for_audit(op: &TypedJsHostOp, ty: &CalcitTypeAnnotation) -> String {
  let ty_s = ty.to_brief_string();
  match op {
    TypedJsHostOp::Global { name } => format!("js global `js/{name}`: {ty_s}"),
    TypedJsHostOp::GlobalCall { name, .. } => format!("js call `js/{name}` -> {ty_s}"),
    TypedJsHostOp::Typeof(_) => format!("js typeof -> {ty_s}"),
    TypedJsHostOp::ModuleImport { specifier, alias, .. } => format!("js import `{specifier}` as `{alias}`: {ty_s}"),
    TypedJsHostOp::New { ctor, .. } => format!("js new ({}) -> {ty_s}", ctor.ty.to_brief_string()),
    TypedJsHostOp::ObjectLiteral(pairs) => format!("js object ({} fields) -> {ty_s}", pairs.len()),
    TypedJsHostOp::ArrayLiteral(elems) => format!("js array [{}] -> {ty_s}", summarize_elem_types(elems.iter().map(|e| e.ty.as_ref()))),
    TypedJsHostOp::PropGet { prop, optional, .. } => {
      let op_str = if *optional { ".?-" } else { ".-" };
      format!("js prop `{op_str}{prop}` -> {ty_s}")
    }
    TypedJsHostOp::IndexGet { nullish_coalesce, .. } => {
      let op_str = if *nullish_coalesce { "js-get?" } else { "aget" };
      format!("{op_str} -> {ty_s}")
    }
    TypedJsHostOp::PropSet { prop, .. } => format!("js set `.-{prop}` -> {ty_s}"),
    TypedJsHostOp::IndexSet { .. } => format!("aset -> {ty_s}"),
    TypedJsHostOp::MethodCall { method, optional, .. } => {
      let op_str = if *optional { ".?!" } else { ".!" };
      format!("js method `{op_str}{method}` -> {ty_s}")
    }
    TypedJsHostOp::JsCast { trait_label, .. } => format!("js-cast `{trait_label}` -> {ty_s}"),
    TypedJsHostOp::TryJsCast { trait_label, .. } => format!("try-js-cast `{trait_label}` -> {ty_s}"),
    TypedJsHostOp::JsCastFn { sig_label, is_try, .. } => {
      let op_name = if *is_try { "try-js-cast" } else { "js-cast" };
      format!("{op_name} `{sig_label}` -> {ty_s}")
    }
    TypedJsHostOp::TryJs { is_async, .. } => {
      let kind = if *is_async { "try-js-async" } else { "try-js" };
      format!("{kind} -> {ty_s}")
    }
    TypedJsHostOp::JsStrCheck(_) => format!("js-str:check -> {ty_s}"),
    TypedJsHostOp::UnsafeCoerce(inner) => format!("unsafe-coerce ({}) -> {ty_s}", inner.ty.to_brief_string()),
    TypedJsHostOp::JsStringNew(_) => format!("js-string -> {ty_s}"),
    TypedJsHostOp::JsStrToUpperCase { .. } => format!("js-str:to-upper-case -> {ty_s}"),
    TypedJsHostOp::JsStrToLowerCase { .. } => format!("js-str:to-lower-case -> {ty_s}"),
    TypedJsHostOp::JsStrReplace { .. } => format!("js-str:replace -> {ty_s}"),
    TypedJsHostOp::JsStrReplaceRegex { .. } => format!("js-str:replace-regex -> {ty_s}"),
    TypedJsHostOp::JsStrCharCodeAt { .. } => format!("js-str:char-code-at -> {ty_s}"),
    TypedJsHostOp::JsCallableCheck(_) => format!("js-callable -> {ty_s}"),
    TypedJsHostOp::InstanceOf { .. } => format!("instance? -> {ty_s}"),
    TypedJsHostOp::NullishCheck { negate, .. } => {
      let name = if *negate { "js-present?" } else { "js-nullish?" };
      format!("{name} -> {ty_s}")
    }
    TypedJsHostOp::NullishToOption(_) => format!("js-nullish->option -> {ty_s}"),
    TypedJsHostOp::Await(_) => format!("js-await -> {ty_s}"),
    TypedJsHostOp::ForAwait { .. } => format!("js-for-await -> {ty_s}"),
    TypedJsHostOp::Delete { .. } => format!("js-delete -> {ty_s}"),
    TypedJsHostOp::Exists(_) => format!("exists? -> {ty_s}"),
    TypedJsHostOp::SetVar { .. } => format!("set! -> {ty_s}"),
    TypedJsHostOp::RawCode(_) => format!("raw-code -> {ty_s}"),
    TypedJsHostOp::TimeoutCall { .. } => format!("timeout-call -> {ty_s}"),
    TypedJsHostOp::ToJsData { .. } => format!("to-js-data -> {ty_s}"),
    TypedJsHostOp::ToCalcitData { .. } => format!("to-calcit-data -> {ty_s}"),
    TypedJsHostOp::ToCirruEdn(_) => format!("to-cirru-edn -> {ty_s}"),
    TypedJsHostOp::ExtractCirruEdn { .. } => format!("extract-cirru-edn -> {ty_s}"),
  }
}

fn describe_typed_expr_for_audit(expr: &TypedExpr) -> String {
  let ty_s = expr.ty.to_brief_string();
  match &expr.kind {
    TypedExprKind::Literal(lit) => format!("literal `{lit:?}`: {ty_s}"),
    TypedExprKind::Local { sym, .. } => format!("local `{sym}`: {ty_s}"),
    TypedExprKind::GlobalRef { ns, def, .. } => format!("ref `{ns}/{def}`: {ty_s}"),
    TypedExprKind::Let { binding, init, .. } => {
      format!("let `{}` ({}) -> {ty_s}", binding.sym, init.ty.to_brief_string())
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => format!(
      "if (then: {}, else: {}) -> {ty_s}",
      then_branch.ty.to_brief_string(),
      else_branch.ty.to_brief_string()
    ),
    TypedExprKind::Recur(_) => format!("recur -> {ty_s}"),
    TypedExprKind::CallDirect { callee_ns, callee_def, .. } => format!("call `{callee_ns}/{callee_def}` -> {ty_s}"),
    TypedExprKind::CallProc { proc, .. } => format!("proc `{proc}` -> {ty_s}"),
    TypedExprKind::CallDynamic { callee, .. } => format!("dynamic call ({}) -> {ty_s}", callee.ty.to_brief_string()),
    TypedExprKind::CallMethod { method, receiver, .. } => {
      format!("method `.{method}` on {} -> {ty_s}", receiver.ty.to_brief_string())
    }
    TypedExprKind::TraitCall {
      trait_def,
      method,
      receiver,
      ..
    } => {
      let t_name = trait_def.as_ref().map_or("Trait", |t| t.name.ref_str());
      format!(
        "trait call `{t_name} .{}` on {} -> {ty_s}",
        method.ref_str(),
        receiver.ty.to_brief_string()
      )
    }
    TypedExprKind::StructConstruct { struct_def, .. } => {
      let s_name = struct_def.as_ref().map_or("_", |s| s.name.ref_str());
      format!("struct `{s_name}` -> {ty_s}")
    }
    TypedExprKind::StructFieldGet { field, .. } => format!("field `.:{}` -> {ty_s}", field.ref_str()),
    TypedExprKind::StructFieldUpdate { .. } => format!("struct update -> {ty_s}"),
    TypedExprKind::EnumConstruct { enum_def, variant, .. } => {
      let e_name = enum_def.as_ref().map_or("_", |e| e.name().ref_str());
      format!("enum `{e_name} :{}` -> {ty_s}", variant.ref_str())
    }
    TypedExprKind::Match { scrutinee, .. } => format!("match ({}) -> {ty_s}", scrutinee.ty.to_brief_string()),
    TypedExprKind::ListLiteral { elements, .. } => {
      format!("list [{}] -> {ty_s}", summarize_elem_types(elements.iter().map(|e| e.ty.as_ref())))
    }
    TypedExprKind::TupleLiteral { elements } => {
      format!("tuple [{}] -> {ty_s}", summarize_elem_types(elements.iter().map(|e| e.ty.as_ref())))
    }
    TypedExprKind::TupleNth { index, .. } => format!("tuple.{index} -> {ty_s}"),
    TypedExprKind::MapLiteral { entries, .. } => format!(
      "map ({} entries, values: {}) -> {ty_s}",
      entries.len(),
      summarize_elem_types(entries.iter().map(|(_, v)| v.ty.as_ref()))
    ),
    TypedExprKind::SetLiteral { elements, .. } => {
      format!(
        "set #{{{}}} -> {ty_s}",
        summarize_elem_types(elements.iter().map(|e| e.ty.as_ref()))
      )
    }
    TypedExprKind::TypeValue(_) => format!("type value -> {ty_s}"),
    TypedExprKind::DynBox { trait_def, .. } => format!("dyn:box `{}` -> {ty_s}", trait_def.name.ref_str()),
    TypedExprKind::AnyBox { type_key, .. } => format!("any:box `{type_key}` -> {ty_s}"),
    TypedExprKind::AnyDowncast { target_ty, .. } => format!("any:downcast `{}` -> {ty_s}", target_ty.to_brief_string()),
    TypedExprKind::Lambda(_) => format!("lambda `{ty_s}`"),
    TypedExprKind::ResetRef { .. } => format!("reset! -> {ty_s}"),
    TypedExprKind::Do(_) => format!("do -> {ty_s}"),
    TypedExprKind::JsHostBoundary(op) => describe_js_host_op_for_audit(op, &expr.ty),
    TypedExprKind::Opaque(_) => format!("opaque -> {ty_s}"),
  }
}

fn audit_location_marker(expr: &TypedExpr, nearest_loc: Option<&crate::calcit::NodeLocation>) -> String {
  if let Some(loc) = expr.location.as_deref() {
    let coord = loc.coord_string();
    if !coord.is_empty() {
      return format!(" @{coord}");
    }
  }
  if let Some(loc) = nearest_loc {
    let coord = loc.coord_string();
    if !coord.is_empty() {
      return format!(" ~@{coord}");
    }
  }
  String::new()
}

fn audit_program_internal(program: &TypedProgram, allow_authorized_js_ffi: bool) -> TypedIrAudit {
  let mut audit = TypedIrAudit::default();
  let policy_allows_js_ffi =
    allow_authorized_js_ffi && matches!(program::active_feature_policy("js-ffi"), crate::snapshot::FeaturePolicy::Allow);
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      audit.definitions += 1;
      let owner = format!("{ns}/{name}");
      let js_ffi_authorized = allow_authorized_js_ffi && (def.effects.js_ffi || policy_allows_js_ffi);
      match &def.kind {
        TypedDefKind::Function(f) => {
          if matches!(f.export_kind, TypedExportKind::JsFfi { .. }) && !js_ffi_authorized {
            audit.js_host_boundary_expressions.push(owner.clone());
          }
          let allow_closed_cases = allow_authorized_js_ffi && fn_has_verified_closed_cases(&def.schema);
          let allow_decode_dyn = allow_authorized_js_ffi && (fn_has_static_decode_boundary(&def.schema, f) || allow_closed_cases);
          if (!allow_decode_dyn
            && (f.params.iter().any(|p| is_dynamic_expr_type(&p.ty))
              || f.rest_param.as_ref().is_some_and(|p| is_dynamic_expr_type(&p.ty))))
            || (!allow_closed_cases && is_dynamic_expr_type(&f.return_ty))
          {
            audit.dynamic_expressions.push(owner.clone());
          }
          for (idx, expr) in f.body.iter().enumerate() {
            let discarded = idx + 1 < f.body.len();
            let ctx = AuditVisitCtx {
              owner: &owner,
              nearest_loc: None,
              allow_authorized_js_ffi,
              js_ffi_authorized,
              allow_decode_dyn,
              value_discarded: discarded,
            };
            visit_expr_with_context(expr, ctx, &mut audit);
          }
        }
        TypedDefKind::GlobalRef { init, value_ty } => {
          if is_dynamic_expr_type(value_ty) {
            audit.dynamic_expressions.push(owner.clone());
          }
          let ctx = AuditVisitCtx::new(&owner, allow_authorized_js_ffi, js_ffi_authorized);
          visit_expr(init, ctx, &mut audit);
        }
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
        TypedDefKind::ImplDef(impl_def) => {
          let ctx = AuditVisitCtx::new(&owner, allow_authorized_js_ffi, js_ffi_authorized);
          for (_, method_expr) in &impl_def.methods {
            visit_expr(method_expr, ctx, &mut audit);
          }
        }
        TypedDefKind::Const(expr) => {
          let ctx = AuditVisitCtx::new(&owner, allow_authorized_js_ffi, js_ffi_authorized);
          visit_expr(expr, ctx, &mut audit);
        }
      }
    }
  }
  audit
}

#[derive(Clone, Copy)]
struct AuditVisitCtx<'a> {
  owner: &'a str,
  nearest_loc: Option<&'a crate::calcit::NodeLocation>,
  allow_authorized_js_ffi: bool,
  js_ffi_authorized: bool,
  allow_decode_dyn: bool,
  value_discarded: bool,
}

impl<'a> AuditVisitCtx<'a> {
  fn new(owner: &'a str, allow_authorized_js_ffi: bool, js_ffi_authorized: bool) -> Self {
    Self {
      owner,
      nearest_loc: None,
      allow_authorized_js_ffi,
      js_ffi_authorized,
      allow_decode_dyn: false,
      value_discarded: false,
    }
  }

  fn with_loc(mut self, loc: Option<&'a crate::calcit::NodeLocation>) -> Self {
    self.nearest_loc = loc;
    self
  }

  fn with_discarded(mut self, value_discarded: bool) -> Self {
    self.value_discarded = value_discarded;
    self
  }
}

fn visit_expr(expr: &TypedExpr, ctx: AuditVisitCtx<'_>, audit: &mut TypedIrAudit) -> bool {
  visit_expr_with_context(expr, ctx.with_discarded(false), audit)
}

fn nonempty_loc(loc: Option<&crate::calcit::NodeLocation>) -> Option<&crate::calcit::NodeLocation> {
  loc.filter(|l| !l.coord.is_empty())
}

fn visit_expr_with_context(expr: &TypedExpr, ctx: AuditVisitCtx<'_>, audit: &mut TypedIrAudit) -> bool {
  audit.expressions += 1;
  let owner = ctx.owner;
  let expr_nearest_loc = nonempty_loc(expr.location.as_deref()).or(ctx.nearest_loc);
  let child_ctx = ctx.with_loc(expr_nearest_loc);
  let loc_marker = audit_location_marker(expr, ctx.nearest_loc);
  let mut child_reported_dynamic = false;
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => {}
    TypedExprKind::Let { init, body, .. } => {
      child_reported_dynamic |= visit_expr(init, child_ctx, audit);
      for (idx, item) in body.iter().enumerate() {
        let discarded = idx + 1 < body.len();
        child_reported_dynamic |= visit_expr_with_context(item, child_ctx.with_discarded(discarded), audit);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      child_reported_dynamic |= visit_expr(cond, child_ctx, audit);
      child_reported_dynamic |= visit_expr_with_context(then_branch, child_ctx, audit);
      child_reported_dynamic |= visit_expr_with_context(else_branch, child_ctx, audit);
    }
    TypedExprKind::Recur(args) => {
      for arg in args {
        child_reported_dynamic |= visit_expr(arg, child_ctx, audit);
      }
    }
    TypedExprKind::Do(args) => {
      for (idx, arg) in args.iter().enumerate() {
        let discarded = ctx.value_discarded || idx + 1 < args.len();
        child_reported_dynamic |= visit_expr_with_context(arg, child_ctx.with_discarded(discarded), audit);
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let is_decode_boundary = ctx.allow_authorized_js_ffi
        && callee_ns.as_ref() == CORE_NS
        && matches!(callee_def.as_ref(), "decode-map-as" | "try-decode-map-as")
        && !is_dynamic_expr_type(&expr.ty);
      for (idx, arg) in args.iter().enumerate() {
        if is_decode_boundary
          && idx == 0
          && matches!(
            arg.kind,
            TypedExprKind::JsHostBoundary(TypedJsHostOp::ToCalcitData { .. } | TypedJsHostOp::ExtractCirruEdn { .. })
          )
        {
          if !ctx.js_ffi_authorized {
            audit.js_host_boundary_expressions.push(owner.to_owned());
          }
          if let TypedExprKind::JsHostBoundary(op) = &arg.kind {
            audit.expressions += 1;
            let arg_ctx = child_ctx.with_loc(nonempty_loc(arg.location.as_deref()).or(expr_nearest_loc));
            op.for_each_child(|child| {
              child_reported_dynamic |= visit_expr(child, arg_ctx, audit);
            });
          }
        } else {
          let mut arg_ctx = child_ctx;
          arg_ctx.allow_decode_dyn = ctx.allow_decode_dyn || (is_decode_boundary && idx == 0);
          child_reported_dynamic |= visit_expr(arg, arg_ctx, audit);
        }
      }
    }
    TypedExprKind::CallProc { args, .. } => {
      for arg in args {
        child_reported_dynamic |= visit_expr(arg, child_ctx, audit);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      child_reported_dynamic |= visit_expr(callee, child_ctx, audit);
      for arg in args {
        child_reported_dynamic |= visit_expr(arg, child_ctx, audit);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      child_reported_dynamic |= visit_expr(receiver, child_ctx, audit);
      for arg in args {
        child_reported_dynamic |= visit_expr(arg, child_ctx, audit);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      child_reported_dynamic |= visit_expr(trait_ref, child_ctx, audit);
      child_reported_dynamic |= visit_expr(receiver, child_ctx, audit);
      for arg in args {
        child_reported_dynamic |= visit_expr(arg, child_ctx, audit);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, value) in fields {
        child_reported_dynamic |= visit_expr(value, child_ctx, audit);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } => {
      child_reported_dynamic |= visit_expr(target, child_ctx, audit);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      child_reported_dynamic |= visit_expr(target, child_ctx, audit);
      for update in updates {
        child_reported_dynamic |= visit_expr(&update.value, child_ctx, audit);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for payload in payloads {
        child_reported_dynamic |= visit_expr(payload, child_ctx, audit);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      child_reported_dynamic |= visit_expr(scrutinee, child_ctx, audit);
      for arm in arms {
        child_reported_dynamic |= visit_expr_with_context(&arm.body, child_ctx, audit);
      }
    }
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. } => {
      for elem in elements {
        child_reported_dynamic |= visit_expr(elem, child_ctx, audit);
      }
    }
    TypedExprKind::TupleNth { tuple, .. } => {
      child_reported_dynamic |= visit_expr(tuple, child_ctx, audit);
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        child_reported_dynamic |= visit_expr(k, child_ctx, audit);
        child_reported_dynamic |= visit_expr(v, child_ctx, audit);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      child_reported_dynamic |= visit_expr(value, child_ctx, audit);
    }
    TypedExprKind::AnyDowncast { boxed, .. } => {
      child_reported_dynamic |= visit_expr(boxed, child_ctx, audit);
    }
    TypedExprKind::Lambda(f) => {
      let lambda_authorizes = ctx.allow_authorized_js_ffi
        && expr
          .ty
          .resolve_to_fn()
          .is_some_and(|sig| sig.features.contains(&EdnTag::new("js-ffi")));
      let mut inner_ctx = child_ctx;
      inner_ctx.js_ffi_authorized = ctx.js_ffi_authorized || lambda_authorizes;
      inner_ctx.allow_decode_dyn = ctx.allow_decode_dyn || (ctx.allow_authorized_js_ffi && fn_has_static_decode_boundary(&expr.ty, f));
      for (idx, item) in f.body.iter().enumerate() {
        let discarded = idx + 1 < f.body.len();
        child_reported_dynamic |= visit_expr_with_context(item, inner_ctx.with_discarded(discarded), audit);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      child_reported_dynamic |= visit_expr(target, child_ctx, audit);
      child_reported_dynamic |= visit_expr(value, child_ctx, audit);
    }
    TypedExprKind::JsHostBoundary(op) => {
      // `unsafe-coerce` emits its operand unchanged on the JS target, so it needs no `:js-ffi`
      // authorization there; portable Static Core audits still report it.
      let trusted_js_coerce = ctx.allow_authorized_js_ffi && matches!(op, TypedJsHostOp::UnsafeCoerce(_));
      if !ctx.js_ffi_authorized && !trusted_js_coerce {
        audit.js_host_boundary_expressions.push(owner.to_owned());
      }
      if let TypedJsHostOp::UnsafeCoerce(inner) = op
        && trusted_js_coerce
        && !is_dynamic_expr_type(&expr.ty)
        && let TypedExprKind::JsHostBoundary(inner_op @ (TypedJsHostOp::ToCalcitData { .. } | TypedJsHostOp::ExtractCirruEdn { .. })) =
          &inner.kind
      {
        // An explicit closed cast consumes the dynamic conversion result, while still verifying
        // `:js-ffi` authorization and every descendant of the conversion.
        if !ctx.js_ffi_authorized {
          audit.js_host_boundary_expressions.push(owner.to_owned());
        }
        audit.expressions += 1;
        let inner_ctx = child_ctx.with_loc(nonempty_loc(inner.location.as_deref()).or(expr_nearest_loc));
        inner_op.for_each_child(|child| {
          child_reported_dynamic |= visit_expr(child, inner_ctx, audit);
        });
      } else {
        op.for_each_child(|child| {
          child_reported_dynamic |= visit_expr(child, child_ctx, audit);
        });
      }
    }
    TypedExprKind::Opaque(_) => {
      audit.opaque_expressions.push(owner.to_owned());
    }
  }

  let discarded_js_decode_op = ctx.value_discarded
    && ctx.js_ffi_authorized
    && matches!(
      expr.kind,
      TypedExprKind::JsHostBoundary(TypedJsHostOp::ToCalcitData { .. } | TypedJsHostOp::ExtractCirruEdn { .. })
    );
  let has_dyn = if ctx.allow_authorized_js_ffi {
    is_dynamic_expr_type(expr.ty.as_ref())
  } else {
    is_strict_static_core_dynamic(expr.ty.as_ref())
  };
  let is_structural_container = matches!(
    expr.kind,
    TypedExprKind::Do(_) | TypedExprKind::Let { .. } | TypedExprKind::If { .. } | TypedExprKind::Match { .. }
  );
  if !ctx.allow_decode_dyn && !discarded_js_decode_op && has_dyn && !(is_structural_container && child_reported_dynamic) {
    let label = describe_typed_expr_for_audit(expr);
    audit.dynamic_expressions.push(format!("{owner}{loc_marker} [{label}]"));
    return true;
  }
  child_reported_dynamic
}

/// Audit a single [`TypedDef`] for Typed Core JS eligibility.
pub fn audit_typed_def_for_js(def: &TypedDef, policy_allows_js_ffi: bool) -> Result<(), Vec<String>> {
  const MAX_DYNAMIC_ERRORS_PER_DEF: usize = 12;
  let owner = format!("{}/{}", def.ns, def.name);
  let mut audit = TypedIrAudit::default();
  let js_ffi_authorized = def.effects.js_ffi || policy_allows_js_ffi;
  let mut wasm_imports = Vec::new();
  match &def.kind {
    TypedDefKind::Function(f) => {
      if let TypedExportKind::WasmImport { module, symbol } = &f.export_kind {
        wasm_imports.push(format!(
          "{owner}: JavaScript target rejected reachable `defwasm-import` (`{module}#{symbol}`); provide a `:ffi :js` binding or `defexternal` host trait for JavaScript"
        ));
      }
      if matches!(f.export_kind, TypedExportKind::JsFfi { .. }) && !js_ffi_authorized {
        audit.js_host_boundary_expressions.push(owner.clone());
      }
      let allow_closed_cases = fn_has_verified_closed_cases(&def.schema);
      let allow_decode_dyn = fn_has_static_decode_boundary(&def.schema, f) || allow_closed_cases;
      if (!allow_decode_dyn
        && (f.params.iter().any(|p| is_dynamic_expr_type(&p.ty)) || f.rest_param.as_ref().is_some_and(|p| is_dynamic_expr_type(&p.ty))))
        || (!allow_closed_cases && is_dynamic_expr_type(&f.return_ty))
      {
        audit
          .dynamic_expressions
          .push(format!("{owner} [signature `{}`]", def.schema.to_brief_string()));
      }
      for (idx, expr) in f.body.iter().enumerate() {
        let discarded = idx + 1 < f.body.len();
        let ctx = AuditVisitCtx {
          owner: &owner,
          nearest_loc: None,
          allow_authorized_js_ffi: true,
          js_ffi_authorized,
          allow_decode_dyn,
          value_discarded: discarded,
        };
        visit_expr_with_context(expr, ctx, &mut audit);
      }
    }
    TypedDefKind::GlobalRef { init, value_ty } => {
      if is_dynamic_expr_type(value_ty) {
        audit
          .dynamic_expressions
          .push(format!("{owner} [def value: `{}`]", value_ty.to_brief_string()));
      }
      let ctx = AuditVisitCtx::new(&owner, true, js_ffi_authorized);
      visit_expr(init, ctx, &mut audit);
    }
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
    TypedDefKind::ImplDef(impl_def) => {
      let ctx = AuditVisitCtx::new(&owner, true, js_ffi_authorized);
      for (_, method_expr) in &impl_def.methods {
        visit_expr(method_expr, ctx, &mut audit);
      }
    }
    TypedDefKind::Const(expr) => {
      let ctx = AuditVisitCtx::new(&owner, true, js_ffi_authorized);
      visit_expr(expr, ctx, &mut audit);
    }
  }
  let mut errors = wasm_imports;
  if !audit.dynamic_expressions.is_empty() {
    let mut seen = HashSet::new();
    let mut distinct = Vec::new();
    for site in audit.dynamic_expressions {
      if seen.insert(site.clone()) {
        distinct.push(site);
      }
    }
    let total = distinct.len();
    for site in distinct.into_iter().take(MAX_DYNAMIC_ERRORS_PER_DEF) {
      errors.push(format!(
        "{owner}: static-core audit rejected expression with Dynamic type ({site}; migrate with explicit static type schemas, `defexternal` + `try-js-cast` for JS host objects, or `any:box`/`any:downcast` for closed existential values)"
      ));
    }
    if total > MAX_DYNAMIC_ERRORS_PER_DEF {
      let rest = total - MAX_DYNAMIC_ERRORS_PER_DEF;
      errors.push(format!("{owner}: ... and {rest} more dynamic expression(s)"));
    }
  }
  if !audit.opaque_expressions.is_empty() {
    errors.push(format!("{owner}: static-core audit rejected Opaque expression in Typed Core IR"));
  }
  if !audit.js_host_boundary_expressions.is_empty() {
    errors.push(format!(
      "{owner}: static-core audit rejected unauthorized `:js-ffi` JsHostBoundary expression without `:features :js-ffi`"
    ));
  }
  if errors.is_empty() { Ok(()) } else { Err(errors) }
}

fn collect_direct_def_edges_in_expr(expr: &TypedExpr, out: &mut Vec<(Arc<str>, Arc<str>)>) {
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => out.push((ns.clone(), def.clone())),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      out.push((callee_ns.clone(), callee_def.clone()));
      for arg in args {
        collect_direct_def_edges_in_expr(arg, out);
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_direct_def_edges_in_expr(init, out);
      for item in body {
        collect_direct_def_edges_in_expr(item, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_direct_def_edges_in_expr(cond, out);
      collect_direct_def_edges_in_expr(then_branch, out);
      collect_direct_def_edges_in_expr(else_branch, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        collect_direct_def_edges_in_expr(x, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_direct_def_edges_in_expr(callee, out);
      for a in args {
        collect_direct_def_edges_in_expr(a, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_direct_def_edges_in_expr(receiver, out);
      for a in args {
        collect_direct_def_edges_in_expr(a, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_direct_def_edges_in_expr(trait_ref, out);
      collect_direct_def_edges_in_expr(receiver, out);
      for a in args {
        collect_direct_def_edges_in_expr(a, out);
      }
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      if let Some(def_ref) = struct_def.as_ref().and_then(|s| s.definition_ref.as_deref())
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
      for (_, v) in fields {
        collect_direct_def_edges_in_expr(v, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => collect_direct_def_edges_in_expr(target, out),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_direct_def_edges_in_expr(target, out);
      for u in updates {
        collect_direct_def_edges_in_expr(&u.value, out);
      }
    }
    TypedExprKind::EnumConstruct { enum_def, payloads, .. } => {
      if let Some(def_ref) = enum_def.as_ref().and_then(|e| e.definition_ref()).map(|r| r.to_string())
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
      for p in payloads {
        collect_direct_def_edges_in_expr(p, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_direct_def_edges_in_expr(scrutinee, out);
      for arm in arms {
        collect_direct_def_edges_in_expr(&arm.body, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_direct_def_edges_in_expr(k, out);
        collect_direct_def_edges_in_expr(v, out);
      }
    }
    TypedExprKind::Lambda(f) => {
      for item in &f.body {
        collect_direct_def_edges_in_expr(item, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_direct_def_edges_in_expr(target, out);
      collect_direct_def_edges_in_expr(value, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|child| collect_direct_def_edges_in_expr(child, out));
    }
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
}

/// Compute the deterministic transitive closure of `(ns, def)` definitions reachable
/// from `entry_roots` in `program` (including `ImplDef`s whose target type is either
/// a non-project/builtin type or a reachable nominal type).
pub fn collect_reachable_typed_defs(program: &TypedProgram, entry_roots: &[(&str, &str)]) -> BTreeSet<(Arc<str>, Arc<str>)> {
  let mut visited: BTreeSet<(Arc<str>, Arc<str>)> = BTreeSet::new();
  let mut visited_ns: HashSet<Arc<str>> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = entry_roots.iter().map(|(ns, def)| (Arc::from(*ns), Arc::from(*def))).collect();

  loop {
    while let Some((ns, def_name)) = queue.pop() {
      if !visited.insert((ns.clone(), def_name.clone())) {
        continue;
      }
      visited_ns.insert(ns.clone());
      let Some(def) = program.modules.get(&ns).and_then(|module| module.defs.get(&def_name)) else {
        // Compile-time-only `deftype` aliases are omitted from runtime modules, so follow
        // their stored schema in `external_schemas` / `type_alias_declaration` to keep
        // referenced nominal types and their attached impls reachable.
        let mut alias_edges = Vec::new();
        if let Some(ext_ty) = program.external_schemas.get(&(ns.clone(), def_name.clone())) {
          collect_nominal_type_edges(ext_ty, &ns, &mut alias_edges);
        }
        if let Some(alias) = crate::calcit::type_annotation::type_alias_declaration(&format!("{ns}/{def_name}")) {
          let dummy_args = vec![DYNAMIC_TYPE.clone(); alias.generics.len()];
          let expanded = alias.expand(&ns, &dummy_args);
          collect_nominal_type_edges(&expanded, &ns, &mut alias_edges);
        }
        for edge in alias_edges {
          if !visited.contains(&edge) {
            queue.push(edge);
          }
        }
        continue;
      };
      let mut edges = Vec::new();
      collect_nominal_type_edges(&def.schema, &ns, &mut edges);
      if let Some(alias) = crate::calcit::type_annotation::type_alias_declaration(&format!("{ns}/{def_name}")) {
        let dummy_args = vec![DYNAMIC_TYPE.clone(); alias.generics.len()];
        let expanded = alias.expand(&ns, &dummy_args);
        collect_nominal_type_edges(&expanded, &ns, &mut edges);
      }
      if let Some(Calcit::UnionDef(union_def)) =
        program::lookup_def_code(&ns, &def_name).and_then(|c| crate::calcit::type_annotation::resolve_type_def_from_code(&c))
      {
        for member in union_def.members().iter() {
          collect_nominal_type_edges(member, &ns, &mut edges);
        }
      }
      match &def.kind {
        TypedDefKind::Function(f) => {
          for p in &f.params {
            collect_nominal_type_edges(&p.ty, &ns, &mut edges);
          }
          collect_nominal_type_edges(&f.return_ty, &ns, &mut edges);
          for expr in &f.body {
            collect_direct_def_edges_in_expr(expr, &mut edges);
            collect_expr_nominal_type_edges(expr, &ns, &mut edges);
          }
        }
        TypedDefKind::GlobalRef { init, value_ty } => {
          collect_nominal_type_edges(value_ty, &ns, &mut edges);
          collect_direct_def_edges_in_expr(init, &mut edges);
          collect_expr_nominal_type_edges(init, &ns, &mut edges);
        }
        TypedDefKind::ImplDef(imp) => {
          for (_, expr) in &imp.methods {
            collect_direct_def_edges_in_expr(expr, &mut edges);
            collect_expr_nominal_type_edges(expr, &ns, &mut edges);
          }
        }
        TypedDefKind::Const(expr) => {
          collect_direct_def_edges_in_expr(expr, &mut edges);
          collect_expr_nominal_type_edges(expr, &ns, &mut edges);
        }
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
      }
      for (dep_ns, dep_def) in edges {
        if program.modules.contains_key(&dep_ns) && !visited.contains(&(dep_ns.clone(), dep_def.clone())) {
          queue.push((dep_ns, dep_def));
        }
      }
    }

    let mut added_impl = false;
    for (ns, module) in &program.modules {
      for (sib_name, sib_def) in &module.defs {
        if !matches!(sib_def.kind, TypedDefKind::ImplDef(_)) || visited.contains(&(ns.clone(), sib_name.clone())) {
          continue;
        }
        let target_ok = match resolve_impl_target_project_def(program, ns, sib_name) {
          Some(target_pair) => visited.contains(&target_pair),
          None => visited_ns.contains(ns),
        };
        if target_ok {
          queue.push((ns.clone(), sib_name.clone()));
          added_impl = true;
        }
      }
    }
    if !added_impl {
      break;
    }
  }
  visited
}

fn resolve_impl_target_project_def(program: &TypedProgram, ns: &Arc<str>, def_name: &Arc<str>) -> Option<(Arc<str>, Arc<str>)> {
  for candidate in [
    program::lookup_compiled_def(ns, def_name).map(|c| c.preprocessed_code),
    program::lookup_def_code(ns, def_name),
  ]
  .into_iter()
  .flatten()
  {
    let Calcit::List(items) = candidate else {
      continue;
    };
    let is_defimpl = match items.first() {
      Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "defimpl",
      Some(Calcit::Import(imp)) => imp.def.as_ref() == "defimpl",
      _ => false,
    };
    if !is_defimpl {
      continue;
    }
    let target_idx = 1;
    if let Some(target_node) = items.get(target_idx) {
      let resolved = match target_node {
        Calcit::Symbol { sym, .. } => {
          let stripped = sym.trim_start_matches('\'');
          if let Some((t_ns, t_def)) = stripped.split_once('/') {
            Some((Arc::from(t_ns), Arc::from(t_def)))
          } else {
            Some((ns.clone(), Arc::from(stripped)))
          }
        }
        Calcit::Import(imp) => Some((imp.ns.clone(), imp.def.clone())),
        _ => None,
      };
      if let Some((t_ns, t_def)) = resolved
        && program.modules.get(&t_ns).is_some_and(|m| m.defs.contains_key(&t_def))
      {
        return Some((t_ns, t_def));
      }
    }
  }
  None
}

fn collect_nominal_type_edges(ty: &CalcitTypeAnnotation, current_ns: &Arc<str>, out: &mut Vec<(Arc<str>, Arc<str>)>) {
  match ty {
    CalcitTypeAnnotation::Struct(s, args) => {
      if let Some(def_ref) = s.definition_ref.as_deref()
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
      for a in args.iter() {
        collect_nominal_type_edges(a, current_ns, out);
      }
    }
    CalcitTypeAnnotation::StructValue(s) | CalcitTypeAnnotation::StructDef(s) => {
      if let Some(def_ref) = s.definition_ref.as_deref()
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
    }
    CalcitTypeAnnotation::Enum(e, args) => {
      if let Some(def_ref) = e.definition_ref()
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
      for a in args.iter() {
        collect_nominal_type_edges(a, current_ns, out);
      }
    }
    CalcitTypeAnnotation::EnumValue(e) | CalcitTypeAnnotation::EnumDef(e) => {
      if let Some(def_ref) = e.definition_ref()
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
    }
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let stripped = name.trim_start_matches('\'');
      if let Some((t_ns, t_def)) = stripped.split_once('/') {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      } else {
        out.push((current_ns.clone(), Arc::from(stripped)));
      }
      for a in args.iter() {
        collect_nominal_type_edges(a, current_ns, out);
      }
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, _)
    | CalcitTypeAnnotation::Variadic(inner) => collect_nominal_type_edges(inner, current_ns, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_nominal_type_edges(k, current_ns, out);
      collect_nominal_type_edges(v, current_ns, out);
    }
    CalcitTypeAnnotation::Tuple(xs) => {
      for x in xs.iter() {
        collect_nominal_type_edges(x, current_ns, out);
      }
    }
    CalcitTypeAnnotation::Custom(c) => {
      if let Calcit::UnionDef(u) = c.as_ref() {
        for x in u.members().iter() {
          collect_nominal_type_edges(x, current_ns, out);
        }
      }
    }
    CalcitTypeAnnotation::Fn(f) => {
      for a in &f.arg_types {
        collect_nominal_type_edges(a, current_ns, out);
      }
      if let Some(r) = &f.rest_type {
        collect_nominal_type_edges(r, current_ns, out);
      }
      collect_nominal_type_edges(&f.return_type, current_ns, out);
    }
    _ => {}
  }
}

fn collect_expr_nominal_type_edges(expr: &TypedExpr, current_ns: &Arc<str>, out: &mut Vec<(Arc<str>, Arc<str>)>) {
  collect_nominal_type_edges(&expr.ty, current_ns, out);
  match &expr.kind {
    TypedExprKind::Let { init, body, .. } => {
      collect_expr_nominal_type_edges(init, current_ns, out);
      for b in body {
        collect_expr_nominal_type_edges(b, current_ns, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_expr_nominal_type_edges(cond, current_ns, out);
      collect_expr_nominal_type_edges(then_branch, current_ns, out);
      collect_expr_nominal_type_edges(else_branch, current_ns, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        collect_expr_nominal_type_edges(x, current_ns, out);
      }
    }
    TypedExprKind::CallDirect { args, .. } => {
      for a in args {
        collect_expr_nominal_type_edges(a, current_ns, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_expr_nominal_type_edges(callee, current_ns, out);
      for a in args {
        collect_expr_nominal_type_edges(a, current_ns, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_expr_nominal_type_edges(receiver, current_ns, out);
      for a in args {
        collect_expr_nominal_type_edges(a, current_ns, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_expr_nominal_type_edges(trait_ref, current_ns, out);
      collect_expr_nominal_type_edges(receiver, current_ns, out);
      for a in args {
        collect_expr_nominal_type_edges(a, current_ns, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_expr_nominal_type_edges(v, current_ns, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => collect_expr_nominal_type_edges(target, current_ns, out),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_expr_nominal_type_edges(target, current_ns, out);
      for u in updates {
        collect_expr_nominal_type_edges(&u.value, current_ns, out);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        collect_expr_nominal_type_edges(p, current_ns, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_expr_nominal_type_edges(scrutinee, current_ns, out);
      for a in arms {
        collect_expr_nominal_type_edges(&a.body, current_ns, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_expr_nominal_type_edges(k, current_ns, out);
        collect_expr_nominal_type_edges(v, current_ns, out);
      }
    }
    TypedExprKind::Lambda(f) => {
      for p in &f.params {
        collect_nominal_type_edges(&p.ty, current_ns, out);
      }
      collect_nominal_type_edges(&f.return_ty, current_ns, out);
      for item in &f.body {
        collect_expr_nominal_type_edges(item, current_ns, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_expr_nominal_type_edges(target, current_ns, out);
      collect_expr_nominal_type_edges(value, current_ns, out);
    }
    TypedExprKind::JsHostBoundary(op) => op.for_each_child(|c| collect_expr_nominal_type_edges(c, current_ns, out)),
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }
}

/// Validate all definitions reachable from `entry_roots` for Typed Core JS execution.
pub fn validate_reachable_typed_js_target(program: &TypedProgram, entry_roots: &[(&str, &str)]) -> Result<(), Vec<String>> {
  let policy_allows_js_ffi = matches!(program::active_feature_policy("js-ffi"), crate::snapshot::FeaturePolicy::Allow);
  let mut errors = Vec::new();
  for (ns, def_name) in entry_roots {
    let Some(module) = program.modules.get(*ns) else {
      errors.push(format!("JavaScript entry namespace `{ns}` not found in lowered program"));
      continue;
    };
    if !module.defs.contains_key(*def_name) {
      errors.push(format!(
        "JavaScript entry definition `{ns}/{def_name}` not found in lowered program"
      ));
    }
  }
  if !errors.is_empty() {
    return Err(errors);
  }
  let reachable = collect_reachable_typed_defs(program, entry_roots);
  let mut dynamic_audit_owners: HashSet<String> = HashSet::new();
  for (ns, def_name) in &reachable {
    if let Some(def) = program.modules.get(ns).and_then(|m| m.defs.get(def_name))
      && let Err(def_errors) = audit_typed_def_for_js(def, policy_allows_js_ffi)
    {
      if def_errors
        .iter()
        .any(|msg| msg.contains("static-core audit rejected expression with Dynamic type"))
      {
        dynamic_audit_owners.insert(format!("{ns}/{def_name}"));
      }
      errors.extend(def_errors);
    }
  }

  // Enforce independent CoreLint verification across the reachable JS program slice without
  // short-circuiting on audit errors so independent type mismatches surface in one pass.
  let mut reachable_modules: BTreeMap<Arc<str>, TypedModule> = BTreeMap::new();
  let mut reachable_externals = program.external_schemas.clone();
  for (ns, module) in &program.modules {
    let mut kept_defs = BTreeMap::new();
    for (def_name, def) in &module.defs {
      if reachable.contains(&(ns.clone(), def_name.clone())) {
        kept_defs.insert(def_name.clone(), def.clone());
      } else {
        let fallback_ty = match &def.kind {
          TypedDefKind::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
          TypedDefKind::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
          TypedDefKind::TraitDef(t) => Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
          _ => def.schema.clone(),
        };
        if !matches!(fallback_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
          reachable_externals.entry((ns.clone(), def_name.clone())).or_insert(fallback_ty);
        }
      }
    }
    if !kept_defs.is_empty() {
      reachable_modules.insert(
        ns.clone(),
        TypedModule {
          namespace: ns.clone(),
          defs: kept_defs,
        },
      );
    }
  }
  let reachable_program = TypedProgram {
    modules: reachable_modules,
    external_schemas: reachable_externals,
  };
  let (_lint_report, lint_errors) = crate::typed_ir_lint::lint_typed_program_for_js(&reachable_program);
  for err in lint_errors {
    if err.kind == crate::typed_ir_lint::CoreLintErrorKind::DynamicLeakage
      && dynamic_audit_owners.contains(crate::typed_ir_lint::normalize_core_lint_owner(&err.owner))
    {
      continue;
    }
    errors.push(err.to_string());
  }
  if errors.is_empty() { Ok(()) } else { Err(errors) }
}
