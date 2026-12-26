use std::collections::HashSet;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{Calcit, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation};
use crate::typed_ir::{TypedExportKind, TypedLiteral};

use super::*;
use crate::call_stack::CallStackList;
use crate::program;
use crate::runner::preprocess;
use crate::typed_ir::lower_compiled_program;
use std::cell::RefCell;

fn compile_and_lower_perceus(snapshot_text: &str, ns: &str, defs: &[&str]) -> PerceusProgram {
  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let core_warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    crate::calcit::CORE_NS,
    crate::calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for def in defs {
    preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
  }
  let project_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| w.location().ns.as_ref() == ns)
    .cloned()
    .collect();
  assert!(
    project_warnings.is_empty(),
    "unexpected preprocess warnings in {ns}: {project_warnings:?}"
  );

  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
  lower_perceus_program(&typed)
}

fn get_fn<'a>(prog: &'a PerceusProgram, ns: &str, name: &str) -> &'a PerceusFn {
  match &prog.modules[ns].defs[name].kind {
    PerceusDefKind::Function(f) => f,
    other => panic!("expected Function for {ns}/{name}, got {other:?}"),
  }
}

fn expr_contains(expr: &PerceusExpr, pred: &dyn Fn(&PerceusExpr) -> bool) -> bool {
  if pred(expr) {
    return true;
  }
  match &expr.kind {
    PerceusExprKind::Literal(_)
    | PerceusExprKind::Local { .. }
    | PerceusExprKind::GlobalRef { .. }
    | PerceusExprKind::TypeValue(_)
    | PerceusExprKind::Opaque(_) => false,
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      expr_contains(body, pred)
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => updates.iter().any(|u| expr_contains(&u.value, pred)),
      ReuseAllocKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains(v, pred)),
      ReuseAllocKind::EnumConstruct { payloads, .. } => payloads.iter().any(|p| expr_contains(p, pred)),
    },
    PerceusExprKind::Let { init, body, .. } => expr_contains(init, pred) || body.iter().any(|e| expr_contains(e, pred)),
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_contains(cond, pred) || expr_contains(then_branch, pred) || expr_contains(else_branch, pred),
    PerceusExprKind::Recur(args)
    | PerceusExprKind::Do(args)
    | PerceusExprKind::CallDirect { args, .. }
    | PerceusExprKind::CallProc { args, .. } => args.iter().any(|e| expr_contains(e, pred)),
    PerceusExprKind::CallDynamic { callee, args } => expr_contains(callee, pred) || args.iter().any(|e| expr_contains(e, pred)),
    PerceusExprKind::CallMethod { receiver, args, .. } => expr_contains(receiver, pred) || args.iter().any(|e| expr_contains(e, pred)),
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_contains(trait_ref, pred) || expr_contains(receiver, pred) || args.iter().any(|e| expr_contains(e, pred)),
    PerceusExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains(v, pred)),
    PerceusExprKind::StructFieldGet { target, .. } => expr_contains(target, pred),
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      expr_contains(target, pred) || updates.iter().any(|u| expr_contains(&u.value, pred))
    }
    PerceusExprKind::EnumConstruct { payloads, .. } => payloads.iter().any(|p| expr_contains(p, pred)),
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      expr_contains(scrutinee, pred) || arms.iter().any(|a| expr_contains(&a.body, pred))
    }
    PerceusExprKind::ListLiteral { elements, .. } | PerceusExprKind::SetLiteral { elements, .. } => {
      elements.iter().any(|e| expr_contains(e, pred))
    }
    PerceusExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_contains(k, pred) || expr_contains(v, pred)),
    PerceusExprKind::DynBox { value, .. } | PerceusExprKind::AnyBox { value, .. } => expr_contains(value, pred),
    PerceusExprKind::AnyDowncast { boxed, .. } => expr_contains(boxed, pred),
    PerceusExprKind::Lambda { func, .. } => func.body.iter().any(|e| expr_contains(e, pred)),
    PerceusExprKind::ResetRef { target, value } => expr_contains(target, pred) || expr_contains(value, pred),
  }
}

#[test]
fn ownership_classification_separates_scalars_and_heap_types() {
  use crate::calcit::CalcitNumericRefinement;

  assert_eq!(classify_ownership(&CalcitTypeAnnotation::Number), RcOwnershipClass::UnboxedScalar);
  assert_eq!(
    classify_ownership(&CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Char)),
    RcOwnershipClass::UnboxedScalar
  );
  assert_eq!(classify_ownership(&CalcitTypeAnnotation::Bool), RcOwnershipClass::UnboxedScalar);
  assert_eq!(classify_ownership(&CalcitTypeAnnotation::Tag), RcOwnershipClass::UnboxedScalar);
  assert_eq!(classify_ownership(&CalcitTypeAnnotation::Unit), RcOwnershipClass::UnboxedScalar);
  assert_eq!(classify_ownership(&CalcitTypeAnnotation::Never), RcOwnershipClass::UnboxedScalar);

  assert_eq!(classify_ownership(&CalcitTypeAnnotation::String), RcOwnershipClass::HeapManaged);
  assert_eq!(
    classify_ownership(&CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
    RcOwnershipClass::HeapManaged
  );
  assert_eq!(
    classify_ownership(&CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number)
    )),
    RcOwnershipClass::HeapManaged
  );
  assert_eq!(
    classify_ownership(&CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Tag))),
    RcOwnershipClass::HeapManaged
  );
  assert_eq!(classify_ownership(&CalcitTypeAnnotation::Any), RcOwnershipClass::HeapManaged);
  assert_eq!(classify_ownership(&CalcitTypeAnnotation::Buffer), RcOwnershipClass::HeapManaged);
  let sample_trait = Arc::new(CalcitTrait::new_reference("calcit.core/Debug"));
  assert_eq!(
    classify_ownership(&CalcitTypeAnnotation::trait_bound(sample_trait.clone())),
    RcOwnershipClass::HeapManaged
  );
  assert_eq!(
    classify_ownership(&CalcitTypeAnnotation::TraitSet(Arc::new(vec![sample_trait]))),
    RcOwnershipClass::HeapManaged
  );
  assert_eq!(
    classify_ownership(&CalcitTypeAnnotation::Ref(
      Arc::new(CalcitTypeAnnotation::Number),
      Default::default()
    )),
    RcOwnershipClass::HeapManaged
  );
}

