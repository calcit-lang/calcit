//! Impl lowering (`&impl:new`, runtime `CalcitImpl`) and `Self` specialization.

use std::collections::HashMap;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{Calcit, CalcitImpl, CalcitList, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, DYNAMIC_TYPE};
use crate::program;

use super::super::ast::{TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedMatchPattern};
use super::super::lower_expr::lower_expr;
use super::super::lower_nominal::{lookup_trait_method_type, resolve_trait_def_from_expr};
use super::super::{normalize_lexical_type_vars, qualify_schema_type_refs_in_ns};
use super::fn_lowering::{fn_type_from_typed_fn, lower_fn_form};

fn is_self_or_unresolved_impl_ty(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeVar(_) => true,
    CalcitTypeAnnotation::TypeRef(n, _) => n.trim_start_matches('\'').trim_start_matches(':') == "Self",
    _ => false,
  }
}

fn find_concrete_local_type_in_typed_expr(expr: &TypedExpr, target_sym: &str, target_idx: u16) -> Option<Arc<CalcitTypeAnnotation>> {
  match &expr.kind {
    TypedExprKind::Local { sym, idx }
      if sym.as_ref() == target_sym && *idx == target_idx && !is_self_or_unresolved_impl_ty(&expr.ty) =>
    {
      Some(expr.ty.clone())
    }
    TypedExprKind::Let { binding, init, body } => find_concrete_local_type_in_typed_expr(init, target_sym, target_idx).or_else(|| {
      if binding.sym.as_ref() == target_sym && binding.idx == target_idx {
        None
      } else {
        body
          .iter()
          .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx))
      }
    }),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      find_concrete_local_type_in_typed_expr(scrutinee, target_sym, target_idx).or_else(|| {
        arms.iter().find_map(|a| {
          let shadowed = matches!(
            &a.pattern,
            TypedMatchPattern::Variant { bindings, .. }
              if bindings.iter().any(|b| b.sym.as_ref() == target_sym && b.idx == target_idx)
          );
          if shadowed {
            None
          } else {
            find_concrete_local_type_in_typed_expr(&a.body, target_sym, target_idx)
          }
        })
      })
    }
    TypedExprKind::Lambda(f) => {
      let shadowed = f.params.iter().any(|p| p.sym.as_ref() == target_sym && p.idx == target_idx)
        || f
          .rest_param
          .as_ref()
          .is_some_and(|rp| rp.sym.as_ref() == target_sym && rp.idx == target_idx);
      if shadowed {
        None
      } else {
        f.body
          .iter()
          .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx))
      }
    }
    _ => {
      let mut hit = None;
      expr.for_each_child(|c| {
        if hit.is_none() {
          hit = find_concrete_local_type_in_typed_expr(c, target_sym, target_idx);
        }
      });
      hit
    }
  }
}

fn resolve_synthetic_impl_receiver_from_meta(
  ns: &Arc<str>,
  meta: &program::SynthesizedImplMeta,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let owner = meta.impl_owner.as_deref()?;
  let type_cand = owner.split(':').next()?;
  let ns_file = compiled.get(ns)?;
  if let Some(def_entry) = ns_file.defs.get(type_cand) {
    match &def_entry.preprocessed_code {
      Calcit::StructDef(s) if s.generics.is_empty() => return Some(Arc::new(CalcitTypeAnnotation::struct_type(s.clone()))),
      Calcit::EnumDef(e) if e.generics().is_empty() => return Some(Arc::new(CalcitTypeAnnotation::enum_type(e.clone()))),
      Calcit::List(xs)
        if matches!(
          xs.first(),
          Some(Calcit::Proc(
            CalcitProc::NativeStructNew
              | CalcitProc::NativeStructImplTraits
              | CalcitProc::NativeEnumNew
              | CalcitProc::NativeEnumImplTraits
          ))
        ) =>
      {
        return Some(Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{ns}/{type_cand}")),
          Arc::new(vec![]),
        )));
      }
      _ => {}
    }
  }
  None
}

fn substitute_self_type(
  ty: &Arc<CalcitTypeAnnotation>,
  sub: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  concrete_self: &Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  let after_vars = ty.substitute_type_vars(sub);
  crate::calcit::type_refs::map_type_references(after_vars, &|ref_name, ref_args| {
    if ref_args.is_empty() && ref_name.trim_start_matches('\'').trim_start_matches(':') == "Self" {
      concrete_self.clone()
    } else {
      Arc::new(CalcitTypeAnnotation::TypeRef(ref_name.clone(), ref_args))
    }
  })
}

