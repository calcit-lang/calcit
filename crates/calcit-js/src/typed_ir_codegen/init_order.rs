//! Static initialization dependency analysis and topological ordering of module value definitions.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use calcit_core::calcit::CORE_NS;
use calcit_core::typed_ir::{TypedDef, TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedJsHostOp, TypedLiteral, TypedTypeValue};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum StaticLitKey {
  Unit,
  Nil,
  Bool(bool),
  NumberBits(u64),
  Str(Arc<str>),
  Tag(Arc<str>),
  Buffer(Arc<[u8]>),
}

impl StaticLitKey {
  fn from_lit(lit: &TypedLiteral) -> Self {
    match lit {
      TypedLiteral::Unit => Self::Unit,
      TypedLiteral::Nil => Self::Nil,
      TypedLiteral::Bool(b) => Self::Bool(*b),
      TypedLiteral::Number(n) => Self::NumberBits(if *n == 0.0 { 0.0_f64.to_bits() } else { n.to_bits() }),
      TypedLiteral::Str(s) => Self::Str(s.clone()),
      TypedLiteral::Tag(t) => Self::Tag(Arc::from(t.ref_str())),
      TypedLiteral::Buffer(b) => Self::Buffer(b.clone()),
    }
  }
}

type FnMemoKey = (Arc<str>, Vec<(u16, StaticLitKey)>);

#[derive(Clone, Default)]
struct InitDeps {
  must: HashSet<Arc<str>>,
  may: HashSet<Arc<str>>,
  may_abrupt: bool,
  always_abrupt: bool,
}

impl InitDeps {
  fn record_read(&mut self, sym: Arc<str>) {
    if self.always_abrupt {
      return;
    }
    if self.may_abrupt {
      if !self.must.contains(&sym) {
        self.may.insert(sym);
      }
    } else {
      self.may.remove(&sym);
      self.must.insert(sym);
    }
  }

  fn may_extend_reads(&mut self, other: &InitDeps) {
    for sym in other.must.iter().chain(other.may.iter()) {
      if !self.must.contains(sym) {
        self.may.insert(sym.clone());
      }
    }
  }

  fn seq_extend(&mut self, other: InitDeps) {
    if self.always_abrupt {
      return;
    }
    if self.may_abrupt {
      self.may_extend_reads(&other);
    } else {
      for sym in other.must {
        self.may.remove(&sym);
        self.must.insert(sym);
      }
      for sym in other.may {
        if !self.must.contains(&sym) {
          self.may.insert(sym);
        }
      }
    }
    self.always_abrupt = other.always_abrupt;
    self.may_abrupt |= other.may_abrupt || other.always_abrupt;
  }

  fn may_extend(&mut self, other: InitDeps) {
    if !self.always_abrupt {
      self.may_extend_reads(&other);
    }
  }
}

fn expr_contains_recur(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::Recur(_) => true,
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Let { init, body, .. } => expr_contains_recur(init) || body.iter().any(expr_contains_recur),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_contains_recur(cond) || expr_contains_recur(then_branch) || expr_contains_recur(else_branch),
    TypedExprKind::Do(items)
    | TypedExprKind::CallDirect { args: items, .. }
    | TypedExprKind::CallProc { args: items, .. }
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::SetLiteral { elements: items, .. } => items.iter().any(expr_contains_recur),
    TypedExprKind::CallDynamic { callee, args } => expr_contains_recur(callee) || args.iter().any(expr_contains_recur),
    TypedExprKind::CallMethod { receiver, args, .. } => expr_contains_recur(receiver) || args.iter().any(expr_contains_recur),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_contains_recur(trait_ref) || expr_contains_recur(receiver) || args.iter().any(expr_contains_recur),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains_recur(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_contains_recur(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_contains_recur(target) || updates.iter().any(|u| expr_contains_recur(&u.value))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => expr_contains_recur(scrutinee) || arms.iter().any(|a| expr_contains_recur(&a.body)),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_contains_recur(k) || expr_contains_recur(v)),
    TypedExprKind::ResetRef { target, value } => expr_contains_recur(target) || expr_contains_recur(value),
    TypedExprKind::JsHostBoundary(op) => {
      let mut found = false;
      op.for_each_child(|child| {
        if expr_contains_recur(child) {
          found = true;
        }
      });
      found
    }
  }
}