#[test]
fn pure_scalar_functions_emit_zero_dups_drops_and_reuses() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-scalar)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.scalar/main!) (:mode :native) (:reload-fn 'demo.scalar/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.scalar
    %{} 'FileEntry
      :defs $ {}
        'add-and-branch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-and-branch (x y flag)
            let
                sum $ &+ x y
              if flag (&+ sum x) (&- sum y)
          :examples $ []
          :schema $ quote $ Fn Number Number Bool (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            add-and-branch 10 20 true
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.scalar
"#;
  let perceus = compile_and_lower_perceus(snapshot_text, "demo.scalar", &["add-and-branch", "main!"]);
  verify_perceus_program(&perceus).expect("scalar Perceus program must verify");

  let add_fn = get_fn(&perceus, "demo.scalar", "add-and-branch");
  assert_eq!(add_fn.stats.total_dups, 0);
  assert_eq!(add_fn.stats.total_drops, 0);
  assert_eq!(add_fn.stats.total_reuses, 0);
  assert!(
    add_fn.stats.scalar_elided_ops > 0,
    "expected scalar elision count to record skipped scalar RC ops"
  );
  assert_eq!(perceus.stats.total_dups, 0);
  assert_eq!(perceus.stats.total_drops, 0);
  assert_eq!(perceus.stats.total_reuses, 0);
}

#[test]
fn last_use_struct_update_lowers_to_inplace_reuse_with_zero_dups() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-reuse)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.reuse/main!) (:mode :native) (:reload-fn 'demo.reuse/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.reuse
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'move-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn move-point (p dx)
            let
                next-x $ &+ (:x p) dx
                moved $ &struct:assoc p :x next-x
              &struct:with moved :y (&+ (:y moved) 1)
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 1 :y 2
                p2 $ move-point p 3
              :x p2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.reuse
"#;
  let perceus = compile_and_lower_perceus(snapshot_text, "demo.reuse", &["Point", "move-point", "main!"]);
  verify_perceus_program(&perceus).expect("in-place reuse program must verify");

  let move_fn = get_fn(&perceus, "demo.reuse", "move-point");
  assert_eq!(move_fn.stats.total_dups, 0, "last-use struct update should emit 0 dups");
  assert_eq!(move_fn.stats.total_drops, 0, "reused struct should not need extra drops");
  assert_eq!(
    move_fn.stats.total_reuses, 2,
    "both &struct:assoc and &struct:with should lower to in-place ReuseAlloc"
  );
  assert!(
    move_fn
      .body
      .iter()
      .any(|e| expr_contains(e, &|n| matches!(n.kind, PerceusExprKind::ReuseAlloc { .. }))),
    "expected ReuseAlloc in move-point"
  );
  assert!(
    !move_fn
      .body
      .iter()
      .any(|e| expr_contains(e, &|n| matches!(n.kind, PerceusExprKind::StructFieldUpdate { .. }))),
    "last-use struct updates should all be lowered to ReuseAlloc"
  );
}

#[test]
fn multi_use_struct_update_emits_dup_and_fresh_allocation_instead_of_reuse() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-multiuse)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.multi/main!) (:mode :native) (:reload-fn 'demo.multi/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.multi
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'update-keep-original $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-keep-original (p)
            let
                p2 $ &struct:assoc p :x 99
              &+ (:x p) (:x p2)
          :examples $ []
          :schema $ quote $ Fn Point (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            update-keep-original (Point :x 1 :y 2)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.multi
"#;
  let perceus = compile_and_lower_perceus(snapshot_text, "demo.multi", &["Point", "update-keep-original", "main!"]);
  verify_perceus_program(&perceus).expect("multi-use struct update must verify");

  let upd_fn = get_fn(&perceus, "demo.multi", "update-keep-original");
  assert_eq!(
    upd_fn.stats.total_reuses, 0,
    "original struct `p` is still live afterward, so in-place reuse MUST NOT trigger"
  );
  assert_eq!(upd_fn.stats.total_dups, 1, "expected 1 Dup for multi-use struct `p`");
  assert_eq!(upd_fn.stats.total_drops, 2, "both `p` and `p2` must be dropped after field reads");
  assert!(
    upd_fn
      .body
      .iter()
      .any(|e| expr_contains(e, &|n| matches!(n.kind, PerceusExprKind::StructFieldUpdate { .. }))),
    "multi-use update must stay a fresh StructFieldUpdate"
  );
}

#[test]
fn asymmetric_if_and_match_branches_balance_drops_and_reuse_enums() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-branches)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.branches/main!) (:mode :native) (:reload-fn 'demo.branches/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.branches
    %{} 'FileEntry
      :defs $ {}
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:circle Number) (:rect Number Number)
          :examples $ []
          :schema nil
        'pick-str $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick-str (flag a b)
            if flag a b
          :examples $ []
          :schema $ quote $ Fn Bool String String (-> String)
        'grow-shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn grow-shape (s fallback)
            match s
              (:circle r) (Shape :circle (&+ r 1))
              (:rect w h) fallback
          :examples $ []
          :schema $ quote $ Fn Shape Shape (-> Shape)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                chosen $ pick-str true |left |right
                s $ grow-shape (Shape :circle 3) (Shape :rect 1 2)
              match s
                (:circle r) (&+ r (&str:count chosen))
                (:rect w h) (&+ w h)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.branches
"#;
  let perceus = compile_and_lower_perceus(snapshot_text, "demo.branches", &["Shape", "pick-str", "grow-shape", "main!"]);
  verify_perceus_program(&perceus).expect("asymmetric if/match program must verify");

  let pick_fn = get_fn(&perceus, "demo.branches", "pick-str");
  assert_eq!(pick_fn.stats.total_dups, 0);
  assert_eq!(
    pick_fn.stats.total_drops, 2,
    "each branch of `if flag a b` must drop the unchosen heap string"
  );

  let grow_fn = get_fn(&perceus, "demo.branches", "grow-shape");
  assert_eq!(grow_fn.stats.total_dups, 0);
  assert_eq!(
    grow_fn.stats.total_reuses, 1,
    "(:circle r) arm should reuse scrutinized Shape in-place"
  );
  assert_eq!(
    grow_fn.stats.total_drops, 2,
    "(:circle r) arm drops unused `fallback` and (:rect w h) arm drops unused `s`"
  );
}