fn substitute_self_in_typed_fn(
  typed_fn: &mut TypedFn,
  sub: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  concrete_self: &Arc<CalcitTypeAnnotation>,
) {
  for p in &mut typed_fn.params {
    p.ty = substitute_self_type(&p.ty, sub, concrete_self);
  }
  if let Some(rp) = &mut typed_fn.rest_param {
    rp.ty = substitute_self_type(&rp.ty, sub, concrete_self);
  }
  typed_fn.return_ty = substitute_self_type(&typed_fn.return_ty, sub, concrete_self);
}

pub(super) fn specialize_synthetic_impl_fn(
  ns: &Arc<str>,
  meta: &program::SynthesizedImplMeta,
  typed_fn: &mut TypedFn,
  schema: &mut Arc<CalcitTypeAnnotation>,
  compiled: &program::CompiledProgram,
) {
  let Some(p0) = typed_fn.params.first() else {
    return;
  };
  if !is_self_or_unresolved_impl_ty(&p0.ty) {
    return;
  }
  let p0_sym = p0.sym.clone();
  let p0_idx = p0.idx;
  let p0_ty = p0.ty.clone();
  let Some(concrete_self) = typed_fn
    .body
    .iter()
    .find_map(|e| find_concrete_local_type_in_typed_expr(e, &p0_sym, p0_idx))
    .or_else(|| resolve_synthetic_impl_receiver_from_meta(ns, meta, compiled))
  else {
    return;
  };
  let qualified_self = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&concrete_self), ns);
  let mut sub: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  sub.insert(Arc::from("Self"), qualified_self.clone());
  sub.insert(Arc::from("'Self"), qualified_self.clone());
  let mut bound_recv_canon: Option<String> = None;
  if let CalcitTypeAnnotation::TypeVar(tv) = p0_ty.as_ref() {
    let canon = crate::calcit::type_annotation::source_type_variable(tv)
      .trim_start_matches('\'')
      .to_owned();
    sub.insert(tv.clone(), qualified_self.clone());
    sub.insert(Arc::from(canon.as_str()), qualified_self.clone());
    sub.insert(Arc::from(format!("'{canon}")), qualified_self.clone());
    bound_recv_canon = Some(canon);
  }

  substitute_self_in_typed_fn(typed_fn, &sub, &qualified_self);

  if let Some(sig) = schema.resolve_to_fn() {
    let mut next_sig = sig.as_ref().clone();
    if let Some(canon) = &bound_recv_canon {
      next_sig.generics = Arc::new(
        sig
          .generics
          .iter()
          .filter(|g| crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'') != canon.as_str())
          .cloned()
          .collect(),
      );
      next_sig.where_bounds = Arc::new(
        sig
          .where_bounds
          .iter()
          .filter(|wb| crate::calcit::type_annotation::source_type_variable(&wb.name).trim_start_matches('\'') != canon.as_str())
          .cloned()
          .collect(),
      );
    }
    next_sig.arg_types = sig
      .arg_types
      .iter()
      .map(|t| substitute_self_type(t, &sub, &qualified_self))
      .collect();
    next_sig.rest_type = sig.rest_type.as_ref().map(|t| substitute_self_type(t, &sub, &qualified_self));
    next_sig.return_type = substitute_self_type(&sig.return_type, &sub, &qualified_self);
    *schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(next_sig)));
  }
}

pub(in crate::typed_ir) fn lower_runtime_impl_def(impl_def: &CalcitImpl, compiled: &program::CompiledProgram) -> TypedImplDef {
  let mut methods = Vec::with_capacity(impl_def.fields.len());
  for (field, val) in impl_def.fields.iter().zip(impl_def.values.iter()) {
    let mut scope = HashMap::new();
    let mut method_expr = lower_expr(val, &mut scope, compiled);
    specialize_impl_method_self(&mut method_expr);
    methods.push((field.clone(), method_expr));
  }
  TypedImplDef {
    name: impl_def.name.clone(),
    origin: impl_def.origin.clone(),
    methods,
  }
}

