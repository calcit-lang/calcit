//! Reachability analysis, reload entry resolution, unreached WASM import collection, and static-core audit.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use calcit_core::calcit::CORE_NS;
use calcit_core::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedLiteral, TypedProgram, TypedTypeValue,
  audit_typed_js_target_ir,
};

use super::TypedJsEmitOptions;
use super::defs::infer_impl_target_type_id;
use super::nominal::{enum_id, struct_id, trait_id};

pub(super) fn resolve_reload_entry<'a>(
  program: &'a TypedProgram,
  init_ns: &'a str,
  init_def: &'a str,
  options: &TypedJsEmitOptions,
) -> Result<Option<(&'a str, &'a str, &'a TypedDef)>, Vec<String>> {
  if let Some(raw_spec) = options.reload_fn.as_deref() {
    let (reload_ns, reload_def) = match raw_spec.split_once('/') {
      Some((ns, def)) => (ns, def),
      None => (init_ns, raw_spec),
    };
    let Some(module) = program.modules.get(reload_ns) else {
      return Err(vec![format!(
        "typed-ir JS reload namespace `{reload_ns}` not found in lowered program"
      )]);
    };
    let Some(def) = module.defs.get(reload_def) else {
      return Err(vec![format!(
        "typed-ir JS reload definition `{reload_ns}/{reload_def}` not found in lowered program"
      )]);
    };
    return Ok(Some((module.namespace.as_ref(), def.name.as_ref(), def)));
  }

  // Auto-detect reload entry in lowered program when not explicitly overridden:
  // 1. Canonical `<init_ns>/reload!`
  if init_def != "reload!"
    && let Some(entry_mod) = program.modules.get(init_ns)
    && let Some(def) = entry_mod.defs.get("reload!")
  {
    return Ok(Some((entry_mod.namespace.as_ref(), def.name.as_ref(), def)));
  }

  // 2. Unique `<other_ns>/reload!` across lowered modules
  let reload_named: Vec<(&str, &str, &TypedDef)> = program
    .modules
    .values()
    .filter_map(|m| {
      m.defs.get("reload!").and_then(|d| {
        if m.namespace.as_ref() == init_ns && d.name.as_ref() == init_def {
          None
        } else {
          Some((m.namespace.as_ref(), d.name.as_ref(), d))
        }
      })
    })
    .collect();
  if let [(r_ns, r_def, def)] = reload_named.as_slice() {
    return Ok(Some((*r_ns, *r_def, *def)));
  }

  // 3. Unique unreferenced root function compiled alongside `init_fn` (custom `:reload-fn 'ns/on-reload!`)
  let mut referenced: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for module in program.modules.values() {
    for def in module.defs.values() {
      match &def.kind {
        TypedDefKind::Function(f) => {
          for expr in &f.body {
            collect_referenced_defs(expr, &mut referenced);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => collect_referenced_defs(init, &mut referenced),
        TypedDefKind::ImplDef(imp) => {
          for (_, expr) in &imp.methods {
            collect_referenced_defs(expr, &mut referenced);
          }
        }
        TypedDefKind::Const(expr) => collect_referenced_defs(expr, &mut referenced),
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
      }
    }
  }
  let mut unreferenced_roots = Vec::new();
  for module in program.modules.values() {
    for def in module.defs.values() {
      if module.namespace.as_ref() == init_ns && def.name.as_ref() == init_def {
        continue;
      }
      if let TypedDefKind::Function(f) = &def.kind
        && matches!(f.export_kind, TypedExportKind::Normal)
        && !referenced.contains(&(def.ns.clone(), def.name.clone()))
      {
        unreferenced_roots.push((module.namespace.as_ref(), def.name.as_ref(), def));
      }
    }
  }
  if let [(r_ns, r_def, def)] = unreferenced_roots.as_slice() {
    return Ok(Some((*r_ns, *r_def, *def)));
  }

  Ok(None)
}

pub(super) fn collect_referenced_defs(expr: &TypedExpr, out: &mut HashSet<(Arc<str>, Arc<str>)>) {
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => {
      out.insert((ns.clone(), def.clone()));
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      out.insert((callee_ns.clone(), callee_def.clone()));
      for arg in args {
        collect_referenced_defs(arg, out);
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_referenced_defs(init, out);
      for item in body {
        collect_referenced_defs(item, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_referenced_defs(cond, out);
      collect_referenced_defs(then_branch, out);
      collect_referenced_defs(else_branch, out);
    }
    TypedExprKind::Do(items) | TypedExprKind::Recur(items) | TypedExprKind::CallProc { args: items, .. } => {
      for item in items {
        collect_referenced_defs(item, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_referenced_defs(callee, out);
      for arg in args {
        collect_referenced_defs(arg, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_referenced_defs(receiver, out);
      for arg in args {
        collect_referenced_defs(arg, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_referenced_defs(trait_ref, out);
      collect_referenced_defs(receiver, out);
      for arg in args {
        collect_referenced_defs(arg, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_referenced_defs(v, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } => collect_referenced_defs(target, out),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_referenced_defs(target, out);
      for u in updates {
        collect_referenced_defs(&u.value, out);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        collect_referenced_defs(p, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_referenced_defs(scrutinee, out);
      for arm in arms {
        collect_referenced_defs(&arm.body, out);
      }
    }
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. } => {
      for el in elements {
        collect_referenced_defs(el, out);
      }
    }
    TypedExprKind::TupleNth { tuple, .. } => collect_referenced_defs(tuple, out),
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_referenced_defs(k, out);
        collect_referenced_defs(v, out);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => collect_referenced_defs(value, out),
    TypedExprKind::AnyDowncast { boxed, .. } => collect_referenced_defs(boxed, out),
    TypedExprKind::Lambda(f) => {
      for item in &f.body {
        collect_referenced_defs(item, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_referenced_defs(target, out);
      collect_referenced_defs(value, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|child| collect_referenced_defs(child, out));
    }
    TypedExprKind::TypeValue(TypedTypeValue::Impl(imp)) => {
      for v in imp.values.iter() {
        if let calcit_core::calcit::Calcit::Import(i) = v {
          out.insert((i.ns.clone(), i.def.clone()));
        }
      }
    }
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
}

pub(super) fn collect_reachable_modules(program: &TypedProgram, init_ns: &str, reload_ns: Option<&str>) -> HashSet<String> {
  let mut reachable: HashSet<String> = HashSet::new();
  let mut queue: Vec<String> = vec![init_ns.to_owned()];
  if let Some(r_ns) = reload_ns {
    queue.push(r_ns.to_owned());
  }
  loop {
    while let Some(ns) = queue.pop() {
      if !reachable.insert(ns.clone()) {
        continue;
      }
      let Some(module) = program.modules.get(ns.as_str()) else {
        continue;
      };
      if let Ok(prog_data) = calcit_core::program::PROGRAM_CODE_DATA.read()
        && let Some(file_data) = prog_data.get(ns.as_str())
      {
        for rule in file_data.import_map.values() {
          let target_ns = match rule.as_ref() {
            calcit_core::program::ImportRule::NsReferDef(target_ns, _)
            | calcit_core::program::ImportRule::NsAs(target_ns)
            | calcit_core::program::ImportRule::NsDefault(target_ns) => Some(target_ns.as_ref()),
          };
          if let Some(dep_ns) = target_ns
            && program.modules.contains_key(dep_ns)
            && !reachable.contains(dep_ns)
          {
            queue.push(dep_ns.to_owned());
          }
        }
      }
      let mut refs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
      for def in module.defs.values() {
        match &def.kind {
          TypedDefKind::Function(f) => {
            for expr in &f.body {
              collect_referenced_defs(expr, &mut refs);
              collect_type_owner_namespaces_in_expr(expr, program, &mut queue);
            }
          }
          TypedDefKind::GlobalRef { init, .. } => {
            collect_referenced_defs(init, &mut refs);
            collect_type_owner_namespaces_in_expr(init, program, &mut queue);
          }
          TypedDefKind::ImplDef(imp) => {
            for (_, expr) in &imp.methods {
              collect_referenced_defs(expr, &mut refs);
              collect_type_owner_namespaces_in_expr(expr, program, &mut queue);
            }
          }
          TypedDefKind::Const(expr) => {
            collect_referenced_defs(expr, &mut refs);
            collect_type_owner_namespaces_in_expr(expr, program, &mut queue);
          }
          TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
        }
      }
      for (dep_ns, _) in refs {
        if program.modules.contains_key(dep_ns.as_ref()) && !reachable.contains(dep_ns.as_ref()) {
          queue.push(dep_ns.to_string());
        }
      }
    }
    let mut found_impl = false;
    for (ns, module) in &program.modules {
      if reachable.contains(ns.as_ref()) {
        continue;
      }
      let has_relevant_impl = module.defs.values().any(|d| {
        if let TypedDefKind::ImplDef(imp) = &d.kind {
          let qualified_target = infer_impl_target_type_id(program, d, imp);
          let target_owner = qualified_target.as_deref().and_then(|id| id.split_once('/').map(|(o, _)| o));
          let trait_owner = imp
            .origin
            .as_ref()
            .and_then(|t| t.definition_ref.as_deref().and_then(|id| id.split_once('/').map(|(o, _)| o)));
          target_owner.is_some_and(|o| reachable.contains(o)) || trait_owner.is_some_and(|o| reachable.contains(o))
        } else {
          false
        }
      });
      if has_relevant_impl {
        queue.push(ns.to_string());
        found_impl = true;
      }
    }
    if !found_impl {
      break;
    }
  }
  reachable
}

pub(super) fn collect_type_owner_namespaces_in_expr(expr: &TypedExpr, program: &TypedProgram, queue: &mut Vec<String>) {
  let mut push_id = |id: &str| {
    if let Some((owner_ns, _)) = id.split_once('/')
      && owner_ns != CORE_NS
      && program.modules.contains_key(owner_ns)
    {
      queue.push(owner_ns.to_owned());
    }
  };
  match &expr.kind {
    TypedExprKind::StructConstruct {
      struct_def: Some(s),
      fields,
    } => {
      push_id(&struct_id(s, None, None));
      for (_, v) in fields {
        collect_type_owner_namespaces_in_expr(v, program, queue);
      }
    }
    TypedExprKind::EnumConstruct {
      enum_def: Some(e),
      payloads,
      ..
    } => {
      push_id(&enum_id(e, None, None));
      for p in payloads {
        collect_type_owner_namespaces_in_expr(p, program, queue);
      }
    }
    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      receiver,
      args,
      ..
    } => {
      if let Some(t) = trait_def {
        push_id(&trait_id(t, "", t.name.ref_str()));
      }
      collect_type_owner_namespaces_in_expr(trait_ref, program, queue);
      collect_type_owner_namespaces_in_expr(receiver, program, queue);
      for a in args {
        collect_type_owner_namespaces_in_expr(a, program, queue);
      }
    }
    TypedExprKind::DynBox { value, trait_def } => {
      push_id(&trait_id(trait_def, "", trait_def.name.ref_str()));
      collect_type_owner_namespaces_in_expr(value, program, queue);
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_type_owner_namespaces_in_expr(init, program, queue);
      for b in body {
        collect_type_owner_namespaces_in_expr(b, program, queue);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_type_owner_namespaces_in_expr(cond, program, queue);
      collect_type_owner_namespaces_in_expr(then_branch, program, queue);
      collect_type_owner_namespaces_in_expr(else_branch, program, queue);
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS
        && matches!(
          callee_def.as_ref(),
          "decode-map-as" | "try-decode-map-as" | "parse-cirru-edn-as" | "try-parse-cirru-edn-as" | "encode-map-as"
        )
        && let Some(TypedExpr {
          kind: TypedExprKind::Literal(TypedLiteral::Str(shape_json)),
          ..
        }) = args.get(1)
      {
        for id in extract_shape_json_nominal_ids(shape_json) {
          push_id(&id);
        }
      }
      for x in args {
        collect_type_owner_namespaces_in_expr(x, program, queue);
      }
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        collect_type_owner_namespaces_in_expr(x, program, queue);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_type_owner_namespaces_in_expr(callee, program, queue);
      for a in args {
        collect_type_owner_namespaces_in_expr(a, program, queue);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_type_owner_namespaces_in_expr(receiver, program, queue);
      for a in args {
        collect_type_owner_namespaces_in_expr(a, program, queue);
      }
    }
    TypedExprKind::StructConstruct { struct_def: None, fields } => {
      for (_, v) in fields {
        collect_type_owner_namespaces_in_expr(v, program, queue);
      }
    }
    TypedExprKind::EnumConstruct {
      enum_def: None, payloads, ..
    } => {
      for p in payloads {
        collect_type_owner_namespaces_in_expr(p, program, queue);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      collect_type_owner_namespaces_in_expr(target, program, queue);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_type_owner_namespaces_in_expr(target, program, queue);
      for u in updates {
        collect_type_owner_namespaces_in_expr(&u.value, program, queue);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_type_owner_namespaces_in_expr(scrutinee, program, queue);
      for arm in arms {
        collect_type_owner_namespaces_in_expr(&arm.body, program, queue);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_type_owner_namespaces_in_expr(k, program, queue);
        collect_type_owner_namespaces_in_expr(v, program, queue);
      }
    }
    TypedExprKind::Lambda(f) => {
      for item in &f.body {
        collect_type_owner_namespaces_in_expr(item, program, queue);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_type_owner_namespaces_in_expr(target, program, queue);
      collect_type_owner_namespaces_in_expr(value, program, queue);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|child| collect_type_owner_namespaces_in_expr(child, program, queue));
    }
    TypedExprKind::TypeValue(tv) => match tv {
      TypedTypeValue::StructDef(s) => push_id(&struct_id(s, None, None)),
      TypedTypeValue::EnumDef(e) => push_id(&enum_id(e, None, None)),
      TypedTypeValue::Trait(t) => push_id(&trait_id(t, "", t.name.ref_str())),
      TypedTypeValue::Impl(imp) => {
        if let Some(t) = &imp.origin {
          push_id(&trait_id(t, "", t.name.ref_str()));
        }
        for v in imp.values.iter() {
          if let calcit_core::calcit::Calcit::Import(i) = v {
            push_id(&format!("{}/{}", i.ns, i.def));
          }
        }
      }
    },
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::Opaque(_) => {}
  }
}

pub(super) fn extract_shape_json_nominal_ids(shape_json: &str) -> Vec<String> {
  let mut out = Vec::new();
  let needle = "\"id\":\"";
  let mut rest = shape_json;
  while let Some(pos) = rest.find(needle) {
    let after = &rest[pos + needle.len()..];
    if let Some(end) = after.find('"') {
      out.push(after[..end].to_owned());
      rest = &after[end + 1..];
    } else {
      break;
    }
  }
  out
}

pub(super) fn collect_unreached_wasm_imports(
  program: &TypedProgram,
  init_ns: &str,
  init_def: &str,
  reload_entry: Option<(&str, &str)>,
) -> HashSet<(Arc<str>, Arc<str>)> {
  let mut reachable_defs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = vec![(Arc::from(init_ns), Arc::from(init_def))];
  if let Some((r_ns, r_def)) = reload_entry {
    queue.push((Arc::from(r_ns), Arc::from(r_def)));
  }
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      if matches!(
        def.kind,
        TypedDefKind::GlobalRef { .. } | TypedDefKind::Const(_) | TypedDefKind::ImplDef(_)
      ) {
        queue.push((ns.clone(), name.clone()));
      }
    }
  }
  while let Some((ns, name)) = queue.pop() {
    if !reachable_defs.insert((ns.clone(), name.clone())) {
      continue;
    }
    let Some(def) = program.modules.get(ns.as_ref()).and_then(|m| m.defs.get(name.as_ref())) else {
      continue;
    };
    let mut refs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
    match &def.kind {
      TypedDefKind::Function(f) => {
        for expr in &f.body {
          collect_referenced_defs(expr, &mut refs);
        }
      }
      TypedDefKind::GlobalRef { init, .. } => collect_referenced_defs(init, &mut refs),
      TypedDefKind::ImplDef(imp) => {
        for (_, expr) in &imp.methods {
          collect_referenced_defs(expr, &mut refs);
        }
      }
      TypedDefKind::Const(expr) => collect_referenced_defs(expr, &mut refs),
      TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
    }
    for pair in refs {
      if !reachable_defs.contains(&pair) {
        queue.push(pair);
      }
    }
  }

  let mut unreached = HashSet::new();
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      if let TypedDefKind::Function(f) = &def.kind
        && matches!(f.export_kind, TypedExportKind::WasmImport { .. })
        && !reachable_defs.contains(&(ns.clone(), name.clone()))
      {
        unreached.insert((ns.clone(), name.clone()));
      }
    }
  }
  unreached
}

pub(super) fn extract_audit_owner(entry: &str) -> &str {
  entry
    .split(" [")
    .next()
    .and_then(|head| head.split(" @").next())
    .and_then(|head| head.split(" ~@").next())
    .unwrap_or(entry)
}

pub(super) fn check_static_core_audit(program: &TypedProgram) -> Result<(), Vec<String>> {
  let audit = audit_typed_js_target_ir(program);
  let mut errors = Vec::new();
  let mut dynamic_audit_owners = BTreeSet::new();
  for site in audit.dynamic_expressions {
    dynamic_audit_owners.insert(extract_audit_owner(&site).to_owned());
    errors.push(format!("{site}: static-core audit rejected expression with Dynamic type"));
  }
  for site in audit.opaque_expressions {
    errors.push(format!("{site}: static-core audit rejected Opaque expression"));
  }
  for site in audit.js_host_boundary_expressions {
    errors.push(format!(
      "{site}: static-core audit rejected unauthorized :js-ffi JsHostBoundary expression without `:features :js-ffi`"
    ));
  }
  let (_, lint_errors) = calcit_core::typed_ir_lint::lint_typed_program_for_js(program);
  for err in lint_errors {
    if err.kind == calcit_core::typed_ir_lint::CoreLintErrorKind::DynamicLeakage
      && dynamic_audit_owners.contains(calcit_core::typed_ir_lint::normalize_core_lint_owner(&err.owner))
    {
      continue;
    }
    errors.push(err.to_string());
  }
  if errors.is_empty() { Ok(()) } else { Err(errors) }
}