#[test]
fn recur_loop_with_heap_accumulators_verifies_with_balanced_ownership() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-recur)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.recur/main!) (:mode :native) (:reload-fn 'demo.recur/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.recur
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'repeat-str $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn repeat-str (n acc suffix)
            if (&<= n 0) acc
              recur (&- n 1) (&str:concat acc suffix) suffix
          :examples $ []
          :schema $ quote $ Fn Number String String (-> String)
        'step-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-point (n p)
            if (&<= n 0) p
              recur (&- n 1) (&struct:assoc p :x (&+ (:x p) 1))
          :examples $ []
          :schema $ quote $ Fn Number Point (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s $ repeat-str 3 |a |b
                p $ step-point 5 (Point :x 0 :y 0)
              &+ (&str:count s) (:x p)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.recur
"#;
  let perceus = compile_and_lower_perceus(snapshot_text, "demo.recur", &["Point", "repeat-str", "step-point", "main!"]);
  verify_perceus_program(&perceus).expect("recur loops with heap accumulators must verify");

  let repeat_fn = get_fn(&perceus, "demo.recur", "repeat-str");
  assert_eq!(
    repeat_fn.params[2].param_ownership,
    ParamOwnership::Borrowed,
    "`suffix` should be automatically inferred as @borrow across concat and recur"
  );
  assert_eq!(repeat_fn.stats.borrowed_params, 1);
  assert_eq!(
    repeat_fn.stats.total_dups, 0,
    "borrowed `suffix` eliminates per-iteration Dup in repeat-str"
  );
  assert_eq!(
    repeat_fn.stats.total_drops, 0,
    "borrowed `suffix` eliminates base-case Drop in repeat-str"
  );

  let step_fn = get_fn(&perceus, "demo.recur", "step-point");
  assert_eq!(
    step_fn.params[1].param_ownership,
    ParamOwnership::Owned,
    "Invariant B: reuse candidate `p` must remain Owned for in-place DropReuse"
  );
  assert_eq!(step_fn.stats.total_dups, 0);
  assert_eq!(step_fn.stats.total_drops, 0);
  assert_eq!(
    step_fn.stats.total_reuses, 1,
    "recur loop updating unique Point should reuse its allocation in-place"
  );
}

#[test]
fn verifier_rejects_use_after_drop_and_unbalanced_branches() {
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);
  let x_local = PerceusLocal::new(Arc::from("x"), 1);

  // 1. Use-after-drop
  let bad_uaf = PerceusFn {
    params: vec![PerceusParam {
      sym: Arc::from("x"),
      idx: 1,
      ty: str_ty.clone(),
      ownership: RcOwnershipClass::HeapManaged,
      param_ownership: ParamOwnership::Owned,
    }],
    rest_param: None,
    return_ty: str_ty.clone(),
    body: vec![PerceusExpr::new(
      str_ty.clone(),
      PerceusExprKind::Drop {
        local: x_local,
        ty: str_ty.clone(),
        body: Box::new(PerceusExpr::new(
          str_ty.clone(),
          PerceusExprKind::Local {
            sym: Arc::from("x"),
            idx: 1,
          },
        )),
      },
    )],
    export_kind: TypedExportKind::Normal,
    stats: PerceusStats::default(),
  };
  let mut uaf_errors = Vec::new();
  verify_perceus_fn("test/uaf", &bad_uaf, &[], &mut uaf_errors);
  assert!(
    uaf_errors.iter().any(|e| e.message.contains("use-after-drop")),
    "expected use-after-drop error, got: {uaf_errors:?}"
  );

  // 2. Unbalanced branches (then consumes x, else leaks x)
  let bad_branch = PerceusFn {
    params: vec![
      PerceusParam {
        sym: Arc::from("flag"),
        idx: 0,
        ty: bool_ty.clone(),
        ownership: RcOwnershipClass::UnboxedScalar,
        param_ownership: ParamOwnership::Owned,
      },
      PerceusParam {
        sym: Arc::from("x"),
        idx: 1,
        ty: str_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: ParamOwnership::Owned,
      },
    ],
    rest_param: None,
    return_ty: str_ty.clone(),
    body: vec![PerceusExpr::new(
      str_ty.clone(),
      PerceusExprKind::If {
        cond: Box::new(PerceusExpr::new(
          bool_ty,
          PerceusExprKind::Local {
            sym: Arc::from("flag"),
            idx: 0,
          },
        )),
        then_branch: Box::new(PerceusExpr::new(
          str_ty.clone(),
          PerceusExprKind::Local {
            sym: Arc::from("x"),
            idx: 1,
          },
        )),
        else_branch: Box::new(PerceusExpr::new(
          str_ty,
          PerceusExprKind::Literal(TypedLiteral::Str(Arc::from("other"))),
        )),
      },
    )],
    export_kind: TypedExportKind::Normal,
    stats: PerceusStats::default(),
  };
  let mut branch_errors = Vec::new();
  verify_perceus_fn("test/unbalanced", &bad_branch, &[], &mut branch_errors);
  assert!(
    branch_errors.iter().any(|e| e.message.contains("unbalanced ownership")),
    "expected unbalanced ownership error, got: {branch_errors:?}"
  );

  // 3. Illegal Dup on UnboxedScalar & leaked ReuseToken
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let bad_scalar_dup = PerceusFn {
    params: vec![PerceusParam {
      sym: Arc::from("n"),
      idx: 2,
      ty: num_ty.clone(),
      ownership: RcOwnershipClass::UnboxedScalar,
      param_ownership: ParamOwnership::Owned,
    }],
    rest_param: None,
    return_ty: num_ty.clone(),
    body: vec![PerceusExpr::new(
      num_ty.clone(),
      PerceusExprKind::Dup {
        local: PerceusLocal::new(Arc::from("n"), 2),
        ty: num_ty.clone(),
        body: Box::new(PerceusExpr::new(
          num_ty,
          PerceusExprKind::Local {
            sym: Arc::from("n"),
            idx: 2,
          },
        )),
      },
    )],
    export_kind: TypedExportKind::Normal,
    stats: PerceusStats::default(),
  };
  let mut scalar_errors = Vec::new();
  verify_perceus_fn("test/scalar-dup", &bad_scalar_dup, &[], &mut scalar_errors);
  assert!(
    scalar_errors.iter().any(|e| e.message.contains("illegal Dup on UnboxedScalar")),
    "expected illegal Dup on UnboxedScalar error, got: {scalar_errors:?}"
  );

  let bad_leaked_token = PerceusFn {
    params: vec![PerceusParam {
      sym: Arc::from("s"),
      idx: 3,
      ty: Arc::new(CalcitTypeAnnotation::String),
      ownership: RcOwnershipClass::HeapManaged,
      param_ownership: ParamOwnership::Owned,
    }],
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Number),
    body: vec![PerceusExpr::new(
      Arc::new(CalcitTypeAnnotation::Number),
      PerceusExprKind::DropReuse {
        local: PerceusLocal::new(Arc::from("s"), 3),
        ty: Arc::new(CalcitTypeAnnotation::String),
        token: ReuseToken(7),
        body: Box::new(PerceusExpr::new(
          Arc::new(CalcitTypeAnnotation::Number),
          PerceusExprKind::Literal(TypedLiteral::Number(1.0)),
        )),
      },
    )],
    export_kind: TypedExportKind::Normal,
    stats: PerceusStats::default(),
  };
  let mut token_errors = Vec::new();
  verify_perceus_fn("test/leaked-token", &bad_leaked_token, &[], &mut token_errors);
  assert!(
    token_errors.iter().any(|e| e.message.contains("leaked ReuseToken(7)")),
    "expected leaked ReuseToken error, got: {token_errors:?}"
  );
}