/// Replace `Self` in an impl method lambda with its concrete receiver type: the declared first
/// parameter when it is already concrete, otherwise the receiver type evidenced by the body.
fn specialize_impl_method_self(method: &mut TypedExpr) {
  let TypedExprKind::Lambda(typed_fn) = &mut method.kind else {
    return;
  };
  let Some(p0) = typed_fn.params.first() else {
    return;
  };
  let concrete = if is_self_or_unresolved_impl_ty(&p0.ty) {
    let (sym, idx) = (p0.sym.clone(), p0.idx);
    typed_fn
      .body
      .iter()
      .find_map(|e| find_concrete_local_type_in_typed_expr(e, &sym, idx))
  } else {
    Some(p0.ty.clone())
  };
  let Some(concrete) = concrete.filter(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic))
  else {
    return;
  };
  let mut sub: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  sub.insert(Arc::from("Self"), concrete.clone());
  sub.insert(Arc::from("'Self"), concrete.clone());
  substitute_self_in_typed_fn(typed_fn, &sub, &concrete);
  method.ty = substitute_self_type(&method.ty, &sub, &concrete);
}

pub(super) fn lower_impl_new_form(ns: &str, name: &str, items: &CalcitList, compiled: &program::CompiledProgram) -> TypedImplDef {
  let origin = items
    .get(1)
    .and_then(|origin_expr| resolve_trait_def_from_expr(origin_expr, compiled))
    .or_else(|| match program::lookup_runtime_ready(ns, name) {
      Some(Calcit::Impl(imp)) => imp.origin.clone(),
      _ => None,
    });
  let impl_name = origin.as_ref().map(|t| t.name.clone()).unwrap_or_else(|| EdnTag(Arc::from(name)));
  let mut methods = Vec::new();
  for item in items.iter().skip(2) {
    if let Some((field_tag, raw_method)) = extract_impl_method_pair(item) {
      if field_tag.ref_str() == "&associated-types" {
        continue;
      }
      let mut scope = HashMap::new();
      let method_expr = match raw_method {
        Calcit::List(fn_items) if matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
          let method_schema = origin
            .as_ref()
            .and_then(|t| lookup_trait_method_type(t, field_tag.ref_str()))
            .unwrap_or_else(|| DYNAMIC_TYPE.clone());
          let lambda = lower_fn_form(fn_items, &method_schema, TypedExportKind::Normal, compiled);
          TypedExpr {
            ty: fn_type_from_typed_fn(&lambda),
            kind: TypedExprKind::Lambda(lambda),
            location: None,
          }
        }
        _ => lower_expr(raw_method, &mut scope, compiled),
      };
      let mut method_expr = method_expr;
      specialize_impl_method_self(&mut method_expr);
      methods.push((field_tag, method_expr));
    }
  }
  TypedImplDef {
    name: impl_name,
    origin,
    methods,
  }
}

fn extract_impl_method_pair(item: &Calcit) -> Option<(EdnTag, &Calcit)> {
  let (raw_field, raw_method) = match item {
    Calcit::Enum(enum_val) if enum_val.extra.len() == 1 => (enum_val.tag.as_ref(), enum_val.extra.first()?),
    Calcit::List(pair) if pair.len() == 2 => (pair.first()?, pair.get(1)?),
    Calcit::List(triple)
      if triple.len() == 3 && matches!(triple.first(), Some(Calcit::Proc(CalcitProc::List | CalcitProc::NativeEnum))) =>
    {
      (triple.get(1)?, triple.get(2)?)
    }
    _ => return None,
  };
  let field_tag = extract_tag_from_calcit(raw_field)?;
  Some((field_tag, raw_method))
}

pub(in crate::typed_ir) fn extract_tag_from_calcit(val: &Calcit) -> Option<EdnTag> {
  match val {
    Calcit::Tag(t) => Some(t.clone()),
    Calcit::Method(name, _) | Calcit::Str(name) | Calcit::Symbol { sym: name, .. } => {
      Some(EdnTag(Arc::from(name.trim_start_matches('.'))))
    }
    Calcit::List(xs) if xs.len() == 2 && matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) => match xs.get(1) {
      Some(Calcit::Symbol { sym, .. } | Calcit::Str(sym)) => Some(EdnTag(Arc::from(sym.trim_start_matches('.')))),
      Some(Calcit::Tag(t)) => Some(t.clone()),
      _ => None,
    },
    _ => None,
  }
}
