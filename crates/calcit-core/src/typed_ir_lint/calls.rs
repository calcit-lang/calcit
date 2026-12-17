//! Direct call, `try`/`catch`, spread call, and data-shape intrinsic verification.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

use crate::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation as Ty, FnOpenReason};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind as Kind, TypedFn, TypedLiteral};

use super::CoreLintErrorKind as ErrKind;
use super::defs::Linter;
use super::env::CoreLintEnv;
use super::stdlib::CORE_STDLIB_INDEX;
use super::subtype::{contains_dynamic_type, fn_type_from_typed_fn};

pub(super) fn proc_forwarder_arity(func: &TypedFn) -> Option<crate::calcit::ProcArity> {
  if func.rest_param.is_some() || func.body.len() != 1 {
    return None;
  }
  let Kind::CallProc { proc, args } = &func.body[0].kind else {
    return None;
  };
  let n = func.params.len();
  if args.len() != n
    || !args
      .iter()
      .zip(&func.params)
      .all(|(a, p)| matches!(&a.kind, Kind::Local { sym, idx } if *sym == p.sym && *idx == p.idx))
  {
    return None;
  }
  let arity = proc.arity()?;
  (arity.min < n && arity.max.is_none_or(|m| m >= n)).then_some(crate::calcit::ProcArity {
    min: arity.min,
    max: Some(n),
  })
}

fn def_fn_type(env: &CoreLintEnv<'_>, def: &crate::typed_ir::TypedDef, ns: &str, f: &TypedFn) -> Arc<Ty> {
  if env.resolve_to_fn(&def.schema, ns).is_some() {
    def.schema.clone()
  } else {
    fn_type_from_typed_fn(f)
  }
}

pub(super) fn lookup_global_value_type(env: &CoreLintEnv<'_>, ns: &str, def_name: &str) -> Option<Arc<Ty>> {
  let key = (Arc::from(ns), Arc::from(def_name));
  let full = format!("{ns}/{def_name}");
  let found = if let Some(def) = env.defs.get(&key) {
    match &def.kind {
      TypedDefKind::Function(f) => def_fn_type(env, def, ns, f),
      TypedDefKind::GlobalRef { value_ty, .. } => Arc::new(Ty::Ref(value_ty.clone(), Default::default())),
      TypedDefKind::StructDef(s) => Arc::new(Ty::StructDef(s.clone())),
      TypedDefKind::EnumDef(e) => Arc::new(Ty::EnumDef(e.clone())),
      TypedDefKind::TraitDef(t) => Arc::new(Ty::trait_bound(t.clone())),
      TypedDefKind::ImplDef(_) => def.schema.clone(),
      TypedDefKind::Const(e) => {
        if let Some(t) = env.traits.get(&full) {
          Arc::new(Ty::trait_bound(t.clone()))
        } else if !matches!(def.schema.as_ref(), Ty::Dynamic)
          && (contains_dynamic_type(&e.ty) || !env.is_subtype(&e.ty, &def.schema, ns))
        {
          def.schema.clone()
        } else {
          e.ty.clone()
        }
      }
    }
  } else {
    let idx = &*CORE_STDLIB_INDEX;
    idx
      .structs
      .get(&full)
      .map(|s| Arc::new(Ty::StructDef(s.clone())))
      .or_else(|| idx.enums.get(&full).map(|e| Arc::new(Ty::EnumDef(e.clone()))))
      .or_else(|| idx.traits.get(&full).map(|t| Arc::new(Ty::trait_bound(t.clone()))))
      .or_else(|| idx.schemas.get(&key).cloned())
      .or_else(|| {
        (ns != CORE_NS && ns != "calcit.internal")
          .then(|| env.external_schemas.get(&key).cloned())
          .flatten()
      })?
  };
  if ns == CORE_NS
    && let Ty::Fn(sig) = found.as_ref()
    && sig.runtime_arity.is_none()
    && let Some(Ty::Fn(cs)) = CORE_STDLIB_INDEX.schemas.get(&key).map(Arc::as_ref)
    && cs.runtime_arity.is_some()
    && cs.arg_types.len() == sig.arg_types.len()
  {
    let mut s = sig.as_ref().clone();
    s.runtime_arity = cs.runtime_arity;
    return Some(Arc::new(Ty::Fn(Arc::new(s))));
  }
  Some(found)
}

fn has_never(tys: &[Arc<Ty>]) -> bool {
  tys.iter().any(|t| matches!(t.as_ref(), Ty::Never))
}