#[test]
fn lambda_captures_collections_traits_and_boxing_verify_cleanly() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-full)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.full/main!) (:mode :native) (:reload-fn 'demo.full/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.full
    %{} 'FileEntry
      :defs $ {}
        'Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Describable
            .describe $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:label String) (:impls Describable)
          :examples $ []
          :schema nil
        'Item:Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Item Describable
            .describe $ fn (self)
              fn-type $ Fn Item (-> String)
              :label self
          :examples $ []
          :schema nil
        'make-adder-closure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-adder-closure (prefix)
            let
                f $ fn (s)
                  fn-type $ Fn String (-> String)
                  &str:concat prefix s
              &+ (&str:count prefix) (&str:count (f |!))
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'box-roundtrip $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-roundtrip (label)
            let
                item $ Item :label label
                dyn-obj $ dyn:box item Describable
                desc $ &trait-call Describable :describe dyn-obj
                boxed $ any:box desc
                unboxed $ any:downcast boxed String
                items $ [] |a |b
                tags $ #{} :x :y
                scores $ &{} :k 1
              match unboxed
                (:some txt) (&+ (&+ (&str:count txt) (&list:count items)) (&+ (&set:count tags) (&map:count scores)))
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &+ (make-adder-closure |hi:) (box-roundtrip |ok)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.full
"#;
  let perceus = compile_and_lower_perceus(
    snapshot_text,
    "demo.full",
    &[
      "Describable",
      "Item",
      "Item:Describable",
      "make-adder-closure",
      "box-roundtrip",
      "main!",
    ],
  );
  verify_perceus_program(&perceus).expect("lambda captures, collections, traits, and boxing must verify");

  let closure_fn = get_fn(&perceus, "demo.full", "make-adder-closure");
  assert!(
    closure_fn.stats.total_dups >= 1,
    "capturing `prefix` while still using it afterward must emit Dup"
  );
  assert!(
    closure_fn.body.iter().any(|e| expr_contains(
      e,
      &|n| matches!(&n.kind, PerceusExprKind::Lambda { captures, .. } if captures.iter().any(|c| c.sym.as_ref() == "prefix"))
    )),
    "expected Lambda to record captured `prefix`"
  );
}

#[test]
fn lowers_homogeneous_and_heterogeneous_tuples_soundly_in_perceus() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-tuples)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.tuples/main!) (:mode :native) (:reload-fn 'demo.tuples/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.tuples
    %{} 'FileEntry
      :defs $ {}
        'make-homo $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-homo (a b)
            [] a b
          :examples $ []
          :schema $ quote $ Fn String String (-> (Tuple String String))
        'make-hetero $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-hetero (s n)
            [] s n
          :examples $ []
          :schema $ quote $ Fn String Number (-> (Tuple String Number))
        'read-both $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-both (label count-val)
            let
                homo $ make-homo label |!
                hetero $ make-hetero (nth homo 0) count-val
              &+ (&str:count (nth hetero 0)) (nth hetero 1)
          :examples $ []
          :schema $ quote $ Fn String Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            read-both |hello 42.5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.tuples
"#;
  let perceus = compile_and_lower_perceus(snapshot_text, "demo.tuples", &["make-homo", "make-hetero", "read-both", "main!"]);
  verify_perceus_program(&perceus).expect("both homogeneous and heterogeneous tuples must verify in Perceus IR");

  let homo_fn = get_fn(&perceus, "demo.tuples", "make-homo");
  assert!(
    homo_fn.body.iter().any(|e| expr_contains(
      e,
      &|n| matches!(&n.kind, PerceusExprKind::ListLiteral { elem_ty, .. } if matches!(elem_ty.as_ref(), CalcitTypeAnnotation::String))
    )),
    "homogeneous Tuple<String, String> must lower to ListLiteral with elem_ty String"
  );

  let hetero_fn = get_fn(&perceus, "demo.tuples", "make-hetero");
  assert!(
    hetero_fn.body.iter().any(|e| expr_contains(e, &|n| matches!(
      &n.kind,
      PerceusExprKind::CallDirect { callee_ns, callee_def, .. }
        if callee_ns.as_ref() == crate::calcit::CORE_NS && callee_def.as_ref() == "&tuple"
    ))),
    "heterogeneous Tuple<String, Number> must lower to CallDirect `&tuple` rather than unsound ListLiteral"
  );

  let read_fn = get_fn(&perceus, "demo.tuples", "read-both");
  assert!(
    read_fn.body.iter().any(|e| expr_contains(e, &|n| matches!(
      &n.kind,
      PerceusExprKind::CallProc {
        proc: crate::calcit::CalcitProc::NativeListNth,
        ..
      }
    ))),
    "homogeneous TupleNth must lower to CallProc NativeListNth"
  );
  assert!(
    read_fn.body.iter().any(|e| expr_contains(e, &|n| matches!(
      &n.kind,
      PerceusExprKind::CallDirect { callee_ns, callee_def, .. }
        if callee_ns.as_ref() == crate::calcit::CORE_NS && callee_def.as_ref() == "&tuple:nth"
    ))),
    "heterogeneous TupleNth must lower to CallDirect `&tuple:nth`"
  );
}

