//! Simplified static-core ES Module JavaScript emitter for Unified Typed Core IR.
//!
//! Compiles [`calcit_core::typed_ir::TypedProgram`] directly into clean, minimal,
//! self-contained ES2022+ JavaScript without legacy dynamic runtime baggage.
//!
//! # Runtime Representation
//! - Primitives: `Unit` -> `undefined`, `Nil` -> `null`, `Bool`/`Number`/`String` -> JS primitives,
//!   `Tag` -> `Symbol.for(":<name>")`, `Buffer` -> `Uint8Array`.
//! - Collections: `List` -> JS `Array`, `Map` -> JS `Map`, `Set` -> JS `Set` (with
//!   copy-on-write functional update helpers so Calcit immutability is preserved).
//! - Nominal structs: frozen plain objects `{ __struct: "<id>", <field>: <value>, ... }`.
//! - Nominal enums: frozen tagged objects `{ __enum: "<id>", tag: "<variant>", fields: [...] }`.
//! - Trait objects (`dyn:box`): `{ __kind: "dyn", value, trait, vtable }`.
//! - Closed existential boxing (`any:box` / `any:downcast`): `{ __kind: "any", value, typeKey, typeHash }`
//!   with exact `Option` (`{ __enum: "calcit.core/Option", tag: "some" | "none", fields }`) return values.
//! - Tail recursion (`recur`): lowered to `while (true)` loops with simultaneous parameter reassignment.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use calcit_core::calcit::{CORE_NS, CalcitEnumDef, CalcitProc, CalcitStructDef, CalcitTrait};
use calcit_core::js_ffi_source::JsFfiSource;
use calcit_core::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedJsHostOp, TypedJsImportedBinding,
  TypedLiteral, TypedMatchArm, TypedMatchPattern, TypedModule, TypedParam, TypedProgram, TypedStructFieldUpdate, TypedTypeValue,
  audit_typed_js_target_ir,
};

/// Configuration options for [`emit_typed_program_to_js_with_options`],
/// [`emit_typed_modules_to_js`], and [`emit_typed_js_to_dir`].
#[derive(Clone, Debug)]
pub struct TypedJsEmitOptions {
  /// When `true` (default), run [`audit_typed_js_target_ir`] first and reject any
  /// program that still contains `Dynamic` types or `Opaque` expressions.
  ///
  /// Note: even when `strict_audit` is `false`, `TypedExprKind::Opaque` nodes
  /// and unsupported procs always return explicit errors instead of emitting
  /// broken JavaScript.
  pub strict_audit: bool,
  /// When `true` (default), prepend the minimal pure-JS runtime helper preamble
  /// so the emitted ES module can execute standalone under Node.js or browsers.
  pub include_runtime_preamble: bool,
  /// Optional reload lifecycle target (`"<ns>/<def>"` or `"<def>"` in `init_ns`)
  /// exported as `reload_$x_` from the generated `index.mjs` entry module.
  /// When `None`, [`emit_typed_js_to_dir`] automatically wires `reload_$x_` if a
  /// reload definition (`reload!` or unreferenced reload entry root) is present
  /// in the lowered program.
  pub reload_fn: Option<String>,
}

impl Default for TypedJsEmitOptions {
  fn default() -> Self {
    Self {
      strict_audit: true,
      include_runtime_preamble: true,
      reload_fn: None,
    }
  }
}

/// Compile a [`TypedProgram`] into a single self-contained ES Module string
/// using default strict static-core audit settings.
pub fn emit_typed_program_to_js(program: &TypedProgram) -> Result<String, Vec<String>> {
  emit_typed_program_to_js_with_options(program, &TypedJsEmitOptions::default())
}

/// Compile a [`TypedProgram`] into a single ES Module string with explicit options.
pub fn emit_typed_program_to_js_with_options(program: &TypedProgram, options: &TypedJsEmitOptions) -> Result<String, Vec<String>> {
  if options.strict_audit {
    check_static_core_audit(program)?;
  }

  let multi_module = program.modules.len() > 1;
  let mut ctx = EmitContext::new(program, multi_module, None);
  let mut body = String::new();

  for (ns, module) in &program.modules {
    let _ = writeln!(body, "// namespace: {ns}");
    emit_module_definitions(module, &mut ctx, &mut body);
  }

  if !ctx.errors.is_empty() {
    return Err(ctx.errors);
  }

  let mut out = String::new();
  if !ctx.js_module_imports.is_empty() {
    for line in &ctx.js_module_imports {
      let _ = writeln!(out, "{line}");
    }
    out.push('\n');
  }
  if options.include_runtime_preamble {
    out.push_str(RUNTIME_PREAMBLE);
    out.push('\n');
  }
  out.push_str(&body);
  Ok(out)
}

/// Compile each namespace in a [`TypedProgram`] into its own ES Module string,
/// keyed by namespace name in deterministic order.
pub fn emit_typed_modules_to_js(
  program: &TypedProgram,
  options: &TypedJsEmitOptions,
) -> Result<BTreeMap<Arc<str>, String>, Vec<String>> {
  emit_typed_modules_to_js_internal(program, options, None)
}

fn emit_typed_modules_to_js_internal(
  program: &TypedProgram,
  options: &TypedJsEmitOptions,
  unreached_wasm_imports: Option<&HashSet<(Arc<str>, Arc<str>)>>,
) -> Result<BTreeMap<Arc<str>, String>, Vec<String>> {
  if options.strict_audit {
    check_static_core_audit(program)?;
  }

  let mut results = BTreeMap::new();
  let mut all_errors = Vec::new();

  for (ns, module) in &program.modules {
    let mut ctx = EmitContext::new(program, false, Some(ns.clone()));
    ctx.unreached_wasm_imports = unreached_wasm_imports;
    let mut body = String::new();
    emit_module_definitions(module, &mut ctx, &mut body);

    if !ctx.errors.is_empty() {
      all_errors.extend(ctx.errors);
      continue;
    }

    let mut out = String::new();
    let _ = writeln!(out, "// namespace: {ns}");
    for line in &ctx.js_module_imports {
      let _ = writeln!(out, "{line}");
    }
    for (dep_ns, dep_defs) in &ctx.external_imports {
      let imports: Vec<String> = dep_defs
        .iter()
        .map(|def| {
          let local_ident = mangle_ident(def);
          let qualified_ident = mangle_qualified_ident(dep_ns, def);
          format!("{local_ident} as {qualified_ident}")
        })
        .collect();
      let dep_file = format!("./{}.mjs", mangle_file_stem(dep_ns));
      let _ = writeln!(out, "import {{ {} }} from {};", imports.join(", "), js_string(&dep_file));
    }
    for dep_ns in &ctx.side_effect_imports {
      if !ctx.external_imports.contains_key(dep_ns) {
        let dep_file = format!("./{}.mjs", mangle_file_stem(dep_ns));
        let _ = writeln!(out, "import {};", js_string(&dep_file));
      }
    }
    if !ctx.js_module_imports.is_empty() || !ctx.external_imports.is_empty() || !ctx.side_effect_imports.is_empty() {
      out.push('\n');
    }
    if options.include_runtime_preamble {
      out.push_str(RUNTIME_PREAMBLE);
      out.push('\n');
    }
    out.push_str(&body);
    results.insert(ns.clone(), out);
  }

  if !all_errors.is_empty() {
    return Err(all_errors);
  }
  Ok(results)
}

/// Emit a [`TypedProgram`] into per-namespace `.mjs` files plus an `index.mjs`
/// lifecycle entry bundle (exporting `main_$x_`, optional `reload_$x_`, and
/// supporting direct `node index.mjs` execution) and a `main.mjs` CLI runner
/// inside `emit_path`, returning the written file paths in deterministic order.
pub fn emit_typed_js_to_dir(
  program: &TypedProgram,
  init_ns: &str,
  init_def: &str,
  emit_path: &Path,
  options: &TypedJsEmitOptions,
) -> Result<Vec<PathBuf>, Vec<String>> {
  let Some(entry_module) = program.modules.get(init_ns) else {
    return Err(vec![format!(
      "typed-ir JS entry namespace `{init_ns}` not found in lowered program"
    )]);
  };
  let Some(entry_def) = entry_module.defs.get(init_def) else {
    return Err(vec![format!(
      "typed-ir JS entry definition `{init_ns}/{init_def}` not found in lowered program"
    )]);
  };

  let reload_target = resolve_reload_entry(program, init_ns, init_def, options)?;
  let reachable_modules = collect_reachable_modules(program, init_ns, reload_target.as_ref().map(|(r_ns, _, _)| *r_ns));
  let pruned_program = TypedProgram {
    modules: program
      .modules
      .iter()
      .filter(|(ns, _)| reachable_modules.contains(ns.as_ref()))
      .map(|(k, v)| (k.clone(), v.clone()))
      .collect(),
    external_schemas: program.external_schemas.clone(),
  };
  let unreached_wasm_imports = collect_unreached_wasm_imports(
    &pruned_program,
    init_ns,
    init_def,
    reload_target.as_ref().map(|(r_ns, r_def, _)| (*r_ns, *r_def)),
  );
  let modules = emit_typed_modules_to_js_internal(&pruned_program, options, Some(&unreached_wasm_imports))?;

  std::fs::create_dir_all(emit_path).map_err(|e| {
    vec![format!(
      "failed to prepare JavaScript output directory {}: {e}",
      emit_path.display()
    )]
  })?;

  let mut written = Vec::with_capacity(modules.len() + 2);
  for (ns, js_code) in &modules {
    let stem = mangle_file_stem(ns);
    let file_path = emit_path.join(format!("{stem}.mjs"));
    std::fs::write(&file_path, js_code).map_err(|e| vec![format!("failed to write {}: {e}", file_path.display())])?;
    written.push(file_path);
    if stem != ns.as_ref() && !ns.contains(['/', '\\']) && ns.as_ref() != "index" && ns.as_ref() != "main" {
      let literal_ns_path = emit_path.join(format!("{ns}.mjs"));
      let reexport_js = format!("export * from {};\n", js_string(&format!("./{stem}.mjs")));
      std::fs::write(&literal_ns_path, reexport_js).map_err(|e| vec![format!("failed to write {}: {e}", literal_ns_path.display())])?;
      written.push(literal_ns_path);
    }
  }

  let entry_stem = mangle_file_stem(init_ns);
  let mut impl_imports = String::new();
  for (ns, module) in &pruned_program.modules {
    if ns.as_ref() == init_ns {
      continue;
    }
    if reload_target.as_ref().is_some_and(|(r_ns, _, _)| *r_ns == ns.as_ref()) {
      continue;
    }
    if module.defs.values().any(|d| matches!(d.kind, TypedDefKind::ImplDef(_))) {
      let dep_file = format!("./{}.mjs", mangle_file_stem(ns));
      let _ = writeln!(impl_imports, "import {};", js_string(&dep_file));
    }
  }

  if entry_stem != "index" {
    let entry_ident = mangle_ident(init_def);
    let mut index_imports = String::new();
    let mut lifecycle_exports = String::new();

    match reload_target {
      Some((reload_ns, reload_def, _)) if reload_ns == init_ns && reload_def == init_def => {
        let _ = writeln!(
          index_imports,
          "import {{ {entry_ident} as __calcit_init }} from {};",
          js_string(&format!("./{entry_stem}.mjs"))
        );
        match &entry_def.kind {
          TypedDefKind::Function(_) => {
            lifecycle_exports.push_str("export function main_$x_(...args) {\n  return __calcit_init(...args);\n}\n");
          }
          _ => {
            lifecycle_exports.push_str("export function main_$x_() {\n  return __calcit_init;\n}\n");
          }
        }
        lifecycle_exports.push_str("export function reload_$x_(...args) {\n  return main_$x_(...args);\n}\n");
      }
      Some((reload_ns, reload_def, reload_typed_def)) if reload_ns == init_ns => {
        let reload_ident = mangle_ident(reload_def);
        let _ = writeln!(
          index_imports,
          "import {{ {entry_ident} as __calcit_init, {reload_ident} as __calcit_reload }} from {};",
          js_string(&format!("./{entry_stem}.mjs"))
        );
        match &entry_def.kind {
          TypedDefKind::Function(_) => {
            lifecycle_exports.push_str("export function main_$x_(...args) {\n  return __calcit_init(...args);\n}\n");
          }
          _ => {
            lifecycle_exports.push_str("export function main_$x_() {\n  return __calcit_init;\n}\n");
          }
        }
        match &reload_typed_def.kind {
          TypedDefKind::Function(_) => {
            lifecycle_exports.push_str("export function reload_$x_(...args) {\n  return __calcit_reload(...args);\n}\n");
          }
          _ => {
            lifecycle_exports.push_str("export function reload_$x_() {\n  return __calcit_reload;\n}\n");
          }
        }
      }
      Some((reload_ns, reload_def, reload_typed_def)) => {
        let reload_stem = mangle_file_stem(reload_ns);
        let reload_ident = mangle_ident(reload_def);
        let _ = writeln!(
          index_imports,
          "import {{ {entry_ident} as __calcit_init }} from {};",
          js_string(&format!("./{entry_stem}.mjs"))
        );
        let _ = writeln!(
          index_imports,
          "import {{ {reload_ident} as __calcit_reload }} from {};",
          js_string(&format!("./{reload_stem}.mjs"))
        );
        match &entry_def.kind {
          TypedDefKind::Function(_) => {
            lifecycle_exports.push_str("export function main_$x_(...args) {\n  return __calcit_init(...args);\n}\n");
          }
          _ => {
            lifecycle_exports.push_str("export function main_$x_() {\n  return __calcit_init;\n}\n");
          }
        }
        match &reload_typed_def.kind {
          TypedDefKind::Function(_) => {
            lifecycle_exports.push_str("export function reload_$x_(...args) {\n  return __calcit_reload(...args);\n}\n");
          }
          _ => {
            lifecycle_exports.push_str("export function reload_$x_() {\n  return __calcit_reload;\n}\n");
          }
        }
      }
      None => {
        let _ = writeln!(
          index_imports,
          "import {{ {entry_ident} as __calcit_init }} from {};",
          js_string(&format!("./{entry_stem}.mjs"))
        );
        match &entry_def.kind {
          TypedDefKind::Function(_) => {
            lifecycle_exports.push_str("export function main_$x_(...args) {\n  return __calcit_init(...args);\n}\n");
          }
          _ => {
            lifecycle_exports.push_str("export function main_$x_() {\n  return __calcit_init;\n}\n");
          }
        }
      }
    }

    let index_js = format!(
      "// Calcit Typed Core IR — entry bundle for {init_ns}/{init_def}\n\
       {impl_imports}\
       {index_imports}\n\
       {lifecycle_exports}\n\
       const __isDirectNodeRun = await (async () => {{\n\
       \x20\x20if (typeof globalThis.process !== \"object\" || globalThis.process === null || !Array.isArray(globalThis.process.argv)) {{\n\
       \x20\x20\x20\x20return false;\n\
       \x20\x20}}\n\
       \x20\x20const entryArg = globalThis.process.argv[1];\n\
       \x20\x20if (typeof entryArg !== \"string\" || entryArg.length === 0) return false;\n\
       \x20\x20try {{\n\
       \x20\x20\x20\x20const __fsSpec = \"node:\" + \"fs\";\n\
       \x20\x20\x20\x20const __urlSpec = \"node:\" + \"url\";\n\
       \x20\x20\x20\x20const fsMod = await import(/* @vite-ignore */ __fsSpec);\n\
       \x20\x20\x20\x20const urlMod = await import(/* @vite-ignore */ __urlSpec);\n\
       \x20\x20\x20\x20return urlMod.pathToFileURL(fsMod.realpathSync(entryArg)).href === import.meta.url;\n\
       \x20\x20}} catch {{\n\
       \x20\x20\x20\x20return false;\n\
       \x20\x20}}\n\
       }})();\n\
       if (__isDirectNodeRun) {{\n\
       \x20\x20const __result = main_$x_();\n\
       \x20\x20if (__result !== undefined) {{\n\
       \x20\x20\x20\x20console.log(__result);\n\
       \x20\x20}}\n\
       }}\n"
    );
    let index_path = emit_path.join("index.mjs");
    std::fs::write(&index_path, index_js).map_err(|e| vec![format!("failed to write {}: {e}", index_path.display())])?;
    written.push(index_path);
  }

  if entry_stem != "main" {
    let runner_js = if entry_stem != "index" {
      format!(
        "// Calcit Typed Core IR — entry runner for {init_ns}/{init_def}\n\
         import {{ main_$x_ }} from \"./index.mjs\";\n\n\
         const __result = main_$x_();\n\
         if (__result !== undefined) {{\n\
         \x20\x20console.log(__result);\n\
         }}\n"
      )
    } else {
      let entry_ident = mangle_ident(init_def);
      let invoke = match &entry_def.kind {
        TypedDefKind::Function(_) => "const __result = __calcit_entry();\n",
        _ => "const __result = __calcit_entry;\n",
      };
      format!(
        "// Calcit Typed Core IR — entry runner for {init_ns}/{init_def}\n\
         {impl_imports}\
         import {{ {entry_ident} as __calcit_entry }} from {};\n\n\
         {invoke}\
         if (__result !== undefined) {{\n\
         \x20\x20console.log(__result);\n\
         }}\n",
        js_string(&format!("./{entry_stem}.mjs")),
      )
    };
    let runner_path = emit_path.join("main.mjs");
    std::fs::write(&runner_path, runner_js).map_err(|e| vec![format!("failed to write {}: {e}", runner_path.display())])?;
    written.push(runner_path);
  }

  Ok(written)
}

fn resolve_reload_entry<'a>(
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

fn collect_referenced_defs(expr: &TypedExpr, out: &mut HashSet<(Arc<str>, Arc<str>)>) {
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
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
}

fn collect_reachable_modules(program: &TypedProgram, init_ns: &str, reload_ns: Option<&str>) -> HashSet<String> {
  let mut reachable: HashSet<String> = HashSet::new();
  let mut queue: Vec<String> = vec![init_ns.to_owned()];
  if let Some(r_ns) = reload_ns {
    queue.push(r_ns.to_owned());
  }
  while let Some(ns) = queue.pop() {
    if !reachable.insert(ns.clone()) {
      continue;
    }
    let Some(module) = program.modules.get(ns.as_str()) else {
      continue;
    };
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
  // Keep any module providing a `defimpl` for a type or trait defined in a reachable module.
  for (ns, module) in &program.modules {
    if reachable.contains(ns.as_ref()) {
      continue;
    }
    let has_relevant_impl = module.defs.values().any(|d| {
      if let TypedDefKind::ImplDef(imp) = &d.kind {
        let qualified_target = d
          .name
          .split_once(':')
          .map(|(type_short, _)| resolve_nominal_type_id(program, ns, type_short));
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
      reachable.insert(ns.to_string());
    }
  }
  reachable
}

fn collect_type_owner_namespaces_in_expr(expr: &TypedExpr, program: &TypedProgram, queue: &mut Vec<String>) {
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
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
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
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }
}

fn collect_unreached_wasm_imports(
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

fn check_static_core_audit(program: &TypedProgram) -> Result<(), Vec<String>> {
  let audit = audit_typed_js_target_ir(program);
  if audit.is_clean_static_core() {
    return Ok(());
  }
  let mut errors = Vec::new();
  for owner in audit.dynamic_expressions {
    errors.push(format!("{owner}: static-core audit rejected expression with Dynamic type"));
  }
  for owner in audit.opaque_expressions {
    errors.push(format!("{owner}: static-core audit rejected Opaque expression"));
  }
  for owner in audit.js_host_boundary_expressions {
    errors.push(format!(
      "{owner}: static-core audit rejected unauthorized :js-ffi JsHostBoundary expression without `:features :js-ffi`"
    ));
  }
  Err(errors)
}

struct EmitContext<'a> {
  program: &'a TypedProgram,
  multi_module: bool,
  current_module_only: Option<Arc<str>>,
  current_ns: Arc<str>,
  current_owner: String,
  js_module_imports: BTreeSet<String>,
  external_imports: BTreeMap<Arc<str>, BTreeSet<Arc<str>>>,
  side_effect_imports: BTreeSet<Arc<str>>,
  errors: Vec<String>,
  tmp_counter: usize,
  /// Active tail-recursion parameter names for the innermost `TypedFn` loop, if any.
  recur_params: Option<Vec<String>>,
  /// Lexical bindings currently in scope in enclosing blocks/functions, used to
  /// avoid JS Temporal Dead Zone errors when `let` shadows an outer name.
  in_scope: HashSet<String>,
  /// In directory-bundle mode (`emit_typed_js_to_dir`), unreferenced `WasmImport`
  /// definitions emit a throwing stub so unrelated host imports in the same
  /// namespace do not block JS compilation of static-core entrypoints.
  unreached_wasm_imports: Option<&'a HashSet<(Arc<str>, Arc<str>)>>,
}

impl<'a> EmitContext<'a> {
  fn new(program: &'a TypedProgram, multi_module: bool, current_module_only: Option<Arc<str>>) -> Self {
    let current_ns = current_module_only.clone().unwrap_or_else(|| Arc::from(""));
    Self {
      program,
      multi_module,
      current_module_only,
      current_ns,
      current_owner: String::new(),
      js_module_imports: BTreeSet::new(),
      external_imports: BTreeMap::new(),
      side_effect_imports: BTreeSet::new(),
      errors: Vec::new(),
      tmp_counter: 0,
      recur_params: None,
      in_scope: HashSet::new(),
      unreached_wasm_imports: None,
    }
  }

  fn note_type_owner_module(&mut self, qualified_id: &str) {
    let Some(current_ns) = &self.current_module_only else {
      return;
    };
    if let Some((dep_ns, _)) = qualified_id.split_once('/')
      && dep_ns != current_ns.as_ref()
      && self.program.modules.contains_key(dep_ns)
    {
      self.side_effect_imports.insert(Arc::from(dep_ns));
    }
  }

  fn fresh_tmp(&mut self, prefix: &str) -> String {
    let id = self.tmp_counter;
    self.tmp_counter += 1;
    format!("${prefix}_{id}")
  }

  fn push_error(&mut self, msg: impl Into<String>) {
    self.errors.push(format!("{}: {}", self.current_owner, msg.into()));
  }

  fn top_level_ident(&mut self, ns: &Arc<str>, def: &Arc<str>) -> String {
    if let Some(current_ns) = &self.current_module_only {
      if current_ns.as_ref() == ns.as_ref() {
        mangle_ident(def)
      } else {
        self.external_imports.entry(ns.clone()).or_default().insert(def.clone());
        mangle_qualified_ident(ns, def)
      }
    } else if self.multi_module {
      mangle_qualified_ident(ns, def)
    } else {
      mangle_ident(def)
    }
  }
}

/// Emit all definitions in a [`TypedModule`] in a declaration-safe order:
/// traits -> structs/enums -> functions -> impls -> global refs -> constants.
fn emit_module_definitions(module: &TypedModule, ctx: &mut EmitContext<'_>, out: &mut String) {
  let mut traits = Vec::new();
  let mut types = Vec::new();
  let mut fns = Vec::new();
  let mut impls = Vec::new();
  let mut refs = Vec::new();
  let mut consts = Vec::new();

  for def in module.defs.values() {
    match &def.kind {
      TypedDefKind::TraitDef(_) => traits.push(def),
      TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) => types.push(def),
      TypedDefKind::Function(_) => fns.push(def),
      TypedDefKind::ImplDef(_) => impls.push(def),
      TypedDefKind::GlobalRef { .. } => refs.push(def),
      TypedDefKind::Const(_) => consts.push(def),
    }
  }

  for def in traits.into_iter().chain(types).chain(fns).chain(impls).chain(refs).chain(consts) {
    emit_typed_def(def, ctx, out);
  }

  if ctx.current_module_only.is_some() {
    let primary_names: HashSet<String> = module.defs.keys().map(|name| mangle_ident(name)).collect();
    let mut exported_aliases: HashSet<String> = HashSet::new();
    for def in module.defs.values() {
      if calcit_core::util::string::has_ns_part(&def.name) {
        continue;
      }
      let js_name = mangle_ident(&def.name);
      let compat_name = crate::emit_js::escape_symbol_for_js(&def.name);
      if compat_name != js_name
        && is_valid_js_prop_ident(&compat_name)
        && !primary_names.contains(&compat_name)
        && exported_aliases.insert(compat_name.clone())
      {
        let _ = writeln!(out, "export {{ {js_name} as {compat_name} }};");
      }
    }
  }
}

fn emit_typed_def(def: &TypedDef, ctx: &mut EmitContext<'_>, out: &mut String) {
  ctx.current_ns = def.ns.clone();
  ctx.current_owner = format!("{}/{}", def.ns, def.name);
  let js_name = ctx.top_level_ident(&def.ns, &def.name);

  match &def.kind {
    TypedDefKind::TraitDef(trait_def) => {
      let id = trait_id(trait_def, &def.ns, &def.name);
      let methods: Vec<String> = trait_def.methods.iter().map(|m| js_string(m.ref_str())).collect();
      let _ = writeln!(
        out,
        "export const {js_name} = Object.freeze({{ __kind: \"trait-def\", name: {}, methods: [{}] }});",
        js_string(&id),
        methods.join(", ")
      );
    }
    TypedDefKind::StructDef(struct_def) => {
      let id = struct_id(struct_def, Some(&def.ns), Some(&def.name));
      let fields: Vec<String> = struct_def.fields.iter().map(|f| js_string(f.ref_str())).collect();
      let _ = writeln!(
        out,
        "export const {js_name} = Object.freeze({{ __kind: \"struct-def\", name: {}, fields: [{}] }});",
        js_string(&id),
        fields.join(", ")
      );
    }
    TypedDefKind::EnumDef(enum_def) => {
      let id = enum_id(enum_def, Some(&def.ns), Some(&def.name));
      let variants: Vec<String> = enum_def.variants().iter().map(|v| js_string(v.tag.ref_str())).collect();
      let _ = writeln!(
        out,
        "export const {js_name} = Object.freeze({{ __kind: \"enum-def\", name: {}, variants: [{}] }});",
        js_string(&id),
        variants.join(", ")
      );
    }
    TypedDefKind::Function(typed_fn) => {
      emit_function_def(def, &js_name, typed_fn, ctx, out);
    }
    TypedDefKind::ImplDef(impl_def) => {
      emit_impl_def(def, &js_name, impl_def, ctx, out);
    }
    TypedDefKind::GlobalRef { init, .. } => {
      let init_js = emit_expr(init, ctx);
      let ref_path = format!("{}/{}", def.ns, def.name);
      let _ = writeln!(
        out,
        "export const {js_name} = $defref({}, () => ({init_js}));",
        js_string(&ref_path)
      );
    }
    TypedDefKind::Const(expr) => {
      let expr_js = emit_expr(expr, ctx);
      let _ = writeln!(out, "export const {js_name} = {expr_js};");
    }
  }
}

fn emit_function_def(def: &TypedDef, js_name: &str, typed_fn: &TypedFn, ctx: &mut EmitContext<'_>, out: &mut String) {
  match &typed_fn.export_kind {
    TypedExportKind::Normal => {}
    TypedExportKind::WasmExport { interface, symbol } => {
      if let Some(iface) = interface {
        let _ = writeln!(out, "// wasm-export: {iface}#{symbol}");
      } else {
        let _ = writeln!(out, "// wasm-export: {symbol}");
      }
    }
    TypedExportKind::WasmImport { module, symbol } => {
      if ctx
        .unreached_wasm_imports
        .is_some_and(|allowed| allowed.contains(&(def.ns.clone(), def.name.clone())))
      {
        let msg = js_string(&format!("WasmImport `{module}#{symbol}` is unavailable in JavaScript"));
        let _ = writeln!(out, "export function {js_name}() {{\n  throw new Error({msg});\n}}");
        return;
      }
      ctx.push_error(format!("unsupported WasmImport `{module}#{symbol}` in typed-ir JS codegen"));
      return;
    }
    TypedExportKind::JsFfi { source, modules, target } => {
      emit_js_ffi_function_def(js_name, source, modules, *target, ctx, out);
      return;
    }
  }

  let (params_str, param_names) = format_fn_params(typed_fn);
  let has_recur = body_has_recur(&typed_fn.body);
  let prev_recur = ctx.recur_params.take();
  if has_recur {
    ctx.recur_params = Some(param_names.clone());
  }

  let _ = writeln!(out, "export function {js_name}({params_str}) {{");
  let prev_scope = ctx.in_scope.clone();
  let mut bound: HashSet<String> = param_names.into_iter().collect();
  ctx.in_scope.extend(bound.iter().cloned());
  if has_recur {
    out.push_str("  while (true) {\n");
    emit_body_return(&typed_fn.body, 4, &mut bound, ctx, out);
    out.push_str("  }\n");
  } else {
    emit_body_return(&typed_fn.body, 2, &mut bound, ctx, out);
  }
  out.push_str("}\n");

  ctx.in_scope = prev_scope;
  ctx.recur_params = prev_recur;
}

fn emit_impl_def(def: &TypedDef, js_name: &str, impl_def: &TypedImplDef, ctx: &mut EmitContext<'_>, out: &mut String) {
  let mut method_entries = Vec::with_capacity(impl_def.methods.len());
  for (method_tag, method_expr) in &impl_def.methods {
    let key = js_string(method_tag.ref_str());
    let val = emit_expr(method_expr, ctx);
    method_entries.push(format!("{key}: {val}"));
  }

  let _ = writeln!(out, "export const {js_name} = Object.freeze({{ {} }});", method_entries.join(", "));

  // Register this impl in the runtime trait dispatch table so `dyn:box`,
  // `&trait-call`, and `.method` resolve cleanly on nominal values.
  let trait_label = impl_def
    .origin
    .as_ref()
    .map(|t| trait_id(t, &def.ns, t.name.ref_str()))
    .unwrap_or_else(|| impl_def.name.ref_str().to_owned());

  if let Some((type_short, _)) = def.name.split_once(':') {
    let qualified_type = resolve_nominal_type_id(ctx.program, &def.ns, type_short);
    let _ = writeln!(
      out,
      "$registerImpl({}, {}, {js_name});",
      js_string(&qualified_type),
      js_string(&trait_label)
    );
    if qualified_type != type_short {
      let _ = writeln!(
        out,
        "$registerImpl({}, {}, {js_name});",
        js_string(type_short),
        js_string(&trait_label)
      );
    }
  }
}

fn resolve_nominal_type_id(program: &TypedProgram, ns: &Arc<str>, type_short: &str) -> String {
  if let Some(module) = program.modules.get(ns)
    && let Some(def) = module.defs.get(type_short)
  {
    match &def.kind {
      TypedDefKind::StructDef(s) => return struct_id(s, Some(ns), Some(&def.name)),
      TypedDefKind::EnumDef(e) => return enum_id(e, Some(ns), Some(&def.name)),
      _ => {}
    }
  }
  format!("{ns}/{type_short}")
}

fn format_fn_params(typed_fn: &TypedFn) -> (String, Vec<String>) {
  let mut parts = Vec::with_capacity(typed_fn.params.len() + usize::from(typed_fn.rest_param.is_some()));
  let mut names = Vec::with_capacity(parts.capacity());
  let mut discard_idx = 0usize;
  for param in &typed_fn.params {
    let name = if param.sym.as_ref() == "_" {
      let d = format!("$_discard_{discard_idx}");
      discard_idx += 1;
      d
    } else {
      mangle_local(param)
    };
    parts.push(name.clone());
    names.push(name);
  }
  if let Some(rest) = &typed_fn.rest_param {
    let name = if rest.sym.as_ref() == "_" {
      format!("$_discard_{discard_idx}")
    } else {
      mangle_local(rest)
    };
    parts.push(format!("...{name}"));
    names.push(name);
  }
  (parts.join(", "), names)
}

fn body_has_recur(exprs: &[TypedExpr]) -> bool {
  exprs.iter().any(expr_has_recur)
}

fn expr_has_recur(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::Recur(_) => true,
    // Do not cross into nested lambdas; a recur inside a lambda targets that lambda.
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Let { init, body, .. } => expr_has_recur(init) || body_has_recur(body),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_has_recur(cond) || expr_has_recur(then_branch) || expr_has_recur(else_branch),
    TypedExprKind::Do(items) => body_has_recur(items),
    TypedExprKind::Match { scrutinee, arms, .. } => expr_has_recur(scrutinee) || arms.iter().any(|arm| expr_has_recur(&arm.body)),
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => args.iter().any(expr_has_recur),
    TypedExprKind::CallDynamic { callee, args } => expr_has_recur(callee) || args.iter().any(expr_has_recur),
    TypedExprKind::CallMethod { receiver, args, .. } => expr_has_recur(receiver) || args.iter().any(expr_has_recur),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_has_recur(trait_ref) || expr_has_recur(receiver) || args.iter().any(expr_has_recur),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_has_recur(v)),
    TypedExprKind::StructFieldGet { target, .. } => expr_has_recur(target),
    TypedExprKind::StructFieldUpdate { target, updates } => expr_has_recur(target) || updates.iter().any(|u| expr_has_recur(&u.value)),
    TypedExprKind::EnumConstruct { payloads, .. } => payloads.iter().any(expr_has_recur),
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. } => elements.iter().any(expr_has_recur),
    TypedExprKind::TupleNth { tuple, .. } => expr_has_recur(tuple),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_has_recur(k) || expr_has_recur(v)),
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => expr_has_recur(value),
    TypedExprKind::AnyDowncast { boxed, .. } => expr_has_recur(boxed),
    TypedExprKind::ResetRef { target, value } => expr_has_recur(target) || expr_has_recur(value),
    TypedExprKind::JsHostBoundary(op) => {
      let mut hit = false;
      op.for_each_child(|c| hit = hit || expr_has_recur(c));
      hit
    }
  }
}