fn collect_immutable_module_refs(module_ns: &Arc<str>, module_defs: &BTreeMap<Arc<str>, TypedDef>) -> HashSet<Arc<str>> {
  let mut candidates: HashSet<Arc<str>> = module_defs
    .iter()
    .filter(|(_, def)| matches!(def.kind, TypedDefKind::GlobalRef { .. }))
    .map(|(name, _)| name.clone())
    .collect();
  if candidates.is_empty() {
    return candidates;
  }
  fn scan_expr(expr: &TypedExpr, module_ns: &Arc<str>, candidates: &mut HashSet<Arc<str>>) {
    match &expr.kind {
      TypedExprKind::CallProc {
        proc: calcit_core::calcit::CalcitProc::AtomDeref,
        args,
      } if args.len() == 1 => {
        if !matches!(&args[0].kind, TypedExprKind::GlobalRef { ns, .. } if ns == module_ns) {
          scan_expr(&args[0], module_ns, candidates);
        }
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "deref" && args.len() == 1 => {
        if !matches!(&args[0].kind, TypedExprKind::GlobalRef { ns, .. } if ns == module_ns) {
          scan_expr(&args[0], module_ns, candidates);
        }
      }
      TypedExprKind::GlobalRef { ns, def, .. } => {
        if ns == module_ns {
          candidates.remove(def);
        }
      }
      TypedExprKind::Lambda(f) => {
        for b in &f.body {
          scan_expr(b, module_ns, candidates);
        }
      }
      TypedExprKind::Let { init, body, .. } => {
        scan_expr(init, module_ns, candidates);
        for b in body {
          scan_expr(b, module_ns, candidates);
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        scan_expr(cond, module_ns, candidates);
        scan_expr(then_branch, module_ns, candidates);
        scan_expr(else_branch, module_ns, candidates);
      }
      TypedExprKind::Do(items)
      | TypedExprKind::Recur(items)
      | TypedExprKind::CallDirect { args: items, .. }
      | TypedExprKind::CallProc { args: items, .. }
      | TypedExprKind::EnumConstruct { payloads: items, .. }
      | TypedExprKind::ListLiteral { elements: items, .. }
      | TypedExprKind::TupleLiteral { elements: items }
      | TypedExprKind::SetLiteral { elements: items, .. } => {
        for item in items {
          scan_expr(item, module_ns, candidates);
        }
      }
      TypedExprKind::CallDynamic { callee, args } => {
        scan_expr(callee, module_ns, candidates);
        for a in args {
          scan_expr(a, module_ns, candidates);
        }
      }
      TypedExprKind::CallMethod { receiver, args, .. } => {
        scan_expr(receiver, module_ns, candidates);
        for a in args {
          scan_expr(a, module_ns, candidates);
        }
      }
      TypedExprKind::TraitCall {
        trait_ref, receiver, args, ..
      } => {
        scan_expr(trait_ref, module_ns, candidates);
        scan_expr(receiver, module_ns, candidates);
        for a in args {
          scan_expr(a, module_ns, candidates);
        }
      }
      TypedExprKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          scan_expr(v, module_ns, candidates);
        }
      }
      TypedExprKind::StructFieldGet { target, .. }
      | TypedExprKind::TupleNth { tuple: target, .. }
      | TypedExprKind::DynBox { value: target, .. }
      | TypedExprKind::AnyBox { value: target, .. }
      | TypedExprKind::AnyDowncast { boxed: target, .. } => scan_expr(target, module_ns, candidates),
      TypedExprKind::StructFieldUpdate { target, updates } => {
        scan_expr(target, module_ns, candidates);
        for u in updates {
          scan_expr(&u.value, module_ns, candidates);
        }
      }
      TypedExprKind::Match { scrutinee, arms, .. } => {
        scan_expr(scrutinee, module_ns, candidates);
        for a in arms {
          scan_expr(&a.body, module_ns, candidates);
        }
      }
      TypedExprKind::MapLiteral { entries, .. } => {
        for (k, v) in entries {
          scan_expr(k, module_ns, candidates);
          scan_expr(v, module_ns, candidates);
        }
      }
      TypedExprKind::ResetRef { target, value } => {
        scan_expr(target, module_ns, candidates);
        scan_expr(value, module_ns, candidates);
      }
      TypedExprKind::JsHostBoundary(op) => {
        op.for_each_child(|child| scan_expr(child, module_ns, candidates));
      }
      TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
    }
  }
  for def in module_defs.values() {
    match &def.kind {
      TypedDefKind::Function(f) => {
        for b in &f.body {
          scan_expr(b, module_ns, &mut candidates);
        }
      }
      TypedDefKind::Const(init) => scan_expr(init, module_ns, &mut candidates),
      TypedDefKind::GlobalRef { init, .. } => scan_expr(init, module_ns, &mut candidates),
      _ => {}
    }
  }
  candidates
}

struct InitAnalysisCtx<'a> {
  module_ns: &'a Arc<str>,
  module_defs: &'a BTreeMap<Arc<str>, TypedDef>,
  immutable_refs: HashSet<Arc<str>>,
  fn_memo: HashMap<FnMemoKey, InitDeps>,
  eval_memo: HashMap<FnMemoKey, Option<TypedLiteral>>,
  active_eval_fns: HashSet<Arc<str>>,
  active_eval_defs: HashSet<Arc<str>>,
}

impl<'a> InitAnalysisCtx<'a> {
  fn new(module_ns: &'a Arc<str>, module_defs: &'a BTreeMap<Arc<str>, TypedDef>) -> Self {
    let immutable_refs = collect_immutable_module_refs(module_ns, module_defs);
    Self {
      module_ns,
      module_defs,
      immutable_refs,
      fn_memo: HashMap::new(),
      eval_memo: HashMap::new(),
      active_eval_fns: HashSet::new(),
      active_eval_defs: HashSet::new(),
    }
  }

  fn eval_seq_literal(
    &mut self,
    items: &[TypedExpr],
    const_env: &HashMap<(Arc<str>, u16), TypedLiteral>,
    depth: usize,
  ) -> (Option<TypedLiteral>, bool) {
    if items.is_empty() {
      return (Some(TypedLiteral::Unit), false);
    }
    let mut last = None;
    let mut saw_cycle = false;
    for item in items {
      let (val, c) = self.eval_literal_inner(item, const_env, depth);
      saw_cycle |= c;
      match val {
        Some(v) => last = Some(v),
        None => return (None, saw_cycle),
      }
    }
    (last, saw_cycle)
  }

  fn eval_literal(&mut self, expr: &TypedExpr, const_env: &HashMap<(Arc<str>, u16), TypedLiteral>) -> Option<TypedLiteral> {
    self.eval_literal_inner(expr, const_env, 0).0
  }

  fn eval_bool(&mut self, expr: &TypedExpr, const_env: &HashMap<(Arc<str>, u16), TypedLiteral>) -> Option<bool> {
    self.eval_bool_inner(expr, const_env, 0).0
  }

  fn eval_bool_inner(
    &mut self,
    expr: &TypedExpr,
    const_env: &HashMap<(Arc<str>, u16), TypedLiteral>,
    depth: usize,
  ) -> (Option<bool>, bool) {
    let (lit_opt, c) = self.eval_literal_inner(expr, const_env, depth);
    if let Some(lit) = lit_opt {
      return (
        Some(match lit {
          TypedLiteral::Bool(b) => b,
          TypedLiteral::Nil => false,
          _ => true,
        }),
        c,
      );
    }
    (None, c)
  }