#[test]
fn let_bound_method_result_narrowed_by_assert_traits_and_assert_type_verifies_without_leak() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-let-trait-leak)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.method/main!) (:mode :native) (:reload-fn 'demo.method/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.method
    %{} 'FileEntry
      :defs $ {}
        'NumTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait NumTrait (.inc (Fn Self (-> Self))) (.show AnyFn)
          :examples $ []
          :schema $ quote Trait
        'NumBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum NumBox (:number Number) (:impls NumTrait)
          :examples $ []
          :schema $ quote EnumDef
        'Num $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl NumBox NumTrait
            .inc $ fn (x) (update x 1 inc)
            .show $ fn (x)
              str $ &enum:nth x 1
          :examples $ []
          :schema $ quote Impl
        'PairBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum PairBox (:pair String String) (:empty)
          :examples $ []
          :schema $ quote EnumDef
        'wrap-id $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro wrap-id (x)
            quasiquote ~x
          :examples $ []
          :schema $ quote $ Macro Syntax
            -> $ Expr Dynamic
        'test-method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-method ()
            let
                a0 $ NumBox :number 0
              assert-traits a0 NumTrait calcit.core/Debug
              let
                  a1 $ .inc a0
                assert-type a1 NumBox
                assert-traits a1 NumTrait calcit.core/Debug
                let
                    a2 $ .inc a1
                  assert-traits a2 NumTrait calcit.core/Debug
                  assert= (NumBox :number 2) a2
                  assert= |1 $ .show a1
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'narrow-and-shadow $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn narrow-and-shadow (dyn-val p)
            let
                y dyn-val
              assert-type y Number
              let
                  base $ &+ y y
                  shadowed $ let
                      y |inner
                    &str:count y
                  wild $ match p
                    (:pair _ _) 1
                    (:empty) 0
                &+ (&+ base shadowed) wild
          :examples $ []
          :schema $ quote $ Fn Dynamic PairBox (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            test-method
            narrow-and-shadow 21 (PairBox :pair |a |b)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.method
"#;
  let perceus = compile_and_lower_perceus(
    snapshot_text,
    "demo.method",
    &[
      "NumTrait",
      "NumBox",
      "Num",
      "PairBox",
      "wrap-id",
      "test-method",
      "narrow-and-shadow",
      "main!",
    ],
  );
  verify_perceus_program(&perceus).expect("Let binding narrowed by assert-traits/assert-type must verify without leaks");

  let method_fn = get_fn(&perceus, "demo.method", "test-method");
  assert!(
    method_fn.body.iter().any(|e| expr_contains(
      e,
      &|n| matches!(&n.kind, PerceusExprKind::Dup { local, .. } if local.sym.as_ref() == "a2")
    )),
    "multi-use let-bound heap local `a2` narrowed to TraitSet must emit Dup before first consumption"
  );
}

#[test]
fn real_project_snapshots_verify_with_zero_perceus_errors() {
  fn noop_log(_xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, crate::calcit::CalcitErr> {
    Ok(Calcit::Unit)
  }

  let _guard = program::lock_program_test_state();
  let log_sig = crate::ProcTypeSignature {
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Variadic(crate::calcit::DYNAMIC_TYPE.clone()))],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
  };
  for name in ["echo", "println", "eprintln"] {
    crate::builtins::register_import_proc_with_descriptor(
      name,
      noop_log,
      crate::builtins::RegisteredProcDescriptor {
        tags: HashSet::from([EdnTag::new("log"), EdnTag::new("io")]),
        type_signature: Some(log_sig.clone()),
        ..Default::default()
      },
    );
  }

  let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
  let module_folder = repo_root.join(".calcit-Test-Modules-Unused");

  for rel_path in [
    "calcit/test.cirru",
    "calcit/test-wasm.cirru",
    "examples/wasi-command/calcit.cirru",
    "examples/wasmcloud-http/calcit.cirru",
    "examples/wasi-http-db/calcit.cirru",
  ] {
    let full_path = repo_root.join(rel_path);
    let base_dir = full_path.parent().expect("snapshot parent");
    let loaded = crate::load_module_with_sources(full_path.to_str().expect("utf8 path"), base_dir, &module_folder)
      .unwrap_or_else(|e| panic!("load {rel_path} failed: {e}"));
    let mut snap = loaded.snapshot;

    // Determine target project namespaces from the root snapshot file itself (matching `analyze typed-ir`).
    let mut raw = std::fs::read_to_string(&full_path).expect("read root snapshot");
    crate::strip_shebang(&mut raw);
    let root_edn = cirru_edn::parse(&raw).expect("parse root snapshot");
    let root_snap = crate::snapshot::load_snapshot_data(&root_edn, full_path.to_str().expect("utf8 path")).expect("load root snapshot");
    let target_ns_set: HashSet<String> = root_snap.files.keys().filter(|ns| !ns.ends_with(".$meta")).cloned().collect();
    let all_project_ns: HashSet<String> = snap.files.keys().cloned().collect();

    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }

    preprocess::set_project_namespaces(&all_project_ns);
    if let Ok(entry) = snap.active_entry() {
      program::configure_entry_target(entry.target);
    }
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }

    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      crate::calcit::CORE_NS,
      crate::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");

    let warnings = RefCell::new(vec![]);
    let mut sorted_ns: Vec<&String> = target_ns_set.iter().collect();
    sorted_ns.sort();
    for ns in sorted_ns {
      if let Some(file) = root_snap.files.get(ns) {
        let mut def_names: Vec<&String> = file.defs.keys().collect();
        def_names.sort();
        for def_name in def_names {
          preprocess::ensure_ns_def_compiled(ns, def_name, &warnings, &CallStackList::default())
            .unwrap_or_else(|e| panic!("preprocess {rel_path} `{ns}/{def_name}` failed: {e}"));
        }
      }
    }

    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    let typed = lower_compiled_program(&compiled, Some(&target_ns_set))
      .unwrap_or_else(|e| panic!("lower_compiled_program {rel_path} failed: {e}"));
    let perceus = lower_perceus_program(&typed);
    if let Err(errors) = verify_perceus_program(&perceus) {
      panic!("expected 0 Perceus verification errors on `{rel_path}`, got: {errors:?}");
    }
    if rel_path == "examples/wasi-command/calcit.cirru" {
      assert!(
        perceus.stats.total_reuses >= 1,
        "expected StructConstruct in-place reuse on `examples/wasi-command/calcit.cirru`, got {:?}",
        perceus.stats
      );
    }
  }
  program::configure_entry_target(None);
}

