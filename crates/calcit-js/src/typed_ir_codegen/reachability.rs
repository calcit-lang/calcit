//! Reachability analysis, reload entry resolution, unreached WASM import collection, and static-core audit.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use calcit_core::calcit::CORE_NS;
use calcit_core::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedLiteral, TypedProgram, TypedTypeValue,
  audit_typed_def_for_js, audit_typed_js_target_ir, collect_reachable_typed_defs, extract_audit_owner, slice_reachable_typed_program,
};
use calcit_core::typed_ir_lint::{CoreLintErrorKind, lint_typed_program_for_js, normalize_core_lint_owner};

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

/// Return all reachable `defimpl`-bearing modules (excluding `init_ns` and `reload_ns`)
/// ordered topologically by module dependency (dependencies before dependents), with
/// deterministic alphabetical tie-breaking.
pub(super) fn topo_sort_impl_modules(program: &TypedProgram, init_ns: &str, reload_ns: Option<&str>) -> Vec<Arc<str>> {
  let mut deps_of: BTreeMap<Arc<str>, BTreeSet<Arc<str>>> = BTreeMap::new();
  let mut dependents_of: BTreeMap<Arc<str>, BTreeSet<Arc<str>>> = BTreeMap::new();
  for ns in program.modules.keys() {
    deps_of.insert(ns.clone(), BTreeSet::new());
    dependents_of.insert(ns.clone(), BTreeSet::new());
  }

  for (ns, module) in &program.modules {
    let mut dep_names: BTreeSet<Arc<str>> = BTreeSet::new();
    if let Ok(prog_data) = calcit_core::program::PROGRAM_CODE_DATA.read()
      && let Some(file_data) = prog_data.get(ns.as_ref())
    {
      for rule in file_data.import_map.values() {
        let target_ns = match rule.as_ref() {
          calcit_core::program::ImportRule::NsReferDef(target_ns, _)
          | calcit_core::program::ImportRule::NsAs(target_ns)
          | calcit_core::program::ImportRule::NsDefault(target_ns) => target_ns.as_ref(),
        };
        if target_ns != ns.as_ref()
          && let Some((dep_key, _)) = program.modules.get_key_value(target_ns)
        {
          dep_names.insert(dep_key.clone());
        }
      }
    }
    let mut refs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
    let mut type_owners: Vec<String> = Vec::new();
    for def in module.defs.values() {
      def.for_each_root_expr(|expr| {
        collect_referenced_defs(expr, &mut refs);
        collect_type_owner_namespaces_in_expr(expr, program, &mut type_owners);
      });
      match &def.kind {
        TypedDefKind::ImplDef(imp) => {
          if let Some(qualified_target) = infer_impl_target_type_id(program, def, imp)
            && let Some((owner, _)) = qualified_target.split_once('/')
          {
            type_owners.push(owner.to_owned());
          }
          if let Some(t) = &imp.origin
            && let Some(id) = t.definition_ref.as_deref()
            && let Some((owner, _)) = id.split_once('/')
          {
            type_owners.push(owner.to_owned());
          }
        }
        TypedDefKind::StructDef(sd) => {
          for ft in sd.field_types.iter() {
            if let Some(s) = ft.resolve_to_struct()
              && let Some(id) = s.definition_ref.as_deref()
              && let Some((owner, _)) = id.split_once('/')
            {
              type_owners.push(owner.to_owned());
            } else if let Some(e) = ft.resolve_to_enum()
              && let Some(id) = e.definition_ref()
              && let Some((owner, _)) = id.split_once('/')
            {
              type_owners.push(owner.to_owned());
            }
          }
        }
        TypedDefKind::EnumDef(ed) => {
          for v in ed.variants() {
            for pt in v.payload_types() {
              if let Some(s) = pt.resolve_to_struct()
                && let Some(id) = s.definition_ref.as_deref()
                && let Some((owner, _)) = id.split_once('/')
              {
                type_owners.push(owner.to_owned());
              } else if let Some(e) = pt.resolve_to_enum()
                && let Some(id) = e.definition_ref()
                && let Some((owner, _)) = id.split_once('/')
              {
                type_owners.push(owner.to_owned());
              }
            }
          }
        }
        _ => {}
      }
    }
    for (dep_ns, _) in refs {
      if dep_ns != *ns && program.modules.contains_key(dep_ns.as_ref()) {
        dep_names.insert(dep_ns);
      }
    }
    for owner in type_owners {
      if owner.as_str() != ns.as_ref()
        && let Some((dep_key, _)) = program.modules.get_key_value(owner.as_str())
      {
        dep_names.insert(dep_key.clone());
      }
    }
    for dep in &dep_names {
      if let Some(rev) = dependents_of.get_mut(dep) {
        rev.insert(ns.clone());
      }
    }
    deps_of.insert(ns.clone(), dep_names);
  }

  let mut in_degree: BTreeMap<Arc<str>, usize> = deps_of.iter().map(|(ns, deps)| (ns.clone(), deps.len())).collect();
  let mut ready: BTreeSet<Arc<str>> = in_degree.iter().filter(|&(_, &deg)| deg == 0).map(|(ns, _)| ns.clone()).collect();
  let mut ordered: Vec<Arc<str>> = Vec::with_capacity(program.modules.len());
  let mut visited: HashSet<Arc<str>> = HashSet::with_capacity(program.modules.len());

  while let Some(ns) = ready.pop_first() {
    if !visited.insert(ns.clone()) {
      continue;
    }
    ordered.push(ns.clone());
    if let Some(dependents) = dependents_of.get(&ns) {
      for dependent in dependents {
        if let Some(deg) = in_degree.get_mut(dependent) {
          *deg = deg.saturating_sub(1);
          if *deg == 0 {
            ready.insert(dependent.clone());
          }
        }
      }
    }
  }
  for ns in program.modules.keys() {
    if visited.insert(ns.clone()) {
      ordered.push(ns.clone());
    }
  }

  ordered
    .into_iter()
    .filter(|ns| {
      if ns.as_ref() == init_ns || reload_ns.is_some_and(|r| r == ns.as_ref()) {
        return false;
      }
      program
        .modules
        .get(ns)
        .is_some_and(|m| m.defs.values().any(|d| matches!(d.kind, TypedDefKind::ImplDef(_))))
    })
    .collect()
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

pub(super) struct PreOptAuditFindings {
  errors: Vec<String>,
  dynamic_audit_owners: HashSet<String>,
}

/// Run the pre-optimization JS target audit (Dynamic / Opaque / unauthorized JsHostBoundary)
/// on a whole program without running `CoreLint` yet; `CoreLint` runs once after optimization
/// via [`finish_post_opt_js_lint`].
pub(super) fn pre_opt_audit_whole_program(program: &TypedProgram) -> PreOptAuditFindings {
  let audit = audit_typed_js_target_ir(program);
  let mut errors = Vec::new();
  let mut dynamic_audit_owners = HashSet::new();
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
  PreOptAuditFindings {
    errors,
    dynamic_audit_owners,
  }
}

/// Run the pre-optimization JS target audit on all definitions reachable from `entry_roots`
/// without running `CoreLint` yet; `CoreLint` runs once after optimization via
/// [`finish_post_opt_reachable_js_lint`].
pub(super) fn pre_opt_audit_reachable_defs(
  program: &TypedProgram,
  entry_roots: &[(&str, &str)],
) -> Result<PreOptAuditFindings, Vec<String>> {
  let policy_allows_js_ffi = matches!(
    calcit_core::program::active_feature_policy("js-ffi"),
    calcit_core::snapshot::FeaturePolicy::Allow
  );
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
  let mut dynamic_audit_owners = HashSet::new();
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
  Ok(PreOptAuditFindings {
    errors,
    dynamic_audit_owners,
  })
}

/// Run `lint_typed_program_for_js` once on the post-optimization program and merge with
/// pre-optimization audit findings without short-circuiting.
pub(super) fn finish_post_opt_js_lint(program: &TypedProgram, mut findings: PreOptAuditFindings) -> Result<(), Vec<String>> {
  let (_, lint_errors) = lint_typed_program_for_js(program);
  for err in lint_errors {
    if err.kind == CoreLintErrorKind::DynamicLeakage && findings.dynamic_audit_owners.contains(normalize_core_lint_owner(&err.owner)) {
      continue;
    }
    findings.errors.push(err.to_string());
  }
  if findings.errors.is_empty() { Ok(()) } else { Err(findings.errors) }
}

/// Run `lint_typed_program_for_js` once on the post-optimization reachable program slice
/// and merge with pre-optimization audit findings without short-circuiting.
pub(super) fn finish_post_opt_reachable_js_lint(
  program: &TypedProgram,
  reachable: &BTreeSet<(Arc<str>, Arc<str>)>,
  findings: PreOptAuditFindings,
) -> Result<(), Vec<String>> {
  let reachable_program = slice_reachable_typed_program(program, reachable, true);
  finish_post_opt_js_lint(&reachable_program, findings)
}