/// Emit a sequence of expressions in return (tail) position inside a function or IIFE.
fn emit_body_return(body: &[TypedExpr], indent: usize, bound: &mut HashSet<String>, ctx: &mut EmitContext<'_>, out: &mut String) {
  let pad = " ".repeat(indent);
  if body.is_empty() {
    let _ = writeln!(out, "{pad}return undefined;");
    return;
  }
  for expr in &body[..body.len() - 1] {
    emit_stmt_effect(expr, indent, ctx, out);
  }
  emit_stmt_return(&body[body.len() - 1], indent, bound, ctx, out);
}

/// Emit an expression evaluated only for its side effect.
fn emit_stmt_effect(expr: &TypedExpr, indent: usize, ctx: &mut EmitContext<'_>, out: &mut String) {
  let pad = " ".repeat(indent);
  match &expr.kind {
    TypedExprKind::Do(items) => {
      for item in items {
        emit_stmt_effect(item, indent, ctx, out);
      }
    }
    _ => {
      let expr_js = emit_expr(expr, ctx);
      let _ = writeln!(out, "{pad}{expr_js};");
    }
  }
}

/// Emit a single expression in return (tail) position, avoiding unnecessary IIFEs
/// and propagating tail position into `let`, `if`, `match`, `do`, and `recur`.
fn emit_stmt_return(expr: &TypedExpr, indent: usize, bound: &mut HashSet<String>, ctx: &mut EmitContext<'_>, out: &mut String) {
  let pad = " ".repeat(indent);
  match &expr.kind {
    TypedExprKind::Do(items) => {
      emit_body_return(items, indent, bound, ctx, out);
    }
    TypedExprKind::Let { binding, init, body } => {
      let init_js = emit_expr(init, ctx);
      if binding.sym.as_ref() == "_" {
        let _ = writeln!(out, "{pad}{init_js};");
        emit_body_return(body, indent, bound, ctx, out);
        return;
      }
      let bind_name = mangle_local(binding);
      if bound.contains(&bind_name) || ctx.in_scope.contains(&bind_name) {
        // Evaluate `init` in the outer block before opening the shadowing block
        // so referencing the outer binding in `init` never triggers a JS TDZ error.
        let tmp = ctx.fresh_tmp("let");
        let _ = writeln!(out, "{pad}const {tmp} = {init_js};");
        let _ = writeln!(out, "{pad}{{");
        let _ = writeln!(out, "{pad}  const {bind_name} = {tmp};");
        let prev_scope = ctx.in_scope.clone();
        let mut inner_bound = bound.clone();
        inner_bound.insert(bind_name.clone());
        ctx.in_scope.insert(bind_name);
        emit_body_return(body, indent + 2, &mut inner_bound, ctx, out);
        ctx.in_scope = prev_scope;
        let _ = writeln!(out, "{pad}}}");
      } else {
        let _ = writeln!(out, "{pad}const {bind_name} = {init_js};");
        let prev_scope = ctx.in_scope.clone();
        bound.insert(bind_name.clone());
        ctx.in_scope.insert(bind_name);
        emit_body_return(body, indent, bound, ctx, out);
        ctx.in_scope = prev_scope;
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let cond_js = emit_expr(cond, ctx);
      let _ = writeln!(out, "{pad}if ({cond_js}) {{");
      let mut then_bound = bound.clone();
      emit_stmt_return(then_branch, indent + 2, &mut then_bound, ctx, out);
      let _ = writeln!(out, "{pad}}} else {{");
      let mut else_bound = bound.clone();
      emit_stmt_return(else_branch, indent + 2, &mut else_bound, ctx, out);
      let _ = writeln!(out, "{pad}}}");
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      emit_match_stmt_return(scrutinee, arms, indent, bound, ctx, out);
    }
    TypedExprKind::Recur(args) => {
      let Some(param_names) = ctx.recur_params.clone() else {
        ctx.push_error("`recur` encountered outside of a tail-recursive function body");
        return;
      };
      if args.len() != param_names.len() {
        ctx.push_error(format!(
          "`recur` arity mismatch: expected {} argument(s), got {}",
          param_names.len(),
          args.len()
        ));
        return;
      }
      if args.is_empty() {
        let _ = writeln!(out, "{pad}continue;");
      } else if args.len() == 1 {
        let arg_js = emit_expr(&args[0], ctx);
        let _ = writeln!(out, "{pad}{} = {arg_js};", param_names[0]);
        let _ = writeln!(out, "{pad}continue;");
      } else {
        let emitted_args: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
        let _ = writeln!(out, "{pad}[{}] = [{}];", param_names.join(", "), emitted_args.join(", "));
        let _ = writeln!(out, "{pad}continue;");
      }
    }
    _ => {
      let expr_js = emit_expr(expr, ctx);
      let _ = writeln!(out, "{pad}return {expr_js};");
    }
  }
}

fn emit_match_stmt_return(
  scrutinee: &TypedExpr,
  arms: &[TypedMatchArm],
  indent: usize,
  outer_bound: &HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  let pad = " ".repeat(indent);
  let scrut_tmp = ctx.fresh_tmp("match");
  let scrut_js = emit_expr(scrutinee, ctx);
  let _ = writeln!(out, "{pad}const {scrut_tmp} = {scrut_js};");
  let _ = writeln!(out, "{pad}switch ({scrut_tmp}.tag) {{");

  let mut has_wildcard = false;
  for arm in arms {
    match &arm.pattern {
      TypedMatchPattern::Variant { tag, bindings, .. } => {
        let _ = writeln!(out, "{pad}  case {}: {{", js_string(tag.ref_str()));
        let prev_scope = ctx.in_scope.clone();
        let mut arm_bound = outer_bound.clone();
        for (idx, binding) in bindings.iter().enumerate() {
          if binding.sym.as_ref() == "_" {
            continue;
          }
          let bind_name = mangle_local(binding);
          let _ = writeln!(out, "{pad}    const {bind_name} = {scrut_tmp}.fields[{idx}];");
          arm_bound.insert(bind_name.clone());
          ctx.in_scope.insert(bind_name);
        }
        emit_stmt_return(&arm.body, indent + 4, &mut arm_bound, ctx, out);
        ctx.in_scope = prev_scope;
        let _ = writeln!(out, "{pad}  }}");
      }
      TypedMatchPattern::Wildcard => {
        has_wildcard = true;
        let _ = writeln!(out, "{pad}  default: {{");
        let mut arm_bound = outer_bound.clone();
        emit_stmt_return(&arm.body, indent + 4, &mut arm_bound, ctx, out);
        let _ = writeln!(out, "{pad}  }}");
      }
    }
  }

  if !has_wildcard {
    let _ = writeln!(
      out,
      "{pad}  default: throw new Error(`Non-exhaustive match on tag: ${{{scrut_tmp}?.tag}}`);"
    );
  }
  let _ = writeln!(out, "{pad}}}");
}

/// Emit a [`TypedExpr`] in JavaScript expression position.
fn emit_expr(expr: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  match &expr.kind {
    TypedExprKind::Literal(lit) => emit_literal(lit),
    TypedExprKind::Local { sym, .. } => mangle_ident(sym),
    TypedExprKind::GlobalRef { ns, def, .. } => {
      if ns.as_ref() == CORE_NS {
        emit_core_global_ref(def.as_ref(), ctx)
      } else {
        ctx.top_level_ident(ns, def)
      }
    }
    TypedExprKind::Let { .. } | TypedExprKind::Match { .. } | TypedExprKind::Do(_) => {
      let mut block = String::new();
      let mut bound = HashSet::new();
      let prev_recur = ctx.recur_params.take();
      emit_stmt_return(expr, 2, &mut bound, ctx, &mut block);
      ctx.recur_params = prev_recur;
      format!("(() => {{\n{block}}})()")
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let cond_js = emit_expr(cond, ctx);
      let then_js = emit_expr(then_branch, ctx);
      let else_js = emit_expr(else_branch, ctx);
      format!("({cond_js} ? {then_js} : {else_js})")
    }
    TypedExprKind::Recur(_) => {
      ctx.push_error("`recur` cannot appear in non-tail expression position");
      "undefined".to_owned()
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS {
        emit_core_call_direct(callee_def.as_ref(), args, ctx)
      } else {
        let callee_js = ctx.top_level_ident(callee_ns, callee_def);
        let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
        format!("{callee_js}({})", args_js.join(", "))
      }
    }
    TypedExprKind::CallProc { proc, args } => emit_call_proc(*proc, args, ctx),
    TypedExprKind::CallDynamic { callee, args } => {
      let callee_js = emit_expr(callee, ctx);
      let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
      format!("({callee_js})({})", args_js.join(", "))
    }
    TypedExprKind::CallMethod { receiver, method, args } => {
      let recv_js = emit_expr(receiver, ctx);
      let mut call_args = vec![recv_js, js_string(method)];
      for arg in args {
        call_args.push(emit_expr(arg, ctx));
      }
      format!("$callMethod({})", call_args.join(", "))
    }
    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => {
      let trait_expr = match trait_def {
        Some(t) => {
          let id = trait_id(t, "", t.name.ref_str());
          ctx.note_type_owner_module(&id);
          js_string(&id)
        }
        None => format!("({}).name", emit_expr(trait_ref, ctx)),
      };
      let recv_js = emit_expr(receiver, ctx);
      let mut call_args = vec![trait_expr, js_string(method.ref_str()), recv_js];
      for arg in args {
        call_args.push(emit_expr(arg, ctx));
      }
      format!("$traitCall({})", call_args.join(", "))
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      let id = struct_def
        .as_ref()
        .map(|s| struct_id(s, None, None))
        .unwrap_or_else(|| "AnonymousStruct".to_owned());
      ctx.note_type_owner_module(&id);
      let mut entries = vec![format!("__struct: {}", js_string(&id))];
      for (field_tag, val_expr) in fields {
        let key = js_prop_key(field_tag.ref_str());
        let val = emit_expr(val_expr, ctx);
        entries.push(format!("{key}: {val}"));
      }
      format!("Object.freeze({{ {} }})", entries.join(", "))
    }
    TypedExprKind::StructFieldGet { target, field, .. } => {
      let target_js = emit_expr(target, ctx);
      format_prop_access(&target_js, field.ref_str())
    }
    TypedExprKind::StructFieldUpdate { target, updates } => emit_struct_field_update(target, updates, ctx),
    TypedExprKind::EnumConstruct {
      enum_def,
      variant,
      payloads,
      ..
    } => {
      let id = enum_def
        .as_ref()
        .map(|e| enum_id(e, None, None))
        .unwrap_or_else(|| "AnonymousEnum".to_owned());
      ctx.note_type_owner_module(&id);
      let payload_js: Vec<String> = payloads.iter().map(|p| emit_expr(p, ctx)).collect();
      format!(
        "Object.freeze({{ __enum: {}, tag: {}, fields: [{}] }})",
        js_string(&id),
        js_string(variant.ref_str()),
        payload_js.join(", ")
      )
    }
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } => {
      let elems_js: Vec<String> = elements.iter().map(|e| emit_expr(e, ctx)).collect();
      format!("[{}]", elems_js.join(", "))
    }
    TypedExprKind::TupleNth { tuple, index } => {
      let tuple_js = emit_expr(tuple, ctx);
      format!("({tuple_js})[{index}]")
    }
    TypedExprKind::MapLiteral { key_ty, entries, .. } => {
      if entries.is_empty() {
        "new Map()".to_owned()
      } else if is_primitive_js_key_type(key_ty) {
        let pairs: Vec<String> = entries
          .iter()
          .map(|(k, v)| format!("[{}, {}]", emit_expr(k, ctx), emit_expr(v, ctx)))
          .collect();
        format!("new Map([{}])", pairs.join(", "))
      } else {
        let mut flat = Vec::with_capacity(entries.len() * 2);
        for (k, v) in entries {
          flat.push(emit_expr(k, ctx));
          flat.push(emit_expr(v, ctx));
        }
        format!("$mapAssoc(new Map(), {})", flat.join(", "))
      }
    }
    TypedExprKind::SetLiteral { elem_ty, elements } => {
      if elements.is_empty() {
        "new Set()".to_owned()
      } else if is_primitive_js_key_type(elem_ty) {
        let elems_js: Vec<String> = elements.iter().map(|e| emit_expr(e, ctx)).collect();
        format!("new Set([{}])", elems_js.join(", "))
      } else {
        let elems_js: Vec<String> = elements.iter().map(|e| emit_expr(e, ctx)).collect();
        format!("$setInclude(new Set(), {})", elems_js.join(", "))
      }
    }
    TypedExprKind::TypeValue(tv) => match tv {
      TypedTypeValue::StructDef(s) => {
        let id = struct_id(s, None, None);
        let fields: Vec<String> = s.fields.iter().map(|f| js_string(f.ref_str())).collect();
        format!(
          "Object.freeze({{ __kind: \"struct-def\", name: {}, fields: [{}] }})",
          js_string(&id),
          fields.join(", ")
        )
      }
      TypedTypeValue::EnumDef(e) => {
        let id = enum_id(e, None, None);
        let variants: Vec<String> = e.variants().iter().map(|v| js_string(v.tag.ref_str())).collect();
        format!(
          "Object.freeze({{ __kind: \"enum-def\", name: {}, variants: [{}] }})",
          js_string(&id),
          variants.join(", ")
        )
      }
      TypedTypeValue::Trait(t) => {
        let id = trait_id(t, "", t.name.ref_str());
        let methods: Vec<String> = t.methods.iter().map(|m| js_string(m.ref_str())).collect();
        format!(
          "Object.freeze({{ __kind: \"trait-def\", name: {}, methods: [{}] }})",
          js_string(&id),
          methods.join(", ")
        )
      }
      TypedTypeValue::Impl(imp) => {
        format!("Object.freeze({{ __kind: \"impl-def\", name: {} }})", js_string(imp.name.ref_str()))
      }
    },
    TypedExprKind::DynBox { value, trait_def } => {
      let val_js = emit_expr(value, ctx);
      let id = trait_id(trait_def, "", trait_def.name.ref_str());
      ctx.note_type_owner_module(&id);
      format!("$dynBox({val_js}, {})", js_string(&id))
    }
    TypedExprKind::AnyBox {
      value,
      type_key,
      type_hash,
    } => {
      let val_js = emit_expr(value, ctx);
      format!("$anyBox({val_js}, {}, {})", js_string(type_key), js_string(&type_hash.to_string()))
    }
    TypedExprKind::AnyDowncast {
      boxed,
      type_key,
      type_hash,
      ..
    } => {
      let boxed_js = emit_expr(boxed, ctx);
      format!(
        "$anyDowncast({boxed_js}, {}, {})",
        js_string(type_key),
        js_string(&type_hash.to_string())
      )
    }
    TypedExprKind::Lambda(typed_fn) => emit_lambda_expr(typed_fn, ctx),
    TypedExprKind::ResetRef { target, value } => {
      let target_js = emit_expr(target, ctx);
      let value_js = emit_expr(value, ctx);
      format!("$resetRef({target_js}, {value_js})")
    }
    TypedExprKind::JsHostBoundary(op) => emit_js_host_boundary(op, ctx),
    TypedExprKind::Opaque(raw) => {
      ctx.push_error(format!("cannot emit Opaque expression in typed-ir JS codegen: {raw}"));
      "undefined".to_owned()
    }
  }
}

fn emit_js_ffi_function_def(
  js_name: &str,
  source: &JsFfiSource,
  modules: &[(String, String)],
  target: Option<calcit_core::snapshot::SnapshotTarget>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  if let (Some(expected), Some(active)) = (target, calcit_core::program::active_entry_target())
    && expected != active
  {
    return;
  }
  let raw_expr = match source {
    JsFfiSource::Inline(code) => code.clone(),
    JsFfiSource::File { path } => {
      let Ok(cwd) = std::env::current_dir().and_then(|d| d.canonicalize()) else {
        ctx.push_error(format!("cannot resolve workspace root for `:ffi :js` file `{path}`"));
        return;
      };
      let candidate = cwd.join(path);
      let Ok(canonical_source) = candidate.canonicalize() else {
        ctx.push_error(format!("cannot resolve `:ffi :js` file `{}`", candidate.display()));
        return;
      };
      if !canonical_source.starts_with(&cwd) || !canonical_source.is_file() {
        ctx.push_error(format!("`:ffi :js` resource `{path}` escapes workspace root or is not a file"));
        return;
      }
      match std::fs::read_to_string(&canonical_source) {
        Ok(content) => content,
        Err(err) => {
          ctx.push_error(format!("failed to read `:ffi :js` resource `{path}`: {err}"));
          return;
        }
      }
    }
  };
  let code = raw_expr.trim().trim_end_matches(';').trim();
  if code.is_empty()
    || code
      .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '$')
      .any(|tok| matches!(tok, "import" | "export" | "require"))
  {
    ctx.push_error("`:ffi :js` source must be a single expression without import/export/require");
    return;
  }

  if modules.is_empty() {
    let _ = writeln!(out, "export const {js_name} = (\n{code}\n);");
  } else {
    let mut aliases = Vec::with_capacity(modules.len());
    let mut bindings = Vec::with_capacity(modules.len());
    for (idx, (alias, specifier)) in modules.iter().enumerate() {
      let binding = format!("$ffi_{js_name}_{idx}");
      ctx
        .js_module_imports
        .insert(format!("import * as {binding} from {};", js_string(specifier)));
      aliases.push(alias.as_str());
      bindings.push(binding);
    }
    let _ = writeln!(
      out,
      "export const {js_name} = (({}) => (\n{code}\n))({});",
      aliases.join(", "),
      bindings.join(", ")
    );
  }
}

fn qualify_js_global(code: &str, ctx: &EmitContext<'_>) -> String {
  let root = code.split(['.', '?', '[']).next().unwrap_or(code);
  if root.is_empty() || root == "globalThis" || !is_valid_js_prop_ident(root) {
    return code.to_owned();
  }
  let local_collision = ctx.in_scope.contains(root);
  let module_collision = ctx
    .program
    .modules
    .get(&ctx.current_ns)
    .is_some_and(|m| m.defs.keys().any(|d| mangle_ident(d) == root));
  if local_collision || module_collision {
    format!("globalThis.{code}")
  } else {
    code.to_owned()
  }
}