#[test]
fn cross_namespace_enums_and_structs_with_same_short_name_never_unsoundly_reuse() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-cross-ns)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bridge/main!) (:mode :native) (:reload-fn 'demo.bridge/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'ns1.wire $ %{} 'FileEntry
      :defs $ {}
        'Msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Msg (:ping) (:pong)
          :examples $ []
          :schema nil
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet (:id Number) (:tag String)
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns ns1.wire
    'ns2.wire $ %{} 'FileEntry
      :defs $ {}
        'Msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Msg (:ping Number Number Number) (:pong)
          :examples $ []
          :schema nil
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet (:id Number) (:tag String)
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns ns2.wire
    'demo.bridge $ %{} 'FileEntry
      :defs $ {}
        'convert-msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn convert-msg (m)
            match m
              (:ping) (ns2.wire/Msg :ping 10 20 30)
              (:pong) (ns2.wire/Msg :pong)
          :examples $ []
          :schema $ quote $ Fn ns1.wire/Msg (-> ns2.wire/Msg)
        'convert-packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn convert-packet (p)
            ns2.wire/Packet :id (&+ (:id p) 1) :tag (:tag p)
          :examples $ []
          :schema $ quote $ Fn ns1.wire/Packet (-> ns2.wire/Packet)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m2 $ convert-msg (ns1.wire/Msg :ping)
                p2 $ convert-packet (ns1.wire/Packet :id 4 :tag |ok)
              match m2
                (:ping a b c) (&+ (&+ a b) (&+ c (:id p2)))
                (:pong) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bridge
          :require
            ns1.wire :as ns1.wire
            ns2.wire :as ns2.wire
"#;

  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["ns1.wire".to_owned(), "ns2.wire".to_owned(), "demo.bridge".to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let core_warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    crate::calcit::CORE_NS,
    crate::calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for (ns, def) in [
    ("ns1.wire", "Msg"),
    ("ns1.wire", "Packet"),
    ("ns2.wire", "Msg"),
    ("ns2.wire", "Packet"),
    ("demo.bridge", "convert-msg"),
    ("demo.bridge", "convert-packet"),
    ("demo.bridge", "main!"),
  ] {
    preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default()).expect("preprocess def");
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
  let perceus = lower_perceus_program(&typed);
  verify_perceus_program(&perceus).expect("cross-ns conversion must verify");

  let conv_msg = get_fn(&perceus, "demo.bridge", "convert-msg");
  assert_eq!(
    conv_msg.stats.total_reuses, 0,
    "cross-namespace `ns1.wire/Msg` (16B) -> `ns2.wire/Msg` (40B) MUST NEVER reuse in place"
  );
  let conv_pkt = get_fn(&perceus, "demo.bridge", "convert-packet");
  assert_eq!(
    conv_pkt.stats.total_reuses, 0,
    "cross-namespace `ns1.wire/Packet` -> `ns2.wire/Packet` MUST NEVER reuse across distinct definitions"
  );
}

#[test]
fn struct_construct_and_enum_construct_hoist_borrows_for_inplace_reuse() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-hoist-reuse)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hoist/main!) (:mode :native) (:reload-fn 'demo.hoist/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.hoist
    %{} 'FileEntry
      :defs $ {}
        'Manifest $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Manifest (:name String) (:enabled Bool) (:revision Number)
          :examples $ []
          :schema nil
        'Step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Step (:val Number) (:done Number)
          :examples $ []
          :schema nil
        'rebuild-direct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rebuild-direct (prefix m rev)
            Manifest :name (&str:concat prefix (:name m)) :enabled (:enabled m) :revision rev
          :examples $ []
          :schema $ quote $ Fn String Manifest Number (-> Manifest)
        'rebuild-let-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rebuild-let-result (prefix m)
            let
                name $ :name m
                rev $ :revision m
              if (&< rev 0)
                Result :err |bad
                Result :ok $ Manifest :name (&str:concat prefix name) :enabled (:enabled m) :revision (&+ rev 1)
          :examples $ []
          :schema $ quote $ Fn String Manifest (-> (Result Manifest String))
        'advance-step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn advance-step (s)
            match s
              (:val x)
                Step :done $ &+ x
                  match s
                    (:val y) y
                    (:done z) z
              (:done z) (Step :done z)
          :examples $ []
          :schema $ quote $ Fn Step (-> Step)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m1 $ rebuild-direct |pre- (Manifest :name |app :enabled true :revision 1) 2
                res $ rebuild-let-result |prod- m1
                st $ advance-step (Step :val 5)
              match res
                (:ok m2)
                  match st
                    (:val v) v
                    (:done d) (&+ d (:revision m2))
                (:err _) -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hoist
"#;
  let perceus = compile_and_lower_perceus(
    snapshot_text,
    "demo.hoist",
    &["Manifest", "Step", "rebuild-direct", "rebuild-let-result", "advance-step", "main!"],
  );
  verify_perceus_program(&perceus).expect("hoisted StructConstruct & EnumConstruct reuse must verify with 0 errors");

  let direct_fn = get_fn(&perceus, "demo.hoist", "rebuild-direct");
  assert_eq!(direct_fn.stats.total_reuses, 1);
  assert!(
    direct_fn.body.iter().any(|e| expr_contains(e, &|n| matches!(
      &n.kind,
      PerceusExprKind::ReuseAlloc {
        kind: ReuseAllocKind::StructConstruct { .. },
        ..
      }
    ))),
    "rebuild-direct must emit ReuseAlloc(StructConstruct)"
  );

  let let_fn = get_fn(&perceus, "demo.hoist", "rebuild-let-result");
  assert_eq!(let_fn.stats.total_reuses, 1);
  assert!(
    let_fn.body.iter().any(|e| expr_contains(e, &|n| matches!(
      &n.kind,
      PerceusExprKind::ReuseAlloc {
        kind: ReuseAllocKind::StructConstruct { .. },
        ..
      }
    ))),
    "rebuild-let-result must emit ReuseAlloc(StructConstruct)"
  );

  let step_fn = get_fn(&perceus, "demo.hoist", "advance-step");
  assert_eq!(
    step_fn.stats.total_reuses, 2,
    "both Match arms of advance-step (including payload borrowing scrutinee `s`) must emit ReuseAlloc(EnumConstruct)"
  );
}

#[test]
fn let_seeded_struct_reuse_survives_enum_match_and_identity_else_and_if_cond_dup() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-nested-reuse-edges)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.edges/main!) (:mode :native) (:reload-fn 'demo.edges/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.edges
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Choice (:num Number) (:empty)
          :examples $ []
          :schema nil
        'positive-choice? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn positive-choice? (c)
            match c
              (:num n) (&> n 0)
              (:empty) false
          :examples $ []
          :schema $ quote $ Fn Choice (-> Bool)
        'clamp-choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn clamp-choice (c)
            match c
              (:num n)
                if (positive-choice? c) (Choice :num n) (Choice :num 0)
              (:empty) (Choice :empty)
          :examples $ []
          :schema $ quote $ Fn Choice (-> Choice)
        'bump-if-flag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump-if-flag (flag p)
            let
                x $ :x p
                y $ :y p
              if flag (Point :x (&+ x 1) :y y) p
          :examples $ []
          :schema $ quote $ Fn Bool Point (-> Point)
        'apply-opt-dx $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-opt-dx (p opt)
            let
                x $ :x p
                y $ :y p
              match opt
                (:some dx) (Point :x (&+ x dx) :y y)
                (:none) p
          :examples $ []
          :schema $ quote $ Fn Point (Option Number) (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                c2 $ clamp-choice (Choice :num -5)
                p1 $ bump-if-flag true (Point :x 1 :y 2)
                p2 $ apply-opt-dx p1 (Option :some 10)
              match c2
                (:num n) (&+ n (&+ (:x p2) (:y p2)))
                (:empty) -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.edges
"#;
  let perceus = compile_and_lower_perceus(
    snapshot_text,
    "demo.edges",
    &[
      "Point",
      "Choice",
      "positive-choice?",
      "clamp-choice",
      "bump-if-flag",
      "apply-opt-dx",
      "main!",
    ],
  );
  verify_perceus_program(&perceus).expect("nested reuse edges must verify with 0 errors");

  let clamp_fn = get_fn(&perceus, "demo.edges", "clamp-choice");
  assert_eq!(
    clamp_fn.stats.total_reuses, 3,
    "If branches inside Match must keep EnumConstruct reuse even when `cond` consumes a Dup of `c`"
  );

  let bump_fn = get_fn(&perceus, "demo.edges", "bump-if-flag");
  assert_eq!(
    bump_fn.stats.total_reuses, 1,
    "`let` projection + `if flag (Point ...) p` must reuse `p` in the reconstructing branch"
  );

  let opt_fn = get_fn(&perceus, "demo.edges", "apply-opt-dx");
  assert_eq!(
    opt_fn.stats.total_reuses, 1,
    "outer `Let`-seeded Point candidate must survive inner `Match` on `Option` when arm constructs `Point`"
  );
}

#[test]
fn ref_safe_predicate_allows_recursive_immutable_adts_and_rejects_cycle_carriers() {
  let _guard = program::lock_program_test_state();

  // Positive: scalars, String, Buffer, collections, tuples, and recursive immutable ADTs
  assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::Number));
  assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::Bool));
  assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::Tag));
  assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::String));
  assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::Buffer));
  assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::List(Arc::new(
    CalcitTypeAnnotation::String
  ))));
  assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Tag),
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::Buffer),
    ]))),
  )));

  // Negative: nested Ref, Fn/DynFn, Any, DynTrait, Dynamic, unconstrained TypeVar
  assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::Ref(
    Arc::new(CalcitTypeAnnotation::Number),
    Default::default()
  )));
  assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::DynFn));
  assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::Any));
  assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::Dynamic));
  assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::TypeVar(Arc::from("T"))));
  assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::List(Arc::new(
    CalcitTypeAnnotation::Any
  ))));

  // Recursive immutable ADT (`Link` with `Option Link`) inside `defref` + local `(ref ...)` verifies cleanly.
  let ok_snapshot = r#"{} (:package |perceus-ref-safe-ok)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.refok/main!) (:mode :native) (:reload-fn 'demo.refok/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.refok
    %{} 'FileEntry
      :defs $ {}
        'Link $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Link (:label String) (:next (Option demo.refok/Link))
          :examples $ []
          :schema $ quote StructDef
        '*head $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *head (Link :label |root :next (Option :none))
          :examples $ []
          :schema $ quote $ Ref demo.refok/Link
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                cell $ ref ([] (Link :label |leaf :next (Option :none)))
              &str:count (:label (deref *head))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.refok