  fn eval_literal_inner(
    &mut self,
    expr: &TypedExpr,
    const_env: &HashMap<(Arc<str>, u16), TypedLiteral>,
    depth: usize,
  ) -> (Option<TypedLiteral>, bool) {
    use calcit_core::calcit::CalcitProc as P;
    if depth > 32 {
      return (None, false);
    }
    match &expr.kind {
      TypedExprKind::Literal(lit) => (Some(lit.clone()), false),
      TypedExprKind::Local { sym, idx } => (const_env.get(&(sym.clone(), *idx)).cloned(), false),
      TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => self.eval_literal_inner(value, const_env, depth + 1),
      TypedExprKind::GlobalRef { ns, def, .. } if ns == self.module_ns => {
        if let Some(TypedDef {
          kind: TypedDefKind::Const(init),
          ..
        }) = self.module_defs.get(def)
        {
          if self.active_eval_defs.insert(def.clone()) {
            let res = self.eval_literal_inner(init, &HashMap::new(), depth + 1);
            self.active_eval_defs.remove(def);
            return res;
          }
          return (None, true);
        }
        (None, false)
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let (b_opt, c1) = self.eval_bool_inner(cond, const_env, depth + 1);
        match b_opt {
          Some(true) => {
            let (v, c2) = self.eval_literal_inner(then_branch, const_env, depth + 1);
            (v, c1 || c2)
          }
          Some(false) => {
            let (v, c2) = self.eval_literal_inner(else_branch, const_env, depth + 1);
            (v, c1 || c2)
          }
          None => (None, c1),
        }
      }
      TypedExprKind::Let { binding, init, body } => {
        let (init_val, c1) = self.eval_literal_inner(init, const_env, depth + 1);
        let Some(lit) = init_val else {
          return (None, c1);
        };
        let mut inner = const_env.clone();
        inner.insert((binding.sym.clone(), binding.idx), lit);
        let (b_val, c2) = self.eval_seq_literal(body, &inner, depth + 1);
        (b_val, c1 || c2)
      }
      TypedExprKind::Do(items) => self.eval_seq_literal(items, const_env, depth + 1),
      TypedExprKind::CallDynamic { callee, args } => {
        if let TypedExprKind::Lambda(f) = &callee.kind
          && f.rest_param.is_none()
          && args.len() == f.params.len()
          && !f.body.iter().any(expr_contains_recur)
        {
          let mut callee_consts = HashMap::with_capacity(args.len());
          let mut saw_cycle = false;
          for (param, arg) in f.params.iter().zip(args.iter()) {
            let (v, c) = self.eval_literal_inner(arg, const_env, depth + 1);
            saw_cycle |= c;
            let Some(lit) = v else {
              return (None, saw_cycle);
            };
            callee_consts.insert((param.sym.clone(), param.idx), lit);
          }
          let (res, bc) = self.eval_seq_literal(&f.body, &callee_consts, depth + 1);
          return (res, saw_cycle || bc);
        }
        (None, false)
      }
      TypedExprKind::CallProc { proc, args } => match (proc, args.as_slice()) {
        (P::AtomDeref, [target]) => {
          if let TypedExprKind::GlobalRef { ns, def, .. } = &target.kind
            && ns == self.module_ns
            && self.immutable_refs.contains(def)
            && let Some(TypedDef {
              kind: TypedDefKind::GlobalRef { init, .. },
              ..
            }) = self.module_defs.get(def)
          {
            if self.active_eval_defs.insert(def.clone()) {
              let res = self.eval_literal_inner(init, &HashMap::new(), depth + 1);
              self.active_eval_defs.remove(def);
              return res;
            }
            return (None, true);
          }
          if let TypedExprKind::CallProc {
            proc: P::Ref,
            args: ref_args,
          } = &target.kind
            && ref_args.len() == 1
          {
            return self.eval_literal_inner(&ref_args[0], const_env, depth + 1);
          }
          (None, false)
        }
        (P::Not, [a]) => {
          let (b, c) = self.eval_bool_inner(a, const_env, depth + 1);
          (b.map(|v| TypedLiteral::Bool(!v)), c)
        }
        (P::NativeEquals | P::Identical, [a, b]) => {
          let (la, ca) = self.eval_literal_inner(a, const_env, depth + 1);
          let (lb, cb) = self.eval_literal_inner(b, const_env, depth + 1);
          match (la, lb) {
            (Some(va), Some(vb)) => (
              Some(TypedLiteral::Bool(StaticLitKey::from_lit(&va) == StaticLitKey::from_lit(&vb))),
              ca || cb,
            ),
            _ => (None, ca || cb),
          }
        }
        (P::NativeLessThan | P::NativeGreaterThan | P::NativeAdd | P::NativeMinus | P::NativeMultiply, [a, b]) => {
          let (la, ca) = self.eval_literal_inner(a, const_env, depth + 1);
          let (lb, cb) = self.eval_literal_inner(b, const_env, depth + 1);
          if let (Some(TypedLiteral::Number(na)), Some(TypedLiteral::Number(nb))) = (la, lb) {
            let out = match proc {
              P::NativeLessThan => Some(TypedLiteral::Bool(na < nb)),
              P::NativeGreaterThan => Some(TypedLiteral::Bool(na > nb)),
              P::NativeAdd => (na + nb).is_finite().then_some(TypedLiteral::Number(na + nb)),
              P::NativeMinus => (na - nb).is_finite().then_some(TypedLiteral::Number(na - nb)),
              P::NativeMultiply => (na * nb).is_finite().then_some(TypedLiteral::Number(na * nb)),
              _ => None,
            };
            (out, ca || cb)
          } else {
            (None, ca || cb)
          }
        }
        (P::NilQuestion | P::BoolQuestion | P::NumberQuestion | P::StringQuestion | P::TagQuestion, [a]) => {
          let (la, c) = self.eval_literal_inner(a, const_env, depth + 1);
          let Some(va) = la else {
            return (None, c);
          };
          let res = match proc {
            P::NilQuestion => matches!(va, TypedLiteral::Nil),
            P::BoolQuestion => matches!(va, TypedLiteral::Bool(_)),
            P::NumberQuestion => matches!(va, TypedLiteral::Number(_)),
            P::StringQuestion => matches!(va, TypedLiteral::Str(_)),
            P::TagQuestion => matches!(va, TypedLiteral::Tag(_)),
            _ => false,
          };
          (Some(TypedLiteral::Bool(res)), c)
        }
        (P::NativeGetCalcitBackend | P::NativeGetCalcitRunningMode, []) => {
          let calcit_core::Calcit::Tag(js_tag) = calcit_core::Calcit::tag("js") else {
            unreachable!()
          };
          (Some(TypedLiteral::Tag(js_tag)), false)
        }
        _ => (None, false),
      },
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        if callee_ns.as_ref() == CORE_NS {
          match (callee_def.as_ref(), args.as_slice()) {
            ("deref", [target]) => {
              let synth = TypedExpr {
                ty: expr.ty.clone(),
                kind: TypedExprKind::CallProc {
                  proc: P::AtomDeref,
                  args: vec![target.clone()],
                },
                location: None,
              };
              return self.eval_literal_inner(&synth, const_env, depth + 1);
            }
            ("not", [a]) => {
              let (b, c) = self.eval_bool_inner(a, const_env, depth + 1);
              return (b.map(|v| TypedLiteral::Bool(!v)), c);
            }
            ("=", [a, b]) => {
              let (la, ca) = self.eval_literal_inner(a, const_env, depth + 1);
              let (lb, cb) = self.eval_literal_inner(b, const_env, depth + 1);
              return match (la, lb) {
                (Some(va), Some(vb)) => (
                  Some(TypedLiteral::Bool(StaticLitKey::from_lit(&va) == StaticLitKey::from_lit(&vb))),
                  ca || cb,
                ),
                _ => (None, ca || cb),
              };
            }
            _ => return (None, false),
          }
        }
        if callee_ns == self.module_ns
          && let Some(TypedDef {
            kind: TypedDefKind::Function(f),
            ..
          }) = self.module_defs.get(callee_def)
          && f.rest_param.is_none()
          && args.len() == f.params.len()
          && !f.body.iter().any(expr_contains_recur)
        {
          let params = f.params.clone();
          let body = f.body.clone();
          let mut callee_consts = HashMap::with_capacity(args.len());
          let mut memo_params = Vec::with_capacity(args.len());
          let mut arg_cycle = false;
          for (param, arg) in params.iter().zip(args.iter()) {
            let (v, c) = self.eval_literal_inner(arg, const_env, depth + 1);
            arg_cycle |= c;
            let Some(lit) = v else {
              return (None, arg_cycle);
            };
            memo_params.push((param.idx, StaticLitKey::from_lit(&lit)));
            callee_consts.insert((param.sym.clone(), param.idx), lit);
          }
          let memo_key = (callee_def.clone(), memo_params);
          if let Some(cached) = self.eval_memo.get(&memo_key) {
            return (cached.clone(), arg_cycle);
          }
          if self.active_eval_fns.insert(callee_def.clone()) {
            let (res, fn_cycle) = self.eval_seq_literal(&body, &callee_consts, depth + 1);
            self.active_eval_fns.remove(callee_def);
            if !fn_cycle {
              self.eval_memo.insert(memo_key, res.clone());
            }
            return (res, arg_cycle || fn_cycle);
          }
          return (None, true);
        }
        (None, false)
      }
      _ => (None, false),
    }
  }
}