fn spread_list_args(fixed: &[Arc<Ty>], elem: &Arc<Ty>) -> Vec<Arc<Ty>> {
  let mut out = fixed.to_vec();
  if !matches!(elem.as_ref(), Ty::Never) {
    out.push(elem.clone());
  }
  out
}

#[derive(Clone, Copy)]
pub(super) struct CallLintArgs<'a> {
  pub(super) raw_args: Option<&'a [TypedExpr]>,
  pub(super) arg_tys: &'a [Arc<Ty>],
  pub(super) scope: &'a HashMap<(Arc<str>, u16), Arc<Ty>>,
}

impl<'a> CallLintArgs<'a> {
  pub(super) fn new(raw_args: Option<&'a [TypedExpr]>, arg_tys: &'a [Arc<Ty>], scope: &'a HashMap<(Arc<str>, u16), Arc<Ty>>) -> Self {
    Self { raw_args, arg_tys, scope }
  }
}

impl Linter<'_, '_> {
  pub(super) fn verify_direct_call(
    &mut self,
    callee_ns: &str,
    callee_def: &str,
    call_args: CallLintArgs<'_>,
    hint: &Arc<Ty>,
    label: &str,
  ) -> Option<Arc<Ty>> {
    let CallLintArgs { raw_args, arg_tys, .. } = call_args;
    let (env, ns) = (self.env, self.ns);
    if callee_ns == CORE_NS {
      match callee_def {
        "println" | "echo" | "eprintln" => return Some(Arc::new(Ty::Unit)),
        "&call-spread" => {
          if let Some(Kind::ListLiteral { elements, .. }) = raw_args.and_then(|rs| rs.last()).map(|e| &e.kind)
            && !arg_tys.is_empty()
          {
            let mut exact = arg_tys.to_vec();
            *exact.last_mut().expect("non-empty") = Arc::new(Ty::Tuple(Arc::new(elements.iter().map(|e| e.ty.clone()).collect())));
            return self.verify_call_spread_direct_call(&exact, hint, label);
          }
          return self.verify_call_spread_direct_call(arg_tys, hint, label);
        }
        "&assert-numeric" => {
          if !self.check_arity(label, arg_tys.len(), 1, Some(1)) {
            return None;
          }
          if !matches!(env.unfold_type_alias(hint, ns).as_ref(), Ty::Numeric(_)) {
            return self.fail_expect_type(label, hint, "refined `Numeric`");
          }
          if !matches!(
            env.unfold_type_alias(&arg_tys[0], ns).as_ref(),
            Ty::Number | Ty::Numeric(_) | Ty::Never
          ) {
            self.expect_type(label, &arg_tys[0], "`Number` or `Numeric`");
          }
          return Some(hint.clone());
        }
        "&try-catch" | "&try-catch-async" => return self.verify_try_catch_direct_call(arg_tys, hint, label),
        "&method-spread" | "&apply-proc" => return self.verify_spread_intrinsic_direct_call(callee_def, call_args, hint, label),
        "parse-cirru-edn-as" | "try-parse-cirru-edn-as" | "decode-map-as" | "try-decode-map-as" | "encode-map-as" => {
          if !self.check_arity(label, arg_tys.len(), 2, Some(2)) {
            return None;
          }
          if callee_def.contains("parse-cirru-edn") {
            self.check_subtype_desc(&arg_tys[0], &Ty::String, &format!("`{callee_def}` input"));
          }
          self.check_subtype_desc(&arg_tys[1], &Ty::String, &format!("`{callee_def}` shape descriptor"));
          return (self.allow_decode_dyn || !contains_dynamic_type(hint)).then(|| hint.clone());
        }
        "update" if arg_tys.len() == 3 => {
          let cb = env
            .resolve_to_fn(&arg_tys[2], ns)
            .or_else(|| self.fail_expect_type("`update`", &arg_tys[2], "unary callback `Fn`"))?;
          let ar = cb.call_arity();
          let ok = self.check_arity("`update` callback", 1, ar.min, ar.max) && (self.allow_decode_dyn || !contains_dynamic_type(hint));
          return ok.then(|| hint.clone());
        }
        "includes?" if arg_tys.len() == 2 && matches!(env.unfold_type_alias(&arg_tys[0], ns).as_ref(), Ty::Tuple(_)) => {
          if !self.allow_decode_dyn && (contains_dynamic_type(&arg_tys[0]) || contains_dynamic_type(&arg_tys[1])) {
            let (a, b) = (arg_tys[0].to_brief_string(), arg_tys[1].to_brief_string());
            self.dyn_err(format!("`includes?` compares unsealed dynamic operands `{a}` and `{b}`"));
          }
          return Some(Arc::new(Ty::Bool));
        }
        _ => {}
      }
    }

    let key = (Arc::from(callee_ns), Arc::from(callee_def));
    let is_core = callee_ns == CORE_NS || callee_ns == "calcit.internal";
    if !env.defs.contains_key(&key)
      && is_core
      && let Ok(proc) = CalcitProc::from_str(callee_def)
      && proc.has_type_signature()
    {
      return self.verify_proc_call(proc, call_args, hint, label);
    }

    let (fn_sig, is_stdlib) = if let Some(def) = env.defs.get(&key) {
      let fn_ty = match &def.kind {
        TypedDefKind::Function(f) => def_fn_type(env, def, callee_ns, f),
        TypedDefKind::Const(c) => c.ty.clone(),
        _ => return self.fail_type(format!("{label} targets non-callable definition `{callee_ns}/{callee_def}`")),
      };
      let desc = format!("{label} callee `{callee_ns}/{callee_def}`");
      (
        env
          .resolve_to_fn(&fn_ty, callee_ns)
          .or_else(|| self.fail_expect_type(&desc, &fn_ty, "`Fn` schema"))?,
        false,
      )
    } else if let Some(cs) = CORE_STDLIB_INDEX.schemas.get(&key) {
      let desc = format!("{label} stdlib `{callee_ns}/{callee_def}`");
      (
        env
          .resolve_to_fn(cs, CORE_NS)
          .or_else(|| self.fail_expect_type(&desc, cs, "callable `Fn`"))?,
        true,
      )
    } else if !is_core
      && let Some(ext) = env.external_schemas.get(&key)
      && let Some(sig) = env.resolve_to_fn(ext, callee_ns)
      && (!contains_dynamic_type(ext)
        || (self.js_target_mode && sig.open_reason.0 == Some(FnOpenReason::Decode) && !contains_dynamic_type(&sig.return_type)))
    {
      (sig, false)
    } else {
      return self.fail(
        ErrKind::UnresolvedGlobal,
        format!("unresolved direct call target `{callee_ns}/{callee_def}`"),
      );
    };

    let ret = self.check_fn_signature_call(&fn_sig, None, is_stdlib, arg_tys, hint, label)?;
    if is_stdlib
      && callee_ns == CORE_NS
      && let Ty::List(elem_ty) = env.unfold_type_alias(&ret, ns).as_ref()
    {
      let homo = |ty: &Arc<Ty>| match env.unfold_type_alias(ty, ns).as_ref() {
        Ty::Tuple(slots) if Ty::homogeneous_tuple_item(slots).is_some() => Some(slots.len()),
        _ => None,
      };
      let out_len = match callee_def {
        "map" | "&list:map" | "map-indexed" if arg_tys.len() == 2 => homo(&arg_tys[0]),
        "zip-with" if arg_tys.len() == 3 => homo(&arg_tys[0]).zip(homo(&arg_tys[1])).map(|(a, b)| a.min(b)),
        _ => None,
      };
      if let Some(len) = out_len {
        return Some(Arc::new(Ty::Tuple(Arc::new(vec![elem_ty.clone(); len]))));
      }
    }
    Some(ret)
  }

