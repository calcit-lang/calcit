//! Reachability analysis, reload entry resolution, unreached WASM import collection, and static-core audit.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use calcit_core::calcit::CORE_NS;
use calcit_core::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedLiteral, TypedProgram, TypedTypeValue,
  audit_typed_js_program_with_lint,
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
      def.for_each_root_expr(|expr| collect_referenced_defs(expr, &mut referenced));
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
    TypedExprKind::CallDirect { callee_ns, callee_def, .. } => {
      out.insert((callee_ns.clone(), callee_def.clone()));
    }
    TypedExprKind::TypeValue(TypedTypeValue::Impl(imp)) => {
      for v in imp.values.iter() {
        if let calcit_core::calcit::Calcit::Import(i) = v {
          out.insert((i.ns.clone(), i.def.clone()));
        }
      }
    }
    _ => {}
  }
  expr.for_each_child(|child| collect_referenced_defs(child, out));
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
        def.for_each_root_expr(|expr| {
          collect_referenced_defs(expr, &mut refs);
          collect_type_owner_namespaces_in_expr(expr, program, &mut queue);
        });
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
    TypedExprKind::StructConstruct { struct_def: Some(s), .. } => push_id(&struct_id(s, None, None)),
    TypedExprKind::EnumConstruct { enum_def: Some(e), .. } => push_id(&enum_id(e, None, None)),
    TypedExprKind::TraitCall { trait_def: Some(t), .. } => push_id(&trait_id(t, "", t.name.ref_str())),
    TypedExprKind::DynBox { trait_def, .. } => push_id(&trait_id(trait_def, "", trait_def.name.ref_str())),
    TypedExprKind::JsHostBoundary(calcit_core::typed_ir::TypedJsHostOp::JsDictEncode { plan, .. }) => {
      for node in &plan.nodes {
        match node {
          calcit_core::calcit::js_dict_plan::JsDictEncodeNode::Struct { type_id, .. }
          | calcit_core::calcit::js_dict_plan::JsDictEncodeNode::ScalarTrait { type_id } => push_id(type_id),
          _ => {}
        }
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS
        && matches!(
          callee_def.as_ref(),
          "decode-map-as"
            | "try-decode-map-as"
            | "parse-cirru-edn-as"
            | "try-parse-cirru-edn-as"
            | "format-cirru-edn-as"
            | "try-parse-json-as"
            | "format-json-as"
            | "encode-map-as"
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
    _ => {}
  }
  expr.for_each_child(|child| collect_type_owner_namespaces_in_expr(child, program, queue));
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
    def.for_each_root_expr(|expr| collect_referenced_defs(expr, &mut refs));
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

/// Given the set of definitions emitted per namespace in pass 1, compute the
/// reverse-transitive set of unreachable definitions that reference any omitted
/// definition (directly or through other unreachable definitions).
///
/// Reachable definitions are never skipped so genuine omitted-import errors in
/// reachable code continue to fail JavaScript target validation.
pub(super) fn collect_unreachable_defs_referencing_omitted(
  program: &TypedProgram,
  emitted_by_ns: &BTreeMap<Arc<str>, HashSet<Arc<str>>>,
  reachable_defs: &BTreeSet<(Arc<str>, Arc<str>)>,
) -> HashSet<(Arc<str>, Arc<str>)> {
  type DefKey = (Arc<str>, Arc<str>);

  let mut omitted: HashSet<DefKey> = HashSet::new();
  for (ns, module) in &program.modules {
    if ns.as_ref() == CORE_NS {
      continue;
    }
    let emitted = emitted_by_ns.get(ns);
    for def_name in module.defs.keys() {
      if emitted.is_none_or(|set| !set.contains(def_name)) {
        omitted.insert((ns.clone(), def_name.clone()));
      }
    }
  }
  if omitted.is_empty() {
    return HashSet::new();
  }

  let mut reverse_deps: HashMap<DefKey, Vec<DefKey>> = HashMap::new();
  for (ns, module) in &program.modules {
    let Some(emitted) = emitted_by_ns.get(ns) else {
      continue;
    };
    for (def_name, def) in &module.defs {
      if !emitted.contains(def_name) {
        continue;
      }
      let def_key = (ns.clone(), def_name.clone());
      if reachable_defs.contains(&def_key) {
        continue;
      }
      // JsFfi and WasmImport definitions do not emit their Calcit fallback body in JS.
      if matches!(
        &def.kind,
        TypedDefKind::Function(f) if matches!(f.export_kind, TypedExportKind::JsFfi { .. } | TypedExportKind::WasmImport { .. })
      ) {
        continue;
      }
      let mut refs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
      def.for_each_root_expr(|expr| collect_referenced_defs(expr, &mut refs));
      for dep in refs {
        if dep.0.as_ref() != CORE_NS && dep != def_key {
          reverse_deps.entry(dep).or_default().push(def_key.clone());
        }
      }
    }
  }

  let mut skipped_unreachable: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = omitted.into_iter().collect();
  while let Some(target) = queue.pop() {
    if let Some(dependents) = reverse_deps.get(&target) {
      for dependent in dependents {
        if skipped_unreachable.insert(dependent.clone()) {
          queue.push(dependent.clone());
        }
      }
    }
  }
  skipped_unreachable
}

pub(super) fn check_static_core_audit(program: &TypedProgram) -> Result<(), Vec<String>> {
  audit_typed_js_program_with_lint(program)
}