fn proc_always_completes_normally(proc: calcit_core::calcit::CalcitProc) -> bool {
  use calcit_core::calcit::CalcitProc as P;
  matches!(
    proc,
    P::Ref
      | P::AtomDeref
      | P::Not
      | P::Identical
      | P::NativeEquals
      | P::NativeCompare
      | P::NativeLessThan
      | P::NativeGreaterThan
      | P::NativeAdd
      | P::NativeMinus
      | P::NativeMultiply
      | P::NilQuestion
      | P::BoolQuestion
      | P::NumberQuestion
      | P::StringQuestion
      | P::TagQuestion
      | P::SymbolQuestion
      | P::ListQuestion
      | P::NativeListQ
      | P::MapQuestion
      | P::SetQuestion
      | P::FnQuestion
      | P::StructQuestion
      | P::EnumQuestion
      | P::NativeGetCalcitBackend
      | P::NativeGetCalcitRunningMode
      | P::NativeDisplayStack
      | P::List
  )
}

fn collect_seq_init_deps(
  items: &[TypedExpr],
  analysis: &mut InitAnalysisCtx<'_>,
  const_env: &HashMap<(Arc<str>, u16), TypedLiteral>,
  active_fns: &mut HashSet<Arc<str>>,
) -> (InitDeps, bool) {
  let mut out = InitDeps::default();
  let mut saw_cycle = false;
  for item in items {
    if out.always_abrupt {
      break;
    }
    let (d, c) = collect_expr_init_deps(item, analysis, const_env, active_fns);
    out.seq_extend(d);
    saw_cycle |= c;
  }
  (out, saw_cycle)
}