  fn verify_try_catch_direct_call(&mut self, arg_tys: &[Arc<Ty>], hint: &Arc<Ty>, label: &str) -> Option<Arc<Ty>> {
    if !self.check_arity(label, arg_tys.len(), 2, Some(2)) || contains_dynamic_type(hint) {
      return None;
    }
    let thunk = arg_tys[0]
      .resolve_to_fn()
      .or_else(|| self.fail_expect_type(&format!("{label} body thunk"), &arg_tys[0], "`Fn`"))?;
    if !thunk.arg_types.is_empty() {
      return self.fail_arity(format!("{label} body thunk must take 0 arguments, got {}", thunk.arg_types.len()));
    }
    if matches!(self.env.unfold_type_alias(&arg_tys[1], self.ns).as_ref(), Ty::Never) {
      return Some(thunk.return_type.clone());
    }
    let handler = arg_tys[1]
      .resolve_to_fn()
      .or_else(|| self.fail_expect_type(&format!("{label} handler"), &arg_tys[1], "`Fn`"))?;
    let h_ret = self.check_fn_signature_call(&handler, None, false, &[Arc::new(Ty::String)], hint, &format!("{label} handler"))?;
    let b_ret = &thunk.return_type;
    if let Some(joined) = self.env.join_types(b_ret, &h_ret, self.ns).filter(|j| !contains_dynamic_type(j)) {
      return Some(joined);
    }
    if !contains_dynamic_type(b_ret)
      && !contains_dynamic_type(&h_ret)
      && self.env.is_subtype(b_ret, hint, self.ns)
      && self.env.is_subtype(&h_ret, hint, self.ns)
    {
      return Some(hint.clone());
    }
    let (bb, hb) = (b_ret.to_brief_string(), h_ret.to_brief_string());
    self.fail_type(format!("incompatible `try` body (`{bb}`) and handler (`{hb}`) return types"))
  }