"#;
  let ok_perceus = compile_and_lower_perceus(ok_snapshot, "demo.refok", &["Link", "*head", "main!"]);
  verify_perceus_program(&ok_perceus).expect("recursive immutable ADT in Ref<T> must satisfy RefSafe");

  // Nominal struct carrying a closure inside `Ref<Holder>` must be rejected by `ref_payload_cycle_violation`.
  let mut bad_holder_def =
    CalcitStructDef::from_fields(EdnTag::new("Holder"), vec![EdnTag::new("cb")]).with_definition_ref("demo.bad", "Holder");
  bad_holder_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::DynFn)]);
  let bad_holder_ty = CalcitTypeAnnotation::struct_type(Arc::new(bad_holder_def));
  assert!(
    ref_payload_cycle_violation(&bad_holder_ty, None).is_some(),
    "Struct containing a closure must be rejected inside Ref<T>"
  );
}

#[test]
fn borrow_inference_scc_mutual_recursion_and_four_safety_invariants() {
  let snapshot_text = r#"
{} (:about "|borrow inference invariants test") (:package |demo.borrow) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.borrow/main!) (:mode :native) (:reload-fn 'demo.borrow/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.borrow
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Wrap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Wrap (:s String)
          :examples $ []
          :schema nil
        'ping-len $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ping-len (n s)
            if (&<= n 0) (&str:count s)
              pong-len (&- n 1) s
          :examples $ []
          :schema $ quote $ Fn Number String (-> Number)
        'pong-len $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pong-len (n s)
            if (&<= n 0) (&str:utf8-byte-count s)
              ping-len (&- n 1) s
          :examples $ []
          :schema $ quote $ Fn Number String (-> Number)
        'escape-ret $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn escape-ret (s)
            , s
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'escape-struct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn escape-struct (s)
            Wrap :s s
          :examples $ []
          :schema $ quote $ Fn String (-> Wrap)
        'escape-lambda $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn escape-lambda (s)
            fn () (&str:count s)
          :examples $ []
          :schema $ quote $ Fn String (-> (Fn (-> Number)))
        'move-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn move-point (p)
            &struct:assoc p :x (&+ (:x p) 1)
          :examples $ []
          :schema $ quote $ Fn Point (-> Point)
        'swap-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn swap-read (n a b)
            if (&<= n 0) (&+ (&str:count a) (&str:count b))
              recur (&- n 1) b a
          :examples $ []
          :schema $ quote $ Fn Number String String (-> Number)
        'grow-and-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn grow-and-read (n acc)
            if (&<= n 0) (&str:count acc)
              recur (&- n 1) (&str:concat acc |x)
          :examples $ []
          :schema $ quote $ Fn Number String (-> Number)
        'sneaky $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sneaky (borrowed-p owned-p)
            let
                updated $ &struct:assoc owned-p :x 99
              &+ (:x borrowed-p) (:x updated)
          :examples $ []
          :schema $ quote $ Fn Point Point (-> Number)
        'sneaky-rev $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sneaky-rev (owned-p borrowed-p)
            let
                updated $ &struct:assoc owned-p :x 99
              &+ (:x borrowed-p) (:x updated)
          :examples $ []
          :schema $ quote $ Fn Point Point (-> Number)
        'call-sneaky $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-sneaky ()
            let
                p $ Point :x 10 :y 20
              sneaky p p
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'call-sneaky-rev $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-sneaky-rev ()
            let
                p $ Point :x 10 :y 20
              sneaky-rev p p
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &+ (ping-len 4 |hello)
              &+ (swap-read 3 |ab |cde)
                &+ (grow-and-read 2 |a)
                  &+ (call-sneaky) (call-sneaky-rev)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.borrow
"#;
  let perceus = compile_and_lower_perceus(
    snapshot_text,
    "demo.borrow",
    &[
      "Point",
      "Wrap",
      "ping-len",
      "pong-len",
      "escape-ret",
      "escape-struct",
      "escape-lambda",
      "move-point",
      "swap-read",
      "grow-and-read",
      "sneaky",
      "sneaky-rev",
      "call-sneaky",
      "call-sneaky-rev",
      "main!",
    ],
  );
  verify_perceus_program(&perceus).expect("borrow-inferred SCC program must verify cleanly");

  // Invariant A + SCC mutual recursion: both ping-len and pong-len borrow `s` with 0 Dup / 0 Drop.
  let ping_fn = get_fn(&perceus, "demo.borrow", "ping-len");
  let pong_fn = get_fn(&perceus, "demo.borrow", "pong-len");
  assert_eq!(ping_fn.params[1].param_ownership, ParamOwnership::Borrowed);
  assert_eq!(pong_fn.params[1].param_ownership, ParamOwnership::Borrowed);
  assert_eq!(ping_fn.stats.total_dups, 0);
  assert_eq!(ping_fn.stats.total_drops, 0);
  assert_eq!(pong_fn.stats.total_dups, 0);
  assert_eq!(pong_fn.stats.total_drops, 0);

  // Invariant A: escaping params demote to Owned.
  assert_eq!(
    get_fn(&perceus, "demo.borrow", "escape-ret").params[0].param_ownership,
    ParamOwnership::Owned
  );
  assert_eq!(
    get_fn(&perceus, "demo.borrow", "escape-struct").params[0].param_ownership,
    ParamOwnership::Owned
  );
  assert_eq!(
    get_fn(&perceus, "demo.borrow", "escape-lambda").params[0].param_ownership,
    ParamOwnership::Owned
  );

  // Invariant B: in-place reuse candidate stays Owned and keeps DropReuse.
  let move_fn = get_fn(&perceus, "demo.borrow", "move-point");
  assert_eq!(move_fn.params[0].param_ownership, ParamOwnership::Owned);
  assert_eq!(move_fn.stats.total_reuses, 1);

  // Invariant C: Recur swapping borrowed params keeps both Borrowed; passing fresh owned alloc demotes to Owned.
  let swap_fn = get_fn(&perceus, "demo.borrow", "swap-read");
  assert_eq!(swap_fn.params[1].param_ownership, ParamOwnership::Borrowed);
  assert_eq!(swap_fn.params[2].param_ownership, ParamOwnership::Borrowed);
  assert_eq!(swap_fn.stats.total_dups, 0);
  assert_eq!(swap_fn.stats.total_drops, 0);
  let grow_fn = get_fn(&perceus, "demo.borrow", "grow-and-read");
  assert_eq!(grow_fn.params[1].param_ownership, ParamOwnership::Owned);

  // Invariant D: aliasing `(sneaky p p)` and `(sneaky-rev p p)` auto-insert Dup + post-call Drop.
  let sneaky_fn = get_fn(&perceus, "demo.borrow", "sneaky");
  assert_eq!(sneaky_fn.params[0].param_ownership, ParamOwnership::Borrowed);
  assert_eq!(sneaky_fn.params[1].param_ownership, ParamOwnership::Owned);
  assert_eq!(sneaky_fn.stats.total_reuses, 1);

  let call_sneaky = get_fn(&perceus, "demo.borrow", "call-sneaky");
  assert!(call_sneaky.stats.total_dups >= 1, "aliased Owned+Borrowed call must Dup `p`");
  assert!(call_sneaky.stats.total_drops >= 1, "caller must Drop dead borrowed `p` after call");

  let call_sneaky_rev = get_fn(&perceus, "demo.borrow", "call-sneaky-rev");
  assert!(
    call_sneaky_rev.stats.total_dups >= 1,
    "reversed aliased Owned+Borrowed call must Dup `p`"
  );
  assert!(
    call_sneaky_rev.stats.total_drops >= 1,
    "caller must Drop dead borrowed `p` after reversed call"
  );
}