fn collect_same_module_fn_call_deps(
  callee_def: &Arc<str>,
  f: &TypedFn,
  args: &[TypedExpr],
  analysis: &mut InitAnalysisCtx<'_>,
  const_env: &HashMap<(Arc<str>, u16), TypedLiteral>,
  active_fns: &mut HashSet<Arc<str>>,
) -> (InitDeps, bool) {
  let mut callee_consts = HashMap::new();
  let mut memo_params = Vec::new();
  if f.rest_param.is_none() && args.len() == f.params.len() && !f.body.iter().any(expr_contains_recur) {
    for (param, arg) in f.params.iter().zip(args.iter()) {
      if let Some(lit) = analysis.eval_literal(arg, const_env) {
        memo_params.push((param.idx, StaticLitKey::from_lit(&lit)));
        callee_consts.insert((param.sym.clone(), param.idx), lit);
      }
    }
  }
  let memo_key = (callee_def.clone(), memo_params);
  if let Some(cached) = analysis.fn_memo.get(&memo_key) {
    return (cached.clone(), false);
  }
  if active_fns.insert(callee_def.clone()) {
    let body = f.body.clone();
    let (mut fn_deps, fn_cycle) = collect_seq_init_deps(&body, analysis, &callee_consts, active_fns);
    active_fns.remove(callee_def);
    if fn_cycle {
      fn_deps.may_abrupt = true;
    } else {
      analysis.fn_memo.insert(memo_key, fn_deps.clone());
    }
    (fn_deps, fn_cycle)
  } else {
    (
      InitDeps {
        must: HashSet::new(),
        may: HashSet::new(),
        may_abrupt: true,
        always_abrupt: false,
      },
      true,
    )
  }
}