  pub(super) fn verify_call_spread_direct_call(&mut self, arg_tys: &[Arc<Ty>], hint: &Arc<Ty>, label: &str) -> Option<Arc<Ty>> {
    if !self.check_arity(label, arg_tys.len(), 2, None) {
      return None;
    }
    let (env, ns) = (self.env, self.ns);
    let (callee_ty, fixed, spread_ty) = (&arg_tys[0], &arg_tys[1..arg_tys.len() - 1], &arg_tys[arg_tys.len() - 1]);
    let (u_callee, u_spread) = (env.unfold_type_alias(callee_ty, ns), env.unfold_type_alias(spread_ty, ns));
    let tail_desc = format!("{label} spread tail");
    if self.allow_decode_dyn && (matches!(u_callee.as_ref(), Ty::Dynamic) || u_callee.is_any_fn_family()) {
      if has_never(fixed) || matches!(u_spread.as_ref(), Ty::Never) {
        return Some(Arc::new(Ty::Never));
      }
      if matches!(u_spread.as_ref(), Ty::List(_) | Ty::Tuple(_) | Ty::Dynamic) {
        return Some(Arc::new(Ty::Dynamic));
      }
      return self.fail_expect_type(&tail_desc, spread_ty, "`List<T>` or `Tuple`");
    }
    let fn_sig = env
      .resolve_to_fn(callee_ty, ns)
      .or_else(|| self.fail_expect_type(&format!("{label} target"), callee_ty, "closed `Fn` type"))?;
    let synth_args = match u_spread.as_ref() {
      Ty::Tuple(slots) => fixed.iter().chain(slots.iter()).cloned().collect::<Vec<_>>(),
      Ty::List(elem) if !fn_sig.cases.is_empty() => {
        if !fn_sig
          .cases
          .iter()
          .any(|c| c.rest_type.is_some() || fixed.len() <= c.arg_types.len())
        {
          let (fl, cl) = (fixed.len(), fn_sig.cases.len());
          return self.fail_arity(format!(
            "{label} passes {fl} fixed argument(s), exceeding all {cl} overload case(s)"
          ));
        }
        spread_list_args(fixed, elem)
      }
      Ty::List(elem) => {
        if fn_sig.rest_type.is_none() && fixed.len() > fn_sig.arg_types.len() {
          let (fl, al) = (fixed.len(), fn_sig.arg_types.len());
          return self.fail_arity(format!("{label} passes {fl} fixed argument(s) to function expecting at most {al}"));
        }
        let mut args = fixed.to_vec();
        args.extend(std::iter::repeat_n(
          elem.clone(),
          fn_sig.arg_types.len().saturating_sub(fixed.len()),
        ));
        if fn_sig.rest_type.is_some() && !matches!(elem.as_ref(), Ty::Never) {
          args.push(elem.clone());
        }
        args
      }
      _ => return self.fail_expect_type(&tail_desc, spread_ty, "`List<T>` or `Tuple`"),
    };
    self.check_fn_signature_call(&fn_sig, None, false, &synth_args, hint, label)
  }