fn emit_js_host_boundary(op: &TypedJsHostOp, ctx: &mut EmitContext<'_>) -> String {
  match op {
    TypedJsHostOp::Global { name } => qualify_js_global(name, ctx),
    TypedJsHostOp::GlobalCall { name, args } => {
      let callee = qualify_js_global(name, ctx);
      let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
      format!("{callee}({})", args_js.join(", "))
    }
    TypedJsHostOp::Typeof(inner) => format!("(typeof ({}))", emit_expr(inner, ctx)),
    TypedJsHostOp::ModuleImport { specifier, binding, alias } => {
      let local_ident = format!("$js_mod_{}", mangle_ident(alias));
      let spec_str = js_string(specifier);
      let import_line = match binding {
        TypedJsImportedBinding::Default => format!("import {local_ident} from {spec_str};"),
        TypedJsImportedBinding::Namespace => format!("import * as {local_ident} from {spec_str};"),
        TypedJsImportedBinding::Named(named) => {
          let export_name = js_prop_key(named);
          format!("import {{ {export_name} as {local_ident} }} from {spec_str};")
        }
      };
      ctx.js_module_imports.insert(import_line);
      local_ident
    }
    TypedJsHostOp::New { ctor, args } => {
      let ctor_js = emit_expr(ctor, ctx);
      let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
      format!("(new ({ctor_js})({}))", args_js.join(", "))
    }
    TypedJsHostOp::ObjectLiteral(pairs) => {
      if pairs.is_empty() {
        "({})".to_owned()
      } else {
        let mut flat = Vec::with_capacity(pairs.len() * 2);
        for (k, v) in pairs {
          flat.push(emit_expr(k, ctx));
          flat.push(emit_expr(v, ctx));
        }
        format!("$jsObject({})", flat.join(", "))
      }
    }
    TypedJsHostOp::ArrayLiteral(elems) => {
      let elems_js: Vec<String> = elems.iter().map(|e| emit_expr(e, ctx)).collect();
      format!("[{}]", elems_js.join(", "))
    }
    TypedJsHostOp::PropGet { target, prop, optional } => {
      let target_js = emit_expr(target, ctx);
      if *optional {
        if is_valid_js_prop_ident(prop) {
          format!("(({target_js})?.{prop} ?? null)")
        } else {
          format!("(({target_js})?.[{}] ?? null)", js_string(prop))
        }
      } else {
        format_prop_access(&target_js, prop)
      }
    }
    TypedJsHostOp::IndexGet {
      target,
      key,
      nullish_coalesce,
    } => {
      let target_js = emit_expr(target, ctx);
      let key_js = emit_expr(key, ctx);
      format!("$jsIndexGet({target_js}, {key_js}, {nullish_coalesce})")
    }
    TypedJsHostOp::PropSet { target, prop, value } => {
      let target_js = emit_expr(target, ctx);
      let value_js = emit_expr(value, ctx);
      format!("({} = ({value_js}))", format_prop_access(&target_js, prop))
    }
    TypedJsHostOp::IndexSet { target, key, value } => {
      let target_js = emit_expr(target, ctx);
      let key_js = emit_expr(key, ctx);
      let value_js = emit_expr(value, ctx);
      format!("$jsIndexSet({target_js}, {key_js}, {value_js})")
    }
    TypedJsHostOp::MethodCall {
      receiver,
      method,
      args,
      optional,
    } => {
      let recv_js = emit_expr(receiver, ctx);
      let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
      let args_str = args_js.join(", ");
      if *optional {
        if is_valid_js_prop_ident(method) {
          format!("(({recv_js})?.{method}?.({args_str}) ?? null)")
        } else {
          format!("(({recv_js})?.[{}]?.({args_str}) ?? null)", js_string(method))
        }
      } else if is_valid_js_prop_ident(method) {
        format!("({recv_js}).{method}({args_str})")
      } else {
        format!("({recv_js})[{}]({args_str})", js_string(method))
      }
    }
    TypedJsHostOp::JsCast {
      value,
      trait_label,
      required_fields,
      required_methods,
      ..
    } => {
      let val_js = emit_expr(value, ctx);
      let fields_js: Vec<String> = required_fields.iter().map(|f| js_string(f)).collect();
      let methods_js: Vec<String> = required_methods.iter().map(|m| js_string(m)).collect();
      format!(
        "$jsCast({val_js}, {}, [{}], [{}])",
        js_string(trait_label),
        fields_js.join(", "),
        methods_js.join(", ")
      )
    }
    TypedJsHostOp::TryJsCast {
      value,
      trait_label,
      required_fields,
      required_methods,
      ..
    } => {
      let val_js = emit_expr(value, ctx);
      let fields_js: Vec<String> = required_fields.iter().map(|f| js_string(f)).collect();
      let methods_js: Vec<String> = required_methods.iter().map(|m| js_string(m)).collect();
      format!(
        "$tryJsCast({val_js}, {}, [{}], [{}])",
        js_string(trait_label),
        fields_js.join(", "),
        methods_js.join(", ")
      )
    }
    TypedJsHostOp::JsStrCheck(val) => format!("$jsStrCheck({})", emit_expr(val, ctx)),
    TypedJsHostOp::JsStringNew(val) => format!(
      "Object.freeze({{ __struct: \"calcit.core/JsString\", value: $jsStrCheck({}) }})",
      emit_expr(val, ctx)
    ),
    TypedJsHostOp::JsStrToUpperCase { value, unwrap_js_string } => {
      format!("$jsStrUpper({}, {unwrap_js_string})", emit_expr(value, ctx))
    }
    TypedJsHostOp::JsStrToLowerCase { value, unwrap_js_string } => {
      format!("$jsStrLower({}, {unwrap_js_string})", emit_expr(value, ctx))
    }
    TypedJsHostOp::JsStrReplace {
      value,
      pattern,
      replacement,
      unwrap_js_string,
    } => format!(
      "$jsStrReplace({}, {}, {}, {unwrap_js_string})",
      emit_expr(value, ctx),
      emit_expr(pattern, ctx),
      emit_expr(replacement, ctx)
    ),
    TypedJsHostOp::JsStrReplaceRegex {
      value,
      regex,
      callback,
      unwrap_js_string,
    } => format!(
      "$jsStrReplaceRegex({}, {}, {}, {unwrap_js_string})",
      emit_expr(value, ctx),
      emit_expr(regex, ctx),
      emit_expr(callback, ctx)
    ),
    TypedJsHostOp::JsStrCharCodeAt {
      value,
      index,
      unwrap_js_string,
    } => format!(
      "$jsStrCharCodeAt({}, {}, {unwrap_js_string})",
      emit_expr(value, ctx),
      emit_expr(index, ctx)
    ),
    TypedJsHostOp::JsCallableCheck(val) => format!("$jsCallableCheck({})", emit_expr(val, ctx)),
    TypedJsHostOp::InstanceOf { ctor, value } => {
      format!("(({}) instanceof ({}))", emit_expr(value, ctx), emit_expr(ctor, ctx))
    }
    TypedJsHostOp::NullishCheck { value, negate } => format!("$jsNullish({}, {negate})", emit_expr(value, ctx)),
    TypedJsHostOp::NullishToOption(val) => format!("$jsNullishToOption({})", emit_expr(val, ctx)),
  }
}

fn emit_core_global_ref(def: &str, ctx: &mut EmitContext<'_>) -> String {
  match def {
    "None" => "$none".to_owned(),
    "Some" => "$some".to_owned(),
    "Ok" => "$ok".to_owned(),
    "Err" => "$err".to_owned(),
    "Option" => "Object.freeze({ __kind: \"enum-def\", name: \"calcit.core/Option\", variants: [\"some\", \"none\"] })".to_owned(),
    "Result" => "Object.freeze({ __kind: \"enum-def\", name: \"calcit.core/Result\", variants: [\"ok\", \"err\"] })".to_owned(),
    "MapEntryDecision" => {
      "Object.freeze({ __kind: \"enum-def\", name: \"calcit.core/MapEntryDecision\", variants: [\"drop\", \"keep\"] })".to_owned()
    }
    "ListDestruct" => {
      "Object.freeze({ __kind: \"enum-def\", name: \"calcit.core/ListDestruct\", variants: [\"none\", \"some\"] })".to_owned()
    }
    "do" => "undefined".to_owned(),
    "destruct-list" => "$destructList".to_owned(),
    "JsString" => "Object.freeze({ __kind: \"struct-def\", name: \"calcit.core/JsString\", fields: [\"value\"] })".to_owned(),
    "JsCallable" => "Object.freeze({ __kind: \"struct-def\", name: \"calcit.core/JsCallable\", fields: [] })".to_owned(),
    "inc" => "(($x) => $x + 1)".to_owned(),
    "dec" => "(($x) => $x - 1)".to_owned(),
    "negate" => "(($x) => -$x)".to_owned(),
    "abs" => "Math.abs".to_owned(),
    "pow" => "Math.pow".to_owned(),
    "sin" => "Math.sin".to_owned(),
    "cos" => "Math.cos".to_owned(),
    "sqrt" => "Math.sqrt".to_owned(),
    "round" => "Math.round".to_owned(),
    "floor" => "Math.floor".to_owned(),
    "ceil" => "Math.ceil".to_owned(),
    "identity" => "(($x) => $x)".to_owned(),
    "type-of" => "$typeOf".to_owned(),
    "contains-field?" => "$structContainsField".to_owned(),
    "contains-index?" => "$containsIndex".to_owned(),
    "filter-map" => "$filterMap".to_owned(),
    "filter-map-kv" => "$filterMapKv".to_owned(),
    "mapcat" => "$flatMap".to_owned(),
    "filter-not" => "$filterNot".to_owned(),
    "number?" => "(($v) => typeof $v === \"number\")".to_owned(),
    "string?" => "(($v) => typeof $v === \"string\")".to_owned(),
    "bool?" => "(($v) => typeof $v === \"boolean\")".to_owned(),
    "nil?" => "(($v) => $v === null)".to_owned(),
    "tag?" => "(($v) => typeof $v === \"symbol\")".to_owned(),
    "list?" => "Array.isArray".to_owned(),
    "map?" => "(($v) => $v instanceof Map)".to_owned(),
    "set?" => "(($v) => $v instanceof Set)".to_owned(),
    "fn?" => "(($v) => typeof $v === \"function\")".to_owned(),
    "struct?" => "$isStruct".to_owned(),
    "enum?" => "$isEnum".to_owned(),
    "integer?" => "Number.isInteger".to_owned(),
    "deref" => "$deref".to_owned(),
    "reset!" => "$resetRef".to_owned(),
    "swap!" => "$swapRef".to_owned(),
    "add-watch!" | "add-watch" => "$addWatch".to_owned(),
    "remove-watch!" | "remove-watch" => "$removeWatch".to_owned(),
    "str" => "$toStr".to_owned(),
    "to-string" => "$turnStr".to_owned(),
    "count" => "$count".to_owned(),
    "empty?" => "$isEmpty".to_owned(),
    "first" => "$first".to_owned(),
    "last" => "$listLast".to_owned(),
    "rest" => "$rest".to_owned(),
    "butlast" => "(($xs) => $xs.slice(0, -1))".to_owned(),
    "reverse" => "$listReverse".to_owned(),
    "take" => "$listTake".to_owned(),
    "take-last" => "$listTakeLast".to_owned(),
    "drop" => "$listDrop".to_owned(),
    "nth" => "$nth".to_owned(),
    "get" => "$get".to_owned(),
    "assoc" => "$assoc".to_owned(),
    "dissoc" => "$dissoc".to_owned(),
    "contains?" => "$contains".to_owned(),
    "includes?" => "$includes".to_owned(),
    "keys" | "&map:keys" => "(($m) => new Set($m.keys()))".to_owned(),
    "values" | "vals" | "&map:vals" => "(($m) => Array.from($m.values()))".to_owned(),
    "distinct-values" => "$mapDistinctValues".to_owned(),
    "to-pairs" => "$toPairs".to_owned(),
    "pairs-map" => "$pairsMap".to_owned(),
    "merge" | "&merge" => "$mapMerge".to_owned(),
    "&map:map-list" | "map-list" => "$mapMapList".to_owned(),
    "map-list-kv" => "$mapMapListKv".to_owned(),
    "include" => "$setInclude".to_owned(),
    "exclude" => "$setExclude".to_owned(),
    "union" => "$setUnion".to_owned(),
    "difference" => "$setDiff".to_owned(),
    "intersection" => "$setInter".to_owned(),
    "to-list" => "$toList".to_owned(),
    "buffer:to-utf8" | "buffer-to-utf8" => "$bufferToUtf8".to_owned(),
    "str:to-utf8-bytes" | "string-to-utf8" => "$utf8Encode".to_owned(),
    "buffer?" => "(($v) => $v instanceof Uint8Array)".to_owned(),
    "ref?" => "$isRef".to_owned(),
    "non-nil?" => "(($v) => $v !== null)".to_owned(),
    "starts-with?" => "$startsWith".to_owned(),
    "ends-with?" => "$endsWith".to_owned(),
    "split" => "$strSplit".to_owned(),
    "split-lines" => "$splitLines".to_owned(),
    "replace" | "str-replace" | "&str:replace" => "$strReplace".to_owned(),
    "subs" => "$strSlice".to_owned(),
    "join" | "join-str" | "join-string" => "$joinString".to_owned(),
    "interpose" | "intersperse" => "$intersperse".to_owned(),
    "zipmap" => "$zipmap".to_owned(),
    "group-by" => "$groupBy".to_owned(),
    "frequencies" => "$frequencies".to_owned(),
    "try-parse-float" | "&parse-float" => "$tryParseFloat".to_owned(),
    "parse-float" => "$parseFloatResult".to_owned(),
    "str-find-index" => "$strFindIndexOpt".to_owned(),
    "concat" => "((...$xs) => [].concat(...$xs))".to_owned(),
    "slice" => "$slice".to_owned(),
    "map" => "$map".to_owned(),
    "filter" => "$filter".to_owned(),
    "fold" | "foldl" | "reduce" => "$listFoldl".to_owned(),
    "each" => "$each".to_owned(),
    "+" => "((...$xs) => $xs.reduce(($a, $b) => $a + $b, 0))".to_owned(),
    "-" => "(($x, ...$ys) => $ys.length === 0 ? -$x : $ys.reduce(($a, $b) => $a - $b, $x))".to_owned(),
    "*" => "((...$xs) => $xs.reduce(($a, $b) => $a * $b, 1))".to_owned(),
    "/" => "(($x, ...$ys) => $ys.length === 0 ? (1 / $x) : $ys.reduce(($a, $b) => $a / $b, $x))".to_owned(),
    "=" => "$eqAll".to_owned(),
    "not=" | "/=" => "(($a, $b) => !$eq($a, $b))".to_owned(),
    other => {
      ctx.push_error(format!("unsupported `calcit.core/{other}` value reference in typed-ir JS codegen"));
      "undefined".to_owned()
    }
  }
}

fn emit_core_call_direct(def: &str, args: &[TypedExpr], ctx: &mut EmitContext<'_>) -> String {
  let emitted: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
  match (def, emitted.as_slice()) {
    ("deref", [r]) => format!("$deref({r})"),
    ("reset!", [r, v]) => format!("$resetRef({r}, {v})"),
    ("swap!", [r, f, rest @ ..]) => {
      if rest.is_empty() {
        format!("$swapRef({r}, {f})")
      } else {
        format!("$swapRef({r}, {f}, {})", rest.join(", "))
      }
    }
    ("add-watch!" | "add-watch", [r, k, f]) => format!("$addWatch({r}, {k}, {f})"),
    ("remove-watch!" | "remove-watch", [r, k]) => format!("$removeWatch({r}, {k})"),
    ("Some", [v]) => format!("$some({v})"),
    ("Ok", [v]) => format!("$ok({v})"),
    ("Err", [e]) => format!("$err({e})"),
    ("identity", [x]) => format!("({x})"),
    ("constantly", [x]) => format!("(($v) => () => $v)({x})"),
    ("inc", [x]) => format!("(({x}) + 1)"),
    ("dec", [x]) => format!("(({x}) - 1)"),
    ("negate", [x]) => format!("(-({x}))"),
    ("abs", [x]) => format!("Math.abs({x})"),
    ("pow", [a, b]) => format!("Math.pow({a}, {b})"),
    ("sin", [x]) => format!("Math.sin({x})"),
    ("cos", [x]) => format!("Math.cos({x})"),
    ("sqrt", [x]) => format!("Math.sqrt({x})"),
    ("round", [x]) => format!("Math.round({x})"),
    ("floor", [x]) => format!("Math.floor({x})"),
    ("ceil", [x]) => format!("Math.ceil({x})"),
    ("&call-spread", [callee, rest @ ..]) if !rest.is_empty() => format!("$callSpread({callee}, {})", rest.join(", ")),
    ("apply", [f, xs]) => format!("$apply({f}, {xs})"),
    ("&list:apply", [xs, f]) => format!("$listApply({xs}, {f})"),
    ("parse-cirru-edn-as", [s, shape]) => format!("$parseCirruEdnAs({s}, {shape})"),
    ("try-parse-cirru-edn-as", [s, shape]) => format!("$tryParseCirruEdnAs({s}, {shape})"),
    ("decode-map-as", [v, shape]) => format!("$decodeMapAs({v}, {shape})"),
    ("try-decode-map-as", [v, shape]) => format!("$tryDecodeMapAs({v}, {shape})"),
    ("encode-map-as", [v, shape]) => format!("$encodeMapAs({v}, {shape})"),
    ("contains-field?", [s, k]) => format!("$structContainsField({s}, {k})"),
    ("contains-index?", [coll, idx]) => format!("$containsIndex({coll}, {idx})"),
    ("filter-map", [xs, f]) => format!("$filterMap({xs}, {f})"),
    ("filter-map-kv", [m, f]) => format!("$filterMapKv({m}, {f})"),
    ("mapcat", [xs, f]) => format!("$flatMap({xs}, {f})"),
    ("filter-not", [xs, f]) => format!("$filterNot({xs}, {f})"),
    ("type-of", [v]) => format!("$typeOf({v})"),
    ("number?", [v]) => format!("(typeof ({v}) === \"number\")"),
    ("string?", [v]) => format!("(typeof ({v}) === \"string\")"),
    ("bool?", [v]) => format!("(typeof ({v}) === \"boolean\")"),
    ("nil?", [v]) => format!("(({v}) === null)"),
    ("tag?", [v]) => format!("(typeof ({v}) === \"symbol\")"),
    ("list?", [v]) => format!("Array.isArray({v})"),
    ("map?", [v]) => format!("(({v}) instanceof Map)"),
    ("set?", [v]) => format!("(({v}) instanceof Set)"),
    ("fn?", [v]) => format!("(typeof ({v}) === \"function\")"),
    ("struct?", [v]) => format!("$isStruct({v})"),
    ("enum?", [v]) => format!("$isEnum({v})"),
    ("integer?", [v]) => format!("Number.isInteger({v})"),
    ("blank?", [s]) => format!("(({s}).trim().length === 0)"),
    ("min" | "&min", [a, b]) => format!("Math.min({a}, {b})"),
    ("max" | "&max", [a, b]) => format!("Math.max({a}, {b})"),
    ("+", []) => "0".to_owned(),
    ("+", [x]) => format!("(+({x}))"),
    ("+", xs) => format!("({})", xs.iter().map(|x| format!("({x})")).collect::<Vec<_>>().join(" + ")),
    ("-", [x]) => format!("(-({x}))"),
    ("-", [head, rest @ ..]) if !rest.is_empty() => {
      let mut acc = format!("({head})");
      for item in rest {
        acc = format!("({acc} - ({item}))");
      }
      acc
    }
    ("*", []) => "1".to_owned(),
    ("*", [x]) => format!("(+({x}))"),
    ("*", xs) => format!("({})", xs.iter().map(|x| format!("({x})")).collect::<Vec<_>>().join(" * ")),
    ("/", [x]) => format!("(1 / ({x}))"),
    ("/", [head, rest @ ..]) if !rest.is_empty() => {
      let mut acc = format!("({head})");
      for item in rest {
        acc = format!("({acc} / ({item}))");
      }
      acc
    }
    ("=", [_]) => "true".to_owned(),
    ("=", [a, b]) => format!("$eq({a}, {b})"),
    ("=", xs) if xs.len() > 2 => format!("$eqAll({})", xs.join(", ")),
    ("not=" | "/=", [a, b]) => format!("(!$eq({a}, {b}))"),
    ("<", [a, b]) => format!("(({a}) < ({b}))"),
    ("<", xs) if xs.len() > 2 => format!("$ltChain({})", xs.join(", ")),
    (">", [a, b]) => format!("(({a}) > ({b}))"),
    (">", xs) if xs.len() > 2 => format!("$gtChain({})", xs.join(", ")),
    ("<=" | "&<=", [a, b]) => format!("(({a}) <= ({b}))"),
    ("<=", xs) if xs.len() > 2 => format!("$leChain({})", xs.join(", ")),
    (">=" | "&>=", [a, b]) => format!("(({a}) >= ({b}))"),
    (">=", xs) if xs.len() > 2 => format!("$geChain({})", xs.join(", ")),
    ("non-nil?", [v]) => format!("(({v}) !== null)"),
    ("ref?", [v]) => format!("$isRef({v})"),
    ("buffer?", [v]) => format!("(({v}) instanceof Uint8Array)"),
    ("str", []) => "\"\"".to_owned(),
    ("to-string", [x]) => format!("$turnStr({x})"),
    ("str", [x]) => format!("$toStr({x})"),
    ("str", xs) => {
      let parts: Vec<String> = xs.iter().map(|x| format!("$toStr({x})")).collect();
      format!("({})", parts.join(" + "))
    }
    ("str-spaced" | "&str-spaced", xs) => format!("$strSpaced({})", xs.join(", ")),
    ("starts-with?", [s, pat]) => format!("$startsWith({s}, {pat})"),
    ("ends-with?", [s, pat]) => format!("$endsWith({s}, {pat})"),
    ("split", [s, sep]) => format!("$strSplit({s}, {sep})"),
    ("split-lines", [s]) => format!("$splitLines({s})"),
    ("replace" | "str-replace" | "&str:replace", [s, from, to]) => format!("$strReplace({s}, {from}, {to})"),
    ("strip-prefix", [s, p]) => format!("$stripPrefix({s}, {p})"),
    ("strip-suffix", [s, p]) => format!("$stripSuffix({s}, {p})"),
    ("str-find-index", [s, sub]) => format!("$strFindIndexOpt({s}, {sub})"),
    ("try-parse-float" | "&parse-float", [s]) => format!("$tryParseFloat({s})"),
    ("parse-float", [s]) => format!("$parseFloatResult({s})"),
    ("join" | "join-str" | "join-string", [xs, sep]) => format!("$joinString({xs}, {sep})"),
    ("interpose" | "intersperse", [xs, sep]) => format!("$intersperse({xs}, {sep})"),
    ("subs", [s, start]) => format!("$strSlice({s}, {start})"),
    ("subs", [s, start, end]) => format!("$strSlice({s}, {start}, {end})"),
    ("count", [x]) => format!("$count({x})"),
    ("empty?", [x]) => format!("$isEmpty({x})"),
    ("empty", [x]) => format!("$emptyColl({x})"),
    ("&list:empty", [x]) => format!("(({x}), [])"),
    ("&map:empty", [x]) => format!("(({x}), new Map())"),
    ("&set:empty", [x]) => format!("(({x}), new Set())"),
    ("destruct-list", [xs]) => format!("$destructList({xs})"),
    ("&list:max" | "&set:max", [xs]) => format!("$collMax({xs})"),
    ("&list:min" | "&set:min", [xs]) => format!("$collMin({xs})"),
    ("first", [x]) => format!("$first({x})"),
    ("last", [xs]) => format!("$listLast({xs})"),
    ("rest", [x]) => format!("$rest({x})"),
    ("butlast", [xs]) => format!("({xs}).slice(0, -1)"),
    ("reverse", [xs]) => format!("$listReverse({xs})"),
    ("take", [xs, n]) => format!("$listTake({xs}, {n})"),
    ("take-last", [xs, n]) => format!("$listTakeLast({xs}, {n})"),
    ("drop", [xs, n]) => format!("$listDrop({xs}, {n})"),
    ("append", [xs, item]) => format!("[...({xs}), {item}]"),
    ("prepend", [xs, item]) => format!("[{item}, ...({xs})]"),
    ("range", xs) if (1..=3).contains(&xs.len()) => format!("$range({})", xs.join(", ")),
    ("sort", [xs]) => format!("$listSort({xs}, $compare)"),
    ("sort", [xs, cmp]) => format!("$listSort({xs}, {cmp})"),
    ("nth", [x, idx]) => format!("$nth({x}, {idx})"),
    ("get", [m, k]) => format!("$get({m}, {k})"),
    ("assoc", [coll, rest @ ..]) if !rest.is_empty() => format!("$assoc({coll}, {})", rest.join(", ")),
    ("dissoc", [coll, rest @ ..]) if !rest.is_empty() => format!("$dissoc({coll}, {})", rest.join(", ")),
    ("update", [coll, k, f]) => format!("$update({coll}, {k}, {f})"),
    ("contains?", [coll, k]) => format!("$contains({coll}, {k})"),
    ("includes?", [coll, v]) => format!("$includes({coll}, {v})"),
    ("keys" | "&map:keys", [m]) => format!("new Set(({m}).keys())"),
    ("values" | "vals" | "&map:vals", [m]) => format!("Array.from(({m}).values())"),
    ("distinct-values", [m]) => format!("$mapDistinctValues({m})"),
    ("to-pairs", [m]) => format!("$toPairs({m})"),
    ("&map:to-list", [m]) => format!("Array.from(({m}).entries())"),
    ("pairs-map", [xs]) => format!("$pairsMap({xs})"),
    ("merge", [first, rest @ ..]) => {
      if rest.is_empty() {
        format!("$mapMerge({first})")
      } else {
        format!("$mapMerge({first}, {})", rest.join(", "))
      }
    }
    ("&map:map-list" | "map-list", [m, f]) => format!("$mapMapList({m}, {f})"),
    ("map-list-kv", [m, f]) => format!("$mapMapListKv({m}, {f})"),
    ("include", [s, rest @ ..]) => {
      if rest.is_empty() {
        format!("new Set({s})")
      } else {
        format!("$setInclude({s}, {})", rest.join(", "))
      }
    }
    ("exclude", [s, rest @ ..]) => {
      if rest.is_empty() {
        format!("new Set({s})")
      } else {
        format!("$setExclude({s}, {})", rest.join(", "))
      }
    }
    ("union", [s, rest @ ..]) => {
      if rest.is_empty() {
        format!("new Set({s})")
      } else {
        format!("$setUnion({s}, {})", rest.join(", "))
      }
    }
    ("difference", [s, rest @ ..]) => {
      if rest.is_empty() {
        format!("new Set({s})")
      } else {
        format!("$setDiff({s}, {})", rest.join(", "))
      }
    }
    ("intersection", [s, rest @ ..]) => {
      if rest.is_empty() {
        format!("new Set({s})")
      } else {
        format!("$setInter({s}, {})", rest.join(", "))
      }
    }
    ("to-list" | "&set:to-list", [coll]) => format!("$toList({coll})"),
    ("zipmap", [ks, vs]) => format!("$zipmap({ks}, {vs})"),
    ("group-by", [xs, f]) => format!("$groupBy({xs}, {f})"),
    ("frequencies", [xs]) => format!("$frequencies({xs})"),
    ("buffer:to-utf8" | "buffer-to-utf8", [b]) => format!("$bufferToUtf8({b})"),
    ("str:to-utf8-bytes" | "string-to-utf8", [s]) => format!("$utf8Encode({s})"),
    ("::" | "&::", [tag, rest @ ..]) => {
      if rest.is_empty() {
        format!("$anonEnum({tag})")
      } else {
        format!("$anonEnum({tag}, {})", rest.join(", "))
      }
    }
    ("&tuple:nth", [t, idx]) => format!("$tupleNth({t}, {idx})"),
    ("concat", []) => "[]".to_owned(),
    ("concat", xs) => format!("[].concat({})", xs.join(", ")),
    ("slice" | "&slice-list" | "&slice-string", [xs, start]) => format!("$slice({xs}, {start}, $none)"),
    ("slice" | "&slice-list" | "&slice-string", [xs, start, end]) => format!("$slice({xs}, {start}, {end})"),
    ("&list:map", [xs, f]) => format!("$listMap({xs}, {f})"),
    ("&list:filter", [xs, f]) => format!("$listFilter({xs}, {f})"),
    ("&set:map", [xs, f]) => format!("$setMap({xs}, {f})"),
    ("&set:filter", [xs, f]) => format!("$setFilter({xs}, {f})"),
    ("&map:map", [xs, f]) => format!("$mapMap({xs}, {f})"),
    ("&map:filter", [xs, f]) => format!("$mapFilter({xs}, {f})"),
    ("map", [xs, f]) => format!("$map({xs}, {f})"),
    ("filter", [xs, f]) => format!("$filter({xs}, {f})"),
    ("map-indexed", [xs, f]) => format!("$listMapIndexed({xs}, {f})"),
    ("zip-with", [xs, ys, f]) => format!("$zipWith({xs}, {ys}, {f})"),
    ("fold" | "foldl" | "reduce", [xs, init, f]) => format!("$listFoldl({xs}, {init}, {f})"),
    ("each", [xs, f]) => format!("$each({xs}, {f})"),
    ("find", [xs, f]) => format!("$listFind({xs}, {f})"),
    ("find-index", [xs, f]) => format!("$listFindIndex({xs}, {f})"),
    ("index-of", [xs, item]) => format!("$listIndexOf({xs}, {item})"),
    ("any?", [xs, f]) => format!("$any({xs}, {f})"),
    ("every?", [xs, f]) => format!("$every({xs}, {f})"),
    ("distinct", [xs]) => format!("$listDistinct({xs})"),
    ("option:some?", [opt]) => format!("(({opt}).tag === \"some\")"),
    ("option:none?", [opt]) => format!("(({opt}).tag === \"none\")"),
    ("option:unwrap", [opt]) => format!("$optionUnwrap({opt})"),
    ("option:unwrap-or", [opt, fb]) => format!("$optionUnwrapOr({opt}, {fb})"),
    ("option:unwrap-or-else", [opt, f]) => format!("$optionUnwrapOrElse({opt}, {f})"),
    ("option:or", [opt, other]) => format!("$optionOr({opt}, {other})"),
    ("option:or-else", [opt, f]) => format!("$optionOrElse({opt}, {f})"),
    ("option:filter", [opt, f]) => format!("$optionFilter({opt}, {f})"),
    ("option:ok-or", [opt, err]) => format!("$optionOkOr({opt}, {err})"),
    ("option:ok-or-else", [opt, f]) => format!("$optionOkOrElse({opt}, {f})"),
    ("option:fold", [opt, none_val, some_f]) => format!("$optionFold({opt}, {none_val}, {some_f})"),
    ("option:map", [opt, f]) => format!("$optionMap({opt}, {f})"),
    ("option:and-then", [opt, f]) => format!("$optionAndThen({opt}, {f})"),
    ("result:ok?", [res]) => format!("(({res}).tag === \"ok\")"),
    ("result:err?", [res]) => format!("(({res}).tag === \"err\")"),
    ("result:unwrap", [res]) => format!("$resultUnwrap({res})"),
    ("result:unwrap-err", [res]) => format!("$resultUnwrapErr({res})"),
    ("result:unwrap-or", [res, fb]) => format!("$resultUnwrapOr({res}, {fb})"),
    ("result:unwrap-or-else", [res, f]) => format!("$resultUnwrapOrElse({res}, {f})"),
    ("result:ok", [res]) => format!("$resultOk({res})"),
    ("result:err", [res]) => format!("$resultErr({res})"),
    ("result:map", [res, f]) => format!("$resultMap({res}, {f})"),
    ("result:map-err", [res, f]) => format!("$resultMapErr({res}, {f})"),
    ("result:and-then", [res, f]) => format!("$resultAndThen({res}, {f})"),
    ("println" | "echo", xs) => {
      let parts: Vec<String> = xs.iter().map(|x| format!("$printable({x})")).collect();
      format!("(console.log({}), undefined)", parts.join(", "))
    }
    ("eprintln", xs) => {
      let parts: Vec<String> = xs.iter().map(|x| format!("$printable({x})")).collect();
      format!("(console.error({}), undefined)", parts.join(", "))
    }
    _ => {
      ctx.push_error(format!(
        "unsupported `calcit.core/{def}` call with {} argument(s) in typed-ir JS codegen",
        emitted.len()
      ));
      "undefined".to_owned()
    }
  }
}