fn collect_expr_init_deps(
  expr: &TypedExpr,
  analysis: &mut InitAnalysisCtx<'_>,
  const_env: &HashMap<(Arc<str>, u16), TypedLiteral>,
  active_fns: &mut HashSet<Arc<str>>,
) -> (InitDeps, bool) {
  let mut out = InitDeps::default();
  let mut saw_cycle = false;
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => {
      if ns == analysis.module_ns {
        out.record_read(def.clone());
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch" {
        let mut body_deps = InitDeps::default();
        if let Some(body_arg) = args.first() {
          if let TypedExprKind::Lambda(f) = &body_arg.kind {
            let (d, c) = collect_seq_init_deps(&f.body, analysis, &HashMap::new(), active_fns);
            body_deps = d;
            saw_cycle |= c;
          } else {
            let (mut d, c) = collect_expr_init_deps(body_arg, analysis, const_env, active_fns);
            d.may_abrupt = true;
            body_deps = d;
            saw_cycle |= c;
          }
        }
        out.must = body_deps.must;
        out.may = body_deps.may;
        let mut has_handler = false;
        let mut handler_may_abrupt = false;
        let mut handler_always_abrupt = true;
        for handler_arg in args.iter().skip(1) {
          has_handler = true;
          if let TypedExprKind::Lambda(f) = &handler_arg.kind {
            let (d, c) = collect_seq_init_deps(&f.body, analysis, &HashMap::new(), active_fns);
            handler_may_abrupt |= d.may_abrupt || d.always_abrupt;
            handler_always_abrupt &= d.always_abrupt;
            out.may_extend(d);
            saw_cycle |= c;
          } else {
            let (d, c) = collect_expr_init_deps(handler_arg, analysis, const_env, active_fns);
            out.may_extend(d);
            saw_cycle |= c;
            if let TypedExprKind::GlobalRef { ns, def, .. } = &handler_arg.kind
              && ns == analysis.module_ns
              && let Some(TypedDef {
                kind: TypedDefKind::Function(hf),
                ..
              }) = analysis.module_defs.get(def).cloned()
            {
              let (hd, hc) = collect_same_module_fn_call_deps(def, &hf, &[], analysis, &HashMap::new(), active_fns);
              handler_may_abrupt |= hd.may_abrupt || hd.always_abrupt;
              handler_always_abrupt &= hd.always_abrupt;
              out.may_extend(hd);
              saw_cycle |= hc;
            } else {
              handler_may_abrupt = true;
              handler_always_abrupt = false;
            }
          }
        }
        if !body_deps.may_abrupt && !body_deps.always_abrupt {
          out.may_abrupt = false;
          out.always_abrupt = false;
        } else if !has_handler {
          out.may_abrupt = body_deps.may_abrupt || body_deps.always_abrupt;
          out.always_abrupt = body_deps.always_abrupt;
        } else if body_deps.always_abrupt {
          out.may_abrupt = handler_may_abrupt || handler_always_abrupt;
          out.always_abrupt = handler_always_abrupt;
        } else {
          out.may_abrupt = handler_may_abrupt;
          out.always_abrupt = false;
        }
        if matches!(expr.ty.as_ref(), calcit_core::calcit::CalcitTypeAnnotation::Never) {
          out.always_abrupt = true;
          out.may_abrupt = true;
        }
        return (out, saw_cycle);
      }
      let (arg_deps, arg_cycle) = collect_seq_init_deps(args, analysis, const_env, active_fns);
      out.seq_extend(arg_deps);
      saw_cycle |= arg_cycle;
      if callee_ns == analysis.module_ns {
        out.record_read(callee_def.clone());
        if let Some(TypedDef {
          kind: TypedDefKind::Function(f),
          ..
        }) = analysis.module_defs.get(callee_def).cloned()
        {
          let (fn_deps, fn_cycle) = collect_same_module_fn_call_deps(callee_def, &f, args, analysis, const_env, active_fns);
          saw_cycle |= fn_cycle;
          out.seq_extend(fn_deps);
        } else if !out.always_abrupt {
          out.may_abrupt = true;
        }
      } else if callee_ns.as_ref() == CORE_NS && matches!(callee_def.as_ref(), "deref" | "not" | "=") {
        // Total core ops on typed values complete normally when their args complete normally.
      } else if !out.always_abrupt {
        out.may_abrupt = true;
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      if let TypedExprKind::Lambda(f) = &callee.kind {
        let (arg_deps, arg_cycle) = collect_seq_init_deps(args, analysis, const_env, active_fns);
        out.seq_extend(arg_deps);
        saw_cycle |= arg_cycle;
        let mut callee_consts = HashMap::new();
        if f.rest_param.is_none() && args.len() == f.params.len() && !f.body.iter().any(expr_contains_recur) {
          for (param, arg) in f.params.iter().zip(args.iter()) {
            if let Some(lit) = analysis.eval_literal(arg, const_env) {
              callee_consts.insert((param.sym.clone(), param.idx), lit);
            }
          }
        }
        let (body_deps, body_cycle) = collect_seq_init_deps(&f.body, analysis, &callee_consts, active_fns);
        out.seq_extend(body_deps);
        saw_cycle |= body_cycle;
      } else {
        let (c_deps, c_cycle) = collect_expr_init_deps(callee, analysis, const_env, active_fns);
        out.seq_extend(c_deps);
        saw_cycle |= c_cycle;
        let (a_deps, a_cycle) = collect_seq_init_deps(args, analysis, const_env, active_fns);
        out.seq_extend(a_deps);
        saw_cycle |= a_cycle;
        if !out.always_abrupt {
          out.may_abrupt = true;
        }
      }
    }
    // Lambdas that are merely constructed/stored do not execute during module initialization.
    TypedExprKind::Lambda(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      let (i_deps, i_cycle) = collect_expr_init_deps(init, analysis, const_env, active_fns);
      out.seq_extend(i_deps);
      saw_cycle |= i_cycle;
      let mut inner_consts = const_env.clone();
      if let Some(lit) = analysis.eval_literal(init, const_env) {
        inner_consts.insert((binding.sym.clone(), binding.idx), lit);
      } else {
        inner_consts.remove(&(binding.sym.clone(), binding.idx));
      }
      let (b_deps, b_cycle) = collect_seq_init_deps(body, analysis, &inner_consts, active_fns);
      out.seq_extend(b_deps);
      saw_cycle |= b_cycle;
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let (c_deps, c_cycle) = collect_expr_init_deps(cond, analysis, const_env, active_fns);
      out.seq_extend(c_deps);
      saw_cycle |= c_cycle;
      match analysis.eval_bool(cond, const_env) {
        Some(true) => {
          let (t_deps, t_cycle) = collect_expr_init_deps(then_branch, analysis, const_env, active_fns);
          out.seq_extend(t_deps);
          saw_cycle |= t_cycle;
        }
        Some(false) => {
          let (e_deps, e_cycle) = collect_expr_init_deps(else_branch, analysis, const_env, active_fns);
          out.seq_extend(e_deps);
          saw_cycle |= e_cycle;
        }
        None => {
          let (t_deps, t_cycle) = collect_expr_init_deps(then_branch, analysis, const_env, active_fns);
          let (e_deps, e_cycle) = collect_expr_init_deps(else_branch, analysis, const_env, active_fns);
          saw_cycle |= t_cycle || e_cycle;
          let mut branch_joined = InitDeps::default();
          for sym in t_deps.must.intersection(&e_deps.must) {
            branch_joined.must.insert(sym.clone());
          }
          for sym in t_deps.must.iter().chain(&t_deps.may).chain(&e_deps.must).chain(&e_deps.may) {
            if !branch_joined.must.contains(sym) {
              branch_joined.may.insert(sym.clone());
            }
          }
          branch_joined.always_abrupt = t_deps.always_abrupt && e_deps.always_abrupt;
          branch_joined.may_abrupt = t_deps.may_abrupt || e_deps.may_abrupt || branch_joined.always_abrupt;
          out.seq_extend(branch_joined);
        }
      }
    }
    TypedExprKind::Do(items) | TypedExprKind::Recur(items) => {
      let (d, c) = collect_seq_init_deps(items, analysis, const_env, active_fns);
      out.seq_extend(d);
      saw_cycle |= c;
    }
    TypedExprKind::CallProc { proc, args } => {
      use calcit_core::calcit::CalcitProc as P;
      let (d, c) = collect_seq_init_deps(args, analysis, const_env, active_fns);
      out.seq_extend(d);
      saw_cycle |= c;
      if !out.always_abrupt {
        if matches!(proc, P::Raise | P::Unreachable | P::NativeUnreachable | P::Todo) {
          out.always_abrupt = true;
          out.may_abrupt = true;
        } else if !proc_always_completes_normally(*proc) {
          out.may_abrupt = true;
        }
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      let (r_deps, r_cycle) = collect_expr_init_deps(receiver, analysis, const_env, active_fns);
      out.seq_extend(r_deps);
      saw_cycle |= r_cycle;
      let (a_deps, a_cycle) = collect_seq_init_deps(args, analysis, const_env, active_fns);
      out.seq_extend(a_deps);
      saw_cycle |= a_cycle;
      if !out.always_abrupt {
        out.may_abrupt = true;
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      let (t_deps, t_cycle) = collect_expr_init_deps(trait_ref, analysis, const_env, active_fns);
      out.seq_extend(t_deps);
      saw_cycle |= t_cycle;
      let (r_deps, r_cycle) = collect_expr_init_deps(receiver, analysis, const_env, active_fns);
      out.seq_extend(r_deps);
      saw_cycle |= r_cycle;
      let (a_deps, a_cycle) = collect_seq_init_deps(args, analysis, const_env, active_fns);
      out.seq_extend(a_deps);
      saw_cycle |= a_cycle;
      if !out.always_abrupt {
        out.may_abrupt = true;
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        let (d, c) = collect_expr_init_deps(v, analysis, const_env, active_fns);
        out.seq_extend(d);
        saw_cycle |= c;
      }
    }
    TypedExprKind::StructFieldGet { target, .. } => {
      let (d, c) = collect_expr_init_deps(target, analysis, const_env, active_fns);
      out.seq_extend(d);
      saw_cycle |= c;
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      let (t_deps, t_cycle) = collect_expr_init_deps(target, analysis, const_env, active_fns);
      out.seq_extend(t_deps);
      saw_cycle |= t_cycle;
      for u in updates {
        let (d, c) = collect_expr_init_deps(&u.value, analysis, const_env, active_fns);
        out.seq_extend(d);
        saw_cycle |= c;
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      let (d, c) = collect_seq_init_deps(payloads, analysis, const_env, active_fns);
      out.seq_extend(d);
      saw_cycle |= c;
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let (s_deps, s_cycle) = collect_expr_init_deps(scrutinee, analysis, const_env, active_fns);
      out.seq_extend(s_deps);
      saw_cycle |= s_cycle;
      if !arms.is_empty() {
        let mut arm_results = Vec::with_capacity(arms.len());
        for arm in arms {
          let (d, c) = collect_expr_init_deps(&arm.body, analysis, const_env, active_fns);
          saw_cycle |= c;
          arm_results.push(d);
        }
        let mut common_must = arm_results[0].must.clone();
        for d in arm_results.iter().skip(1) {
          common_must.retain(|sym| d.must.contains(sym));
        }
        let all_always_abrupt = arm_results.iter().all(|d| d.always_abrupt);
        let any_may_abrupt = arm_results.iter().any(|d| d.may_abrupt || d.always_abrupt);
        let mut match_joined = InitDeps {
          must: common_must,
          may: HashSet::new(),
          may_abrupt: any_may_abrupt,
          always_abrupt: all_always_abrupt,
        };
        for d in arm_results {
          for sym in d.must.into_iter().chain(d.may) {
            if !match_joined.must.contains(&sym) {
              match_joined.may.insert(sym);
            }
          }
        }
        out.seq_extend(match_joined);
      }
    }
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. } => {
      let (d, c) = collect_seq_init_deps(elements, analysis, const_env, active_fns);
      out.seq_extend(d);
      saw_cycle |= c;
    }
    TypedExprKind::TupleNth { tuple, .. } => {
      let (d, c) = collect_expr_init_deps(tuple, analysis, const_env, active_fns);
      out.seq_extend(d);
      saw_cycle |= c;
      if !out.always_abrupt {
        out.may_abrupt = true;
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        let (kd, kc) = collect_expr_init_deps(k, analysis, const_env, active_fns);
        out.seq_extend(kd);
        saw_cycle |= kc;
        let (vd, vc) = collect_expr_init_deps(v, analysis, const_env, active_fns);
        out.seq_extend(vd);
        saw_cycle |= vc;
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      let (d, c) = collect_expr_init_deps(value, analysis, const_env, active_fns);
      out.seq_extend(d);
      saw_cycle |= c;
    }
    TypedExprKind::AnyDowncast { boxed, .. } => {
      let (d, c) = collect_expr_init_deps(boxed, analysis, const_env, active_fns);
      out.seq_extend(d);
      saw_cycle |= c;
      if !out.always_abrupt {
        out.may_abrupt = true;
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      let (td, tc) = collect_expr_init_deps(target, analysis, const_env, active_fns);
      out.seq_extend(td);
      saw_cycle |= tc;
      let (vd, vc) = collect_expr_init_deps(value, analysis, const_env, active_fns);
      out.seq_extend(vd);
      saw_cycle |= vc;
      if !out.always_abrupt {
        out.may_abrupt = true;
      }
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|child| {
        let (d, c) = collect_expr_init_deps(child, analysis, const_env, active_fns);
        out.seq_extend(d);
        saw_cycle |= c;
      });
      if !out.always_abrupt
        && !matches!(
          op,
          TypedJsHostOp::Typeof(_)
            | TypedJsHostOp::ArrayLiteral(_)
            | TypedJsHostOp::ObjectLiteral(_)
            | TypedJsHostOp::ModuleImport { .. }
        )
      {
        out.may_abrupt = true;
      }
    }
    TypedExprKind::TypeValue(TypedTypeValue::Impl(imp)) => {
      for v in imp.values.iter() {
        if let calcit_core::calcit::Calcit::Import(i) = v
          && i.ns == *analysis.module_ns
        {
          out.record_read(i.def.clone());
        }
      }
    }
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
  if matches!(expr.ty.as_ref(), calcit_core::calcit::CalcitTypeAnnotation::Never) {
    out.always_abrupt = true;
    out.may_abrupt = true;
  }
  (out, saw_cycle)
}

fn can_reach_dep(start: usize, goal: usize, deps_by_idx: &[Vec<usize>]) -> bool {
  let mut visited = vec![false; deps_by_idx.len()];
  let mut stack = vec![start];
  while let Some(curr) = stack.pop() {
    if curr == goal {
      return true;
    }
    if visited[curr] {
      continue;
    }
    visited[curr] = true;
    for &next in &deps_by_idx[curr] {
      if !visited[next] {
        stack.push(next);
      }
    }
  }
  false
}

fn find_dependency_cycles(value_defs: &[&TypedDef], deps_by_idx: &[Vec<usize>]) -> Vec<Vec<Arc<str>>> {
  struct Tarjan<'a> {
    deps_by_idx: &'a [Vec<usize>],
    index: usize,
    indices: Vec<Option<usize>>,
    lowlink: Vec<usize>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    sccs: Vec<Vec<usize>>,
  }
  impl<'a> Tarjan<'a> {
    fn strongconnect(&mut self, v: usize) {
      self.indices[v] = Some(self.index);
      self.lowlink[v] = self.index;
      self.index += 1;
      self.stack.push(v);
      self.on_stack[v] = true;
      for &w in &self.deps_by_idx[v] {
        if self.indices[w].is_none() {
          self.strongconnect(w);
          self.lowlink[v] = self.lowlink[v].min(self.lowlink[w]);
        } else if self.on_stack[w] {
          self.lowlink[v] = self.lowlink[v].min(self.indices[w].unwrap());
        }
      }
      if Some(self.lowlink[v]) == self.indices[v] {
        let mut scc = Vec::new();
        while let Some(w) = self.stack.pop() {
          self.on_stack[w] = false;
          scc.push(w);
          if w == v {
            break;
          }
        }
        if scc.len() > 1 {
          self.sccs.push(scc);
        }
      }
    }
  }
  let n = value_defs.len();
  let mut t = Tarjan {
    deps_by_idx,
    index: 0,
    indices: vec![None; n],
    lowlink: vec![0; n],
    on_stack: vec![false; n],
    stack: Vec::new(),
    sccs: Vec::new(),
  };
  for v in 0..n {
    if t.indices[v].is_none() {
      t.strongconnect(v);
    }
  }
  let mut cycles: Vec<Vec<Arc<str>>> = t
    .sccs
    .into_iter()
    .map(|scc| {
      let mut names: Vec<Arc<str>> = scc.into_iter().map(|idx| value_defs[idx].name.clone()).collect();
      names.sort();
      if let Some(first) = names.first().cloned() {
        names.push(first);
      }
      names
    })
    .collect();
  cycles.sort();
  cycles
}

#[cfg(test)]
pub(super) fn topo_sort_module_value_defs<'a>(
  module_ns: &Arc<str>,
  module_defs: &BTreeMap<Arc<str>, TypedDef>,
  value_defs: Vec<&'a TypedDef>,
) -> Vec<&'a TypedDef> {
  topo_sort_module_value_defs_checked(module_ns, module_defs, value_defs).0
}

pub(super) fn topo_sort_module_value_defs_checked<'a>(
  module_ns: &Arc<str>,
  module_defs: &BTreeMap<Arc<str>, TypedDef>,
  mut value_defs: Vec<&'a TypedDef>,
) -> (Vec<&'a TypedDef>, Vec<Vec<Arc<str>>>) {
  if value_defs.len() <= 1 {
    return (value_defs, Vec::new());
  }
  // Canonicalize initial slot ordering by (is_const, name) so emitted order never depends on caller vec permutation.
  value_defs.sort_by(|a, b| {
    let a_const = matches!(a.kind, TypedDefKind::Const(_));
    let b_const = matches!(b.kind, TypedDefKind::Const(_));
    a_const.cmp(&b_const).then_with(|| a.name.cmp(&b.name))
  });
  let index_by_name: BTreeMap<Arc<str>, usize> = value_defs.iter().enumerate().map(|(idx, def)| (def.name.clone(), idx)).collect();
  let mut must_by_idx: Vec<Vec<usize>> = Vec::with_capacity(value_defs.len());
  let mut may_by_idx: Vec<Vec<usize>> = Vec::with_capacity(value_defs.len());
  let mut analysis = InitAnalysisCtx::new(module_ns, module_defs);
  let mut self_cycles: Vec<Vec<Arc<str>>> = Vec::new();
  for def in &value_defs {
    let init_expr = match &def.kind {
      TypedDefKind::Const(init) => Some(init),
      TypedDefKind::GlobalRef { init, .. } => Some(init.as_ref()),
      _ => None,
    };
    let deps = if let Some(init) = init_expr {
      let mut active_fns = HashSet::new();
      collect_expr_init_deps(init, &mut analysis, &HashMap::new(), &mut active_fns).0
    } else {
      InitDeps::default()
    };
    if deps.must.contains(&def.name) {
      self_cycles.push(vec![def.name.clone(), def.name.clone()]);
    }
    let map_names = |names: &HashSet<Arc<str>>| -> Vec<usize> {
      let mut out: Vec<usize> = names
        .iter()
        .filter_map(|name| {
          if name != &def.name {
            index_by_name.get(name).copied()
          } else {
            None
          }
        })
        .collect();
      out.sort_unstable();
      out.dedup();
      out
    };
    let must_indices = map_names(&deps.must);
    let may_indices: Vec<usize> = map_names(&deps.may).into_iter().filter(|idx| !must_indices.contains(idx)).collect();
    must_by_idx.push(must_indices);
    may_by_idx.push(may_indices);
  }

  // Keep 100% of mandatory reads (`must_by_idx`), and keep speculative `may` edges unless the
  // opposite order is required by mandatory reads (`can_reach_dep(dep_idx, u, &must_by_idx)`).
  // Any remaining cycle in `deps_by_idx` (either a mandatory cycle or a mutually ambiguous `may`
  // cycle where no safe order is established) is reported rather than silently emitting an unsafe order.
  let mut deps_by_idx = must_by_idx.clone();
  for (u, may_deps) in may_by_idx.into_iter().enumerate() {
    for dep_idx in may_deps {
      if !deps_by_idx[u].contains(&dep_idx) && !can_reach_dep(dep_idx, u, &must_by_idx) {
        deps_by_idx[u].push(dep_idx);
        deps_by_idx[u].sort_unstable();
      }
    }
  }

  let mut cycles = self_cycles;
  cycles.extend(find_dependency_cycles(&value_defs, &deps_by_idx));

  let mut state = vec![0_u8; value_defs.len()];
  let mut ordered = Vec::with_capacity(value_defs.len());
  fn visit<'a>(idx: usize, value_defs: &[&'a TypedDef], deps_by_idx: &[Vec<usize>], state: &mut [u8], ordered: &mut Vec<&'a TypedDef>) {
    if state[idx] != 0 {
      return;
    }
    state[idx] = 1;
    for &dep_idx in &deps_by_idx[idx] {
      visit(dep_idx, value_defs, deps_by_idx, state, ordered);
    }
    state[idx] = 2;
    ordered.push(value_defs[idx]);
  }
  for idx in 0..value_defs.len() {
    visit(idx, &value_defs, &deps_by_idx, &mut state, &mut ordered);
  }
  (ordered, cycles)
}