  fn verify_spread_intrinsic_direct_call(
    &mut self,
    callee_def: &str,
    call_args: CallLintArgs<'_>,
    hint: &Arc<Ty>,
    label: &str,
  ) -> Option<Arc<Ty>> {
    let CallLintArgs { raw_args, arg_tys, scope } = call_args;
    if !self.check_arity(label, arg_tys.len(), 2, None)
      || !self.check_subtype(&arg_tys[0], &Ty::String, || {
        format!(
          "{label} target name must synthesize `String`, got `{}`",
          arg_tys[0].to_brief_string()
        )
      })
    {
      return None;
    }
    let (fixed, spread_ty) = (&arg_tys[1..arg_tys.len() - 1], &arg_tys[arg_tys.len() - 1]);
    let u_spread = self.env.unfold_type_alias(spread_ty, self.ns);
    if !matches!(u_spread.as_ref(), Ty::List(_) | Ty::Tuple(_) | Ty::Never) {
      return self.fail_type(format!(
        "{label} spread tail must be `List<T>` or `Tuple`, got `{}`",
        spread_ty.to_brief_string()
      ));
    }
    if contains_dynamic_type(hint) {
      return None;
    }
    let is_method = callee_def == "&method-spread";
    let Some(target) = raw_args.and_then(|a| a.first()).and_then(|e| match &e.kind {
      Kind::Literal(TypedLiteral::Str(s)) => Some(s.as_ref()),
      _ => None,
    }) else {
      let role = if is_method { "method" } else { "proc" };
      return self.fail_type(format!("{label} target must be a string literal {role} name"));
    };
    let proc = if is_method {
      None
    } else if let Ok(p) = target.parse::<CalcitProc>() {
      Some(p)
    } else {
      return self.fail_type(format!("`&apply-proc` targets unknown proc `{target}`"));
    };
    if has_never(fixed) || (is_method && matches!(u_spread.as_ref(), Ty::Never)) {
      return Some(Arc::new(Ty::Never));
    }

    let (all_args, unpacked_raw, is_tuple) = match u_spread.as_ref() {
      Ty::Tuple(slots) => {
        let all: Vec<_> = fixed.iter().chain(slots.iter()).cloned().collect();
        if has_never(&all) {
          return Some(Arc::new(Ty::Never));
        }
        let raw = raw_args.and_then(|ra| {
          let Kind::TupleLiteral { elements } = &ra.last()?.kind else {
            return None;
          };
          (elements.len() == slots.len() && ra.len() >= 2)
            .then(|| ra[1..ra.len() - 1].iter().chain(elements.iter()).cloned().collect::<Vec<_>>())
        });
        (all, raw, true)
      }
      Ty::List(elem) => {
        if is_method && fixed.is_empty() {
          return if matches!(elem.as_ref(), Ty::Never) {
            self.fail_arity(format!("{label} requires a receiver argument"))
          } else {
            Some(hint.clone())
          };
        }
        (spread_list_args(fixed, elem), None, false)
      }
      _ => return Some(hint.clone()),
    };

    let synth_opt = if is_method {
      let Some((recv, m_args)) = all_args.split_first() else {
        return self.fail_arity(format!("{label} requires a receiver argument"));
      };
      if !is_tuple && contains_dynamic_type(recv) {
        return self.fail(
          ErrKind::DynamicLeakage,
          format!("{label} receiver `{}` contains `Dynamic`", recv.to_brief_string()),
        );
      }
      Some((self.verify_method_call(recv, target, m_args, hint)?, true))
    } else {
      let proc = proc.expect("proc checked");
      if is_tuple {
        if proc == CalcitProc::List && matches!(self.env.unfold_type_alias(hint, self.ns).as_ref(), Ty::Tuple(_)) {
          Some((Arc::new(Ty::Tuple(Arc::new(all_args))), false))
        } else {
          let call = CallLintArgs::new(unpacked_raw.as_deref(), &all_args, scope);
          Some((self.verify_proc_call(proc, call, hint, label)?, true))
        }
      } else {
        if let Some(max) = proc.arity().and_then(|a| a.max)
          && fixed.len() > max
        {
          let fl = fixed.len();
          return self.fail_arity(format!(
            "{label} passes {fl} fixed argument(s) to `{target}` expecting at most {max}"
          ));
        }
        if matches!(proc, CalcitProc::List | CalcitProc::Set) {
          let elem = self.join_homogeneous_elements(label, &all_args)?;
          Some((
            Arc::new(if proc == CalcitProc::List { Ty::List(elem) } else { Ty::Set(elem) }),
            false,
          ))
        } else if let Some(cs) = CORE_STDLIB_INDEX.schemas.get(&(Arc::from(CORE_NS), Arc::from(proc.as_ref())))
          && cs.resolve_to_fn().is_some()
          && !contains_dynamic_type(cs)
        {
          let call: Vec<_> = std::iter::once(cs.clone())
            .chain(fixed.iter().cloned())
            .chain([spread_ty.clone()])
            .collect();
          Some((self.verify_call_spread_direct_call(&call, hint, label)?, true))
        } else if let Some(sig) = proc.get_type_signature() {
          self.check_proc_type_signature_args(&sig.arg_types, &all_args, true, label);
          (!contains_dynamic_type(&sig.return_type) && !sig.return_type.contains_type_var()).then(|| (sig.return_type.clone(), false))
        } else {
          None
        }
      }
    };

    match synth_opt {
      Some((ret, true)) if contains_dynamic_type(&ret) || ret.contains_type_var() => Some(hint.clone()),
      Some((ret, _)) => self.check_subtype_desc(&ret, hint, label).then_some(ret),
      None => Some(hint.clone()),
    }
  }
}