fn emit_struct_field_update(target: &TypedExpr, updates: &[TypedStructFieldUpdate], ctx: &mut EmitContext<'_>) -> String {
  let target_js = emit_expr(target, ctx);
  let mut parts = vec![format!("...({target_js})")];
  for update in updates {
    let key = js_prop_key(update.field.ref_str());
    let val = emit_expr(&update.value, ctx);
    parts.push(format!("{key}: {val}"));
  }
  format!("Object.freeze({{ {} }})", parts.join(", "))
}

fn emit_lambda_expr(typed_fn: &TypedFn, ctx: &mut EmitContext<'_>) -> String {
  let (params_str, param_names) = format_fn_params(typed_fn);
  let has_recur = body_has_recur(&typed_fn.body);
  let prev_recur = ctx.recur_params.take();
  if has_recur {
    ctx.recur_params = Some(param_names.clone());
  }

  let mut body_out = String::new();
  let prev_scope = ctx.in_scope.clone();
  let mut bound: HashSet<String> = param_names.into_iter().collect();
  ctx.in_scope.extend(bound.iter().cloned());
  if has_recur {
    body_out.push_str("  while (true) {\n");
    emit_body_return(&typed_fn.body, 4, &mut bound, ctx, &mut body_out);
    body_out.push_str("  }\n");
  } else {
    emit_body_return(&typed_fn.body, 2, &mut bound, ctx, &mut body_out);
  }

  ctx.in_scope = prev_scope;
  ctx.recur_params = prev_recur;
  format!("(({params_str}) => {{\n{body_out}}})")
}

fn emit_literal(lit: &TypedLiteral) -> String {
  match lit {
    TypedLiteral::Unit => "undefined".to_owned(),
    TypedLiteral::Nil => "null".to_owned(),
    TypedLiteral::Bool(true) => "true".to_owned(),
    TypedLiteral::Bool(false) => "false".to_owned(),
    TypedLiteral::Number(n) => {
      if n.is_nan() {
        "NaN".to_owned()
      } else if n.is_infinite() {
        if n.is_sign_positive() {
          "Infinity".to_owned()
        } else {
          "-Infinity".to_owned()
        }
      } else if n.fract() == 0.0 && n.abs() < 1e15 {
        if *n == 0.0 && n.is_sign_negative() {
          "-0".to_owned()
        } else {
          format!("{}", *n as i64)
        }
      } else {
        format!("{n}")
      }
    }
    TypedLiteral::Str(s) => js_string(s),
    TypedLiteral::Tag(t) => format!("Symbol.for({})", js_string(&format!(":{}", t.ref_str()))),
    TypedLiteral::Buffer(bytes) => {
      let nums: Vec<String> = bytes.iter().map(|b| b.to_string()).collect();
      format!("new Uint8Array([{}])", nums.join(", "))
    }
  }
}