#[test]
fn verifier_rejects_invalid_borrow_ir() {
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let s_local = PerceusLocal::new(Arc::from("s"), 1);

  // 1. Illegal Drop on Borrowed parameter.
  let bad_drop = PerceusFn {
    params: vec![PerceusParam {
      sym: Arc::from("s"),
      idx: 1,
      ty: str_ty.clone(),
      ownership: RcOwnershipClass::HeapManaged,
      param_ownership: ParamOwnership::Borrowed,
    }],
    rest_param: None,
    return_ty: num_ty.clone(),
    body: vec![PerceusExpr::new(
      num_ty.clone(),
      PerceusExprKind::Drop {
        local: s_local,
        ty: str_ty.clone(),
        body: Box::new(PerceusExpr::new(
          num_ty.clone(),
          PerceusExprKind::Literal(TypedLiteral::Number(1.0)),
        )),
      },
    )],
    export_kind: TypedExportKind::Normal,
    stats: PerceusStats::default(),
  };
  let mut errs = Vec::new();
  verify_perceus_fn("test/bad-drop-borrowed", &bad_drop, &[], &mut errs);
  assert!(
    errs.iter().any(|e| e.message.contains("illegal Drop on borrowed parameter")),
    "expected illegal Drop on borrowed parameter error, got: {errs:?}"
  );

  // 2. Illegal consuming use of Borrowed parameter.
  let bad_consume = PerceusFn {
    params: vec![PerceusParam {
      sym: Arc::from("s"),
      idx: 1,
      ty: str_ty.clone(),
      ownership: RcOwnershipClass::HeapManaged,
      param_ownership: ParamOwnership::Borrowed,
    }],
    rest_param: None,
    return_ty: str_ty.clone(),
    body: vec![PerceusExpr::new(
      str_ty.clone(),
      PerceusExprKind::Local {
        sym: Arc::from("s"),
        idx: 1,
      },
    )],
    export_kind: TypedExportKind::Normal,
    stats: PerceusStats::default(),
  };
  let mut consume_errs = Vec::new();
  verify_perceus_fn("test/bad-consume-borrowed", &bad_consume, &[], &mut consume_errs);
  assert!(
    consume_errs
      .iter()
      .any(|e| e.message.contains("consuming use of borrowed parameter")),
    "expected consuming use error, got: {consume_errs:?}"
  );

  // 3. Recur passing an owned local into a Borrowed slot (violating Invariant C).
  let bad_recur = PerceusFn {
    params: vec![
      PerceusParam {
        sym: Arc::from("owned_s"),
        idx: 0,
        ty: str_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: ParamOwnership::Owned,
      },
      PerceusParam {
        sym: Arc::from("s"),
        idx: 1,
        ty: str_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: ParamOwnership::Borrowed,
      },
    ],
    rest_param: None,
    return_ty: num_ty.clone(),
    body: vec![PerceusExpr::new(
      num_ty,
      PerceusExprKind::Recur(vec![
        PerceusExpr::new(str_ty.clone(), PerceusExprKind::Literal(TypedLiteral::Str(Arc::from("x")))),
        PerceusExpr::borrowed_local(str_ty, Arc::from("owned_s"), 0),
      ]),
    )],
    export_kind: TypedExportKind::Normal,
    stats: PerceusStats::default(),
  };
  let mut recur_errs = Vec::new();
  verify_perceus_fn("test/bad-recur-borrowed", &bad_recur, &[], &mut recur_errs);
  assert!(
    recur_errs.iter().any(|e| e.message.contains("unshadowed Borrowed parameter")),
    "expected Invariant C Recur borrow error, got: {recur_errs:?}"
  );
}

#[test]
fn chained_let_struct_reconstructions_reuse_intermediate_cells() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-chained-let-reuse)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.chain/main!) (:mode :native) (:reload-fn 'demo.chain/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.chain
    %{} 'FileEntry
      :defs $ {}
        'Manifest $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Manifest (:name String) (:enabled Bool) (:revision Number)
          :examples $ []
          :schema nil
        'chain-update $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn chain-update (prefix m0)
            let
                scaled $ Manifest :name (:name m0) :enabled (:enabled m0) :revision (&* (:revision m0) 2)
                name $ :name scaled
                rev $ :revision scaled
              Manifest :name (&str:concat prefix name) :enabled (:enabled scaled) :revision rev
          :examples $ []
          :schema $ quote $ Fn String Manifest (-> Manifest)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m $ chain-update |prod- (Manifest :name |api :enabled true :revision 3)
              :revision m
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.chain
"#;
  let perceus = compile_and_lower_perceus(snapshot_text, "demo.chain", &["Manifest", "chain-update", "main!"]);
  verify_perceus_program(&perceus).expect("chained Let struct reuse must verify with 0 errors");

  let chain_fn = get_fn(&perceus, "demo.chain", "chain-update");
  assert_eq!(
    chain_fn.stats.total_reuses, 2,
    "both `m0 -> scaled` and `scaled -> result` must emit in-place DropReuse without outer Let stealing `m0`"
  );
}