fn emit_call_proc(proc: CalcitProc, args: &[TypedExpr], ctx: &mut EmitContext<'_>) -> String {
  let emitted: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
  let check_arity = |expected: usize, ctx: &mut EmitContext<'_>| -> bool {
    if emitted.len() != expected {
      ctx.push_error(format!("proc `{proc}` expects {expected} argument(s), got {}", emitted.len()));
      false
    } else {
      true
    }
  };

  use CalcitProc::*;
  match proc {
    // Arithmetic
    NativeAdd => {
      if !check_arity(2, ctx) {
        return "undefined".to_owned();
      }
      format!("({} + {})", emitted[0], emitted[1])
    }
    NativeMinus => {
      if !check_arity(2, ctx) {
        return "undefined".to_owned();
      }
      format!("({} - {})", emitted[0], emitted[1])
    }
    NativeMultiply => {
      if !check_arity(2, ctx) {
        return "undefined".to_owned();
      }
      format!("({} * {})", emitted[0], emitted[1])
    }
    NativeDivide => {
      if !check_arity(2, ctx) {
        return "undefined".to_owned();
      }
      format!("({} / {})", emitted[0], emitted[1])
    }
    NativeNumberRem => {
      if !check_arity(2, ctx) {
        return "undefined".to_owned();
      }
      format!("({} % {})", emitted[0], emitted[1])
    }
    NativeNumberFract => check_unary(proc, &emitted, ctx, |a| format!("$fract({a})")),
    NativeNumberFormat => check_binary(proc, &emitted, ctx, |a, n| format!("({a}).toFixed({n})")),
    NativeNumberDisplayBy => check_binary(proc, &emitted, ctx, |a, base| format!("$displayNumberBy({a}, {base})")),
    NativeNumberFits => check_binary(proc, &emitted, ctx, |a, tag| format!("$numberFits({a}, {tag})")),
    Round => check_unary(proc, &emitted, ctx, |a| format!("Math.round({a})")),
    Floor => check_unary(proc, &emitted, ctx, |a| format!("Math.floor({a})")),
    Ceil => check_unary(proc, &emitted, ctx, |a| format!("Math.ceil({a})")),
    Sqrt => check_unary(proc, &emitted, ctx, |a| format!("Math.sqrt({a})")),
    Sin => check_unary(proc, &emitted, ctx, |a| format!("Math.sin({a})")),
    Cos => check_unary(proc, &emitted, ctx, |a| format!("Math.cos({a})")),
    Pow => check_binary(proc, &emitted, ctx, |a, b| format!("Math.pow({a}, {b})")),
    IsInteger => check_unary(proc, &emitted, ctx, |a| format!("Number.isInteger({a})")),
    BitShl => check_binary(proc, &emitted, ctx, |a, b| format!("({a} << {b})")),
    BitShr => check_binary(proc, &emitted, ctx, |a, b| format!("({a} >> {b})")),
    BitAnd => check_binary(proc, &emitted, ctx, |a, b| format!("({a} & {b})")),
    BitOr => check_binary(proc, &emitted, ctx, |a, b| format!("({a} | {b})")),
    BitXor => check_binary(proc, &emitted, ctx, |a, b| format!("({a} ^ {b})")),
    BitNot => check_unary(proc, &emitted, ctx, |a| format!("(~{a})")),

    // Comparison & logic
    NativeEquals => check_binary(proc, &emitted, ctx, |a, b| format!("$eq({a}, {b})")),
    Identical => check_binary(proc, &emitted, ctx, |a, b| format!("Object.is({a}, {b})")),
    NativeLessThan => check_binary(proc, &emitted, ctx, |a, b| format!("({a} < {b})")),
    NativeGreaterThan => check_binary(proc, &emitted, ctx, |a, b| format!("({a} > {b})")),
    Not => check_unary(proc, &emitted, ctx, |a| format!("(!({a}))")),
    NativeCompare => check_binary(proc, &emitted, ctx, |a, b| format!("$compare({a}, {b})")),

    // Strings
    NativeStrConcat => check_binary(proc, &emitted, ctx, |a, b| format!("($toStr({a}) + $toStr({b}))")),
    NativeStr => check_unary(proc, &emitted, ctx, |a| format!("$toStr({a})")),
    TurnString => check_unary(proc, &emitted, ctx, |a| format!("$turnStr({a})")),
    NativeStrCompare => check_binary(proc, &emitted, ctx, |a, b| format!("$compare({a}, {b})")),
    NativeStrCount => check_unary(proc, &emitted, ctx, |a| format!("Array.from({a}).length")),
    NativeStrUtf8ByteCount => check_unary(proc, &emitted, ctx, |a| format!("$utf8ByteCount({a})")),
    NativeStrEmpty => check_unary(proc, &emitted, ctx, |a| format!("(({a}).length === 0)")),
    NativeStrContains => check_binary(proc, &emitted, ctx, |s, idx| format!("$strContains({s}, {idx})")),
    NativeStrIncludes => check_binary(proc, &emitted, ctx, |s, sub| format!("({s}).includes({sub})")),
    StartsWith => check_binary(proc, &emitted, ctx, |s, p| format!("$startsWith({s}, {p})")),
    EndsWith => check_binary(proc, &emitted, ctx, |s, p| format!("$endsWith({s}, {p})")),
    Trim => match emitted.as_slice() {
      [s] => format!("({s}).trim()"),
      [s, ch] => format!("$strTrim({s}, {ch})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments in typed-ir JS codegen"));
        "undefined".to_owned()
      }
    },
    GetCharCode => check_unary(proc, &emitted, ctx, |c| format!("$getCharCode({c})")),
    CharFromCode => check_unary(proc, &emitted, ctx, |n| format!("$charFromCode({n})")),
    NativeStrEscape => check_unary(proc, &emitted, ctx, |s| format!("JSON.stringify({s})")),
    NativeStrPadLeft => check_ternary(proc, &emitted, ctx, |s, n, pat| format!("$strPadLeft({s}, {n}, {pat})")),
    NativeStrPadRight => check_ternary(proc, &emitted, ctx, |s, n, pat| format!("$strPadRight({s}, {n}, {pat})")),
    Split => check_binary(proc, &emitted, ctx, |s, sep| format!("$strSplit({s}, {sep})")),
    SplitLines => check_unary(proc, &emitted, ctx, |s| format!("$splitLines({s})")),
    NativeStrReplace => check_ternary(proc, &emitted, ctx, |s, from, to| format!("$strReplace({s}, {from}, {to})")),
    NativeStrSlice => match emitted.as_slice() {
      [s, start] => format!("$strSlice({s}, {start})"),
      [s, start, end] => format!("$strSlice({s}, {start}, {end})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 2 or 3 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeStrFindIndex => check_binary(proc, &emitted, ctx, |s, sub| format!("$strFindIndex({s}, {sub})")),
    NativeStrFirst => check_unary(proc, &emitted, ctx, |s| format!("$strFirst({s})")),
    NativeStrRest => check_unary(proc, &emitted, ctx, |s| format!("Array.from({s}).slice(1).join(\"\")")),
    NativeStrNth => check_binary(proc, &emitted, ctx, |s, idx| format!("$strNth({s}, {idx})")),
    IsBlank => check_unary(proc, &emitted, ctx, |s| format!("(({s}).trim().length === 0)")),
    NativeJsStrToUpperCase => check_unary(proc, &emitted, ctx, |s| format!("({s}).toUpperCase()")),
    NativeJsStrToLowerCase => check_unary(proc, &emitted, ctx, |s| format!("({s}).toLowerCase()")),
    ParseFloat => check_unary(proc, &emitted, ctx, |s| format!("$tryParseFloat({s})")),

    // Lists
    List => format!("[{}]", emitted.join(", ")),
    NativeListCount => check_unary(proc, &emitted, ctx, |xs| format!("({xs}).length")),
    NativeListEmpty => check_unary(proc, &emitted, ctx, |xs| format!("(({xs}).length === 0)")),
    NativeListNth => check_binary(proc, &emitted, ctx, |xs, idx| format!("({xs})[{idx}]")),
    NativeListFirst => check_unary(proc, &emitted, ctx, |xs| format!("$listFirst({xs})")),
    NativeListLast => check_unary(proc, &emitted, ctx, |xs| format!("$listLast({xs})")),
    NativeListRest => check_unary(proc, &emitted, ctx, |xs| format!("({xs}).slice(1)")),
    NativeListButlast | Butlast => check_unary(proc, &emitted, ctx, |xs| format!("({xs}).slice(0, -1)")),
    NativeListAppend | Append => check_binary(proc, &emitted, ctx, |xs, item| format!("[...({xs}), {item}]")),
    NativeListPrepend | Prepend => check_binary(proc, &emitted, ctx, |xs, item| format!("[{item}, ...({xs})]")),
    NativeListConcat => format!("[].concat({})", emitted.join(", ")),
    NativeListReverse => check_unary(proc, &emitted, ctx, |xs| format!("$listReverse({xs})")),
    NativeListSlice => match emitted.as_slice() {
      [xs, start] => format!("({xs}).slice({start})"),
      [xs, start, end] => format!("({xs}).slice({start}, {end})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 2 or 3 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeListAssoc => check_ternary(proc, &emitted, ctx, |xs, idx, val| format!("$listAssoc({xs}, {idx}, {val})")),
    NativeListAssocBefore => check_ternary(proc, &emitted, ctx, |xs, idx, val| format!("$listAssocBefore({xs}, {idx}, {val})")),
    NativeListAssocAfter => check_ternary(proc, &emitted, ctx, |xs, idx, val| format!("$listAssocAfter({xs}, {idx}, {val})")),
    NativeListDissoc => check_binary(proc, &emitted, ctx, |xs, idx| format!("$listDissoc({xs}, {idx})")),
    NativeListDistinct => check_unary(proc, &emitted, ctx, |xs| format!("$listDistinct({xs})")),
    NativeListSort | Sort => match emitted.as_slice() {
      [xs] => format!("$listSort({xs}, $compare)"),
      [xs, cmp] => format!("$listSort({xs}, {cmp})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeListContains => check_binary(proc, &emitted, ctx, |xs, idx| format!("$listContains({xs}, {idx})")),
    NativeListIncludes => check_binary(proc, &emitted, ctx, |xs, item| format!("$listIncludes({xs}, {item})")),
    NativeListFoldl | Foldl => check_ternary(proc, &emitted, ctx, |xs, init, f| format!("$listFoldl({xs}, {init}, {f})")),
    NativeListFoldlShortcut => {
      if emitted.len() != 4 {
        ctx.push_error(format!("proc `{proc}` expects 4 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$listFoldlShortcut({}, {}, {}, {})", emitted[0], emitted[1], emitted[2], emitted[3])
    }
    NativeListToSet => check_unary(proc, &emitted, ctx, |xs| format!("$listToSet({xs})")),
    NativeListRange | Range => format!("$range({})", emitted.join(", ")),
    NativeBufListNew => format!("[{}]", emitted.join(", ")),
    NativeBufListPush => check_binary(proc, &emitted, ctx, |b, x| format!("$bufListPush({b}, {x})")),
    NativeBufListConcat => check_binary(proc, &emitted, ctx, |b, xs| format!("$bufListConcat({b}, {xs})")),
    NativeBufListToList => check_unary(proc, &emitted, ctx, |b| format!("({b}).slice()")),
    NativeBufListCount => check_unary(proc, &emitted, ctx, |b| format!("({b}).length")),

    // Maps
    NativeMap => {
      if !emitted.len().is_multiple_of(2) {
        ctx.push_error(format!("proc `{proc}` expects an even number of arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      if emitted.is_empty() {
        "new Map()".to_owned()
      } else {
        format!("$mapAssoc(new Map(), {})", emitted.join(", "))
      }
    }
    NativeMapCount => check_unary(proc, &emitted, ctx, |m| format!("({m}).size")),
    NativeMapEmpty => check_unary(proc, &emitted, ctx, |m| format!("(({m}).size === 0)")),
    NativeMapGet => check_binary(proc, &emitted, ctx, |m, k| format!("$mapGet({m}, {k})")),
    NativeMapContains => check_binary(proc, &emitted, ctx, |m, k| format!("$mapHas({m}, {k})")),
    NativeMapIncludes => check_binary(proc, &emitted, ctx, |m, v| format!("$mapIncludes({m}, {v})")),
    NativeMapAssoc => {
      if emitted.len() < 3 || emitted.len().is_multiple_of(2) {
        ctx.push_error(format!(
          "proc `{proc}` expects map plus key/value pairs (odd >= 3 args), got {}",
          emitted.len()
        ));
        return "undefined".to_owned();
      }
      format!("$mapAssoc({})", emitted.join(", "))
    }
    NativeMapDissoc => {
      if emitted.len() < 2 {
        ctx.push_error(format!("proc `{proc}` expects at least 2 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$mapDissoc({})", emitted.join(", "))
    }
    NativeMerge => check_binary(proc, &emitted, ctx, |a, b| format!("$mapMerge({a}, {b})")),
    NativeMapKeys => check_unary(proc, &emitted, ctx, |m| format!("new Set(({m}).keys())")),
    NativeMapVals => check_unary(proc, &emitted, ctx, |m| format!("Array.from(({m}).values())")),
    NativeMapToList => check_unary(proc, &emitted, ctx, |m| format!("Array.from(({m}).entries())")),
    ToPairs => check_unary(proc, &emitted, ctx, |m| format!("$toPairs({m})")),
    NativeMapFoldKv => check_ternary(proc, &emitted, ctx, |m, init, f| format!("$mapFoldKv({m}, {init}, {f})")),
    NativeMapDestruct => check_unary(proc, &emitted, ctx, |m| format!("$mapDestruct({m})")),

    // Sets
    Set => {
      if emitted.is_empty() {
        "new Set()".to_owned()
      } else {
        format!("$setInclude(new Set(), {})", emitted.join(", "))
      }
    }
    NativeSetCount => check_unary(proc, &emitted, ctx, |s| format!("({s}).size")),
    NativeSetEmpty => check_unary(proc, &emitted, ctx, |s| format!("(({s}).size === 0)")),
    NativeSetIncludes => check_binary(proc, &emitted, ctx, |s, x| format!("$setHas({s}, {x})")),
    NativeInclude => {
      if emitted.len() < 2 {
        ctx.push_error(format!("proc `{proc}` expects at least 2 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$setInclude({})", emitted.join(", "))
    }
    NativeExclude => {
      if emitted.len() < 2 {
        ctx.push_error(format!("proc `{proc}` expects at least 2 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$setExclude({})", emitted.join(", "))
    }
    NativeUnion => check_binary(proc, &emitted, ctx, |a, b| format!("$setUnion({a}, {b})")),
    NativeDifference => check_binary(proc, &emitted, ctx, |a, b| format!("$setDiff({a}, {b})")),
    NativeSetIntersection => check_binary(proc, &emitted, ctx, |a, b| format!("$setInter({a}, {b})")),
    NativeSetToList => check_unary(proc, &emitted, ctx, |s| format!("Array.from({s})")),
    NativeSetDestruct => check_unary(proc, &emitted, ctx, |s| format!("$setDestruct({s})")),

    // Nominal struct/enum & anonymous tuple (`::`) procs
    NativeStructCount => check_unary(proc, &emitted, ctx, |s| format!("(Object.keys({s}).length - 1)")),
    NativeStructContains => check_binary(proc, &emitted, ctx, |s, k| format!("$structContains({s}, {k})")),
    NativeStructToMap => check_unary(proc, &emitted, ctx, |s| format!("$structToMap({s})")),
    NativeStructDefinition => check_unary(proc, &emitted, ctx, |s| format!("$structDefinition({s})")),
    NativeStructFieldTag => check_binary(proc, &emitted, ctx, |s, idx| format!("$structFieldTag({s}, {idx})")),
    NativeStructGetName => check_unary(proc, &emitted, ctx, |s| format!("$structGetName({s})")),
    NativeStructMatches => check_binary(proc, &emitted, ctx, |a, b| format!("$structMatches({a}, {b})")),
    NativeEnum => {
      if emitted.is_empty() {
        ctx.push_error(format!("proc `{proc}` expects at least 1 argument, got 0"));
        return "undefined".to_owned();
      }
      format!("$anonEnum({})", emitted.join(", "))
    }
    NativeEnumCount => check_unary(proc, &emitted, ctx, |e| format!("(({e}).fields.length + 1)")),
    NativeEnumNth => check_binary(proc, &emitted, ctx, |e, idx| format!("$tupleNth({e}, {idx})")),
    NativeEnumAssoc => check_ternary(proc, &emitted, ctx, |e, idx, val| format!("$enumAssoc({e}, {idx}, {val})")),

    // Buffers
    NativeBuffer => {
      if emitted.is_empty() {
        "new Uint8Array(0)".to_owned()
      } else {
        format!("$buffer({})", emitted.join(", "))
      }
    }
    NativeBufferCount => check_unary(proc, &emitted, ctx, |b| format!("({b}).length")),
    NativeBufferFromUtf8 => check_unary(proc, &emitted, ctx, |s| format!("$utf8Encode({s})")),
    NativeBufferToUtf8 => match emitted.as_slice() {
      [b] => format!("$bufferToUtf8({b})"),
      [result_def, b] => format!("({result_def}, $bufferToUtf8({b}))"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },

    // Refs & Watches
    Ref => check_unary(proc, &emitted, ctx, |v| format!("new $Ref({v})")),
    AtomDeref => check_unary(proc, &emitted, ctx, |r| format!("$deref({r})")),
    AddWatch => check_ternary(proc, &emitted, ctx, |r, k, f| format!("$addWatch({r}, {k}, {f})")),
    RemoveWatch => check_binary(proc, &emitted, ctx, |r, k| format!("$removeWatch({r}, {k})")),

    // Type predicates
    NilQuestion => check_unary(proc, &emitted, ctx, |v| format!("({v} === null)")),
    BoolQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"boolean\")")),
    NumberQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"number\")")),
    StringQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"string\")")),
    TagQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"symbol\")")),
    ListQuestion | NativeListQ => check_unary(proc, &emitted, ctx, |v| format!("Array.isArray({v})")),
    MapQuestion => check_unary(proc, &emitted, ctx, |v| format!("(({v}) instanceof Map)")),
    SetQuestion => check_unary(proc, &emitted, ctx, |v| format!("(({v}) instanceof Set)")),
    FnQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"function\")")),
    StructQuestion => check_unary(proc, &emitted, ctx, |v| format!("$isStruct({v})")),
    EnumQuestion => check_unary(proc, &emitted, ctx, |v| format!("$isEnum({v})")),

    // Control & metadata
    Raise | Unreachable | NativeUnreachable | Todo => {
      let msg = emitted.first().cloned().unwrap_or_else(|| js_string(&format!("trap: {proc}")));
      format!("$raise({msg})")
    }
    NativeHash => check_unary(proc, &emitted, ctx, |v| format!("$hash({v})")),
    TypeOf => check_unary(proc, &emitted, ctx, |v| format!("$typeOf({v})")),
    TurnTag => check_unary(proc, &emitted, ctx, |v| format!("Symbol.for(\":\" + $turnStr({v}))")),
    NativeGetCalcitBackend | NativeGetCalcitRunningMode => "\"js\"".to_owned(),

    other => {
      ctx.push_error(format!("unsupported proc `{other}` in typed-ir JS codegen"));
      "undefined".to_owned()
    }
  }
}

fn check_unary(proc: CalcitProc, emitted: &[String], ctx: &mut EmitContext<'_>, f: impl FnOnce(&str) -> String) -> String {
  if emitted.len() != 1 {
    ctx.push_error(format!("proc `{proc}` expects 1 argument, got {}", emitted.len()));
    return "undefined".to_owned();
  }
  f(&emitted[0])
}

fn check_binary(proc: CalcitProc, emitted: &[String], ctx: &mut EmitContext<'_>, f: impl FnOnce(&str, &str) -> String) -> String {
  if emitted.len() != 2 {
    ctx.push_error(format!("proc `{proc}` expects 2 arguments, got {}", emitted.len()));
    return "undefined".to_owned();
  }
  f(&emitted[0], &emitted[1])
}

fn check_ternary(
  proc: CalcitProc,
  emitted: &[String],
  ctx: &mut EmitContext<'_>,
  f: impl FnOnce(&str, &str, &str) -> String,
) -> String {
  if emitted.len() != 3 {
    ctx.push_error(format!("proc `{proc}` expects 3 arguments, got {}", emitted.len()));
    return "undefined".to_owned();
  }
  f(&emitted[0], &emitted[1], &emitted[2])
}

fn is_primitive_js_key_type(ty: &calcit_core::calcit::CalcitTypeAnnotation) -> bool {
  use calcit_core::calcit::CalcitTypeAnnotation as T;
  matches!(
    T::expand_schema_alias(&Arc::new(ty.clone())).as_ref(),
    T::Unit | T::Nil | T::Bool | T::Number | T::Numeric(_) | T::String | T::Tag | T::Never
  )
}

fn struct_id(s: &CalcitStructDef, fallback_ns: Option<&str>, fallback_name: Option<&str>) -> String {
  if let Some(def_ref) = s.definition_ref.as_deref() {
    def_ref.to_owned()
  } else if let (Some(ns), Some(name)) = (fallback_ns, fallback_name) {
    format!("{ns}/{name}")
  } else {
    s.name.ref_str().to_owned()
  }
}

fn enum_id(e: &CalcitEnumDef, fallback_ns: Option<&str>, fallback_name: Option<&str>) -> String {
  if let Some(def_ref) = e.definition_ref() {
    if def_ref.as_ref() == "calcit.core/AnonymousEnum" {
      return "AnonymousEnum".to_owned();
    }
    def_ref.to_string()
  } else if let (Some(ns), Some(name)) = (fallback_ns, fallback_name) {
    format!("{ns}/{name}")
  } else {
    e.name().ref_str().to_owned()
  }
}

fn trait_id(t: &CalcitTrait, fallback_ns: &str, fallback_name: &str) -> String {
  if let Some(def_ref) = t.definition_ref.as_deref() {
    def_ref.to_owned()
  } else if !fallback_ns.is_empty() {
    format!("{fallback_ns}/{fallback_name}")
  } else {
    t.name.ref_str().to_owned()
  }
}

fn mangle_local(param: &TypedParam) -> String {
  mangle_ident(&param.sym)
}

fn mangle_qualified_ident(ns: &str, def: &str) -> String {
  format!("{}__{}", mangle_ident(ns), mangle_ident(def))
}

/// Deterministically map a Calcit namespace to an ES Module file stem (without `.mjs`).
pub fn mangle_file_stem(ns: &str) -> String {
  ns.chars()
    .map(|c| {
      if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
        c
      } else {
        '_'
      }
    })
    .collect()
}

/// Deterministically mangle a Calcit identifier into a valid, readable JS identifier.
pub fn mangle_ident(raw: &str) -> String {
  if raw.is_empty() {
    return "_".to_owned();
  }
  let mut out = String::with_capacity(raw.len() + 4);
  for (idx, ch) in raw.chars().enumerate() {
    match ch {
      'a'..='z' | 'A'..='Z' | '_' => out.push(ch),
      '0'..='9' => {
        if idx == 0 {
          out.push('_');
        }
        out.push(ch);
      }
      '-' => out.push('_'),
      '!' => out.push_str("$bang"),
      '?' => out.push_str("$q"),
      '*' => out.push_str("$star"),
      '+' => out.push_str("$plus"),
      '/' => out.push_str("$slash"),
      ':' => out.push_str("$colon"),
      '.' => out.push_str("$dot"),
      '=' => out.push_str("$eq"),
      '<' => out.push_str("$lt"),
      '>' => out.push_str("$gt"),
      '&' => out.push_str("$amp"),
      '%' => out.push_str("$pct"),
      '$' => out.push_str("$dlr"),
      other => {
        let _ = write!(out, "$u{:x}", other as u32);
      }
    }
  }
  if is_js_reserved(&out) || out.starts_with("$") {
    format!("_{out}")
  } else {
    out
  }
}

fn is_valid_js_prop_ident(name: &str) -> bool {
  let mut chars = name.chars();
  let Some(first) = chars.next() else {
    return false;
  };
  if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
    return false;
  }
  chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$') && !is_js_reserved(name)
}

fn js_prop_key(name: &str) -> String {
  if is_valid_js_prop_ident(name) {
    name.to_owned()
  } else {
    js_string(name)
  }
}

fn format_prop_access(target_js: &str, field: &str) -> String {
  if is_valid_js_prop_ident(field) {
    format!("({target_js}).{field}")
  } else {
    format!("({target_js})[{}]", js_string(field))
  }
}

fn js_string(s: &str) -> String {
  serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned())
}

fn is_js_reserved(ident: &str) -> bool {
  matches!(
    ident,
    "break"
      | "case"
      | "catch"
      | "class"
      | "const"
      | "continue"
      | "debugger"
      | "default"
      | "delete"
      | "do"
      | "else"
      | "enum"
      | "export"
      | "extends"
      | "false"
      | "finally"
      | "for"
      | "function"
      | "if"
      | "implements"
      | "import"
      | "in"
      | "instanceof"
      | "interface"
      | "let"
      | "new"
      | "null"
      | "package"
      | "private"
      | "protected"
      | "public"
      | "return"
      | "static"
      | "super"
      | "switch"
      | "this"
      | "throw"
      | "true"
      | "try"
      | "typeof"
      | "undefined"
      | "var"
      | "void"
      | "while"
      | "with"
      | "yield"
      | "await"
      | "async"
      | "arguments"
      | "eval"
  )
}

/// Minimal pure-JS runtime preamble for static-core Typed IR output.
const RUNTIME_PREAMBLE: &str = r#"// Calcit Typed Core IR — minimal static-core JS runtime preamble
const $none = Object.freeze({ __enum: "calcit.core/Option", tag: "none", fields: [] });
const $some = (v) => Object.freeze({ __enum: "calcit.core/Option", tag: "some", fields: [v] });
const $ok = (v) => Object.freeze({ __enum: "calcit.core/Result", tag: "ok", fields: [v] });
const $err = (e) => Object.freeze({ __enum: "calcit.core/Result", tag: "err", fields: [e] });
const $implsByType = (globalThis[Symbol.for("calcit.typed_ir.impls")] ??= new Map());

function $registerImpl(typeName, traitName, methods) {
  let table = $implsByType.get(typeName);
  if (!table) {
    table = new Map();
    $implsByType.set(typeName, table);
  }
  table.set(traitName, methods);
}

function $typeNameOf(value) {
  if (value !== null && typeof value === "object") {
    if ("__struct" in value) return value.__struct;
    if ("__enum" in value) return value.__enum;
  }
  return null;
}

function $lookupImpl(value, traitName) {
  const typeName = $typeNameOf(value);
  if (!typeName) throw new Error(`No nominal type for trait lookup: ${traitName}`);
  const table = $implsByType.get(typeName);
  const vtable = table && table.get(traitName);
  if (!vtable) throw new Error(`Missing impl of trait ${traitName} for ${typeName}`);
  return vtable;
}

function $dynBox(value, traitName) {
  if (value && value.__kind === "dyn" && value.trait === traitName) return value;
  const vtable = $lookupImpl(value, traitName);
  return Object.freeze({ __kind: "dyn", value, trait: traitName, vtable });
}

function $traitCall(traitName, method, receiver, ...args) {
  if (receiver && receiver.__kind === "dyn") {
    const fn = receiver.vtable[method];
    if (typeof fn !== "function") throw new Error(`Missing method ${method} on dyn ${traitName}`);
    return fn(receiver.value, ...args);
  }
  const typeName = $typeNameOf(receiver);
  if (!typeName) {
    if (method === "eq?") return $eq(receiver, args[0]);
    if (method === "compare") return $compare(receiver, args[0]);
    if (method === "len" || method === "count") return $count(receiver);
    if (method === "to-string") return $turnStr(receiver);
    return $callMethod(receiver, method, ...args);
  }
  const table = $implsByType.get(typeName);
  const vtable = table && table.get(traitName);
  if (vtable) {
    const fn = vtable[method];
    if (typeof fn !== "function") throw new Error(`Missing method ${method} on trait ${traitName}`);
    return fn(receiver, ...args);
  }
  if (traitName.startsWith("calcit.core/")) {
    return $callMethod(receiver, method, ...args);
  }
  throw new Error(`Missing impl of trait ${traitName} for ${typeName}`);
}

function $callMethod(receiver, method, ...args) {
  if (receiver && receiver.__kind === "dyn") {
    const fn = receiver.vtable[method];
    if (typeof fn !== "function") throw new Error(`Missing method ${method} on dyn ${receiver.trait}`);
    return fn(receiver.value, ...args);
  }
  const typeName = $typeNameOf(receiver);
  if (typeName) {
    const table = $implsByType.get(typeName);
    if (table) {
      for (const vtable of table.values()) {
        if (typeof vtable[method] === "function") {
          return vtable[method](receiver, ...args);
        }
      }
    }
  }
  if ($isRef(receiver)) {
    switch (method) {
      case "deref": return receiver.value;
      case "add-watch":
      case "add-watch!": return $addWatch(receiver, args[0], args[1]);
      case "remove-watch":
      case "remove-watch!": return $removeWatch(receiver, args[0]);
    }
  }
  if (receiver && receiver.__enum === "calcit.core/Option") {
    switch (method) {
      case "some?": return receiver.tag === "some";
      case "none?": return receiver.tag === "none";
      case "unwrap": return $optionUnwrap(receiver);
      case "unwrap-or": return $optionUnwrapOr(receiver, args[0]);
      case "unwrap-or-else": return $optionUnwrapOrElse(receiver, args[0]);
      case "or": return receiver.tag === "some" ? receiver : args[0];
      case "or-else": return receiver.tag === "some" ? receiver : args[0]();
      case "filter": return $optionFilter(receiver, args[0]);
      case "ok-or": return $optionOkOr(receiver, args[0]);
      case "ok-or-else": return $optionOkOrElse(receiver, args[0]);
      case "fold": return $optionFold(receiver, args[0], args[1]);
      case "map": return $optionMap(receiver, args[0]);
      case "and-then": return $optionAndThen(receiver, args[0]);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver && receiver.__enum === "calcit.core/Result") {
    switch (method) {
      case "ok?": return receiver.tag === "ok";
      case "err?": return receiver.tag === "err";
      case "unwrap": return $resultUnwrap(receiver);
      case "unwrap-err": return $resultUnwrapErr(receiver);
      case "unwrap-or": return $resultUnwrapOr(receiver, args[0]);
      case "unwrap-or-else": return $resultUnwrapOrElse(receiver, args[0]);
      case "ok": return receiver.tag === "ok" ? $some(receiver.fields[0]) : $none;
      case "err": return receiver.tag === "err" ? $some(receiver.fields[0]) : $none;
      case "map": return $resultMap(receiver, args[0]);
      case "map-err": return $resultMapErr(receiver, args[0]);
      case "and-then": return $resultAndThen(receiver, args[0]);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver instanceof Uint8Array) {
    switch (method) {
      case "len":
      case "count": return receiver.length;
      case "empty?": return receiver.length === 0;
      case "empty": return new Uint8Array(0);
      case "to-utf8": return $bufferToUtf8(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (Array.isArray(receiver)) {
    switch (method) {
      case "len":
      case "count": return receiver.length;
      case "empty?": return receiver.length === 0;
      case "empty": return [];
      case "max": return $collMax(receiver);
      case "min": return $collMin(receiver);
      case "first": return $listFirst(receiver);
      case "last": return $listLast(receiver);
      case "rest": return receiver.slice(1);
      case "butlast": return receiver.slice(0, -1);
      case "nth":
      case "get": return $nth(receiver, args[0]);
      case "slice": return $slice(receiver, args[0], args.length > 1 ? args[1] : $none);
      case "take": return $listTake(receiver, args[0]);
      case "take-last": return $listTakeLast(receiver, args[0]);
      case "drop": return $listDrop(receiver, args[0]);
      case "append": return [...receiver, args[0]];
      case "prepend": return [args[0], ...receiver];
      case "concat": return [].concat(receiver, ...args);
      case "reverse": return $listReverse(receiver);
      case "intersperse":
      case "interpose": return $intersperse(receiver, args[0]);
      case "join-string":
      case "join-str": return $joinString(receiver, args[0]);
      case "apply": return $listApply(receiver, args[0]);
      case "assoc": return $listAssoc(receiver, args[0], args[1]);
      case "assoc-before": return $listAssocBefore(receiver, args[0], args[1]);
      case "assoc-after": return $listAssocAfter(receiver, args[0], args[1]);
      case "dissoc": return $listDissoc(receiver, args[0]);
      case "contains?":
      case "contains-index?": return $listContains(receiver, args[0]);
      case "includes?": return $listIncludes(receiver, args[0]);
      case "map": return $listMap(receiver, args[0]);
      case "map-indexed": return $listMapIndexed(receiver, args[0]);
      case "flat-map":
      case "mapcat": return $flatMap(receiver, args[0]);
      case "filter": return $listFilter(receiver, args[0]);
      case "filter-not": return $filterNot(receiver, args[0]);
      case "filter-map": return $filterMap(receiver, args[0]);
      case "fold":
      case "foldl":
      case "reduce": return $listFoldl(receiver, args[0], args[1]);
      case "each": return $each(receiver, args[0]);
      case "find": return $listFind(receiver, args[0]);
      case "find-index": return $listFindIndex(receiver, args[0]);
      case "index-of": return $listIndexOf(receiver, args[0]);
      case "group-by": return $groupBy(receiver, args[0]);
      case "pairs-map": return $pairsMap(receiver);
      case "to-list": return receiver;
      case "to-set": return $listToSet(receiver);
      case "distinct": return $listDistinct(receiver);
      case "sort": return $listSort(receiver, args.length > 0 ? args[0] : $compare);
      case "any?": return $any(receiver, args[0]);
      case "every?": return $every(receiver, args[0]);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver instanceof Set) {
    switch (method) {
      case "len":
      case "count": return receiver.size;
      case "empty?": return receiver.size === 0;
      case "empty": return new Set();
      case "max": return $collMax(receiver);
      case "min": return $collMin(receiver);
      case "contains?":
      case "includes?": return $setHas(receiver, args[0]);
      case "include": return $setInclude(receiver, ...args);
      case "exclude": return $setExclude(receiver, ...args);
      case "union": return $setUnion(receiver, ...args);
      case "difference": return $setDiff(receiver, ...args);
      case "intersection": return $setInter(receiver, ...args);
      case "to-list": return Array.from(receiver);
      case "to-set": return receiver;
      case "map": return $setMap(receiver, args[0]);
      case "filter": return $setFilter(receiver, args[0]);
      case "destruct": return $setDestruct(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver instanceof Map) {
    switch (method) {
      case "len":
      case "count": return receiver.size;
      case "empty?": return receiver.size === 0;
      case "empty": return new Map();
      case "get": return $mapGet(receiver, args[0]);
      case "contains?":
      case "contains-key?": return $mapHas(receiver, args[0]);
      case "includes?":
      case "contains-value?": return $mapIncludes(receiver, args[0]);
      case "assoc": return $mapAssoc(receiver, ...args);
      case "dissoc": return $mapDissoc(receiver, ...args);
      case "merge": return $mapMerge(receiver, ...args);
      case "keys": return new Set(receiver.keys());
      case "vals":
      case "values": return Array.from(receiver.values());
      case "distinct-values": return $mapDistinctValues(receiver);
      case "to-list": return Array.from(receiver.entries());
      case "to-pairs": return $toPairs(receiver);
      case "to-map": return receiver;
      case "map": return $mapMap(receiver, args[0]);
      case "map-list": return $mapMapList(receiver, args[0]);
      case "map-list-kv": return $mapMapListKv(receiver, args[0]);
      case "filter": return $mapFilter(receiver, args[0]);
      case "filter-map-kv": return $filterMapKv(receiver, args[0]);
      case "foldl-kv": return $mapFoldKv(receiver, args[0], args[1]);
      case "destruct": return $mapDestruct(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
    if (args.length === 0) {
      const key = Symbol.for(":" + method);
      return receiver.has(key) ? $some(receiver.get(key)) : $none;
    }
  }
  if (typeof receiver === "string") {
    switch (method) {
      case "len":
      case "count": return Array.from(receiver).length;
      case "utf8-byte-count": return $utf8ByteCount(receiver);
      case "empty?": return receiver.length === 0;
      case "blank?": return receiver.trim().length === 0;
      case "trim": return args.length === 0 ? receiver.trim() : $strTrim(receiver, args[0]);
      case "split": return $strSplit(receiver, args[0]);
      case "split-lines": return $splitLines(receiver);
      case "starts-with?": return $startsWith(receiver, args[0]);
      case "ends-with?": return $endsWith(receiver, args[0]);
      case "strip-prefix": return $stripPrefix(receiver, args[0]);
      case "strip-suffix": return $stripSuffix(receiver, args[0]);
      case "includes?": return receiver.includes(args[0]);
      case "contains?":
      case "contains-index?": return $strContains(receiver, args[0]);
      case "replace": return $strReplace(receiver, args[0], args[1]);
      case "slice": return $slice(receiver, args[0], args.length > 1 ? args[1] : $none);
      case "first": return $strFirst(receiver);
      case "last": return $strLast(receiver);
      case "rest": return Array.from(receiver).slice(1).join("");
      case "nth":
      case "get": return $strNth(receiver, args[0]);
      case "find-index": return $strFindIndexOpt(receiver, args[0]);
      case "parse-float": return $parseFloatResult(receiver);
      case "to-utf8-bytes": return $utf8Encode(receiver);
      case "escape": return JSON.stringify(receiver);
      case "pad-left": return $strPadLeft(receiver, args[0], args[1]);
      case "pad-right": return $strPadRight(receiver, args[0], args[1]);
      case "get-char-code": return $getCharCode(receiver);
      case "to-string": return receiver;
      case "eq?": return receiver === args[0];
    }
  }
  if (typeof receiver === "number") {
    switch (method) {
      case "fract": return $fract(receiver);
      case "rem": return receiver % args[0];
      case "round": return Math.round(receiver);
      case "floor": return Math.floor(receiver);
      case "ceil": return Math.ceil(receiver);
      case "sqrt": return Math.sqrt(receiver);
      case "sin": return Math.sin(receiver);
      case "cos": return Math.cos(receiver);
      case "pow": return Math.pow(receiver, args[0]);
      case "integer?": return Number.isInteger(receiver);
      case "format": return receiver.toFixed(args[0]);
      case "display-by": return $displayNumberBy(receiver, args[0]);
      case "fits?": return $numberFits(receiver, args[0]);
      case "to-string": return $formatNumber(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (typeof receiver === "boolean" || typeof receiver === "symbol") {
    if (method === "to-string") return $turnStr(receiver);
    if (method === "eq?") return receiver === args[0];
  }
  if ($isStruct(receiver) || $isEnum(receiver)) {
    if (method === "eq?") return $eq(receiver, args[0]);
    if (method === "len" || method === "count") return $count(receiver);
    if ($isStruct(receiver)) {
      if (method === "contains?") return $structContains(receiver, args[0]);
      if (method === "contains-field?") return $structContainsField(receiver, args[0]);
      if (method === "to-map") return $structToMap(receiver);
      if (method === "to-pairs") return $toPairs(receiver);
    }
    if ($isEnum(receiver)) {
      if (method === "contains?") return $enumContains(receiver, args[0]);
      if (method === "contains-index?") return $containsIndex(receiver, args[0]);
      if (method === "nth" || method === "get") return $nth(receiver, args[0]);
      if (method === "assoc") return $enumAssoc(receiver, args[0], args[1]);
      if (method === "update") return $update(receiver, args[0], args[1]);
    }
  }
  throw new Error(`Unsupported method .${method} on value`);
}

function $anyBox(value, typeKey, typeHash) {
  return Object.freeze({ __kind: "any", value, typeKey, typeHash });
}

function $anyDowncast(boxed, typeKey, typeHash) {
  if (boxed && boxed.__kind === "any" && boxed.typeHash === typeHash && boxed.typeKey === typeKey) {
    return $some(boxed.value);
  }
  return $none;
}

class $Ref {
  constructor(value, path = "") {
    this.__kind = "ref";
    this.path = path;
    this.value = value;
    this.watches = new Map();
  }
}

function $isRef(v) {
  return v instanceof $Ref || (v !== null && typeof v === "object" && v.__kind === "ref");
}

function $defref(path, initFactory) {
  const reg = (globalThis[Symbol.for("calcit.typed_ir.refs")] ??= new Map());
  if (reg.has(path)) return reg.get(path);
  const cell = new $Ref(initFactory(), path);
  reg.set(path, cell);
  return cell;
}

function $deref(target) {
  if (!$isRef(target)) throw new TypeError("deref expected a Ref");
  return target.value;
}

function $resetRef(target, value) {
  if (!$isRef(target)) throw new TypeError("reset! expected a Ref");
  const prev = target.value;
  target.value = value;
  if (target.watches && target.watches.size > 0) {
    for (const watchFn of Array.from(target.watches.values())) {
      watchFn(value, prev);
    }
  }
  return value;
}

function $swapRef(target, fn, ...args) {
  if (!$isRef(target)) throw new TypeError("swap! expected a Ref");
  if (typeof fn !== "function") throw new TypeError("swap! expected an updater function");
  return $resetRef(target, fn(target.value, ...args));
}

function $watchKeyLabel(key) {
  if (typeof key === "symbol") {
    return (Symbol.keyFor(key) ?? String(key)).replace(/^:/, "");
  }
  return String(key);
}

function $addWatch(target, key, fn) {
  if (!$isRef(target)) throw new TypeError("add-watch! expected a Ref");
  if (typeof key !== "symbol") throw new TypeError("add-watch! expected a Tag key");
  if (typeof fn !== "function") throw new TypeError("add-watch! expected a watcher function");
  const watches = (target.watches ??= new Map());
  if (watches.has(key)) {
    throw new Error(`add-watch! failed: listener with key \`${$watchKeyLabel(key)}\` already existed`);
  }
  watches.set(key, fn);
  return undefined;
}

function $removeWatch(target, key) {
  if (!$isRef(target)) throw new TypeError("remove-watch! expected a Ref");
  if (typeof key !== "symbol") throw new TypeError("remove-watch! expected a Tag key");
  const watches = target.watches;
  if (!watches || !watches.has(key)) {
    throw new Error(`remove-watch! failed: listener with key \`${$watchKeyLabel(key)}\` not found`);
  }
  watches.delete(key);
  return undefined;
}

function $raise(msg) {
  throw new Error($toStr(msg));
}

function $formatNumber(n) {
  if (Object.is(n, -0)) return "-0";
  if (n === Infinity) return "inf";
  if (n === -Infinity) return "-inf";
  return String(n);
}

function $toStr(v) {
  if (v === null) return "nil";
  if (v === undefined) return "&unit";
  if (typeof v === "number") return $formatNumber(v);
  if (typeof v === "symbol") return Symbol.keyFor(v) ?? v.toString();
  if (typeof v === "function") return v.name ? `(&fn ${v.name})` : "(&fn)";
  if (v instanceof Uint8Array) {
    if (v.length === 0) return "(&buffer)";
    return "(&buffer " + Array.from(v, (b) => b.toString(16).padStart(2, "0")).join(" ") + ")";
  }
  return String(v);
}

function $turnStr(v) {
  if (v === null) throw new TypeError("&turn-string does not accept nil");
  if (typeof v === "symbol") {
    const key = Symbol.keyFor(v);
    return key !== undefined ? key.replace(/^:/, "") : v.toString();
  }
  return $toStr(v);
}

function $eq(a, b) {
  if (a === b || (Number.isNaN(a) && Number.isNaN(b))) return true;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a) && Array.isArray(b)) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (!$eq(a[i], b[i])) return false;
    return true;
  }
  if (a instanceof Set && b instanceof Set) {
    if (a.size !== b.size) return false;
    for (const item of a) if (!$setHas(b, item)) return false;
    return true;
  }
  if (a instanceof Map && b instanceof Map) {
    if (a.size !== b.size) return false;
    for (const [k, v] of a) {
      const hit = $mapFindKey(b, k);
      if (!hit.found || !$eq(v, b.get(hit.key))) return false;
    }
    return true;
  }
  if (a instanceof Uint8Array && b instanceof Uint8Array) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
  }
  if ("__enum" in a && "__enum" in b) {
    if (a.__enum !== b.__enum) return false;
    const sameTag = ("tagVal" in a || "tagVal" in b)
      ? $eq(a.tagVal !== undefined ? a.tagVal : Symbol.for(":" + a.tag), b.tagVal !== undefined ? b.tagVal : Symbol.for(":" + b.tag))
      : a.tag === b.tag;
    return sameTag && $eq(a.fields, b.fields);
  }
  if ("__struct" in a && "__struct" in b) {
    if (a.__struct !== b.__struct) return false;
    const keysA = Object.keys(a);
    const keysB = Object.keys(b);
    if (keysA.length !== keysB.length) return false;
    for (const k of keysA) if (!$eq(a[k], b[k])) return false;
    return true;
  }
  if ("__kind" in a && "__kind" in b && (a.__kind === "struct-def" || a.__kind === "enum-def" || a.__kind === "trait-def")) {
    return a.__kind === b.__kind && a.name === b.name;
  }
  return false;
}

function $compare(a, b) {
  if (a === b) return 0;
  return a < b ? -1 : 1;
}

function $fract(n) {
  return n - Math.trunc(n);
}

function $strContains(s, idx) {
  return idx >= 0 && idx < Array.from(s).length;
}

function $listContains(xs, idx) {
  return idx >= 0 && idx < xs.length;
}

function $isStruct(v) {
  return v !== null && typeof v === "object" && "__struct" in v;
}

function $isEnum(v) {
  return v !== null && typeof v === "object" && "__enum" in v;
}

function $strFirst(s) {
  const chars = Array.from(s);
  return chars.length === 0 ? $none : $some(chars[0]);
}

function $strNth(s, idx) {
  if (!Number.isInteger(idx) || idx < 0) return $none;
  const chars = Array.from(s);
  return idx < chars.length ? $some(chars[idx]) : $none;
}

function $listFirst(xs) {
  return xs.length === 0 ? $none : $some(xs[0]);
}

function $listLast(xs) {
  return xs.length === 0 ? $none : $some(xs[xs.length - 1]);
}

function $listAssoc(xs, idx, val) {
  const next = xs.slice();
  next[idx] = val;
  return next;
}

function $listDissoc(xs, idx) {
  return xs.slice(0, idx).concat(xs.slice(idx + 1));
}

function $range(a, b, step) {
  const start = b === undefined ? 0 : a;
  const end = b === undefined ? a : b;
  const s = step === undefined ? 1 : step;
  const out = [];
  if (s > 0) {
    for (let i = start; i < end; i += s) out.push(i);
  } else if (s < 0) {
    for (let i = start; i > end; i += s) out.push(i);
  }
  return out;
}

function $isPrimitiveKey(k) {
  return k === null || (typeof k !== "object" && typeof k !== "function");
}

function $structContains(s, k) {
  const key = typeof k === "symbol" ? (Symbol.keyFor(k) ?? "").replace(/^:/, "") : String(k);
  return key !== "__struct" && Object.prototype.hasOwnProperty.call(s, key);
}

function $mapFindKey(m, k) {
  if ($isPrimitiveKey(k)) {
    return m.has(k) ? { found: true, key: k } : { found: false, key: undefined };
  }
  for (const existing of m.keys()) {
    if ($eq(existing, k)) return { found: true, key: existing };
  }
  return { found: false, key: undefined };
}

function $mapHas(m, k) {
  return $mapFindKey(m, k).found;
}

function $mapGet(m, k) {
  const hit = $mapFindKey(m, k);
  return hit.found ? $some(m.get(hit.key)) : $none;
}

function $mapIncludes(m, v) {
  for (const val of m.values()) {
    if ($eq(val, v)) return true;
  }
  return false;
}

function $mapAssoc(m, ...kvs) {
  const next = new Map(m);
  for (let i = 0; i < kvs.length; i += 2) {
    const k = kvs[i];
    const v = kvs[i + 1];
    const hit = $mapFindKey(next, k);
    next.set(hit.found ? hit.key : k, v);
  }
  return next;
}

function $mapDissoc(m, ...keys) {
  const next = new Map(m);
  for (const k of keys) {
    const hit = $mapFindKey(next, k);
    if (hit.found) next.delete(hit.key);
  }
  return next;
}

function $mapMerge(base, ...others) {
  if ($isStruct(base)) {
    const patch = {};
    for (const m of others) {
      for (const [k, v] of m) {
        const field = typeof k === "symbol" ? (Symbol.keyFor(k) ?? "").replace(/^:/, "") : String(k);
        if (!Object.prototype.hasOwnProperty.call(base, field) || field === "__struct") {
          throw new Error(`&map:merge invalid field \`${field}\` for struct ${base.__struct}`);
        }
        patch[field] = v;
      }
    }
    return Object.freeze({ ...base, ...patch });
  }
  const next = new Map(base);
  for (const m of others) {
    for (const [k, v] of m) {
      const hit = $mapFindKey(next, k);
      next.set(hit.found ? hit.key : k, v);
    }
  }
  return next;
}

function $setHas(s, x) {
  if ($isPrimitiveKey(x)) return s.has(x);
  for (const item of s) {
    if ($eq(item, x)) return true;
  }
  return false;
}

function $setInclude(s, ...xs) {
  const next = new Set(s);
  for (const x of xs) {
    if (!$setHas(next, x)) next.add(x);
  }
  return next;
}

function $setExclude(s, ...xs) {
  const next = new Set(s);
  for (const x of xs) {
    if ($isPrimitiveKey(x)) {
      next.delete(x);
    } else {
      for (const item of next) {
        if ($eq(item, x)) {
          next.delete(item);
          break;
        }
      }
    }
  }
  return next;
}

function $setUnion(base, ...others) {
  const next = new Set(base);
  for (const b of others) {
    for (const x of b) {
      if (!$setHas(next, x)) next.add(x);
    }
  }
  return next;
}

function $setDiff(base, ...others) {
  let current = new Set(base);
  for (const b of others) {
    const next = new Set();
    for (const x of current) if (!$setHas(b, x)) next.add(x);
    current = next;
  }
  return current;
}

function $setInter(base, ...others) {
  let current = new Set(base);
  for (const b of others) {
    const next = new Set();
    for (const x of current) if ($setHas(b, x)) next.add(x);
    current = next;
  }
  return current;
}

let $textEncoder = null;
let $fatalUtf8Decoder = null;

function $utf8Encode(s) {
  if (typeof s !== "string") throw new TypeError(`&buffer:from-utf8 expected a String, got ${$toStr(s)}`);
  if (!$textEncoder) $textEncoder = new TextEncoder();
  return $textEncoder.encode(s);
}

function $utf8ByteCount(s) {
  return $utf8Encode(s).length;
}

function $buffer(...xs) {
  const out = new Uint8Array(xs.length);
  for (let i = 0; i < xs.length; i++) {
    const x = xs[i];
    if (typeof x === "number") {
      out[i] = Math.min(255, Math.max(0, Math.round(x)));
    } else if (typeof x === "string") {
      if (x.length !== 2 || !/^[0-9a-fA-F]{2}$/.test(x)) {
        throw new Error(`&buffer expected a length 2 hex string, but received: ${x}`);
      }
      out[i] = Number.parseInt(x, 16);
    } else {
      throw new Error(`&buffer expected a number or hex string, but received: ${$toStr(x)}`);
    }
  }
  return out;
}

function $bufferToUtf8(bytes) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError(`&buffer:to-utf8 expected a Buffer, got ${$toStr(bytes)}`);
  }
  try {
    if (!$fatalUtf8Decoder) {
      $fatalUtf8Decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
    }
    return $ok($fatalUtf8Decoder.decode(bytes));
  } catch (cause) {
    const msg = cause instanceof Error ? cause.message : String(cause);
    return $err(`invalid UTF-8 bytes: ${msg}`);
  }
}

function $printable(v) {
  if (typeof v === "string") return v;
  return $toStr(v);
}

function $eqAll(...xs) {
  for (let i = 1; i < xs.length; i++) {
    if (!$eq(xs[0], xs[i])) return false;
  }
  return true;
}

function $strSpaced(...xs) {
  const parts = [];
  for (const x of xs) {
    const s = $toStr(x);
    if (s.length > 0) parts.push(s);
  }
  return parts.join(" ");
}

function $strTrim(s, ch) {
  if (typeof ch !== "string" || Array.from(ch).length !== 1) {
    throw new Error(`trim expected a single-character string, got ${$toStr(ch)}`);
  }
  const chars = Array.from(s);
  let start = 0;
  let end = chars.length;
  while (start < end && chars[start] === ch) start++;
  while (end > start && chars[end - 1] === ch) end--;
  return chars.slice(start, end).join("");
}

function $strPadLeft(s, targetLen, pattern) {
  const chars = Array.from(s);
  const pat = Array.from(pattern);
  if (pat.length === 0 || chars.length >= targetLen) return s;
  const needed = targetLen - chars.length;
  let pad = "";
  for (let i = 0; i < needed; i++) pad += pat[i % pat.length];
  return pad + s;
}

function $strPadRight(s, targetLen, pattern) {
  const chars = Array.from(s);
  const pat = Array.from(pattern);
  if (pat.length === 0 || chars.length >= targetLen) return s;
  const needed = targetLen - chars.length;
  let pad = "";
  for (let i = 0; i < needed; i++) pad += pat[i % pat.length];
  return s + pad;
}

function $getCharCode(c) {
  if (typeof c !== "string") throw new Error("get-char-code expected a string");
  const code = c.codePointAt(0);
  if (code === undefined || (code >= 0xd800 && code <= 0xdfff) || String.fromCodePoint(code) !== c) {
    throw new Error("Expected a single Unicode scalar character");
  }
  return code;
}

function $charFromCode(n) {
  if (!Number.isInteger(n) || n < 0 || n > 0x10ffff || (n >= 0xd800 && n <= 0xdfff)) {
    throw new Error("Expected a Unicode scalar value");
  }
  return String.fromCodePoint(n);
}

function $count(v) {
  if (Array.isArray(v) || v instanceof Uint8Array) return v.length;
  if (v instanceof Map || v instanceof Set) return v.size;
  if (typeof v === "string") return Array.from(v).length;
  if ($isStruct(v)) return Object.keys(v).length - 1;
  if ($isEnum(v)) return v.fields.length + 1;
  throw new Error(`count unsupported on value: ${$toStr(v)}`);
}

function $isEmpty(v) {
  if (Array.isArray(v) || v instanceof Uint8Array) return v.length === 0;
  if (v instanceof Map || v instanceof Set) return v.size === 0;
  if (typeof v === "string") return v.length === 0;
  throw new Error(`empty? unsupported on value: ${$toStr(v)}`);
}

function $first(v) {
  if (Array.isArray(v)) return $listFirst(v);
  if (typeof v === "string") return $strFirst(v);
  throw new Error(`first unsupported on value: ${$toStr(v)}`);
}

function $rest(v) {
  if (Array.isArray(v)) return v.slice(1);
  if (typeof v === "string") return Array.from(v).slice(1).join("");
  throw new Error(`rest unsupported on value: ${$toStr(v)}`);
}

function $strLast(s) {
  const chars = Array.from(s);
  return chars.length === 0 ? $none : $some(chars[chars.length - 1]);
}

function $anonEnum(tagVal, ...fields) {
  const tag = typeof tagVal === "symbol"
    ? (Symbol.keyFor(tagVal) ?? String(tagVal)).replace(/^:/, "")
    : $toStr(tagVal);
  return Object.freeze({ __enum: "AnonymousEnum", tag, tagVal, fields });
}

function $tupleNth(v, idx) {
  if (!Number.isInteger(idx) || idx < 0) {
    throw new RangeError(`tuple index must be a non-negative integer, got ${idx}`);
  }
  if (Array.isArray(v)) {
    if (idx >= v.length) throw new RangeError(`tuple index ${idx} out of range for length ${v.length}`);
    return v[idx];
  }
  if ($isEnum(v)) {
    if (idx === 0) return v.tagVal !== undefined ? v.tagVal : Symbol.for(":" + v.tag);
    if (idx - 1 < v.fields.length) return v.fields[idx - 1];
    throw new RangeError(`&enum:nth index out of range: ${idx}`);
  }
  throw new TypeError(`&tuple:nth expected a tuple or enum, got ${$toStr(v)}`);
}

function $enumAssoc(e, idx, val) {
  if (!$isEnum(e)) throw new TypeError(`&enum:assoc expected an enum, got ${$toStr(e)}`);
  if (!Number.isInteger(idx) || idx < 0) throw new RangeError(`&enum:assoc invalid index ${idx}`);
  if (idx === 0) {
    const tag = typeof val === "symbol" ? (Symbol.keyFor(val) ?? String(val)).replace(/^:/, "") : $toStr(val);
    return Object.freeze({ __enum: e.__enum, tag, tagVal: val, fields: e.fields.slice() });
  }
  if (idx - 1 >= e.fields.length) throw new RangeError(`&enum:assoc index out of range: ${idx}`);
  const nextFields = e.fields.slice();
  nextFields[idx - 1] = val;
  return Object.freeze({
    __enum: e.__enum,
    tag: e.tag,
    ...(e.tagVal !== undefined ? { tagVal: e.tagVal } : {}),
    fields: nextFields,
  });
}

function $nth(v, idx) {
  if (!Number.isInteger(idx) || idx < 0) return $none;
  if (Array.isArray(v)) return idx < v.length ? $some(v[idx]) : $none;
  if (typeof v === "string") return $strNth(v, idx);
  if ($isEnum(v)) {
    if (idx === 0) return $some(v.tagVal !== undefined ? v.tagVal : Symbol.for(":" + v.tag));
    return idx - 1 < v.fields.length ? $some(v.fields[idx - 1]) : $none;
  }
  return $none;
}

function $get(coll, k) {
  if (coll instanceof Map) return $mapGet(coll, k);
  if (Array.isArray(coll)) return $nth(coll, k);
  if (typeof coll === "string") return $strNth(coll, k);
  return $none;
}

function $assoc(coll, ...args) {
  if (coll instanceof Map) return $mapAssoc(coll, ...args);
  if (Array.isArray(coll) && args.length === 2) return $listAssoc(coll, args[0], args[1]);
  if ($isEnum(coll) && args.length === 2) return $enumAssoc(coll, args[0], args[1]);
  throw new Error("assoc unsupported on receiver");
}

function $dissoc(coll, ...args) {
  if (coll instanceof Map) return $mapDissoc(coll, ...args);
  if (Array.isArray(coll) && args.length === 1) return $listDissoc(coll, args[0]);
  throw new Error("dissoc unsupported on receiver");
}

function $update(coll, k, f) {
  if (coll instanceof Map) {
    const hit = $mapFindKey(coll, k);
    if (!hit.found) return coll;
    const next = new Map(coll);
    next.set(hit.key, f(coll.get(hit.key)));
    return next;
  }
  if (Array.isArray(coll)) {
    if (!Number.isInteger(k) || k < 0 || k >= coll.length) return coll;
    return $listAssoc(coll, k, f(coll[k]));
  }
  if ($isEnum(coll)) {
    return $enumAssoc(coll, k, f($tupleNth(coll, k)));
  }
  throw new Error("update unsupported on receiver");
}

function $contains(coll, k) {
  if (coll instanceof Map) return $mapHas(coll, k);
  if (coll instanceof Set) return $setHas(coll, k);
  if (Array.isArray(coll)) return $listContains(coll, k);
  if (typeof coll === "string") return $strContains(coll, k);
  if ($isStruct(coll)) return $structContains(coll, k);
  if ($isEnum(coll)) return $enumContains(coll, k);
  return false;
}

function $includes(coll, v) {
  if (coll instanceof Set) return $setHas(coll, v);
  if (coll instanceof Map) return $mapIncludes(coll, v);
  if (Array.isArray(coll)) return coll.some(($el) => $eq($el, v));
  if (typeof coll === "string") return coll.includes(v);
  return false;
}

function $slice(xs, start, endOpt) {
  const hasEnd = endOpt && typeof endOpt === "object" && endOpt.tag === "some";
  const endIdx = hasEnd ? endOpt.fields[0] : (typeof endOpt === "number" ? endOpt : undefined);
  if (Array.isArray(xs)) {
    return endIdx === undefined ? xs.slice(start) : xs.slice(start, endIdx);
  }
  if (typeof xs === "string") {
    const chars = Array.from(xs);
    return (endIdx === undefined ? chars.slice(start) : chars.slice(start, endIdx)).join("");
  }
  throw new Error("slice unsupported on receiver");
}

function $listAssocBefore(xs, idx, val) {
  return [...xs.slice(0, idx), val, ...xs.slice(idx)];
}

function $listAssocAfter(xs, idx, val) {
  return [...xs.slice(0, idx + 1), val, ...xs.slice(idx + 1)];
}

function $listDistinct(xs) {
  const out = [];
  for (const item of xs) {
    if (!out.some(($el) => $eq($el, item))) out.push(item);
  }
  return out;
}

function $listSort(xs, cmp) {
  return [...xs].sort((a, b) => cmp(a, b));
}

function $listFoldlShortcut(xs, init, defaultVal, f) {
  let state = init;
  for (const item of xs) {
    const res = f(state, item);
    if (Array.isArray(res) && res.length >= 2) {
      if (res[0]) return res[1];
      state = res[1];
    } else if ($isEnum(res)) {
      if (res.tag === "true" || res.tag === true) return res.fields[0];
      state = res.fields[0];
    }
  }
  return defaultVal;
}

function $setMap(xs, f) {
  let out = new Set();
  for (const item of xs) {
    const mapped = f(item);
    if (!$setHas(out, mapped)) out.add(mapped);
  }
  return out;
}

function $setFilter(xs, f) {
  const out = new Set();
  for (const item of xs) {
    if (f(item)) out.add(item);
  }
  return out;
}

function $mapMap(m, f) {
  let out = new Map();
  for (const [k, v] of m) {
    const pair = f([k, v]);
    if (!Array.isArray(pair) || pair.length !== 2) {
      throw new Error("expected 2-element pair returned from map callback on Map");
    }
    const hit = $mapFindKey(out, pair[0]);
    out.set(hit.found ? hit.key : pair[0], pair[1]);
  }
  return out;
}

function $mapFilter(m, f) {
  const out = new Map();
  for (const [k, v] of m) {
    if (f([k, v])) out.set(k, v);
  }
  return out;
}

function $mapFoldKv(m, init, f) {
  let acc = init;
  for (const [k, v] of m) {
    acc = f(acc, k, v);
  }
  return acc;
}

function $mapDestruct(m) {
  const iter = m.entries().next();
  if (iter.done) return $none;
  const [k, v] = iter.value;
  const rest = new Map(m);
  rest.delete(k);
  return $some([k, v, rest]);
}

function $setDestruct(s) {
  const iter = s.values().next();
  if (iter.done) return $none;
  const elem = iter.value;
  const rest = new Set(s);
  rest.delete(elem);
  return $some([elem, rest]);
}

function $structToMap(s) {
  const out = new Map();
  for (const k of Object.keys(s)) {
    if (k !== "__struct") out.set(Symbol.for(":" + k), s[k]);
  }
  return out;
}

function $map(coll, f) {
  if (Array.isArray(coll)) return coll.map(($item) => f($item));
  if (coll instanceof Set) return $setMap(coll, f);
  if (coll instanceof Map) return $mapMap(coll, f);
  throw new Error("map unsupported on receiver");
}

function $filter(coll, f) {
  if (Array.isArray(coll)) return coll.filter(($item) => Boolean(f($item)));
  if (coll instanceof Set) return $setFilter(coll, f);
  if (coll instanceof Map) return $mapFilter(coll, f);
  throw new Error("filter unsupported on receiver");
}

function $zipWith(xs, ys, f) {
  const len = Math.min(xs.length, ys.length);
  const out = new Array(len);
  for (let i = 0; i < len; i++) out[i] = f(xs[i], ys[i]);
  return out;
}

function $any(xs, f) {
  for (const item of xs) if (f(item)) return true;
  return false;
}

function $every(xs, f) {
  for (const item of xs) if (!f(item)) return false;
  return true;
}

function $optionUnwrap(opt) {
  if (opt && opt.tag === "some") return opt.fields[0];
  throw new Error("option:unwrap called on Option :none");
}

function $optionUnwrapOr(opt, fallback) {
  return opt && opt.tag === "some" ? opt.fields[0] : fallback;
}

function $optionMap(opt, f) {
  return opt && opt.tag === "some" ? $some(f(opt.fields[0])) : $none;
}

function $optionAndThen(opt, f) {
  return opt && opt.tag === "some" ? f(opt.fields[0]) : $none;
}

function $resultUnwrap(res) {
  if (res && res.tag === "ok") return res.fields[0];
  throw new Error(`result:unwrap called on Result :err: ${$toStr(res?.fields?.[0])}`);
}

function $resultUnwrapOr(res, fallback) {
  return res && res.tag === "ok" ? res.fields[0] : fallback;
}

function $resultMap(res, f) {
  return res && res.tag === "ok" ? $ok(f(res.fields[0])) : res;
}

function $resultMapErr(res, f) {
  return res && res.tag === "err" ? $err(f(res.fields[0])) : res;
}

function $resultAndThen(res, f) {
  return res && res.tag === "ok" ? f(res.fields[0]) : res;
}

function $ltChain(...xs) {
  for (let i = 1; i < xs.length; i++) if (!(xs[i - 1] < xs[i])) return false;
  return true;
}

function $gtChain(...xs) {
  for (let i = 1; i < xs.length; i++) if (!(xs[i - 1] > xs[i])) return false;
  return true;
}

function $leChain(...xs) {
  for (let i = 1; i < xs.length; i++) if (!(xs[i - 1] <= xs[i])) return false;
  return true;
}

function $geChain(...xs) {
  for (let i = 1; i < xs.length; i++) if (!(xs[i - 1] >= xs[i])) return false;
  return true;
}

function $startsWith(s, pat) {
  const left = typeof s === "symbol" ? (Symbol.keyFor(s) ?? "").replace(/^:/, "") : s;
  const right = typeof pat === "symbol" ? (Symbol.keyFor(pat) ?? "").replace(/^:/, "") : pat;
  return left.startsWith(right);
}

function $endsWith(s, pat) {
  return s.endsWith(pat);
}

function $strSplit(s, sep) {
  if (sep === "") return Array.from(s);
  return s.split(sep).filter((piece) => piece !== "");
}

function $splitLines(s) {
  if (s.length === 0) return [];
  const trimmed = s.endsWith("\r\n") ? s.slice(0, -2) : (s.endsWith("\n") ? s.slice(0, -1) : s);
  return trimmed.split(/\r?\n/);
}

function $strReplace(s, from, to) {
  return s.replaceAll(from, to);
}

function $stripPrefix(s, p) {
  return s.startsWith(p) ? s.slice(p.length) : s;
}

function $stripSuffix(s, p) {
  return p.length > 0 && s.endsWith(p) ? s.slice(0, s.length - p.length) : s;
}

function $strSlice(s, start, end) {
  const chars = Array.from(s);
  const from = Math.max(0, start);
  if (end === undefined) return chars.slice(from).join("");
  if (from >= end) return "";
  return chars.slice(from, end).join("");
}

function $strFindIndex(s, sub) {
  const idx = s.indexOf(sub);
  return idx === -1 ? -1 : Array.from(s.slice(0, idx)).length;
}

function $strFindIndexOpt(s, sub) {
  const idx = $strFindIndex(s, sub);
  return idx === -1 ? $none : $some(idx);
}

function $tryParseFloat(s) {
  if (typeof s !== "string") throw new TypeError("&parse-float expected a String");
  if (/^[+-]?nan$/i.test(s)) return $some(NaN);
  if (/^[+-]?(?:inf|infinity)$/i.test(s)) return $some(s.startsWith("-") ? -Infinity : Infinity);
  if (!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(s)) return $none;
  const val = Number(s);
  return Number.isNaN(val) ? $none : $some(val);
}

function $parseFloatResult(s) {
  const parsed = $tryParseFloat(s);
  return parsed.tag === "some" ? $ok(parsed.fields[0]) : $err(s);
}

function $joinString(xs, sep) {
  return xs.map($toStr).join(sep);
}

function $intersperse(xs, sep) {
  if (xs.length <= 1) return xs.slice();
  const out = new Array(xs.length * 2 - 1);
  out[0] = xs[0];
  for (let i = 1; i < xs.length; i++) {
    out[i * 2 - 1] = sep;
    out[i * 2] = xs[i];
  }
  return out;
}

function $listReverse(xs) {
  return xs.slice().reverse();
}

function $listTake(xs, n) {
  return n <= 0 ? [] : xs.slice(0, n);
}

function $listTakeLast(xs, n) {
  if (n <= 0) return [];
  return n >= xs.length ? xs.slice() : xs.slice(xs.length - n);
}

function $listDrop(xs, n) {
  if (n <= 0) return xs.slice();
  return n >= xs.length ? [] : xs.slice(n);
}

function $listIncludes(xs, item) {
  return xs.some(($el) => $eq($el, item));
}

function $listMap(xs, f) {
  return xs.map(($item) => f($item));
}

function $listMapIndexed(xs, f) {
  return xs.map(($item, $idx) => f($idx, $item));
}

function $listFilter(xs, f) {
  return xs.filter(($item) => Boolean(f($item)));
}

function $listFoldl(xs, init, f) {
  return xs.reduce(($acc, $item) => f($acc, $item), init);
}

function $each(coll, f) {
  for (const item of coll) f(item);
  return undefined;
}

function $listFind(xs, f) {
  for (const item of xs) if (f(item)) return $some(item);
  return $none;
}

function $listFindIndex(xs, f) {
  for (let i = 0; i < xs.length; i++) if (f(xs[i])) return $some(i);
  return $none;
}

function $listIndexOf(xs, target) {
  for (let i = 0; i < xs.length; i++) if ($eq(xs[i], target)) return $some(i);
  return $none;
}

function $listToSet(xs) {
  return $setInclude(new Set(), ...xs);
}

function $bufListPush(b, x) {
  b.push(x);
  return b;
}

function $bufListConcat(b, xs) {
  b.push(...xs);
  return b;
}

function $toList(coll) {
  if (Array.isArray(coll)) return coll.slice();
  if (coll instanceof Set) return Array.from(coll);
  if (coll instanceof Map) return Array.from(coll.entries());
  throw new Error("to-list unsupported on receiver");
}

function $toPairs(coll) {
  if (coll instanceof Map) return new Set(Array.from(coll.entries()));
  if ($isStruct(coll)) {
    const out = new Set();
    for (const k of Object.keys(coll)) {
      if (k !== "__struct") out.add([Symbol.for(":" + k), coll[k]]);
    }
    return out;
  }
  throw new Error("to-pairs unsupported on receiver");
}

function $pairsMap(xs) {
  const out = new Map();
  for (const pair of xs) {
    if (!Array.isArray(pair) || pair.length !== 2) {
      throw new Error("pairs-map expected 2-element tuple entries");
    }
    const hit = $mapFindKey(out, pair[0]);
    out.set(hit.found ? hit.key : pair[0], pair[1]);
  }
  return out;
}

function $mapDistinctValues(m) {
  return $setInclude(new Set(), ...m.values());
}

function $mapMapList(m, f) {
  const out = [];
  for (const [k, v] of m) out.push(f([k, v]));
  return out;
}

function $mapMapListKv(m, f) {
  const out = [];
  for (const [k, v] of m) out.push(f(k, v));
  return out;
}

function $zipmap(ks, vs) {
  const out = new Map();
  const len = Math.min(ks.length, vs.length);
  for (let i = 0; i < len; i++) {
    const hit = $mapFindKey(out, ks[i]);
    out.set(hit.found ? hit.key : ks[i], vs[i]);
  }
  return out;
}

function $groupBy(xs, f) {
  const out = new Map();
  for (const item of xs) {
    const key = f(item);
    const hit = $mapFindKey(out, key);
    if (hit.found) {
      out.get(hit.key).push(item);
    } else {
      out.set(key, [item]);
    }
  }
  return out;
}

function $frequencies(xs) {
  const out = new Map();
  for (const item of xs) {
    const hit = $mapFindKey(out, item);
    if (hit.found) {
      out.set(hit.key, out.get(hit.key) + 1);
    } else {
      out.set(item, 1);
    }
  }
  return out;
}

const $typedArrayTag = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), Symbol.toStringTag)?.get;
const $fnIntrinsicMembers = new Set(["name", "length", "prototype", "arguments", "caller"]);

function $isUint8ArrayView(value) {
  return ArrayBuffer.isView(value) && $typedArrayTag?.call(value) === "Uint8Array";
}

function $hasHostOwnedMember(value, member) {
  if ($fnIntrinsicMembers.has(member)) return false;
  for (let holder = value; holder != null; holder = Reflect.getPrototypeOf(holder)) {
    if (Object.prototype.hasOwnProperty.call(holder, member)) {
      return holder !== Function.prototype && holder !== Object.prototype;
    }
  }
  return false;
}

function $isCalcitInternalObject(value) {
  if (Array.isArray(value) || value instanceof Map || value instanceof Set) return true;
  if ("__struct" in value || "__enum" in value || "__kind" in value) return true;
  return false;
}

function $validateJsCast(value, fields, methods) {
  let host = false;
  let isBufferLike = false;
  try {
    if (typeof value === "function") {
      host = [...fields, ...methods].some((m) => $hasHostOwnedMember(value, m));
    } else {
      isBufferLike = $isUint8ArrayView(value);
      host = value !== null && typeof value === "object" && !isBufferLike && !$isCalcitInternalObject(value);
    }
  } catch (cause) {
    return { detail: "host classification failed", cause };
  }
  if (isBufferLike) {
    return {
      detail:
        "expected a JavaScript host object (got Buffer/Uint8Array; use try-decode-map-as ... Buffer and .to-utf8 instead of js-cast)",
    };
  }
  if (!host || value === null || (typeof value !== "object" && typeof value !== "function")) {
    return { detail: "expected a JavaScript host object" };
  }
  for (const field of fields) {
    let present = false;
    try {
      present = field in value;
    } catch (cause) {
      return { detail: `field ${JSON.stringify(field)} lookup failed`, cause };
    }
    if (!present) return { detail: `missing field ${JSON.stringify(field)}` };
  }
  for (const method of methods) {
    let member;
    try {
      member = Reflect.get(value, method);
    } catch (cause) {
      return { detail: `method ${JSON.stringify(method)} lookup failed`, cause };
    }
    if (typeof member !== "function") return { detail: `method ${JSON.stringify(method)} is not callable` };
  }
  return null;
}

function $jsCast(value, traitLabel, fields, methods) {
  const failure = $validateJsCast(value, fields, methods);
  if (failure !== null) {
    const error = new TypeError(`js-cast ${traitLabel}: ${failure.detail}`);
    if (failure.cause !== undefined) {
      Object.defineProperty(error, "cause", { value: failure.cause, configurable: true });
    }
    throw error;
  }
  return value;
}

function $tryJsCast(value, _traitLabel, fields, methods) {
  return $validateJsCast(value, fields, methods) === null ? $some(value) : $none;
}

function $jsStrCheck(s, opName = "js-string") {
  if (typeof s !== "string") {
    throw new TypeError(`${opName} expected a JavaScript string primitive, got ${s === null ? "null" : typeof s}`);
  }
  return s;
}

function $jsStrUnwrap(v, unwrapStruct, opName) {
  const raw = unwrapStruct && v && typeof v === "object" && v.__struct === "calcit.core/JsString" ? v.value : v;
  return $jsStrCheck(raw, opName);
}

function $jsStrUpper(v, unwrapStruct) {
  return $jsStrUnwrap(v, unwrapStruct, "&js-str:to-upper-case").toUpperCase();
}

function $jsStrLower(v, unwrapStruct) {
  return $jsStrUnwrap(v, unwrapStruct, "&js-str:to-lower-case").toLowerCase();
}

function $jsStrReplace(v, pattern, replacement, unwrapStruct) {
  const base = $jsStrUnwrap(v, unwrapStruct, "&js-str:replace");
  const pat = $jsStrCheck(pattern, "&js-str:replace");
  const rep = $jsStrCheck(replacement, "&js-str:replace");
  return base.replace(pat, rep);
}

function $jsStrReplaceRegex(v, regex, callback, unwrapStruct) {
  const base = $jsStrUnwrap(v, unwrapStruct, "&js-str:replace-regex");
  if (!(regex instanceof RegExp)) {
    throw new TypeError("&js-str:replace-regex expected a JavaScript RegExp");
  }
  if (typeof callback !== "function") {
    throw new TypeError("&js-str:replace-regex expected a callback function");
  }
  return base.replace(regex, (matched) => $jsStrCheck(callback(matched), "&js-str:replace-regex callback return"));
}

function $jsStrCharCodeAt(v, idx, unwrapStruct) {
  const base = $jsStrUnwrap(v, unwrapStruct, "&js-str:char-code-at");
  if (typeof idx !== "number") {
    throw new TypeError("&js-str:char-code-at expected a number index");
  }
  if (!Number.isInteger(idx) || idx < 0 || idx >= base.length) {
    return $none;
  }
  return $some(base.charCodeAt(idx));
}

function $jsCallableCheck(value) {
  if (typeof value !== "function") {
    const kind = value === null ? "null" : typeof value;
    throw new TypeError(`js-callable expected a JavaScript function, got ${kind}`);
  }
  return value;
}

function $jsKeyName(k) {
  if (typeof k === "string" || typeof k === "number") return k;
  if (typeof k === "symbol") {
    const key = Symbol.keyFor(k);
    if (key !== undefined) return key.startsWith(":") ? key.slice(1) : key;
  }
  throw new TypeError(`Invalid JavaScript property key: ${$toStr(k)}`);
}

function $jsObject(...kvs) {
  const out = {};
  for (let i = 0; i < kvs.length; i += 2) {
    out[$jsKeyName(kvs[i])] = kvs[i + 1];
  }
  return out;
}

function $jsIndexGet(target, key, nullishCoalesce) {
  const prop = $jsKeyName(key);
  const val = target[prop];
  return nullishCoalesce ? (val ?? null) : val;
}

function $jsIndexSet(target, key, value) {
  const prop = $jsKeyName(key);
  return (target[prop] = value);
}

function $jsNullish(value, negate) {
  const isNullish = value === null || value === undefined;
  return negate ? !isNullish : isNullish;
}

function $jsNullishToOption(value) {
  return value === null || value === undefined ? $none : $some(value);
}

function $callSpread(callee, ...parts) {
  if (parts.length === 0) return callee();
  const spreadList = parts[parts.length - 1];
  if (!Array.isArray(spreadList)) {
    throw new TypeError(`&call-spread expected a List as final spread argument, got ${$toStr(spreadList)}`);
  }
  return callee(...parts.slice(0, -1), ...spreadList);
}

function $apply(f, xs) {
  return f(...xs);
}

function $listApply(xs, fs) {
  const out = [];
  for (const f of fs) {
    for (const x of xs) out.push(f(x));
  }
  return out;
}

function $optionUnwrapOrElse(opt, f) {
  return opt && opt.tag === "some" ? opt.fields[0] : f();
}

function $optionOr(opt, other) {
  return opt && opt.tag === "some" ? opt : other;
}

function $optionOrElse(opt, f) {
  return opt && opt.tag === "some" ? opt : f();
}

function $optionFilter(opt, f) {
  return opt && opt.tag === "some" && f(opt.fields[0]) ? opt : $none;
}

function $optionOkOr(opt, err) {
  return opt && opt.tag === "some" ? $ok(opt.fields[0]) : $err(err);
}

function $optionOkOrElse(opt, f) {
  return opt && opt.tag === "some" ? $ok(opt.fields[0]) : $err(f());
}

function $optionFold(opt, onNone, onSome) {
  return opt && opt.tag === "some" ? onSome(opt.fields[0]) : onNone();
}

function $resultUnwrapErr(res) {
  if (res && res.tag === "err") return res.fields[0];
  throw new Error(`result:unwrap-err called on Result :ok: ${$toStr(res?.fields?.[0])}`);
}

function $resultUnwrapOrElse(res, f) {
  return res && res.tag === "ok" ? res.fields[0] : f(res?.fields?.[0]);
}

function $resultOk(res) {
  return res && res.tag === "ok" ? $some(res.fields[0]) : $none;
}

function $resultErr(res) {
  return res && res.tag === "err" ? $some(res.fields[0]) : $none;
}

function $flatMap(xs, f) {
  const out = [];
  for (const item of xs) {
    const chunk = f(item);
    if (Array.isArray(chunk)) out.push(...chunk);
    else for (const el of chunk) out.push(el);
  }
  return out;
}

function $filterNot(coll, f) {
  return $filter(coll, ($x) => !f($x));
}

function $filterMap(xs, f) {
  const out = [];
  for (const item of xs) {
    const res = f(item);
    if (res && res.tag === "some") out.push(res.fields[0]);
  }
  return out;
}

function $filterMapKv(m, f) {
  const out = new Map();
  for (const [k, v] of m) {
    const decision = f(k, v);
    if (decision && decision.tag === "keep") {
      const hit = $mapFindKey(out, decision.fields[0]);
      out.set(hit.found ? hit.key : decision.fields[0], decision.fields[1]);
    }
  }
  return out;
}

function $displayNumberBy(n, base) {
  if (!Number.isInteger(n) || n < 0 || !Number.isSafeInteger(n)) {
    throw new Error(`&number:display-by expected a non-negative integer, got ${$toStr(n)}`);
  }
  if (base === 2) return "0b" + n.toString(2);
  if (base === 8) return "0o" + n.toString(8);
  if (base === 16) return "0x" + n.toString(16);
  throw new Error(`&number:display-by expected base 2, 8, or 16, got ${$toStr(base)}`);
}

function $numberFits(n, tag) {
  if (typeof n !== "number") return false;
  const kind = typeof tag === "symbol" ? (Symbol.keyFor(tag) ?? "").replace(/^:/, "") : String(tag);
  if (kind === "f32" || kind === "f64") return Number.isFinite(n);
  if (!Number.isInteger(n)) return false;
  switch (kind) {
    case "i8": return n >= -128 && n <= 127;
    case "i16": return n >= -32768 && n <= 32767;
    case "i32": return n >= -2147483648 && n <= 2147483647;
    case "i64":
    case "isize": return Number.isSafeInteger(n);
    case "u8": return n >= 0 && n <= 255;
    case "u16": return n >= 0 && n <= 65535;
    case "u32": return n >= 0 && n <= 4294967295;
    case "u64":
    case "usize": return n >= 0 && Number.isSafeInteger(n);
    default: throw new Error(`&number:fits? unsupported numeric kind: ${kind}`);
  }
}

function $enumContains(e, k) {
  if (typeof k !== "number") {
    throw new TypeError(`Enum .contains? expected a Number index, got ${$toStr(k)}`);
  }
  return Number.isInteger(k) && k >= 0 && k <= e.fields.length;
}

function $structContainsField(s, k) {
  if (!$isStruct(s)) throw new TypeError(`contains-field? expected a Struct, got ${$toStr(s)}`);
  if (typeof k !== "symbol") throw new TypeError(`contains-field? expected a Tag field key, got ${$toStr(k)}`);
  return $structContains(s, k);
}

function $containsIndex(coll, idx) {
  if (typeof idx !== "number") throw new TypeError(`contains-index? expected a Number index, got ${$toStr(idx)}`);
  if (!Number.isInteger(idx) || idx < 0) return false;
  if (Array.isArray(coll)) return idx < coll.length;
  if (typeof coll === "string") return idx < Array.from(coll).length;
  if ($isEnum(coll)) return idx <= coll.fields.length;
  throw new TypeError(`contains-index? unsupported on ${$toStr(coll)}`);
}

function $structDefinition(s) {
  if (!$isStruct(s)) return $none;
  const fields = Object.keys(s).filter((k) => k !== "__struct").sort();
  return $some(Object.freeze({ __kind: "struct-def", name: s.__struct, fields }));
}

function $structFieldTag(s, idx) {
  const def = $isStruct(s)
    ? Object.keys(s).filter((k) => k !== "__struct").sort()
    : (s && s.__kind === "struct-def" ? s.fields : null);
  if (!def) throw new TypeError(`&struct:field-tag expected a struct or struct-def, got ${$toStr(s)}`);
  if (!Number.isInteger(idx) || idx < 0 || idx >= def.length) {
    throw new RangeError(`&struct:field-tag index ${idx} out of range for ${def.length} fields`);
  }
  return Symbol.for(":" + def[idx]);
}

function $structGetName(s) {
  const raw = $isStruct(s) ? s.__struct : (s && s.__kind === "struct-def" ? s.name : null);
  if (!raw) throw new TypeError(`&struct:get-name expected a struct or struct-def, got ${$toStr(s)}`);
  const shortName = raw.includes("/") ? raw.slice(raw.lastIndexOf("/") + 1) : raw;
  return Symbol.for(":" + shortName);
}

function $structMatches(a, b) {
  const nameA = $isStruct(a) ? a.__struct : (a && a.__kind === "struct-def" ? a.name : null);
  const nameB = $isStruct(b) ? b.__struct : (b && b.__kind === "struct-def" ? b.name : null);
  return Boolean(nameA && nameB && nameA === nameB);
}

function $typeOf(v) {
  if (v === null) return Symbol.for(":nil");
  if (v === undefined) return Symbol.for(":unit");
  if (typeof v === "boolean") return Symbol.for(":bool");
  if (typeof v === "number") return Symbol.for(":number");
  if (typeof v === "string") return Symbol.for(":string");
  if (typeof v === "symbol") return Symbol.for(":tag");
  if (typeof v === "function") return Symbol.for(":fn");
  if (Array.isArray(v)) return Symbol.for(":list");
  if (v instanceof Map) return Symbol.for(":map");
  if (v instanceof Set) return Symbol.for(":set");
  if (v instanceof Uint8Array) return Symbol.for(":buffer");
  if ($isRef(v)) return Symbol.for(":ref");
  if ($isStruct(v)) return Symbol.for(":struct");
  if ($isEnum(v)) return Symbol.for(":enum");
  if (v && v.__kind === "any") return Symbol.for(":any-box");
  if (v && v.__kind === "struct-def") return Symbol.for(":struct-def");
  if (v && v.__kind === "enum-def") return Symbol.for(":enum-def");
  if (v && v.__kind === "trait-def") return Symbol.for(":trait");
  if (v && v.__kind === "impl-def") return Symbol.for(":impl");
  return Symbol.for(":js-object");
}

function $fnv1a32(str, seed = 0x811c9dc5) {
  let h = seed >>> 0;
  for (let i = 0; i < str.length; i++) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h >>> 0;
}

function $mixHash(acc, item) {
  let h = (acc ^ (item >>> 0)) >>> 0;
  h = Math.imul(h, 0x01000193) >>> 0;
  return h;
}

function $hash(v) {
  if (v === null) return 0x10000001;
  if (v === undefined) return 0x10000002;
  if (typeof v === "boolean") return v ? 0x10000003 : 0x10000004;
  if (typeof v === "number") {
    if (Number.isNaN(v)) return 0x7ff80000;
    if (v === 0) return 0x20000000;
    return $fnv1a32("n:" + String(v));
  }
  if (typeof v === "string") return $fnv1a32("s:" + v);
  if (typeof v === "symbol") return $fnv1a32("t:" + (Symbol.keyFor(v) ?? String(v)));
  if (Array.isArray(v)) {
    let h = 0x30000001;
    for (const el of v) h = $mixHash(h, $hash(el));
    return h;
  }
  if (v instanceof Uint8Array) {
    let h = 0x30000002;
    for (const b of v) h = $mixHash(h, b);
    return h;
  }
  if (v instanceof Set) {
    let sum = 0;
    for (const el of v) sum = (sum + $hash(el)) >>> 0;
    return $mixHash(0x30000003, sum);
  }
  if (v instanceof Map) {
    let sum = 0;
    for (const [k, val] of v) sum = (sum + $mixHash($hash(k), $hash(val))) >>> 0;
    return $mixHash(0x30000004, sum);
  }
  if ($isStruct(v)) {
    let h = $fnv1a32("st:" + v.__struct);
    for (const k of Object.keys(v).sort()) {
      if (k !== "__struct") h = $mixHash($mixHash(h, $fnv1a32(k)), $hash(v[k]));
    }
    return h;
  }
  if ($isEnum(v)) {
    let h = $mixHash($fnv1a32("en:" + v.__enum), $fnv1a32(String(v.tag)));
    for (const f of v.fields) h = $mixHash(h, $hash(f));
    return h;
  }
  return 0x40000000;
}

const $shapeCache = new Map();
function $loadShapeGraph(shapeJson) {
  let g = $shapeCache.get(shapeJson);
  if (!g) {
    g = JSON.parse(shapeJson);
    $shapeCache.set(shapeJson, g);
  }
  return g;
}

function $unquoteCirruLeaf(tok) {
  return typeof tok === "string" && tok.startsWith("\"") ? JSON.parse(tok) : tok;
}

function $parseEdnScalar(rawTok) {
  const tok = $unquoteCirruLeaf(rawTok);
  if (tok === "nil") return null;
  if (tok === "true") return true;
  if (tok === "false") return false;
  if (tok.startsWith(":")) return Symbol.for(tok);
  if (tok.startsWith("|") || tok.startsWith("\"")) return tok.slice(1);
  if (tok.startsWith("'")) return tok.slice(1);
  if (/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(tok)) return Number(tok);
  throw new Error(`Invalid Cirru EDN token: ${rawTok}`);
}

function $tokenizeEdnLine(line) {
  const tokens = [];
  let i = 0;
  while (i < line.length) {
    const ch = line[i];
    if (ch === " " || ch === "\t" || ch === ",") {
      i++;
      continue;
    }
    if (ch === ";") break;
    if (ch === "(" || ch === ")") {
      tokens.push(ch);
      i++;
      continue;
    }
    if (ch === "\"") {
      let j = i + 1;
      while (j < line.length) {
        if (line[j] === "\\") j += 2;
        else if (line[j] === "\"") {
          j++;
          break;
        } else j++;
      }
      tokens.push(line.slice(i, j));
      i = j;
      continue;
    }
    let j = i;
    while (j < line.length && line[j] !== " " && line[j] !== "\t" && line[j] !== "(" && line[j] !== ")") {
      j++;
    }
    tokens.push(line.slice(i, j));
    i = j;
  }
  return tokens;
}

function $parseCirruTree(raw) {
  const rawLines = raw.replace(/\r\n/g, "\n").split("\n");
  const lines = [];
  for (const line of rawLines) {
    let indent = 0;
    while (indent < line.length && line[indent] === " ") indent++;
    const rest = line.slice(indent);
    if (rest.trim().length === 0 || rest.trimStart().startsWith(";")) continue;
    lines.push({ indent, tokens: $tokenizeEdnLine(rest) });
  }
  if (lines.length === 0) throw new Error("Empty Cirru EDN input");

  function parseInlineTokens(tokens, posRef) {
    const items = [];
    while (posRef.idx < tokens.length) {
      const tok = tokens[posRef.idx++];
      if (tok === ")") break;
      if (tok === "$") {
        items.push(parseInlineTokens(tokens, posRef));
        break;
      }
      if (tok === "(") {
        items.push(parseInlineTokens(tokens, posRef));
      } else {
        items.push(tok);
      }
    }
    return items;
  }

  function parseBlock(lineIdxRef, minIndent) {
    const line = lines[lineIdxRef.idx++];
    const posRef = { idx: 0 };
    const headItems = parseInlineTokens(line.tokens, posRef);
    while (lineIdxRef.idx < lines.length && lines[lineIdxRef.idx].indent > line.indent) {
      headItems.push(parseBlock(lineIdxRef, lines[lineIdxRef.idx].indent));
    }
    if (headItems.length === 1 && !Array.isArray(headItems[0]) && line.indent === minIndent && !raw.trimStart().startsWith("(")) {
      const only = headItems[0];
      if (only !== "{}" && only !== "[]" && only !== '#{}') return only;
    }
    return headItems;
  }

  const ref = { idx: 0 };
  return parseBlock(ref, lines[0].indent);
}

function $evalEdnNode(node) {
  if (!Array.isArray(node)) return $parseEdnScalar(node);
  if (node.length === 0) return [];
  const head = $unquoteCirruLeaf(node[0]);
  if (head === "[]") return node.slice(1).map($evalEdnNode);
  if (head === '#{}') return $setInclude(new Set(), ...node.slice(1).map($evalEdnNode));
  if (head === "{}") {
    const out = new Map();
    for (const entry of node.slice(1)) {
      if (!Array.isArray(entry) || entry.length < 2) throw new Error("Invalid map entry in Cirru EDN");
      const k = $evalEdnNode(entry[0]);
      const v = $evalEdnNode(entry[1]);
      const hit = $mapFindKey(out, k);
      out.set(hit.found ? hit.key : k, v);
    }
    return out;
  }
  if (head === "::") {
    const tagVal = $evalEdnNode(node[1]);
    const fields = node.slice(2).map($evalEdnNode);
    return $anonEnum(tagVal, ...fields);
  }
  if (head === "%::") {
    const rawEnum = $evalEdnNode(node[1]);
    const enumName = typeof rawEnum === "symbol" ? (Symbol.keyFor(rawEnum) ?? "").replace(/^:/, "") : String(rawEnum);
    const tagSym = $evalEdnNode(node[2]);
    const tag = typeof tagSym === "symbol" ? (Symbol.keyFor(tagSym) ?? "").replace(/^:/, "") : String(tagSym);
    const fields = node.slice(3).map($evalEdnNode);
    return Object.freeze({ __enum: enumName, tag, fields });
  }
  if (head === "%{}") {
    const rawStruct = $evalEdnNode(node[1]);
    const structName = typeof rawStruct === "symbol" ? (Symbol.keyFor(rawStruct) ?? "").replace(/^:/, "") : String(rawStruct);
    const obj = { __struct: structName };
    for (const entry of node.slice(2)) {
      if (!Array.isArray(entry) || entry.length < 2) throw new Error("Invalid record entry in Cirru EDN");
      const k = $evalEdnNode(entry[0]);
      const field = typeof k === "symbol" ? (Symbol.keyFor(k) ?? "").replace(/^:/, "") : String(k);
      obj[field] = $evalEdnNode(entry[1]);
    }
    return Object.freeze(obj);
  }
  if (head === "quote") return $unquoteCirruLeaf(node[1]);
  if (head === "do" && node.length === 2) return $evalEdnNode(node[1]);
  return node.map($evalEdnNode);
}

function $decodeWithNode(val, nodeIdx, nodes, path) {
  const node = nodes[nodeIdx];
  switch (node.k) {
    case "dynamic":
      return val;
    case "unit":
      if (val === undefined || val === null) return undefined;
      throw new Error(`${path}: expected Unit, got ${$toStr(val)}`);
    case "nil":
      if (val === null) return null;
      throw new Error(`${path}: expected Nil, got ${$toStr(val)}`);
    case "bool":
      if (typeof val === "boolean") return val;
      throw new Error(`${path}: expected Bool, got ${$toStr(val)}`);
    case "number":
      if (typeof val === "number" && !Number.isNaN(val)) return val;
      throw new Error(`${path}: expected Number, got ${$toStr(val)}`);
    case "numeric":
      if (typeof val === "number" && $numberFits(val, node.kind)) return val;
      throw new Error(`${path}: expected ${node.kind}, got ${$toStr(val)}`);
    case "string":
    case "symbol":
      if (typeof val === "string") return val;
      throw new Error(`${path}: expected String, got ${$toStr(val)}`);
    case "tag":
      if (typeof val === "symbol") return val;
      if (typeof val === "string") return Symbol.for(":" + val.replace(/^:/, ""));
      throw new Error(`${path}: expected Tag, got ${$toStr(val)}`);
    case "buffer":
      if (val instanceof Uint8Array) return val;
      throw new Error(`${path}: expected Buffer, got ${$toStr(val)}`);
    case "quote":
    case "ffi_resource":
      return val;
    case "ref":
      return $isRef(val) ? new $Ref($decodeWithNode(val.value, node.inner, nodes, path)) : new $Ref($decodeWithNode(val, node.inner, nodes, path));
    case "map_option":
      if (val === null || val === undefined) return $none;
      if ($isEnum(val) && val.__enum === "calcit.core/Option") {
        return val.tag === "none" ? $none : $some($decodeWithNode(val.fields[0], node.inner, nodes, path));
      }
      return $some($decodeWithNode(val, node.inner, nodes, path));
    case "list":
      if (!Array.isArray(val)) throw new Error(`${path}: expected List, got ${$toStr(val)}`);
      return val.map((el, i) => $decodeWithNode(el, node.inner, nodes, `${path}[${i}]`));
    case "set": {
      const items = val instanceof Set ? Array.from(val) : (Array.isArray(val) ? val : null);
      if (!items) throw new Error(`${path}: expected Set, got ${$toStr(val)}`);
      return $setInclude(new Set(), ...items.map((el, i) => $decodeWithNode(el, node.inner, nodes, `${path}[${i}]`)));
    }
    case "tuple":
      if (!Array.isArray(val) || val.length !== node.slots.length) {
        throw new Error(`${path}: expected Tuple of length ${node.slots.length}`);
      }
      return node.slots.map((elemIdx, i) => $decodeWithNode(val[i], elemIdx, nodes, `${path}[${i}]`));
    case "map": {
      if (!(val instanceof Map)) throw new Error(`${path}: expected Map, got ${$toStr(val)}`);
      const out = new Map();
      for (const [k, v] of val) {
        const dk = $decodeWithNode(k, node.key, nodes, `${path}.<key>`);
        const dv = $decodeWithNode(v, node.value, nodes, `${path}[${$toStr(k)}]`);
        const hit = $mapFindKey(out, dk);
        out.set(hit.found ? hit.key : dk, dv);
      }
      return out;
    }
    case "struct": {
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      if ($isStruct(val)) {
        if (val.__struct !== node.id && val.__struct !== shortExpected) {
          throw new Error(`${path}: expected struct ${node.id}, got ${val.__struct}`);
        }
        const out = { __struct: node.id };
        for (const [fName, fTy] of node.fields) {
          if (!Object.prototype.hasOwnProperty.call(val, fName)) {
            if (nodes[fTy]?.k === "map_option") {
              out[fName] = $none;
              continue;
            }
            throw new Error(`${path}: missing required field :${fName} for ${node.id}`);
          }
          out[fName] = $decodeWithNode(val[fName], fTy, nodes, `${path}.${fName}`);
        }
        return Object.freeze(out);
      }
      const isMap = val instanceof Map;
      const isPlain = val !== null && typeof val === "object" && !Array.isArray(val) && !isMap && !$isStruct(val) && !$isEnum(val);
      if (!isMap && !isPlain) throw new Error(`${path}: expected Map or Struct for ${node.id}, got ${$toStr(val)}`);
      const out = { __struct: node.id };
      for (const [fName, fTy] of node.fields) {
        let present = false;
        let rawFieldVal = undefined;
        if (isMap) {
          const symKey = Symbol.for(":" + fName);
          if (val.has(symKey)) {
            present = true;
            rawFieldVal = val.get(symKey);
          } else if (val.has(fName)) {
            present = true;
            rawFieldVal = val.get(fName);
          }
        } else if (Object.prototype.hasOwnProperty.call(val, fName)) {
          present = true;
          rawFieldVal = val[fName];
        }
        if (!present) {
          if (nodes[fTy]?.k === "map_option") {
            out[fName] = $none;
            continue;
          }
          throw new Error(`${path}: missing required field :${fName} for ${node.id}`);
        }
        out[fName] = $decodeWithNode(rawFieldVal, fTy, nodes, `${path}.${fName}`);
      }
      return Object.freeze(out);
    }
    case "enum": {
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      let vTag = null;
      let rawPayloads = [];
      if (typeof val === "symbol") {
        vTag = (Symbol.keyFor(val) ?? "").replace(/^:/, "");
      } else if (typeof val === "string") {
        vTag = val.replace(/^:/, "");
      } else if ($isEnum(val)) {
        if (val.__enum !== "AnonymousEnum" && val.__enum !== node.id && val.__enum !== shortExpected) {
          throw new Error(`${path}: expected enum ${node.id}, got ${val.__enum}`);
        }
        vTag = String(val.tag).replace(/^:/, "");
        rawPayloads = val.fields;
      } else if (Array.isArray(val) && val.length >= 1) {
        const h = val[0];
        vTag = typeof h === "symbol" ? (Symbol.keyFor(h) ?? "").replace(/^:/, "") : String(h).replace(/^:/, "");
        rawPayloads = val.slice(1);
      } else if (val instanceof Map) {
        const tagEntry = val.get(Symbol.for(":tag")) ?? val.get("tag");
        if (tagEntry !== undefined) {
          vTag = typeof tagEntry === "symbol" ? (Symbol.keyFor(tagEntry) ?? "").replace(/^:/, "") : String(tagEntry).replace(/^:/, "");
          const argsEntry = val.get(Symbol.for(":args")) ?? val.get("args") ?? val.get(Symbol.for(":payload")) ?? val.get("payload");
          if (Array.isArray(argsEntry)) rawPayloads = argsEntry;
          else if (argsEntry !== undefined) rawPayloads = [argsEntry];
        } else if (val.size === 1) {
          const [[k, v]] = Array.from(val.entries());
          vTag = typeof k === "symbol" ? (Symbol.keyFor(k) ?? "").replace(/^:/, "") : String(k).replace(/^:/, "");
          rawPayloads = Array.isArray(v) ? v : (v === null || v === undefined ? [] : [v]);
        }
      }
      const spec = node.variants.find((vr) => vr[0] === vTag);
      if (!spec) throw new Error(`${path}: unknown variant :${vTag} for ${node.id}`);
      const specPayloads = spec[1];
      if (rawPayloads.length !== specPayloads.length) {
        throw new Error(`${path}: variant :${vTag} expected ${specPayloads.length} payload(s), got ${rawPayloads.length}`);
      }
      const decodedPayloads = specPayloads.map((pIdx, i) => $decodeWithNode(rawPayloads[i], pIdx, nodes, `${path}:${vTag}[${i}]`));
      return Object.freeze({ __enum: node.id, tag: spec[0], fields: decodedPayloads });
    }
    case "union": {
      for (const memberIdx of node.members) {
        try {
          return $decodeWithNode(val, memberIdx, nodes, path);
        } catch (_) {}
      }
      throw new Error(`${path}: value did not match any union arm of ${node.name}`);
    }
    default:
      throw new Error(`Unsupported DataShape node kind: ${node?.k}`);
  }
}

function $encodeWithNode(val, nodeIdx, nodes) {
  const node = nodes[nodeIdx];
  switch (node.k) {
    case "unit":
    case "nil":
      return null;
    case "dynamic":
    case "bool":
    case "number":
    case "numeric":
    case "string":
    case "symbol":
    case "tag":
    case "buffer":
    case "quote":
    case "ffi_resource":
      return val;
    case "ref":
      return $encodeWithNode($isRef(val) ? val.value : val, node.inner, nodes);
    case "map_option":
      if (val === null || val === undefined) return null;
      if ($isEnum(val) && val.__enum === "calcit.core/Option") {
        return val.tag === "none" ? null : $encodeWithNode(val.fields[0], node.inner, nodes);
      }
      return $encodeWithNode(val, node.inner, nodes);
    case "list":
      return val.map((el) => $encodeWithNode(el, node.inner, nodes));
    case "set":
      return $setInclude(new Set(), ...Array.from(val, (el) => $encodeWithNode(el, node.inner, nodes)));
    case "tuple":
      return node.slots.map((elemIdx, i) => $encodeWithNode(val[i], elemIdx, nodes));
    case "map": {
      const out = new Map();
      for (const [k, v] of val) {
        const ek = $encodeWithNode(k, node.key, nodes);
        const ev = $encodeWithNode(v, node.value, nodes);
        const hit = $mapFindKey(out, ek);
        out.set(hit.found ? hit.key : ek, ev);
      }
      return out;
    }
    case "struct": {
      const out = new Map();
      for (const [fName, fTy] of node.fields) {
        out.set(Symbol.for(":" + fName), $encodeWithNode(val[fName], fTy, nodes));
      }
      return out;
    }
    case "enum": {
      const spec = node.variants.find((vr) => vr[0] === val.tag);
      const tagSym = Symbol.for(":" + val.tag);
      if (!spec || spec[1].length === 0) return tagSym;
      const encodedPayloads = spec[1].map((pIdx, i) => $encodeWithNode(val.fields[i], pIdx, nodes));
      return $anonEnum(tagSym, ...encodedPayloads);
    }
    default:
      return val;
  }
}

function $tryParseCirruEdnAs(raw, shapeJson) {
  try {
    if (typeof raw !== "string") return $err(`expected String input, got ${$toStr(raw)}`);
    const tree = $parseCirruTree(raw);
    const ednVal = $evalEdnNode(tree);
    const g = $loadShapeGraph(shapeJson);
    return $ok($decodeWithNode(ednVal, g.root, g.nodes, "$"));
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $parseCirruEdnAs(raw, shapeJson) {
  const res = $tryParseCirruEdnAs(raw, shapeJson);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(`parse-cirru-edn-as failed: ${res.fields[0]}`);
}

function $tryDecodeMapAs(val, shapeJson) {
  try {
    const g = $loadShapeGraph(shapeJson);
    return $ok($decodeWithNode(val, g.root, g.nodes, "$"));
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $decodeMapAs(val, shapeJson) {
  const res = $tryDecodeMapAs(val, shapeJson);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(`decode-map-as failed: ${res.fields[0]}`);
}

function $encodeMapAs(val, shapeJson) {
  const g = $loadShapeGraph(shapeJson);
  return $encodeWithNode(val, g.root, g.nodes);
}

function $destructList(xs) {
  if (xs.length === 0) {
    return Object.freeze({ __enum: "calcit.core/ListDestruct", tag: "none", fields: [] });
  }
  return Object.freeze({ __enum: "calcit.core/ListDestruct", tag: "some", fields: [xs[0], xs.slice(1)] });
}

function $emptyColl(v) {
  if (Array.isArray(v)) return [];
  if (v instanceof Map) return new Map();
  if (v instanceof Set) return new Set();
  if (typeof v === "string") return "";
  throw new Error(`empty unsupported on value: ${$toStr(v)}`);
}

function $collMax(xs) {
  let has = false;
  let best = undefined;
  for (const x of xs) {
    if (!has || x > best) {
      best = x;
      has = true;
    }
  }
  return has ? $some(best) : $none;
}

function $collMin(xs) {
  let has = false;
  let best = undefined;
  for (const x of xs) {
    if (!has || x < best) {
      best = x;
      has = true;
    }
  }
  return has ? $some(best) : $none;
}
"#;

#[cfg(test)]
mod tests {
  use super::*;
  use std::cell::RefCell;
  use std::collections::HashSet;
  use std::process::Command;

  use calcit_core::calcit::{Calcit, CalcitTypeAnnotation, RawCodeType};
  use calcit_core::call_stack::CallStackList;
  use calcit_core::program;
  use calcit_core::runner::preprocess;
  use calcit_core::typed_ir::{TypedEffects, lower_compiled_program};

  /// Helper to load a snapshot string, preprocess the requested definitions in `ns`,
  /// and lower that namespace into [`TypedProgram`].
  fn compile_and_lower_snapshot(snapshot_text: &str, ns: &str, defs: &[&str]) -> TypedProgram {
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = calcit_core::load_core_snapshot().expect("load core snapshot");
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
      calcit_core::calcit::CORE_NS,
      calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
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
    lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR")
  }

  /// Run emitted ES module source in Node.js (when `node` is installed in PATH)
  /// with a small driver snippet appended and return trimmed stdout.
  fn run_in_node(module_js: &str, driver_js: &str) -> Option<String> {
    let check = Command::new("node").arg("--version").output().ok()?;
    if !check.status.success() {
      return None;
    }
    let combined = format!("{module_js}\n{driver_js}\n");
    let output = Command::new("node")
      .args(["--input-type=module", "-e", &combined])
      .output()
      .expect("spawn node");
    assert!(
      output.status.success(),
      "node execution failed:\n--- stdout ---\n{}\n--- stderr ---\n{}\n--- js ---\n{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr),
      combined
    );
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
  }

  #[test]
  fn emits_and_executes_nominal_structs_enums_match_and_collections() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-js-nominal)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.nominal/main!) (:mode :native) (:reload-fn 'demo.nominal/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.nominal
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:circle Number) (:rect Number Number)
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
        'shape-area $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shape-area (s)
            match s
              (:circle r) (&* r r)
              (:rect w h) (&* w h)
          :examples $ []
          :schema $ quote $ Fn Shape (-> Number)
        'make-collections $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-collections ()
            let
                nums $ [] 1 2 3
                empty-list $ []
                tags $ #{} :a :b
                scores $ &{} :x 10 :y 20
              &+ (&+ (&list:count nums) (&list:count empty-list)) (&+ (&set:count tags) (&map:count scores))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 1 :y 2
                p2 $ move-point p 3
                s1 $ Shape :circle (:x p2)
                s2 $ Shape :rect (:x p2) (:y p2)
              &+ (&+ (shape-area s1) (shape-area s2)) (make-collections)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nominal
"#;

    let ir = compile_and_lower_snapshot(
      snapshot_text,
      "demo.nominal",
      &["Point", "Shape", "move-point", "shape-area", "make-collections", "main!"],
    );
    let js = emit_typed_program_to_js(&ir).expect("emit typed JS");

    assert!(js.contains("export const Point = Object.freeze("));
    assert!(js.contains("export const Shape = Object.freeze("));
    assert!(js.contains("export function move_point("));
    assert!(js.contains("export function shape_area("));
    assert!(js.contains("switch ("));
    assert!(js.contains("case \"circle\":"));
    assert!(js.contains("case \"rect\":"));
    assert!(js.contains("new Set(["));
    assert!(js.contains("new Map(["));

    // Expected runtime result:
    // p = (1, 2) -> p2 = (4, 3)
    // shape-area(:circle 4) = 16
    // shape-area(:rect 4 3) = 12
    // make-collections() = 3 + 0 + 2 + 2 = 7
    // total = 16 + 12 + 7 = 35
    if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
      assert_eq!(stdout, "35");
    }
  }

  #[test]
  fn emits_and_executes_let_if_recur_and_refs() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-js-recur)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.recur/main!) (:mode :native) (:reload-fn 'demo.recur/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.recur
    %{} 'FileEntry
      :defs $ {}
        '*acc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *acc 10
          :examples $ []
          :schema $ quote $ Ref Number
        'sum-to $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-to (n acc)
            if (&< n 1) acc
              let
                  next-n $ &- n 1
                  next-acc $ &+ acc n
                recur next-n next-acc
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                total $ sum-to 5 0
                prev $ &atom:deref *acc
              reset! *acc (&+ prev total)
              &atom:deref *acc
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.recur
"#;

    let ir = compile_and_lower_snapshot(snapshot_text, "demo.recur", &["*acc", "sum-to", "main!"]);
    let js = emit_typed_program_to_js(&ir).expect("emit typed JS");

    assert!(js.contains("export function sum_to(n, acc)"));
    assert!(js.contains("while (true)"));
    assert!(js.contains("[n, acc] = [next_n, next_acc];"));
    assert!(js.contains("continue;"));
    assert!(js.contains("$resetRef("));

    // Expected: 10 + (5 + 4 + 3 + 2 + 1) = 25
    if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
      assert_eq!(stdout, "25");
    }
  }

  #[test]
  fn emits_and_executes_traits_dyn_box_and_any_box_downcast() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-js-traits)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.traits/main!) (:mode :native) (:reload-fn 'demo.traits/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.traits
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
              hint-fn $ Fn Item (-> String)
              :label self
          :examples $ []
          :schema nil
        'describe-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn describe-dyn (obj)
            &str:concat (&trait-call Describable :describe obj) (.describe obj)
          :examples $ []
          :schema $ quote $ Fn (Dyn Describable) (-> String)
        'box-and-downcast-hit $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-and-downcast-hit (n)
            let
                boxed $ any:box n
                unboxed $ any:downcast boxed Number
              match unboxed
                (:some v) v
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'box-and-downcast-miss $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-and-downcast-miss (n)
            let
                boxed $ any:box n
                unboxed $ any:downcast boxed String
              match unboxed
                (:some s) (&str:count s)
                (:none) 99
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                item $ Item :label |hello
                dyn-obj $ dyn:box item Describable
                text $ describe-dyn dyn-obj
              &+ (&+ (&str:count text) (box-and-downcast-hit 7)) (box-and-downcast-miss 7)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.traits
"#;

    let ir = compile_and_lower_snapshot(
      snapshot_text,
      "demo.traits",
      &[
        "Describable",
        "Item",
        "Item:Describable",
        "describe-dyn",
        "box-and-downcast-hit",
        "box-and-downcast-miss",
        "main!",
      ],
    );
    let js = emit_typed_program_to_js(&ir).expect("emit typed JS");

    assert!(js.contains("$registerImpl("));
    assert!(js.contains("$dynBox("));
    assert!(js.contains("$traitCall("));
    assert!(js.contains("$callMethod("));
    assert!(js.contains("$anyBox("));
    assert!(js.contains("$anyDowncast("));

    // Expected: len("hellohello") = 10, hit = 7, miss = 99 => 116
    if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
      assert_eq!(stdout, "116");
    }
  }

  #[test]
  fn rejects_opaque_and_unsupported_procs_with_clear_errors() {
    let mut defs = BTreeMap::new();
    defs.insert(
      Arc::from("bad-opaque"),
      TypedDef {
        ns: Arc::from("demo.err"),
        name: Arc::from("bad-opaque"),
        schema: Arc::new(CalcitTypeAnnotation::Number),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Const(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Number),
          kind: TypedExprKind::Opaque(Calcit::RawCode(RawCodeType::Js, Arc::from("1 + 1"))),
        }),
      },
    );
    defs.insert(
      Arc::from("bad-proc"),
      TypedDef {
        ns: Arc::from("demo.err"),
        name: Arc::from("bad-proc"),
        schema: Arc::new(CalcitTypeAnnotation::String),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Const(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeGetOs,
            args: vec![],
          },
        }),
      },
    );

    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from("demo.err"),
      TypedModule {
        namespace: Arc::from("demo.err"),
        defs,
      },
    );
    let program = TypedProgram {
      modules,
      ..Default::default()
    };

    // Strict mode catches Opaque during audit.
    let strict_err = emit_typed_program_to_js(&program).expect_err("expected strict audit error");
    assert!(
      strict_err.iter().any(|e| e.contains("demo.err/bad-opaque") && e.contains("Opaque")),
      "unexpected strict errors: {strict_err:?}"
    );

    // Even with strict_audit disabled, Opaque and unsupported procs must return explicit errors.
    let relaxed_err = emit_typed_program_to_js_with_options(
      &program,
      &TypedJsEmitOptions {
        strict_audit: false,
        include_runtime_preamble: true,
        reload_fn: None,
      },
    )
    .expect_err("expected emitter errors for Opaque and unsupported proc");
    assert!(
      relaxed_err
        .iter()
        .any(|e| e.contains("demo.err/bad-opaque") && e.contains("Opaque")),
      "missing Opaque error: {relaxed_err:?}"
    );
    assert!(
      relaxed_err
        .iter()
        .any(|e| e.contains("demo.err/bad-proc") && e.contains("unsupported proc")),
      "missing unsupported proc error: {relaxed_err:?}"
    );
  }

  #[test]
  fn emits_per_namespace_modules_with_cross_module_imports() {
    let mut mod_a_defs = BTreeMap::new();
    mod_a_defs.insert(
      Arc::from("helper"),
      TypedDef {
        ns: Arc::from("demo.a"),
        name: Arc::from("helper"),
        schema: Arc::new(CalcitTypeAnnotation::Number),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Const(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Number),
          kind: TypedExprKind::Literal(TypedLiteral::Number(41.0)),
        }),
      },
    );
    let mut mod_b_defs = BTreeMap::new();
    mod_b_defs.insert(
      Arc::from("answer"),
      TypedDef {
        ns: Arc::from("demo.b"),
        name: Arc::from("answer"),
        schema: Arc::new(CalcitTypeAnnotation::Number),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Const(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Number),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeAdd,
            args: vec![
              TypedExpr {
                ty: Arc::new(CalcitTypeAnnotation::Number),
                kind: TypedExprKind::GlobalRef {
                  ns: Arc::from("demo.a"),
                  def: Arc::from("helper"),
                  def_id: None,
                },
              },
              TypedExpr {
                ty: Arc::new(CalcitTypeAnnotation::Number),
                kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
              },
            ],
          },
        }),
      },
    );

    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from("demo.a"),
      TypedModule {
        namespace: Arc::from("demo.a"),
        defs: mod_a_defs,
      },
    );
    modules.insert(
      Arc::from("demo.b"),
      TypedModule {
        namespace: Arc::from("demo.b"),
        defs: mod_b_defs,
      },
    );
    let program = TypedProgram {
      modules,
      ..Default::default()
    };

    let per_module = emit_typed_modules_to_js(&program, &TypedJsEmitOptions::default()).expect("emit per-module JS");
    assert_eq!(per_module.len(), 2);
    assert!(per_module["demo.a"].contains("export const helper = 41;"));
    assert!(
      per_module["demo.b"].contains("import { helper as demo$dot_a__helper }")
        || per_module["demo.b"].contains("import { helper as demo$dota__helper }")
    );
    assert!(per_module["demo.b"].contains("from \"./demo.a.mjs\";"));

    // Also test single-bundle multi-module emission and execution in Node.
    let bundled = emit_typed_program_to_js(&program).expect("emit bundled multi-module JS");
    if let Some(stdout) = run_in_node(&bundled, "console.log(JSON.stringify(demo$dotb__answer));") {
      assert_eq!(stdout, "42");
    }
  }

  #[test]
  fn handles_shadowed_let_bindings_without_tdz_errors() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-js-shadow)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.shadow/main!) (:mode :native) (:reload-fn 'demo.shadow/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.shadow
    %{} 'FileEntry
      :defs $ {}
        'bump $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump (x)
            let
                x $ &+ x 10
                x $ &* x 2
              , x
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            bump 5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.shadow
"#;

    let ir = compile_and_lower_snapshot(snapshot_text, "demo.shadow", &["bump", "main!"]);
    let js = emit_typed_program_to_js(&ir).expect("emit typed JS");

    // (5 + 10) * 2 = 30
    if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
      assert_eq!(stdout, "30");
    }
  }

  #[test]
  fn mangles_reserved_words_and_special_characters_deterministically() {
    assert_eq!(mangle_ident("default"), "_default");
    assert_eq!(mangle_ident("class"), "_class");
    assert_eq!(mangle_ident("main!"), "main$bang");
    assert_eq!(mangle_ident("empty?"), "empty$q");
    assert_eq!(mangle_ident("*counter"), "_$starcounter");
    assert_eq!(mangle_ident("1st"), "_1st");
  }

  #[test]
  fn evaluates_proc_arguments_once_for_helper_routed_procs() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-js-single-eval)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.evalonce/main!) (:mode :native) (:reload-fn 'demo.evalonce/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.evalonce
    %{} 'FileEntry
      :defs $ {}
        '*calls $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *calls 0
          :examples $ []
          :schema $ quote $ Ref Number
        'next-idx! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn next-idx! ()
            let
                c $ &atom:deref *calls
              reset! *calls (&+ c 1)
              , c
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _a $ &number:fract (&+ (next-idx!) 0.5)
                _b $ &str:contains? |abc (next-idx!)
                _c $ &list:contains? ([] 10 20 30) (next-idx!)
              &atom:deref *calls
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.evalonce
"#;

    let ir = compile_and_lower_snapshot(snapshot_text, "demo.evalonce", &["*calls", "next-idx!", "main!"]);
    let js = emit_typed_program_to_js(&ir).expect("emit typed JS");
    assert!(js.contains("$fract("));
    assert!(js.contains("$strContains("));
    assert!(js.contains("$listContains("));

    // Each of the 3 procs must evaluate `next-idx!()` exactly once => total 3 calls.
    if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
      assert_eq!(stdout, "3");
    }
  }

  #[test]
  fn emits_and_executes_stdlib_hofs_deref_slice_and_strings() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-js-stdlib)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.stdlib/main!) (:mode :native) (:reload-fn 'demo.stdlib/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.stdlib
    %{} 'FileEntry
      :defs $ {}
        '*state $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *state 5
          :examples $ []
          :schema $ quote $ Ref Number
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                init-val $ deref *state
                _ $ reset! *state (+ init-val 10)
                cur-val $ .deref *state
                nums $ concat ([] 1 2) ([] 3 4 5)
                mapped $ map nums $ fn (x) (* x 2)
                filtered $ filter mapped $ fn (x) (> x 4)
                sliced $ slice filtered 0 (Some 2)
                summed $ reduce sliced 0 +
                tag-set $ map (#{} 1 2 3) $ fn (x) (+ x 10)
                kept-set $ filter tag-set $ fn (x) (>= x 12)
                text $ slice (trim "|__hello-world__" "|_") 0 (Some 5)
                joined $ join-string ([] text |ok) |:
                all-pos $ if (and (every? sliced (fn (x) (> x 0))) (any? sliced (fn (x) (= x 8)))) 1 0
              + cur-val summed (count kept-set) (count joined) all-pos
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.stdlib
"#;

    let ir = compile_and_lower_snapshot(snapshot_text, "demo.stdlib", &["*state", "main!"]);
    let js = emit_typed_program_to_js(&ir).expect("emit stdlib typed JS");

    // Expected calculation:
    // cur-val = 5 + 10 = 15
    // nums = [1, 2, 3, 4, 5] -> mapped = [2, 4, 6, 8, 10] -> filtered = [6, 8, 10]
    // sliced = [6, 8] -> summed = 14
    // tag-set = #{11, 12, 13} -> kept-set = #{12, 13} -> count = 2
    // text = "hello", joined = "hello:ok" -> count = 8
    // all-pos = 1
    // total = 15 + 14 + 2 + 8 + 1 = 40
    if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
      assert_eq!(stdout, "40");
    }
  }

  #[test]
  fn emits_and_executes_js_host_boundaries_and_enforces_js_cast_checks() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-js-ffi-unit)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ffi/main!) (:mode :js) (:reload-fn 'demo.ffi/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.ffi
    %{} 'FileEntry
      :defs $ {}
        'BoxHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal BoxHost (:target :node)
            :names $ {} (:invoke-cb! |invokeCb)
            :tag-name 'String
            .invoke-cb! $ Fn BoxHost JsCallable (-> Number)
          :examples $ []
          :schema $ quote Trait
        'new-box-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn new-box-host (tag-name) (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(tagName) => ({ tagName, invokeCb(cb) { return cb(6); } })")
          :schema $ quote $ Fn String (-> JsObject) (:features :js-ffi)
        'new-cb $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn new-cb () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => (x) => x * 7")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'cast-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn cast-box (raw)
            js-cast raw BoxHost
          :examples $ []
          :schema $ quote $ Fn JsObject (-> BoxHost) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                box-host $ cast-box (new-box-host |ab-cd)
                cb $ js-callable (new-cb)
                n1 $ .invoke-cb! box-host cb
                upper $ .to-upper-case (js-string (.-tag-name box-host))
                rep $ .replace (js-string upper) |- |:
                c0 $ match (.char-code-at (js-string rep) 0)
                  (:some c) c
                  (:none) 0
                c-oob $ match (.char-code-at (js-string rep) 99)
                  (:some c) c
                  (:none) 3
                typeof-bonus $ if (= (js/typeof cb) |function) 5 0
              + n1 c0 c-oob (count rep) typeof-bonus
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ffi
"#;

    let ir = compile_and_lower_snapshot(
      snapshot_text,
      "demo.ffi",
      &["BoxHost", "new-box-host", "new-cb", "cast-box", "main!"],
    );
    assert!(
      !calcit_core::typed_ir::audit_static_core_ir(&ir).is_clean_static_core(),
      "pure static-core audit must reject :js-ffi boundaries"
    );
    assert!(
      audit_typed_js_target_ir(&ir).is_clean_static_core(),
      "typed JS target audit must accept authorized :js-ffi boundaries"
    );

    let js = emit_typed_program_to_js(&ir).expect("emit :js-ffi typed JS");
    // n1 = 42, upper = "AB-CD", rep = "AB:CD" (len 5), c0 = 65 ('A'), c-oob = 3, typeof-bonus = 5
    // total = 42 + 65 + 3 + 5 + 5 = 120
    let driver = r#"
const result = main$bang();
let rejectedUint8 = false;
try { cast_box(new Uint8Array([1, 2])); } catch (e) { rejectedUint8 = /Buffer\/Uint8Array/.test(String(e)); }
let rejectedMissing = false;
try { cast_box({ tagName: "x" }); } catch (e) { rejectedMissing = /invokeCb/.test(String(e)); }
console.log(JSON.stringify({ result, rejectedUint8, rejectedMissing }));
"#;
    if let Some(stdout) = run_in_node(&js, driver) {
      assert_eq!(stdout, r#"{"result":120,"rejectedUint8":true,"rejectedMissing":true}"#);
    }
  }

  #[test]
  fn emits_reactive_defref_watches_and_index_mjs_lifecycle_bundle() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-js-lifecycle-watch)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.store/main!) (:mode :js) (:reload-fn 'demo.store/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.store
    %{} 'FileEntry
      :defs $ {}
        '*count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *count 10
          :examples $ []
          :schema $ quote $ Ref Number
        '*deltas $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *deltas ([])
          :examples $ []
          :schema $ quote $ Ref (List Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ add-watch! *count :delta $ fn (next-val prev-val)
                  hint-fn $ Fn Number Number (-> Unit) (:features :state)
                  reset! *deltas (append (deref *deltas) (- next-val prev-val))
                  , &unit
                v1 $ swap! *count + 5
                v2 $ swap! *count * 2
              + v1 v2 (reduce (.deref *deltas) 0 +)
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! ()
            let
                _ $ remove-watch! *count :delta
                v3 $ swap! *count + 7
              + v3 (reduce (.deref *deltas) 0 +)
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.store
"#;

    let ir = compile_and_lower_snapshot(snapshot_text, "demo.store", &["*count", "*deltas", "main!", "reload!"]);
    let out_dir = tempfile::tempdir().expect("create temp emit dir");
    let written = emit_typed_js_to_dir(&ir, "demo.store", "main!", out_dir.path(), &TypedJsEmitOptions::default())
      .expect("emit_typed_js_to_dir should succeed");

    let index_mjs = out_dir.path().join("index.mjs");
    let main_mjs = out_dir.path().join("main.mjs");
    assert!(written.contains(&index_mjs), "expected index.mjs in {written:?}");
    assert!(written.contains(&main_mjs), "expected main.mjs in {written:?}");

    let index_src = std::fs::read_to_string(&index_mjs).expect("read index.mjs");
    assert!(index_src.contains("export function main_$x_"), "got:\n{index_src}");
    assert!(index_src.contains("export function reload_$x_"), "got:\n{index_src}");
    assert!(index_src.contains("/* @vite-ignore */"), "got:\n{index_src}");
    assert!(
      !index_src.contains("\"node:fs\"") && !index_src.contains("\"node:url\""),
      "index.mjs must not contain static node:* import string literals that trip browser bundlers:\n{index_src}"
    );

    let check = Command::new("node").arg("--version").output();
    if check.is_ok_and(|o| o.status.success()) {
      // 1. Direct execution `node index.mjs`:
      // *count: 10 -> 15 (delta 5) -> 30 (delta 15), deltas = [5, 15] (sum 20)
      // v1 + v2 + sum(deltas) = 15 + 30 + 20 = 65
      let direct = Command::new("node").arg(&index_mjs).output().expect("run node index.mjs");
      assert!(
        direct.status.success(),
        "node index.mjs failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&direct.stdout),
        String::from_utf8_lossy(&direct.stderr)
      );
      assert_eq!(String::from_utf8_lossy(&direct.stdout).trim(), "65");

      // 2. Lifecycle ESM import (`main_$x_` then `reload_$x_`) without double-executing on import:
      // After `main_$x_()`: *count = 30, *deltas = [5, 15] => 65
      // `reload_$x_()` removes watch `:delta`, swaps *count + 7 => 37, *deltas stays [5, 15] (sum 20) => 57
      let driver_path = out_dir.path().join("driver.mjs");
      std::fs::write(
        &driver_path,
        r#"import { main_$x_, reload_$x_ } from "./index.mjs";
import { _$starcount } from "./demo.store.mjs";
const beforeMain = _$starcount.value;
const initRes = main_$x_();
let dupErr = false;
try {
  // Re-calling main_$x_ without removing `:delta` must fail with duplicate watch key error!
  main_$x_();
} catch (e) {
  dupErr = String(e).includes("already existed");
}
const reloadRes = reload_$x_();
let missingErr = false;
try {
  reload_$x_();
} catch (e) {
  missingErr = String(e).includes("not found");
}
console.log(JSON.stringify({ beforeMain, initRes, dupErr, reloadRes, missingErr }));
"#,
      )
      .expect("write driver.mjs");
      let lifecycle = Command::new("node").arg(&driver_path).output().expect("run driver.mjs");
      assert!(
        lifecycle.status.success(),
        "node driver.mjs failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&lifecycle.stdout),
        String::from_utf8_lossy(&lifecycle.stderr)
      );
      assert_eq!(
        String::from_utf8_lossy(&lifecycle.stdout).trim(),
        r#"{"beforeMain":10,"initRes":65,"dupErr":true,"reloadRes":57,"missingErr":true}"#
      );
    }

    // 3. Explicit missing `options.reload_fn` returns a clear error.
    let bad_reload = emit_typed_js_to_dir(
      &ir,
      "demo.store",
      "main!",
      out_dir.path(),
      &TypedJsEmitOptions {
        reload_fn: Some("demo.store/does-not-exist!".to_owned()),
        ..TypedJsEmitOptions::default()
      },
    )
    .expect_err("missing reload_fn must error");
    assert!(
      bad_reload.iter().any(|e| e.contains("demo.store/does-not-exist!")),
      "got: {bad_reload:?}"
    );
  }

  #[test]
  fn emits_single_eval_helpers_and_anonymous_tuple_and_try_parse_float() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-js-helpers-unit)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.helpers/main!) (:mode :native) (:reload-fn 'demo.helpers/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.helpers
    %{} 'FileEntry
      :defs $ {}
        '*evals $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *evals 0
          :examples $ []
          :schema $ quote $ Ref Number
        'bump! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump! ()
            swap! *evals inc
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'make-adder! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-adder! ()
            let
                k $ bump!
              fn (x) (+ x k)
          :examples $ []
          :schema $ quote $ Fn (-> (Fn Number (-> Number))) (:features :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                mapped $ &list:map ([] 10 20 30) (make-adder!)
                has-target $ if (&list:includes? ([] 1 2 3 4) (bump!)) 1 0
                folded $ foldl ([] 1 2 3) 0 $ let ((_ (bump!))) +
                f1 $ match (&parse-float |12.5)
                  (:some v) v
                  (:none) 0
                f2 $ match (&parse-float |12abc)
                  (:some _v) 999
                  (:none) 4
                f3 $ match (parse-float |-3.5)
                  (:ok v) v
                  (:err _e) 0
              + (reduce mapped 0 +) has-target folded f1 f2 f3 (.deref *evals)
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.helpers
"#;

    let ir = compile_and_lower_snapshot(snapshot_text, "demo.helpers", &["*evals", "bump!", "make-adder!", "main!"]);
    let js = emit_typed_program_to_js(&ir).expect("emit helpers typed JS");
    // Expected:
    // 1. make-adder!() evaluated ONCE -> *evals = 1, mapped = [11, 21, 31] (sum = 63)
    // 2. &list:includes? target bump!() evaluated ONCE -> *evals = 2, 2 in [1,2,3,4] => has-target = 1
    // 3. foldl callback evaluated ONCE -> *evals = 3, folded = 6
    // 4. f1 = 12.5, f2 = 4 ("12abc" rejected!), f3 = -3.5, *evals = 3
    // total = 63 + 1 + 6 + 12.5 + 4 + (-3.5) + 3 = 86
    if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
      assert_eq!(stdout, "86");
    }
  }
}
