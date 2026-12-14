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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use base64::Engine as _;

use calcit_core::calcit::{CORE_NS, CalcitEnumDef, CalcitProc, CalcitStructDef, CalcitTrait};
use calcit_core::js_ffi_source::JsFfiSource;
use calcit_core::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedJsHostOp, TypedJsImportedBinding,
  TypedLiteral, TypedMatchArm, TypedMatchPattern, TypedModule, TypedParam, TypedProgram, TypedStructFieldUpdate, TypedTypeValue,
  audit_typed_def_for_js, audit_typed_js_target_ir, collect_reachable_typed_defs, validate_reachable_typed_js_target,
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
  let mut optimized = program.clone();
  let _ = calcit_core::typed_ir_opt::optimize_typed_program(&mut optimized);
  let program = &optimized;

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
  let prefix_lines = crate::emit_js::source_map::js_line_slices(&out).len() - 1;
  out.push_str(&body);
  if !ctx.ffi_line_mappings.is_empty() {
    out.push_str(&crate::emit_js::source_map::source_map_comment(
      "bundle.mjs",
      prefix_lines,
      &ctx.ffi_line_mappings,
    ));
  }
  Ok(out)
}

struct EmittedJsModule {
  js_code: String,
  source_map_json: Option<String>,
}

/// Compile each namespace in a [`TypedProgram`] into its own ES Module string,
/// keyed by namespace name in deterministic order.
pub fn emit_typed_modules_to_js(
  program: &TypedProgram,
  options: &TypedJsEmitOptions,
) -> Result<BTreeMap<Arc<str>, String>, Vec<String>> {
  emit_typed_modules_to_js_internal(program, options, None, None, false)
    .map(|modules| modules.into_iter().map(|(ns, m)| (ns, m.js_code)).collect())
}

fn emit_typed_modules_to_js_internal(
  program: &TypedProgram,
  options: &TypedJsEmitOptions,
  unreached_wasm_imports: Option<&HashSet<(Arc<str>, Arc<str>)>>,
  reachable_defs: Option<&BTreeSet<(Arc<str>, Arc<str>)>>,
  shared_runtime: bool,
) -> Result<BTreeMap<Arc<str>, EmittedJsModule>, Vec<String>> {
  if options.strict_audit && reachable_defs.is_none() {
    check_static_core_audit(program)?;
  }

  let mut results = BTreeMap::new();
  let mut all_errors = Vec::new();
  let mut emitted_by_ns: BTreeMap<Arc<str>, HashSet<Arc<str>>> = BTreeMap::new();
  let mut imports_by_ns = Vec::new();

  for (ns, module) in &program.modules {
    let mut ctx = EmitContext::new(program, false, Some(ns.clone()));
    ctx.unreached_wasm_imports = unreached_wasm_imports;
    ctx.reachable_defs = reachable_defs;
    let mut body = String::new();
    let emitted_defs = emit_module_definitions(module, &mut ctx, &mut body);
    emitted_by_ns.insert(ns.clone(), emitted_defs.clone());
    imports_by_ns.push((ns.clone(), ctx.external_imports.clone()));

    if !ctx.errors.is_empty() {
      all_errors.extend(ctx.errors);
      continue;
    }

    if ns.as_ref() == CORE_NS && options.include_runtime_preamble {
      append_filtered_core_shim_exports(&emitted_defs, &mut body);
    }

    let used_runtime_helpers = if options.include_runtime_preamble && shared_runtime {
      collect_used_runtime_helpers(&body)
    } else {
      Vec::new()
    };

    let mut out = String::new();
    let _ = writeln!(out, "// namespace: {ns}");
    if !used_runtime_helpers.is_empty() {
      let _ = writeln!(out, "import {{ {} }} from \"./$runtime.mjs\";", used_runtime_helpers.join(", "));
    }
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
    if !used_runtime_helpers.is_empty()
      || !ctx.js_module_imports.is_empty()
      || !ctx.external_imports.is_empty()
      || !ctx.side_effect_imports.is_empty()
    {
      out.push('\n');
    }
    if options.include_runtime_preamble && !shared_runtime {
      out.push_str(RUNTIME_PREAMBLE);
      out.push('\n');
    }
    let prefix_lines = crate::emit_js::source_map::js_line_slices(&out).len() - 1;
    out.push_str(&body);
    let source_map_json = if !ctx.ffi_line_mappings.is_empty() {
      let file_name = format!("{}.mjs", mangle_file_stem(ns));
      let raw_json = crate::emit_js::source_map::source_map_json(&file_name, prefix_lines, &ctx.ffi_line_mappings);
      let encoded = base64::engine::general_purpose::STANDARD.encode(&raw_json);
      let _ = writeln!(out, "\n//# sourceMappingURL=data:application/json;base64,{encoded}");
      Some(raw_json)
    } else {
      None
    };
    results.insert(
      ns.clone(),
      EmittedJsModule {
        js_code: out,
        source_map_json,
      },
    );
  }

  for (ns, ext_imports) in &imports_by_ns {
    for (dep_ns, dep_defs) in ext_imports {
      if dep_ns.as_ref() == CORE_NS {
        continue;
      }
      if let Some(dep_emitted) = emitted_by_ns.get(dep_ns) {
        for dep_def in dep_defs {
          if !dep_emitted.contains(dep_def) {
            all_errors.push(format!(
              "{ns}: imports `{dep_ns}/{dep_def}` which was omitted by JavaScript target validation"
            ));
          }
        }
      }
    }
  }

  if !all_errors.is_empty() {
    return Err(all_errors);
  }
  Ok(results)
}

struct PreparedTypedJsProgram<'a> {
  entry_def: &'a TypedDef,
  reload_target: Option<(&'a str, &'a str, &'a TypedDef)>,
  pruned_program: TypedProgram,
  modules: BTreeMap<Arc<str>, EmittedJsModule>,
}

fn prepare_typed_js_program<'a>(
  program: &'a TypedProgram,
  init_ns: &'a str,
  init_def: &'a str,
  options: &'a TypedJsEmitOptions,
) -> Result<PreparedTypedJsProgram<'a>, Vec<String>> {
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
  let mut entry_roots: Vec<(&str, &str)> = vec![(init_ns, init_def)];
  if let Some((r_ns, r_def, _)) = reload_target
    && (r_ns != init_ns || r_def != init_def)
  {
    entry_roots.push((r_ns, r_def));
  }
  let reachable_modules = collect_reachable_modules(program, init_ns, reload_target.as_ref().map(|(r_ns, _, _)| *r_ns));
  let mut pruned_program = TypedProgram {
    modules: program
      .modules
      .iter()
      .filter(|(ns, _)| reachable_modules.contains(ns.as_ref()))
      .map(|(k, v)| (k.clone(), v.clone()))
      .collect(),
    external_schemas: program.external_schemas.clone(),
  };
  if options.strict_audit {
    validate_reachable_typed_js_target(&pruned_program, &entry_roots)?;
  }
  let _ = calcit_core::typed_ir_opt::optimize_typed_program(&mut pruned_program);
  let reachable_defs = collect_reachable_typed_defs(&pruned_program, &entry_roots);
  let unreached_wasm_imports = collect_unreached_wasm_imports(
    &pruned_program,
    init_ns,
    init_def,
    reload_target.as_ref().map(|(r_ns, r_def, _)| (*r_ns, *r_def)),
  );
  let modules =
    emit_typed_modules_to_js_internal(&pruned_program, options, Some(&unreached_wasm_imports), Some(&reachable_defs), true)?;
  Ok(PreparedTypedJsProgram {
    entry_def,
    reload_target,
    pruned_program,
    modules,
  })
}

/// Validate reachable Typed Core JS target rules and dry-run ES Module codegen
/// from `init_ns/init_def` (plus optional `options.reload_fn`) without creating
/// directories or writing any files.
pub fn check_typed_js_emission(
  program: &TypedProgram,
  init_ns: &str,
  init_def: &str,
  options: &TypedJsEmitOptions,
) -> Result<(), Vec<String>> {
  prepare_typed_js_program(program, init_ns, init_def, options).map(|_| ())
}

/// Emit a [`TypedProgram`] into a shared `./$runtime.mjs`, per-namespace `.mjs`
/// (and `.mjs.map`) files, a synchronous `index.mjs` lifecycle entry bundle
/// (exporting `main_$x_` and optional `reload_$x_`), and a `main.mjs` CLI runner
/// inside `emit_path`, writing only modified files and cleaning up removed
/// namespace artifacts. Returns the written file paths in deterministic order.
pub fn emit_typed_js_to_dir(
  program: &TypedProgram,
  init_ns: &str,
  init_def: &str,
  emit_path: &Path,
  options: &TypedJsEmitOptions,
) -> Result<Vec<PathBuf>, Vec<String>> {
  let PreparedTypedJsProgram {
    entry_def,
    reload_target,
    pruned_program,
    modules,
  } = prepare_typed_js_program(program, init_ns, init_def, options)?;

  std::fs::create_dir_all(emit_path).map_err(|e| {
    vec![format!(
      "failed to prepare JavaScript output directory {}: {e}",
      emit_path.display()
    )]
  })?;

  let mut planned_writes: Vec<(PathBuf, Vec<u8>)> = Vec::with_capacity(modules.len() * 2 + 4);
  let mut active_files: HashSet<PathBuf> = HashSet::with_capacity(modules.len() * 2 + 4);

  if options.include_runtime_preamble {
    let runtime_path = emit_path.join("$runtime.mjs");
    planned_writes.push((runtime_path.clone(), shared_runtime_mjs().as_bytes().to_vec()));
    active_files.insert(runtime_path);
  }

  for (ns, emitted_mod) in &modules {
    let stem = mangle_file_stem(ns);
    let file_path = emit_path.join(format!("{stem}.mjs"));
    planned_writes.push((file_path.clone(), emitted_mod.js_code.as_bytes().to_vec()));
    active_files.insert(file_path);
    if let Some(map_json) = &emitted_mod.source_map_json {
      let map_path = emit_path.join(format!("{stem}.mjs.map"));
      planned_writes.push((map_path.clone(), map_json.as_bytes().to_vec()));
      active_files.insert(map_path);
    }
    if stem != ns.as_ref() && !ns.contains(['/', '\\']) && !matches!(ns.as_ref(), "index" | "main" | "$runtime") {
      let literal_ns_path = emit_path.join(format!("{ns}.mjs"));
      let reexport_js = format!("// namespace: {ns}\nexport * from {};\n", js_string(&format!("./{stem}.mjs")));
      planned_writes.push((literal_ns_path.clone(), reexport_js.into_bytes()));
      active_files.insert(literal_ns_path);
    }
  }
  if !modules.contains_key(CORE_NS) {
    let core_path = emit_path.join("calcit.core.mjs");
    let mut core_js = String::from("// namespace: calcit.core\n");
    if options.include_runtime_preamble {
      let used_rt = collect_used_runtime_helpers(CORE_SHIM_EXPORTS);
      if !used_rt.is_empty() {
        let _ = writeln!(core_js, "import {{ {} }} from \"./$runtime.mjs\";\n", used_rt.join(", "));
      }
      core_js.push_str(CORE_SHIM_EXPORTS);
    } else {
      core_js.push_str("export {};\n");
    }
    planned_writes.push((core_path.clone(), core_js.into_bytes()));
    active_files.insert(core_path);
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

    let entry_is_async = matches!(&entry_def.kind, TypedDefKind::Function(f) if f.is_async);
    let direct_invoke_body = if entry_is_async {
      "  Promise.resolve(main_$x_()).then((__result) => {\n    if (__result !== undefined) {\n      console.log(__result);\n    }\n  });\n"
    } else {
      "  const __result = main_$x_();\n  if (__result !== undefined) {\n    console.log(__result);\n  }\n"
    };
    let index_js = format!(
      "// Calcit Typed Core IR — entry bundle for {init_ns}/{init_def}\n\
       {impl_imports}\
       {index_imports}\n\
       {lifecycle_exports}\n\
       const __isDirectNodeRun = (() => {{\n\
       \x20\x20const proc = globalThis.process;\n\
       \x20\x20if (typeof proc !== \"object\" || proc === null || !Array.isArray(proc.argv)) return false;\n\
       \x20\x20const entryArg = proc.argv[1];\n\
       \x20\x20if (typeof entryArg !== \"string\" || entryArg.length === 0 || typeof import.meta?.url !== \"string\") return false;\n\
       \x20\x20try {{\n\
       \x20\x20\x20\x20let selfPath = decodeURIComponent(new URL(import.meta.url).pathname);\n\
       \x20\x20\x20\x20if (/^\\/[A-Za-z]:\\//.test(selfPath)) selfPath = selfPath.slice(1);\n\
       \x20\x20\x20\x20const raw = entryArg.replace(/\\\\/g, \"/\");\n\
       \x20\x20\x20\x20const base = typeof proc.cwd === \"function\" ? proc.cwd().replace(/\\\\/g, \"/\") : \"\";\n\
       \x20\x20\x20\x20const joined = raw.startsWith(\"/\") || /^[A-Za-z]:\\//.test(raw) ? raw : `${{base}}/${{raw}}`;\n\
       \x20\x20\x20\x20const segs = [];\n\
       \x20\x20\x20\x20for (const part of joined.split(\"/\")) {{\n\
       \x20\x20\x20\x20\x20\x20if (part === \"\" || part === \".\") continue;\n\
       \x20\x20\x20\x20\x20\x20if (part === \"..\") segs.pop();\n\
       \x20\x20\x20\x20\x20\x20else segs.push(part);\n\
       \x20\x20\x20\x20}}\n\
       \x20\x20\x20\x20const entryPath = (/^[A-Za-z]:$/.test(segs[0] ?? \"\") ? \"\" : \"/\") + segs.join(\"/\");\n\
       \x20\x20\x20\x20const stripPrivate = (p) => (p.startsWith(\"/private/\") ? p.slice(\"/private\".length) : p);\n\
       \x20\x20\x20\x20return stripPrivate(selfPath) === stripPrivate(entryPath);\n\
       \x20\x20}} catch {{\n\
       \x20\x20\x20\x20return false;\n\
       \x20\x20}}\n\
       }})();\n\
       if (__isDirectNodeRun) {{\n\
       {direct_invoke_body}}}\n"
    );
    let index_path = emit_path.join("index.mjs");
    planned_writes.push((index_path.clone(), index_js.into_bytes()));
    active_files.insert(index_path);
  }

  if entry_stem != "main" {
    let entry_is_async = matches!(&entry_def.kind, TypedDefKind::Function(f) if f.is_async);
    let runner_js = if entry_stem != "index" {
      let main_call = if entry_is_async { "await main_$x_()" } else { "main_$x_()" };
      format!(
        "// Calcit Typed Core IR — entry runner for {init_ns}/{init_def}\n\
         import {{ main_$x_ }} from \"./index.mjs\";\n\n\
         const __result = {main_call};\n\
         if (__result !== undefined) {{\n\
         \x20\x20console.log(__result);\n\
         }}\n"
      )
    } else {
      let entry_ident = mangle_ident(init_def);
      let invoke = match &entry_def.kind {
        TypedDefKind::Function(f) if f.is_async => "const __result = await __calcit_entry();\n",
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
    planned_writes.push((runner_path.clone(), runner_js.into_bytes()));
    active_files.insert(runner_path);
  }

  for (path, _) in &planned_writes {
    if path.is_dir() {
      return Err(vec![format!("failed to write {}: path is a directory", path.display())]);
    }
  }

  let mut written = Vec::with_capacity(planned_writes.len());
  for (path, bytes) in planned_writes {
    if write_file_if_changed(&path, &bytes).map_err(|e| vec![e])? {
      written.push(path);
    }
  }

  cleanup_stale_namespace_artifacts(emit_path, &active_files);

  Ok(written)
}

fn write_file_if_changed(path: &Path, content: &[u8]) -> Result<bool, String> {
  if let Ok(existing) = std::fs::read(path)
    && existing == content
  {
    return Ok(false);
  }
  std::fs::write(path, content).map_err(|e| format!("failed to write {}: {e}", path.display()))?;
  Ok(true)
}

fn file_starts_with_namespace_header(path: &Path) -> bool {
  let Ok(mut file) = std::fs::File::open(path) else {
    return false;
  };
  let mut prefix = [0_u8; 16];
  let Ok(read_len) = file.read(&mut prefix) else {
    return false;
  };
  prefix[..read_len].starts_with(b"// namespace: ")
}

fn is_generated_calcit_source_map(path: &Path) -> bool {
  std::fs::read_to_string(path).is_ok_and(|s| s.contains("\"calcit://"))
}

fn cleanup_stale_namespace_artifacts(emit_path: &Path, active_files: &HashSet<PathBuf>) {
  let Ok(entries) = std::fs::read_dir(emit_path) else {
    return;
  };
  for entry in entries.flatten() {
    let Ok(file_type) = entry.file_type() else {
      continue;
    };
    if !file_type.is_file() {
      continue;
    }
    let path = entry.path();
    if active_files.contains(&path) {
      continue;
    }
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
      continue;
    };
    if matches!(
      file_name,
      "$runtime.mjs"
        | "calcit.core.mjs"
        | "calcit.core.mjs.map"
        | "index.mjs"
        | "main.mjs"
        | "calcit.build-errors.mjs"
        | "compile-errors.mjs"
    ) {
      continue;
    }
    if file_name.ends_with(".mjs") {
      if file_starts_with_namespace_header(&path) {
        let _ = std::fs::remove_file(&path);
        let map_path = emit_path.join(format!("{file_name}.map"));
        if !active_files.contains(&map_path) && map_path.is_file() && is_generated_calcit_source_map(&map_path) {
          let _ = std::fs::remove_file(&map_path);
        }
      }
    } else if let Some(mjs_name) = file_name.strip_suffix(".map")
      && mjs_name.ends_with(".mjs")
    {
      let mjs_path = emit_path.join(mjs_name);
      if (!mjs_path.exists() || file_starts_with_namespace_header(&mjs_path)) && is_generated_calcit_source_map(&path) {
        let _ = std::fs::remove_file(&path);
      }
    }
  }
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

fn collect_reachable_modules(program: &TypedProgram, init_ns: &str, reload_ns: Option<&str>) -> HashSet<String> {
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

fn extract_shape_json_nominal_ids(shape_json: &str) -> Vec<String> {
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

fn extract_audit_owner(entry: &str) -> &str {
  entry
    .split(" [")
    .next()
    .and_then(|head| head.split(" @").next())
    .and_then(|head| head.split(" ~@").next())
    .unwrap_or(entry)
}

fn check_static_core_audit(program: &TypedProgram) -> Result<(), Vec<String>> {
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

#[derive(Clone)]
struct RecurTarget {
  fixed_params: Vec<(String, bool)>,
  rest_param: Option<String>,
}

impl RecurTarget {
  fn contains_ident(&self, ident: &str) -> bool {
    self.fixed_params.iter().any(|(n, _)| n == ident) || self.rest_param.as_deref() == Some(ident)
  }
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
  /// Active tail-recursion parameter metadata for the innermost `TypedFn` loop, if any.
  recur_params: Option<RecurTarget>,
  /// Lexical bindings currently in scope in enclosing blocks/functions, used to
  /// avoid JS Temporal Dead Zone errors when `let` shadows an outer name.
  in_scope: HashSet<String>,
  /// Per-local `(sym, idx)` JS identifier overrides used when an inner binding
  /// shadows an active tail-`recur` loop parameter.
  local_renames: BTreeMap<(Arc<str>, u16), String>,
  /// Same-module definitions referenced while shadowed by a local binding.
  self_aliases: BTreeSet<Arc<str>>,
  /// In directory-bundle mode (`emit_typed_js_to_dir`), unreferenced `WasmImport`
  /// definitions emit a throwing stub so unrelated host imports in the same
  /// namespace do not block JS compilation of static-core entrypoints.
  unreached_wasm_imports: Option<&'a HashSet<(Arc<str>, Arc<str>)>>,
  reachable_defs: Option<&'a BTreeSet<(Arc<str>, Arc<str>)>>,
  ffi_line_mappings: Vec<crate::emit_js::source_map::FfiLineMapping>,
  tracked_out_bytes: usize,
  tracked_out_lines: usize,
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
      local_renames: BTreeMap::new(),
      self_aliases: BTreeSet::new(),
      unreached_wasm_imports: None,
      reachable_defs: None,
      ffi_line_mappings: Vec::new(),
      tracked_out_bytes: 0,
      tracked_out_lines: 0,
    }
  }

  fn current_generated_line(&mut self, out: &str) -> usize {
    if out.len() < self.tracked_out_bytes {
      self.tracked_out_bytes = 0;
      self.tracked_out_lines = 0;
    }
    if out.len() > self.tracked_out_bytes {
      let split_crlf = self.tracked_out_bytes > 0
        && out.as_bytes()[self.tracked_out_bytes - 1] == b'\r'
        && out.as_bytes()[self.tracked_out_bytes] == b'\n';
      let delta = &out[self.tracked_out_bytes..];
      let added = crate::emit_js::source_map::js_line_slices(delta).len() - 1;
      self.tracked_out_lines += if split_crlf { added.saturating_sub(1) } else { added };
      self.tracked_out_bytes = out.len();
    }
    self.tracked_out_lines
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

  fn resolve_local(&self, sym: &Arc<str>, idx: u16) -> String {
    if let Some(renamed) = self.local_renames.get(&(sym.clone(), idx)) {
      renamed.clone()
    } else {
      mangle_ident(sym)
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
        let ident = mangle_ident(def);
        if self.in_scope.contains(&ident) {
          self.self_aliases.insert(def.clone());
          format!("$self_{ident}")
        } else {
          ident
        }
      } else if self.program.modules.contains_key(ns.as_ref()) || ns.as_ref() == CORE_NS {
        self.external_imports.entry(ns.clone()).or_default().insert(def.clone());
        mangle_qualified_ident(ns, def)
      } else {
        self.push_error(format!("unsupported reference `{ns}/{def}` in typed-ir JS codegen"));
        "undefined".to_owned()
      }
    } else if self.multi_module {
      mangle_qualified_ident(ns, def)
    } else {
      mangle_ident(def)
    }
  }
}

/// Emit all definitions in a [`TypedModule`] in a declaration-safe order:
/// traits -> structs/enums -> functions -> impls -> topologically ordered constants & global refs.
fn emit_module_definitions(module: &TypedModule, ctx: &mut EmitContext<'_>, out: &mut String) -> HashSet<Arc<str>> {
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

  let mut value_defs = Vec::with_capacity(consts.len() + refs.len());
  value_defs.extend(refs);
  value_defs.extend(consts);
  let (ordered_values, init_cycles) = topo_sort_module_value_defs_checked(&module.namespace, &module.defs, value_defs);
  for cycle in init_cycles {
    let all_reachable = cycle.iter().all(|name| {
      ctx
        .reachable_defs
        .is_none_or(|reached| reached.contains(&(module.namespace.clone(), name.clone())))
    });
    if all_reachable {
      let rendered: Vec<&str> = cycle.iter().map(AsRef::as_ref).collect();
      ctx.push_error(format!(
        "ambiguous or cyclic module value initialization in `{}` involving: {}",
        module.namespace,
        rendered.join(" -> ")
      ));
    }
  }

  let policy_allows_js_ffi = matches!(
    calcit_core::program::active_feature_policy("js-ffi"),
    calcit_core::snapshot::FeaturePolicy::Allow
  );
  let mut emitted_defs: HashSet<Arc<str>> = HashSet::new();

  for def in traits.into_iter().chain(types).chain(fns).chain(impls).chain(ordered_values) {
    let is_reachable = ctx
      .reachable_defs
      .is_none_or(|reached| reached.contains(&(def.ns.clone(), def.name.clone())));
    let is_unreached_wasm_import = matches!(
      &def.kind,
      TypedDefKind::Function(f) if matches!(f.export_kind, TypedExportKind::WasmImport { .. })
    ) && !is_reachable;
    if !is_reachable && !is_unreached_wasm_import && audit_typed_def_for_js(def, policy_allows_js_ffi).is_err() {
      continue;
    }
    if is_reachable {
      let before_len = out.len();
      emit_typed_def(def, ctx, out);
      if out.len() > before_len {
        emitted_defs.insert(def.name.clone());
      }
    } else {
      let saved_js_imports = ctx.js_module_imports.clone();
      let saved_ext_imports = ctx.external_imports.clone();
      let saved_side_effects = ctx.side_effect_imports.clone();
      let saved_self_aliases = ctx.self_aliases.clone();
      let saved_err_len = ctx.errors.len();
      let saved_ffi_len = ctx.ffi_line_mappings.len();
      let saved_tracked_bytes = ctx.tracked_out_bytes;
      let saved_tracked_lines = ctx.tracked_out_lines;
      let saved_out_len = out.len();
      emit_typed_def(def, ctx, out);
      if ctx.errors.len() > saved_err_len {
        ctx.js_module_imports = saved_js_imports;
        ctx.external_imports = saved_ext_imports;
        ctx.side_effect_imports = saved_side_effects;
        ctx.self_aliases = saved_self_aliases;
        ctx.errors.truncate(saved_err_len);
        ctx.ffi_line_mappings.truncate(saved_ffi_len);
        ctx.tracked_out_bytes = saved_tracked_bytes;
        ctx.tracked_out_lines = saved_tracked_lines;
        out.truncate(saved_out_len);
      } else if out.len() > saved_out_len {
        emitted_defs.insert(def.name.clone());
      }
    }
  }

  for alias_def in &ctx.self_aliases {
    if emitted_defs.contains(alias_def) {
      let ident = mangle_ident(alias_def);
      let _ = writeln!(out, "const $self_{ident} = {ident};");
    }
  }

  if ctx.current_module_only.is_some() {
    let primary_names: HashSet<String> = emitted_defs.iter().map(|name| mangle_ident(name)).collect();
    let mut exported_aliases: HashSet<String> = HashSet::new();
    for def in module.defs.values() {
      if !emitted_defs.contains(&def.name) || calcit_core::util::string::has_ns_part(&def.name) {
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
  emitted_defs
}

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
fn topo_sort_module_value_defs<'a>(
  module_ns: &Arc<str>,
  module_defs: &BTreeMap<Arc<str>, TypedDef>,
  value_defs: Vec<&'a TypedDef>,
) -> Vec<&'a TypedDef> {
  topo_sort_module_value_defs_checked(module_ns, module_defs, value_defs).0
}

fn topo_sort_module_value_defs_checked<'a>(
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

fn emit_typed_def(def: &TypedDef, ctx: &mut EmitContext<'_>, out: &mut String) {
  ctx.current_ns = def.ns.clone();
  ctx.current_owner = format!("{}/{}", def.ns, def.name);
  let js_name = ctx.top_level_ident(&def.ns, &def.name);

  match &def.kind {
    TypedDefKind::TraitDef(trait_def) => {
      let expr_js = emit_trait_def_js(trait_def, &def.ns, &def.name);
      let _ = writeln!(out, "export const {js_name} = {expr_js};");
    }
    TypedDefKind::StructDef(struct_def) => {
      let expr_js = emit_struct_def_js(struct_def, Some(&def.ns), Some(&def.name), false);
      let _ = writeln!(out, "export const {js_name} = {expr_js};\n$regStructDef({js_name});");
    }
    TypedDefKind::EnumDef(enum_def) => {
      let expr_js = emit_enum_def_js(enum_def, Some(&def.ns), Some(&def.name), false);
      let _ = writeln!(out, "export const {js_name} = {expr_js};\n$regEnumDef({js_name});");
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
      emit_js_ffi_function_def(def, js_name, source, modules, *target, ctx, out);
      return;
    }
  }

  let (params_str, param_names, recur_target) = format_fn_params(typed_fn);
  let has_recur = body_has_recur(&typed_fn.body);
  let prev_recur = ctx.recur_params.take();
  if has_recur {
    ctx.recur_params = Some(recur_target);
  }

  let async_kw = if typed_fn.is_async { "async " } else { "" };
  let record_defn_map = def.ns.as_ref() != CORE_NS;
  let generated_line = record_defn_map.then(|| ctx.current_generated_line(out));
  let fn_start_byte = out.len();
  let _ = writeln!(out, "export {async_kw}function {js_name}({params_str}) {{");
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

  if let Some(generated_line) = generated_line {
    let emitted_fn_code = out[fn_start_byte..].trim_end_matches('\n').to_owned();
    let source_content = format_calcit_defn_source(&def.ns, &def.name, typed_fn);
    let source_name = crate::emit_js::format_calcit_defn_source_uri(&def.ns, &def.name, &source_content);
    ctx.ffi_line_mappings.push(crate::emit_js::source_map::FfiLineMapping {
      generated_line,
      original_line: 0,
      original_first_column: 0,
      code: emitted_fn_code,
      source_name,
      source_content,
      symbol_name: Some(format!("{}/{}", def.ns, def.name)),
      line_only: true,
    });
  }

  ctx.in_scope = prev_scope;
  ctx.recur_params = prev_recur;
}

fn format_calcit_defn_source(ns: &str, def_name: &str, typed_fn: &TypedFn) -> String {
  if let Some(code) = calcit_core::program::lookup_def_code(ns, def_name)
    && let Ok(cirru_node) = calcit_core::data::cirru::calcit_to_cirru(&code)
  {
    let wrapped = calcit_core::calcit::Calcit::from(vec![calcit_core::calcit::Calcit::CirruQuote(cirru_node)]);
    if let Ok(calcit_core::calcit::Calcit::Str(formatted)) = calcit_core::builtins::meta::format_cirru(&[wrapped]) {
      let trimmed = formatted.trim_matches('\n');
      if !trimmed.is_empty() {
        return format!("{trimmed}\n");
      }
    }
  }
  let mut params: Vec<&str> = typed_fn.params.iter().map(|p| p.sym.as_ref()).collect();
  let rest_rendered;
  if let Some(rest) = &typed_fn.rest_param {
    rest_rendered = format!("& {}", rest.sym);
    params.push(&rest_rendered);
  }
  format!("defn {def_name} ({})\n", params.join(" "))
}

fn emit_impl_def(def: &TypedDef, js_name: &str, impl_def: &TypedImplDef, ctx: &mut EmitContext<'_>, out: &mut String) {
  let mut sorted_methods: Vec<(&str, String)> = impl_def
    .methods
    .iter()
    .map(|(method_tag, method_expr)| (method_tag.ref_str(), emit_expr(method_expr, ctx)))
    .collect();
  sorted_methods.sort_by(|a, b| a.0.cmp(b.0));
  let method_entries: Vec<String> = sorted_methods
    .iter()
    .map(|(name, val)| format!("{}: {val}", js_obj_literal_key(name)))
    .collect();
  let field_names_js: Vec<String> = sorted_methods.iter().map(|(name, _)| js_string(name)).collect();
  let origin_js = match &impl_def.origin {
    Some(t) => emit_trait_def_js(t, "", t.name.ref_str()),
    None => "null".to_owned(),
  };
  let origin_key = match &impl_def.origin {
    Some(t) => trait_cmp_key_js(t, "", t.name.ref_str()),
    None => "null".to_owned(),
  };
  let cmp_key_js = format!(
    "[{}, {}, [{}]]",
    js_string(impl_def.name.ref_str()),
    origin_key,
    field_names_js.join(", ")
  );

  let _ = writeln!(
    out,
    "export const {js_name} = $makeImplDef({}, {origin_js}, [{}], {cmp_key_js}, {{ {} }});",
    js_string(impl_def.name.ref_str()),
    field_names_js.join(", "),
    method_entries.join(", ")
  );

  // Register this impl in the runtime trait dispatch table so `dyn:box`,
  // `&trait-call`, and `.method` resolve cleanly on nominal values.
  let trait_label = impl_def
    .origin
    .as_ref()
    .map(|t| trait_id(t, &def.ns, t.name.ref_str()))
    .unwrap_or_else(|| impl_def.name.ref_str().to_owned());

  if let Some(qualified_type) = infer_impl_target_type_id(ctx.program, def, impl_def) {
    let type_short = qualified_type.rsplit_once('/').map(|(_, s)| s).unwrap_or(qualified_type.as_str());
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

fn infer_impl_target_type_id(program: &TypedProgram, def: &TypedDef, impl_def: &TypedImplDef) -> Option<String> {
  if let Some((type_short, _)) = def.name.split_once(':') {
    return Some(resolve_nominal_type_id(program, &def.ns, type_short));
  }
  for (_, method_expr) in &impl_def.methods {
    if let TypedExprKind::Lambda(f) = &method_expr.kind
      && let Some(self_param) = f.params.first()
    {
      use calcit_core::calcit::CalcitTypeAnnotation as T;
      let expanded = T::expand_schema_alias(&self_param.ty);
      match expanded.as_ref() {
        T::StructValue(s) | T::Struct(s, _) => return Some(struct_id(s, Some(&def.ns), None)),
        T::EnumValue(e) | T::Enum(e, _) => return Some(enum_id(e, Some(&def.ns), None)),
        T::TypeRef(name, _) => {
          let stripped = name.trim_start_matches('\'');
          if stripped.contains('/') {
            return Some(stripped.to_owned());
          }
          return Some(resolve_nominal_type_id(program, &def.ns, stripped));
        }
        _ => {}
      }
    }
  }
  if let Some(calcit_core::calcit::Calcit::List(items)) = calcit_core::program::lookup_def_code(&def.ns, &def.name)
    && let Some(target_node) = items.get(1)
  {
    match target_node {
      calcit_core::calcit::Calcit::Symbol { sym, .. } => {
        let stripped = sym.trim_start_matches('\'');
        if stripped.contains('/') {
          return Some(stripped.to_owned());
        }
        return Some(resolve_nominal_type_id(program, &def.ns, stripped));
      }
      calcit_core::calcit::Calcit::Import(imp) => {
        return Some(format!("{}/{}", imp.ns, imp.def));
      }
      _ => {}
    }
  }
  None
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

fn is_core_option_param_type(ty: &Arc<calcit_core::calcit::CalcitTypeAnnotation>) -> bool {
  use calcit_core::calcit::CalcitTypeAnnotation as T;
  let expanded = T::expand_schema_alias(ty);
  match expanded.as_ref() {
    T::Enum(e, _) | T::EnumValue(e) => {
      e.name().ref_str() == "Option"
        && e
          .definition_ref()
          .is_none_or(|r| matches!(r.as_ref(), "calcit.core/Option" | "Option"))
    }
    T::TypeRef(name, _) => matches!(name.trim_start_matches('\''), "Option" | "calcit.core/Option"),
    _ => false,
  }
}

fn format_fn_params(typed_fn: &TypedFn) -> (String, Vec<String>, RecurTarget) {
  let mut parts = Vec::with_capacity(typed_fn.params.len() + usize::from(typed_fn.rest_param.is_some()));
  let mut names = Vec::with_capacity(parts.capacity());
  let mut fixed_params = Vec::with_capacity(typed_fn.params.len());
  let mut discard_idx = 0usize;
  for param in &typed_fn.params {
    let name = if param.sym.as_ref() == "_" {
      let d = format!("$_discard_{discard_idx}");
      discard_idx += 1;
      d
    } else {
      mangle_local(param)
    };
    let is_opt = is_core_option_param_type(&param.ty);
    if is_opt {
      parts.push(format!("{name} = $none"));
    } else {
      parts.push(name.clone());
    }
    fixed_params.push((name.clone(), is_opt));
    names.push(name);
  }
  let mut rest_param = None;
  if let Some(rest) = &typed_fn.rest_param {
    let name = if rest.sym.as_ref() == "_" {
      format!("$_discard_{discard_idx}")
    } else {
      mangle_local(rest)
    };
    parts.push(format!("...{name}"));
    rest_param = Some(name.clone());
    names.push(name);
  }
  (parts.join(", "), names, RecurTarget { fixed_params, rest_param })
}

fn body_has_recur(exprs: &[TypedExpr]) -> bool {
  exprs.iter().any(expr_has_recur)
}

fn exprs_mutate_local(exprs: &[TypedExpr], target_param: &TypedParam) -> bool {
  exprs.iter().any(|e| expr_mutates_local(e, target_param))
}

fn expr_mutates_local(expr: &TypedExpr, target_param: &TypedParam) -> bool {
  match &expr.kind {
    TypedExprKind::JsHostBoundary(op) => {
      if let TypedJsHostOp::SetVar { target, .. } = op
        && matches!(&target.kind, TypedExprKind::Local { sym, idx } if *idx == target_param.idx && sym == &target_param.sym)
      {
        return true;
      }
      let mut hit = false;
      op.for_each_child(|child| {
        if !hit && expr_mutates_local(child, target_param) {
          hit = true;
        }
      });
      hit
    }
    TypedExprKind::Let { binding, init, body } => {
      if expr_mutates_local(init, target_param) {
        return true;
      }
      if binding.idx == target_param.idx && binding.sym == target_param.sym {
        false
      } else {
        exprs_mutate_local(body, target_param)
      }
    }
    TypedExprKind::Lambda(f) => {
      let shadowed = f
        .params
        .iter()
        .chain(f.rest_param.iter())
        .any(|p| p.idx == target_param.idx && p.sym == target_param.sym);
      !shadowed && exprs_mutate_local(&f.body, target_param)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_mutates_local(cond, target_param)
        || expr_mutates_local(then_branch, target_param)
        || expr_mutates_local(else_branch, target_param)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => exprs_mutate_local(xs, target_param),
    TypedExprKind::CallDynamic { callee, args } => expr_mutates_local(callee, target_param) || exprs_mutate_local(args, target_param),
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_mutates_local(receiver, target_param) || exprs_mutate_local(args, target_param)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_mutates_local(trait_ref, target_param)
        || expr_mutates_local(receiver, target_param)
        || exprs_mutate_local(args, target_param)
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_mutates_local(v, target_param)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_mutates_local(target, target_param),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_mutates_local(target, target_param) || updates.iter().any(|u| expr_mutates_local(&u.value, target_param))
    }
    TypedExprKind::EnumConstruct { payloads, .. } => exprs_mutate_local(payloads, target_param),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_mutates_local(scrutinee, target_param) || arms.iter().any(|a| expr_mutates_local(&a.body, target_param))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_mutates_local(k, target_param) || expr_mutates_local(v, target_param)),
    TypedExprKind::ResetRef { target, value } => expr_mutates_local(target, target_param) || expr_mutates_local(value, target_param),
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,
  }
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
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS
        && callee_def.as_ref() == "&try-catch"
        && let [thunk, handler] = args.as_slice()
        && let TypedExprKind::Lambda(f) = &thunk.kind
        && f.params.is_empty()
      {
        body_has_recur(&f.body) || expr_has_recur(handler)
      } else {
        args.iter().any(expr_has_recur)
      }
    }
    TypedExprKind::CallProc { args, .. } => args.iter().any(expr_has_recur),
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
      let raw_name = mangle_local(binding);
      let collides_recur = ctx.recur_params.as_ref().is_some_and(|rp| rp.contains_ident(&raw_name));
      let bind_name = if collides_recur { ctx.fresh_tmp(&raw_name) } else { raw_name };
      let prev_rename = if collides_recur {
        ctx.local_renames.insert((binding.sym.clone(), binding.idx), bind_name.clone())
      } else {
        ctx.local_renames.remove(&(binding.sym.clone(), binding.idx))
      };
      let is_mutated = exprs_mutate_local(body, binding);
      let decl_kw = if is_mutated { "let" } else { "const" };
      let top_level_collision = ctx
        .program
        .modules
        .get(&ctx.current_ns)
        .is_some_and(|m| m.defs.keys().any(|d| mangle_ident(d) == bind_name));
      if bound.contains(&bind_name) || ctx.in_scope.contains(&bind_name) || top_level_collision {
        // Evaluate `init` in the outer block before opening the shadowing block
        // so referencing the outer binding in `init` never triggers a JS TDZ error.
        let tmp = ctx.fresh_tmp("let");
        let _ = writeln!(out, "{pad}const {tmp} = {init_js};");
        let _ = writeln!(out, "{pad}{{");
        let _ = writeln!(out, "{pad}  {decl_kw} {bind_name} = {tmp};");
        let prev_scope = ctx.in_scope.clone();
        let mut inner_bound = bound.clone();
        inner_bound.insert(bind_name.clone());
        ctx.in_scope.insert(bind_name);
        emit_body_return(body, indent + 2, &mut inner_bound, ctx, out);
        ctx.in_scope = prev_scope;
        let _ = writeln!(out, "{pad}}}");
      } else {
        let _ = writeln!(out, "{pad}{decl_kw} {bind_name} = {init_js};");
        let prev_scope = ctx.in_scope.clone();
        bound.insert(bind_name.clone());
        ctx.in_scope.insert(bind_name);
        emit_body_return(body, indent, bound, ctx, out);
        ctx.in_scope = prev_scope;
      }
      if let Some(prev) = prev_rename {
        ctx.local_renames.insert((binding.sym.clone(), binding.idx), prev);
      } else {
        ctx.local_renames.remove(&(binding.sym.clone(), binding.idx));
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let cond_js = emit_checked_bool_cond(cond, ctx);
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
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS
      && callee_def.as_ref() == "&try-catch"
      && args.len() == 2
      && matches!(&args[0].kind, TypedExprKind::Lambda(f) if f.params.is_empty()) =>
    {
      let TypedExprKind::Lambda(f) = &args[0].kind else {
        unreachable!();
      };
      let handler_js = emit_expr(&args[1], ctx);
      let catch_err = ctx.fresh_tmp("err");
      let _ = writeln!(out, "{pad}try {{");
      let mut try_bound = bound.clone();
      emit_body_return(&f.body, indent + 2, &mut try_bound, ctx, out);
      let _ = writeln!(out, "{pad}}} catch ({catch_err}) {{");
      let _ = writeln!(
        out,
        "{pad}  return ({handler_js})(typeof {catch_err}?.message === \"string\" ? {catch_err}.message : String({catch_err}));"
      );
      let _ = writeln!(out, "{pad}}}");
    }
    TypedExprKind::Recur(args) => {
      let Some(target) = ctx.recur_params.clone() else {
        ctx.push_error("`recur` encountered outside of a tail-recursive function body");
        return;
      };
      let min_required = target
        .fixed_params
        .iter()
        .rposition(|(_, is_opt)| !*is_opt)
        .map_or(0, |idx| idx + 1);
      let arity_ok = if target.rest_param.is_some() {
        args.len() >= min_required
      } else {
        args.len() >= min_required && args.len() <= target.fixed_params.len()
      };
      if !arity_ok {
        ctx.push_error(format!(
          "`recur` arity mismatch: expected {} argument(s), got {}",
          target.fixed_params.len(),
          args.len()
        ));
        return;
      }
      let emitted_args: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
      let mut lhs_names = Vec::with_capacity(target.fixed_params.len() + usize::from(target.rest_param.is_some()));
      let mut rhs_exprs = Vec::with_capacity(lhs_names.capacity());
      for (idx, (name, _)) in target.fixed_params.iter().enumerate() {
        lhs_names.push(name.clone());
        rhs_exprs.push(emitted_args.get(idx).cloned().unwrap_or_else(|| "$none".to_owned()));
      }
      if let Some(rest_name) = &target.rest_param {
        lhs_names.push(rest_name.clone());
        let tail_start = target.fixed_params.len().min(emitted_args.len());
        rhs_exprs.push(format!("[{}]", emitted_args[tail_start..].join(", ")));
      }
      if lhs_names.is_empty() {
        let _ = writeln!(out, "{pad}continue;");
      } else if lhs_names.len() == 1 {
        let _ = writeln!(out, "{pad}{} = {};", lhs_names[0], rhs_exprs[0]);
        let _ = writeln!(out, "{pad}continue;");
      } else {
        let _ = writeln!(out, "{pad}[{}] = [{}];", lhs_names.join(", "), rhs_exprs.join(", "));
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
  if let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args: destruct_args,
  } = &scrutinee.kind
    && callee_ns.as_ref() == CORE_NS
    && callee_def.as_ref() == "destruct-list"
    && destruct_args.len() == 1
  {
    let mut none_arm: Option<&TypedExpr> = None;
    let mut some_arm: Option<(&[TypedParam], &TypedExpr)> = None;
    let mut wildcard_arm: Option<&TypedExpr> = None;
    for arm in arms {
      match &arm.pattern {
        TypedMatchPattern::Variant { tag, bindings, .. } if tag.ref_str() == "none" && bindings.is_empty() && none_arm.is_none() => {
          none_arm = Some(&arm.body);
        }
        TypedMatchPattern::Variant { tag, bindings, .. } if tag.ref_str() == "some" && bindings.len() == 2 && some_arm.is_none() => {
          some_arm = Some((bindings.as_slice(), &arm.body));
        }
        TypedMatchPattern::Wildcard => {
          if wildcard_arm.is_none() {
            wildcard_arm = Some(&arm.body);
          }
          break;
        }
        _ => {}
      }
    }
    if let (Some(none_body), Some((some_bindings, some_body))) = (none_arm.or(wildcard_arm), some_arm)
      && let TypedExprKind::Local { .. } = &destruct_args[0].kind
    {
      let list_ref = emit_expr(&destruct_args[0], ctx);
      let head_ident = some_bindings.first().filter(|b| b.sym.as_ref() != "_").map(mangle_local);
      let tail_ident = some_bindings.get(1).filter(|b| b.sym.as_ref() != "_").map(mangle_local);
      let shadows_subject = head_ident.as_deref() == Some(list_ref.as_str()) || tail_ident.as_deref() == Some(list_ref.as_str());
      let dup_binders = head_ident.is_some() && head_ident == tail_ident;
      let collides_recur = ctx.recur_params.as_ref().is_some_and(|rt| {
        head_ident.as_deref().is_some_and(|h| rt.contains_ident(h)) || tail_ident.as_deref().is_some_and(|t| rt.contains_ident(t))
      });
      if !shadows_subject && !dup_binders && !collides_recur {
        let _ = writeln!(out, "{pad}if (({list_ref}).length === 0) {{");
        let mut none_bound = outer_bound.clone();
        emit_stmt_return(none_body, indent + 2, &mut none_bound, ctx, out);
        let _ = writeln!(out, "{pad}}} else {{");
        let prev_scope = ctx.in_scope.clone();
        let mut some_bound = outer_bound.clone();
        if let Some(head_name) = head_ident {
          let decl_kw = if expr_mutates_local(some_body, &some_bindings[0]) {
            "let"
          } else {
            "const"
          };
          let _ = writeln!(out, "{pad}  {decl_kw} {head_name} = ({list_ref})[0];");
          some_bound.insert(head_name.clone());
          ctx.in_scope.insert(head_name);
        }
        if let Some(tail_name) = tail_ident {
          let decl_kw = if expr_mutates_local(some_body, &some_bindings[1]) {
            "let"
          } else {
            "const"
          };
          let _ = writeln!(out, "{pad}  {decl_kw} {tail_name} = ({list_ref}).slice(1);");
          some_bound.insert(tail_name.clone());
          ctx.in_scope.insert(tail_name);
        }
        emit_stmt_return(some_body, indent + 2, &mut some_bound, ctx, out);
        ctx.in_scope = prev_scope;
        let _ = writeln!(out, "{pad}}}");
        return;
      }
    }
  }
  let scrut_tmp = ctx.fresh_tmp("match");
  let scrut_js = emit_expr(scrutinee, ctx);
  let _ = writeln!(out, "{pad}const {scrut_tmp} = {scrut_js};");

  let mut seen_tags = HashSet::new();
  let mut distinct_variant_tags = true;
  let mut variant_count = 0usize;
  for arm in arms {
    match &arm.pattern {
      TypedMatchPattern::Variant { tag, .. } => {
        variant_count += 1;
        if !seen_tags.insert(tag.ref_str()) {
          distinct_variant_tags = false;
        }
      }
      TypedMatchPattern::Wildcard => break,
    }
  }

  if distinct_variant_tags && variant_count > 0 {
    let _ = writeln!(out, "{pad}switch ({scrut_tmp}.tag) {{");
    let mut wildcard_body: Option<&TypedExpr> = None;
    for arm in arms {
      match &arm.pattern {
        TypedMatchPattern::Variant { tag, bindings, .. } => {
          let _ = writeln!(out, "{pad}  case {}: {{", js_string(tag.ref_str()));
          let _ = writeln!(out, "{pad}    if ({scrut_tmp}.fields.length === {}) {{", bindings.len());
          let prev_scope = ctx.in_scope.clone();
          let prev_renames = ctx.local_renames.clone();
          let mut arm_bound = outer_bound.clone();
          let mut last_idx_for_ident: BTreeMap<String, usize> = BTreeMap::new();
          for (idx, binding) in bindings.iter().enumerate() {
            if binding.sym.as_ref() != "_" {
              last_idx_for_ident.insert(mangle_local(binding), idx);
            }
          }
          for (idx, binding) in bindings.iter().enumerate() {
            if binding.sym.as_ref() == "_" {
              continue;
            }
            let raw_name = mangle_local(binding);
            if last_idx_for_ident.get(&raw_name) != Some(&idx) {
              continue;
            }
            let collides_recur = ctx.recur_params.as_ref().is_some_and(|rp| rp.contains_ident(&raw_name));
            let bind_name = if collides_recur {
              let fresh = ctx.fresh_tmp(&raw_name);
              ctx.local_renames.insert((binding.sym.clone(), binding.idx), fresh.clone());
              fresh
            } else {
              ctx.local_renames.remove(&(binding.sym.clone(), binding.idx));
              raw_name
            };
            let decl_kw = if expr_mutates_local(&arm.body, binding) { "let" } else { "const" };
            let _ = writeln!(out, "{pad}      {decl_kw} {bind_name} = {scrut_tmp}.fields[{idx}];");
            arm_bound.insert(bind_name.clone());
            ctx.in_scope.insert(bind_name);
          }
          emit_stmt_return(&arm.body, indent + 6, &mut arm_bound, ctx, out);
          ctx.in_scope = prev_scope;
          ctx.local_renames = prev_renames;
          let _ = writeln!(out, "{pad}    }}");
          let _ = writeln!(out, "{pad}    break;");
          let _ = writeln!(out, "{pad}  }}");
        }
        TypedMatchPattern::Wildcard => {
          wildcard_body = Some(&arm.body);
          break;
        }
      }
    }
    let _ = writeln!(out, "{pad}}}");
    if let Some(body) = wildcard_body {
      let _ = writeln!(out, "{pad}{{");
      let mut arm_bound = outer_bound.clone();
      emit_stmt_return(body, indent + 2, &mut arm_bound, ctx, out);
      let _ = writeln!(out, "{pad}}}");
    } else {
      let _ = writeln!(out, "{pad}throw new Error(`Non-exhaustive match on tag: ${{{scrut_tmp}?.tag}}`);");
    }
    return;
  }

  let mut has_wildcard = false;
  let mut first_arm = true;
  for arm in arms {
    match &arm.pattern {
      TypedMatchPattern::Variant { tag, bindings, .. } => {
        let kw = if first_arm { "if" } else { "else if" };
        first_arm = false;
        let _ = writeln!(
          out,
          "{pad}{kw} ({scrut_tmp}.tag === {} && {scrut_tmp}.fields.length === {}) {{",
          js_string(tag.ref_str()),
          bindings.len()
        );
        let prev_scope = ctx.in_scope.clone();
        let prev_renames = ctx.local_renames.clone();
        let mut arm_bound = outer_bound.clone();
        let mut last_idx_for_ident: BTreeMap<String, usize> = BTreeMap::new();
        for (idx, binding) in bindings.iter().enumerate() {
          if binding.sym.as_ref() != "_" {
            last_idx_for_ident.insert(mangle_local(binding), idx);
          }
        }
        for (idx, binding) in bindings.iter().enumerate() {
          if binding.sym.as_ref() == "_" {
            continue;
          }
          let raw_name = mangle_local(binding);
          if last_idx_for_ident.get(&raw_name) != Some(&idx) {
            continue;
          }
          let collides_recur = ctx.recur_params.as_ref().is_some_and(|rp| rp.contains_ident(&raw_name));
          let bind_name = if collides_recur {
            let fresh = ctx.fresh_tmp(&raw_name);
            ctx.local_renames.insert((binding.sym.clone(), binding.idx), fresh.clone());
            fresh
          } else {
            ctx.local_renames.remove(&(binding.sym.clone(), binding.idx));
            raw_name
          };
          let decl_kw = if expr_mutates_local(&arm.body, binding) { "let" } else { "const" };
          let _ = writeln!(out, "{pad}  {decl_kw} {bind_name} = {scrut_tmp}.fields[{idx}];");
          arm_bound.insert(bind_name.clone());
          ctx.in_scope.insert(bind_name);
        }
        emit_stmt_return(&arm.body, indent + 2, &mut arm_bound, ctx, out);
        ctx.in_scope = prev_scope;
        ctx.local_renames = prev_renames;
        let _ = writeln!(out, "{pad}}}");
      }
      TypedMatchPattern::Wildcard => {
        has_wildcard = true;
        if first_arm {
          let _ = writeln!(out, "{pad}{{");
        } else {
          let _ = writeln!(out, "{pad}else {{");
        }
        let mut arm_bound = outer_bound.clone();
        emit_stmt_return(&arm.body, indent + 2, &mut arm_bound, ctx, out);
        let _ = writeln!(out, "{pad}}}");
        break;
      }
    }
  }

  if !has_wildcard {
    if first_arm {
      let _ = writeln!(out, "{pad}throw new Error(`Non-exhaustive match on tag: ${{{scrut_tmp}?.tag}}`);");
    } else {
      let _ = writeln!(
        out,
        "{pad}else {{ throw new Error(`Non-exhaustive match on tag: ${{{scrut_tmp}?.tag}}`); }}"
      );
    }
  }
}

/// Emit a [`TypedExpr`] in JavaScript expression position.
fn emit_expr(expr: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  match &expr.kind {
    TypedExprKind::Literal(lit) => emit_literal(lit),
    TypedExprKind::Local { sym, idx } => ctx.resolve_local(sym, *idx),
    TypedExprKind::GlobalRef { ns, def, .. } => {
      if ctx.program.modules.get(ns).is_some_and(|m| m.defs.contains_key(def)) {
        ctx.top_level_ident(ns, def)
      } else if ns.as_ref() == CORE_NS {
        emit_core_global_ref(def.as_ref(), ctx)
      } else if ns.as_ref() == calcit_core::calcit::CALCIT_INTERNAL_NS {
        if def.as_ref() == "&core-debug-value" {
          "$toStr".to_owned()
        } else {
          ctx.push_error(format!(
            "unsupported `calcit.internal/{def}` value reference in typed-ir JS codegen"
          ));
          "undefined".to_owned()
        }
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
      if expr_has_await_js(expr) {
        format!("(await (async () => {{\n{block}}})())")
      } else {
        format!("(() => {{\n{block}}})()")
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let cond_js = emit_checked_bool_cond(cond, ctx);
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
      if ctx.program.modules.get(callee_ns).is_some_and(|m| m.defs.contains_key(callee_def)) {
        let callee_js = ctx.top_level_ident(callee_ns, callee_def);
        let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
        format!("{callee_js}({})", args_js.join(", "))
      } else if callee_ns.as_ref() == CORE_NS {
        emit_core_call_direct(callee_def.as_ref(), args, ctx)
      } else if callee_ns.as_ref() == "calcit.test" {
        emit_calcit_test_call_direct(callee_def.as_ref(), args, ctx)
      } else if callee_ns.as_ref() == calcit_core::calcit::CALCIT_INTERNAL_NS {
        if callee_def.as_ref() == "&core-debug-value" && args.len() == 1 {
          format!("$toStr({})", emit_expr(&args[0], ctx))
        } else {
          emit_core_call_direct(callee_def.as_ref(), args, ctx)
        }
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
        let key = js_obj_literal_key(field_tag.ref_str());
        let val = emit_expr(val_expr, ctx);
        entries.push(format!("{key}: {val}"));
      }
      if let Some(s) = struct_def
        && (s.definition_ref.is_none() || id.starts_with("calcit.core/"))
      {
        format!(
          "$withStructDef({{ {} }}, {})",
          entries.join(", "),
          emit_struct_def_js(s, None, None, false)
        )
      } else {
        format!("Object.freeze({{ {} }})", entries.join(", "))
      }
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
      if id == "calcit.core/Option" {
        if variant.ref_str() == "none" && payloads.is_empty() {
          return "$noneVal()".to_owned();
        }
        if variant.ref_str() == "some" && payloads.len() == 1 {
          return format!("$some({})", emit_expr(&payloads[0], ctx));
        }
      }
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
        ctx.note_type_owner_module(&id);
        emit_struct_def_js(s, None, None, s.definition_ref.is_some())
      }
      TypedTypeValue::EnumDef(e) => {
        let id = enum_id(e, None, None);
        ctx.note_type_owner_module(&id);
        emit_enum_def_js(e, None, None, e.definition_ref().is_some())
      }
      TypedTypeValue::Trait(t) => {
        let id = trait_id(t, "", t.name.ref_str());
        ctx.note_type_owner_module(&id);
        emit_trait_def_js(t, "", t.name.ref_str())
      }
      TypedTypeValue::Impl(imp) => {
        if imp.fields.len() != imp.values.len() {
          ctx.push_error(format!(
            "impl literal `{}` has {} field(s) but {} method value(s)",
            imp.name,
            imp.fields.len(),
            imp.values.len()
          ));
          return "undefined".to_owned();
        }
        let mut sorted_pairs: Vec<(&str, &calcit_core::calcit::Calcit)> =
          imp.fields.iter().zip(imp.values.iter()).map(|(f, v)| (f.ref_str(), v)).collect();
        sorted_pairs.sort_by(|a, b| a.0.cmp(b.0));
        let fields_js: Vec<String> = sorted_pairs.iter().map(|(f, _)| js_string(f)).collect();
        let mut method_entries: Vec<String> = Vec::with_capacity(sorted_pairs.len());
        for (f, v) in sorted_pairs {
          let val_js = emit_calcit_impl_value(f, v, ctx);
          method_entries.push(format!("{}: {val_js}", js_obj_literal_key(f)));
        }
        let origin_js = match &imp.origin {
          Some(t) => emit_trait_def_js(t, "", t.name.ref_str()),
          None => "null".to_owned(),
        };
        if method_entries.is_empty() {
          format!(
            "$makeImplDef({}, {origin_js}, [{}], {}, {{}})",
            js_string(imp.name.ref_str()),
            fields_js.join(", "),
            impl_cmp_key_js(imp)
          )
        } else {
          format!(
            "$makeImplDef({}, {origin_js}, [{}], {}, {{ {} }})",
            js_string(imp.name.ref_str()),
            fields_js.join(", "),
            impl_cmp_key_js(imp),
            method_entries.join(", ")
          )
        }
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
  def: &TypedDef,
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
  let expr = match crate::emit_js::read_js_ffi_expression_or_cwd(&def.ns, &def.name, source) {
    Ok(expr) => expr,
    Err(err) => {
      ctx.errors.push(err);
      return;
    }
  };

  let mut aliases = Vec::with_capacity(modules.len());
  let mut bindings = Vec::with_capacity(modules.len());
  for (idx, (alias, specifier)) in modules.iter().enumerate() {
    let binding = format!("$ffi_{js_name}_{idx}");
    ctx.js_module_imports.insert(format!(
      "// JS FFI module: {} alias {alias}\nimport * as {binding} from {};",
      expr.source_name,
      js_string(specifier)
    ));
    aliases.push(alias.as_str());
    bindings.push(binding);
  }

  let _ = writeln!(out, "// JS FFI: {}/{} ({})", def.ns, def.name, expr.source_name);
  if modules.is_empty() {
    let _ = writeln!(out, "export const {js_name} = (");
  } else {
    let _ = writeln!(out, "export const {js_name} = (({}) => (", aliases.join(", "));
  }
  let generated_line = ctx.current_generated_line(out);
  ctx.ffi_line_mappings.push(crate::emit_js::source_map::FfiLineMapping {
    generated_line,
    original_line: expr.original_start_line,
    original_first_column: expr.original_start_column,
    code: expr.code.clone(),
    source_name: expr.source_name,
    source_content: expr.original,
    symbol_name: Some(format!("{}/{}", def.ns, def.name)),
    line_only: false,
  });
  let _ = writeln!(out, "{}", expr.code);
  if modules.is_empty() {
    let _ = writeln!(out, ");");
  } else {
    let _ = writeln!(out, "))({});", bindings.join(", "));
  }
}

fn expr_has_await_js(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::JsHostBoundary(TypedJsHostOp::Await(_) | TypedJsHostOp::ForAwait { .. }) => true,
    TypedExprKind::JsHostBoundary(op) => {
      let mut hit = false;
      op.for_each_child(|c| hit = hit || expr_has_await_js(c));
      hit
    }
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Let { init, body, .. } => expr_has_await_js(init) || body.iter().any(expr_has_await_js),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_has_await_js(cond) || expr_has_await_js(then_branch) || expr_has_await_js(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => xs.iter().any(expr_has_await_js),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS
        && callee_def.as_ref() == "&try-catch"
        && let [thunk, handler] = args.as_slice()
        && let TypedExprKind::Lambda(f) = &thunk.kind
        && f.params.is_empty()
      {
        f.body.iter().any(expr_has_await_js) || expr_has_await_js(handler)
      } else {
        args.iter().any(expr_has_await_js)
      }
    }
    TypedExprKind::CallDynamic { callee, args } => expr_has_await_js(callee) || args.iter().any(expr_has_await_js),
    TypedExprKind::CallMethod { receiver, args, .. } => expr_has_await_js(receiver) || args.iter().any(expr_has_await_js),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_has_await_js(trait_ref) || expr_has_await_js(receiver) || args.iter().any(expr_has_await_js),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_has_await_js(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_has_await_js(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_has_await_js(target) || updates.iter().any(|u| expr_has_await_js(&u.value))
    }
    TypedExprKind::EnumConstruct { payloads, .. } => payloads.iter().any(expr_has_await_js),
    TypedExprKind::Match { scrutinee, arms, .. } => expr_has_await_js(scrutinee) || arms.iter().any(|a| expr_has_await_js(&a.body)),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_has_await_js(k) || expr_has_await_js(v)),
    TypedExprKind::ResetRef { target, value } => expr_has_await_js(target) || expr_has_await_js(value),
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
  let import_collision = calcit_core::program::PROGRAM_CODE_DATA
    .read()
    .ok()
    .and_then(|prog| {
      prog
        .get(ctx.current_ns.as_ref())
        .map(|f| f.import_map.keys().any(|k| k.as_ref() == root || mangle_ident(k) == root))
    })
    .unwrap_or(false);
  if local_collision || module_collision || import_collision {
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
      spread_indices,
      optional,
    } => {
      let recv_js = emit_expr(receiver, ctx);
      let args_js: Vec<String> = args
        .iter()
        .enumerate()
        .map(|(idx, a)| {
          let code = emit_expr(a, ctx);
          if spread_indices.contains(&idx) {
            format!("...({code})")
          } else {
            code
          }
        })
        .collect();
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
    TypedJsHostOp::JsCastFn {
      value,
      fn_sig,
      sig_label,
      is_try,
    } => {
      let val_js = emit_expr(value, ctx);
      let returns_unit = matches!(fn_sig.return_type.as_ref(), calcit_core::calcit::CalcitTypeAnnotation::Unit);
      let is_async = fn_sig.is_async_invocation();
      if *is_try {
        format!("$tryJsCastFn({val_js}, {returns_unit}, {is_async})")
      } else {
        format!("$jsCastFn({val_js}, {}, {returns_unit}, {is_async})", js_string(sig_label))
      }
    }
    TypedJsHostOp::TryJs { body, is_async } => {
      let body_js = emit_expr(body, ctx);
      if *is_async || expr_has_await_js(body) {
        format!("(await $tryJsAsync(async () => ({body_js})))")
      } else {
        format!("$tryJs(() => ({body_js}))")
      }
    }
    TypedJsHostOp::JsStrCheck(val) => format!("$jsStrCheck({})", emit_expr(val, ctx)),
    TypedJsHostOp::UnsafeCoerce(val) => emit_expr(val, ctx),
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
    TypedJsHostOp::Await(val) => format!("(await ({}))", emit_expr(val, ctx)),
    TypedJsHostOp::ForAwait { iterable, callback } => {
      format!("(await $jsForAwait({}, {}))", emit_expr(iterable, ctx), emit_expr(callback, ctx))
    }
    TypedJsHostOp::Delete { target, key } => format!("$jsDelete({}, {})", emit_expr(target, ctx), emit_expr(key, ctx)),
    TypedJsHostOp::Exists(inner) => match &inner.kind {
      TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name }) => {
        format!("(typeof {} !== \"undefined\")", qualify_js_global(name, ctx))
      }
      _ => format!("(typeof ({}) !== \"undefined\")", emit_expr(inner, ctx)),
    },
    TypedJsHostOp::SetVar { target, value } => format!("({} = ({}))", emit_expr(target, ctx), emit_expr(value, ctx)),
    TypedJsHostOp::RawCode(raw) => format!("({raw})"),
    TypedJsHostOp::TimeoutCall { ms, callback } => {
      format!(
        "((($ms, $cb) => (setTimeout($cb, $ms), undefined))({}, {}))",
        emit_expr(ms, ctx),
        emit_expr(callback, ctx)
      )
    }
    TypedJsHostOp::ToJsData { value, options } => match options {
      Some(opt) => format!("$toJsData({}, {})", emit_expr(value, ctx), emit_expr(opt, ctx)),
      None => format!("$toJsData({})", emit_expr(value, ctx)),
    },
    TypedJsHostOp::ToCalcitData { value, no_keyword } => match no_keyword {
      Some(nk) => format!("$toCalcitData({}, {})", emit_expr(value, ctx), emit_expr(nk, ctx)),
      None => format!("$toCalcitData({})", emit_expr(value, ctx)),
    },
    TypedJsHostOp::ToCirruEdn(value) => format!("$toCirruEdnTree({})", emit_expr(value, ctx)),
    TypedJsHostOp::ExtractCirruEdn { value, options } => match options {
      Some(opt) => format!(
        "(($x, _$opt) => $evalEdnNode($x))({}, {})",
        emit_expr(value, ctx),
        emit_expr(opt, ctx)
      ),
      None => format!("$evalEdnNode({})", emit_expr(value, ctx)),
    },
  }
}

fn emit_core_global_ref(def: &str, ctx: &mut EmitContext<'_>) -> String {
  match def {
    "None" => "$noneVal()".to_owned(),
    "Some" => "$some".to_owned(),
    "Ok" => "$ok".to_owned(),
    "Err" => "$err".to_owned(),
    "Option" => "$coreOptionDef".to_owned(),
    "Result" => "$coreResultDef".to_owned(),
    "PathError" => "$corePathErrorDef".to_owned(),
    "JsonValue" => "$coreJsonValueDef".to_owned(),
    "EdnValue" => "$coreEdnValueDef".to_owned(),
    "Data" => "$coreDataDef".to_owned(),
    "MapDestruct" => "$coreMapDestructDef".to_owned(),
    "SetDestruct" => "$coreSetDestructDef".to_owned(),
    "StringDestruct" => "$coreStringDestructDef".to_owned(),
    "&list:sort-by" => "$listSortBy".to_owned(),
    "&list:filter-pair" => "$listFilterPair".to_owned(),
    "&list:map-pair" => "$listMapPair".to_owned(),
    "&map:map" => "$mapMap".to_owned(),
    "&fn:map" => "$fnMap".to_owned(),
    "&fn:bind" => "$fnBind".to_owned(),
    "&fn:apply" => "$fnApply".to_owned(),
    "&fn:mappend" => "$fnMappend".to_owned(),
    "'" => "((...$xs) => $xs)".to_owned(),
    "data-view" => "$dataView".to_owned(),
    "dissoc-in" => "$dissocIn".to_owned(),
    "parse-cirru" => "$parseCirru".to_owned(),
    "try-parse-cirru" => "$tryParseCirru".to_owned(),
    "parse-cirru-list" => "$parseCirruList".to_owned(),
    "try-parse-cirru-list" => "$tryParseCirruList".to_owned(),
    "format-cirru" => "$formatCirru".to_owned(),
    "format-cirru-one-liner" => "$formatCirruOneLiner".to_owned(),
    "cirru-quote?" => "$isCirruQuote".to_owned(),
    "cirru-quote:to-list" => "$cirruQuoteToListOpt".to_owned(),
    "cirru-quote:leaf-text" => "$cirruQuoteLeafTextOpt".to_owned(),
    "cirru-quote:list?" => "$cirruQuoteIsList".to_owned(),
    "cirru-quote:leaf?" => "$cirruQuoteIsLeaf".to_owned(),
    "edn:from-dynamic" => "$ednFromDynamic".to_owned(),
    "edn:distinct" => "$ednDistinct".to_owned(),
    "edn:sort" => "$ednSort".to_owned(),
    "ffi:response" => "$ffiResponse".to_owned(),
    "ffi-response:resolve" => "$ffiResponseResolve".to_owned(),
    "ffi-response:reject" => "$ffiResponseReject".to_owned(),
    "ffi:task" => "$ffiTask".to_owned(),
    "ffi-task:cancel" => "$ffiTaskCancel".to_owned(),
    "ffi-task:cancel-with" => "$ffiTaskCancelWith".to_owned(),
    "Debug" | "Eq" | "Hash" | "ToString" | "Compare" | "Len" | "Countable" | "Empty" | "Show" | "Add" | "Mappend" | "Contains"
    | "Mappable" | "Into" | "Indexable" => {
      if let Some(calcit_core::calcit::Calcit::Trait(t)) = calcit_core::program::lookup_runtime_ready(CORE_NS, def) {
        emit_trait_def_js(&t, CORE_NS, def)
      } else {
        let id = format!("calcit.core/{def}");
        format!(
          "Object.freeze({{ __kind: \"trait-def\", name: {}, shortName: {}, hasOwner: true, runtimeId: null, methods: [], cmpKey: [0, {}, {}, []] }})",
          js_string(&id),
          js_string(def),
          js_string(&id),
          js_string(def)
        )
      }
    }
    "compare" => "$compare".to_owned(),
    "conj" => "$conj".to_owned(),
    "hash" => "$hash".to_owned(),
    "format-cirru-edn" => "$formatCirruEdn".to_owned(),
    "json-stringify" | "json:stringify" => "$jsonStringify".to_owned(),
    "json-pretty" | "json:pretty" => "$jsonPretty".to_owned(),
    "try-parse-json" => "$tryParseJson".to_owned(),
    "json:parse" => "$jsonParseValue".to_owned(),
    "edn:parse" => "$ednParseValue".to_owned(),
    "edn:format" => "$ednFormatValue".to_owned(),
    "MapEntryDecision" => "$coreMapEntryDecisionDef".to_owned(),
    "ListDestruct" => "$coreListDestructDef".to_owned(),
    "option->js-nullish" => "(($o) => $o.tag === \"some\" ? $o.fields[0] : undefined)".to_owned(),
    "nil->option" => "(($v) => $v === null ? $none : $some($v))".to_owned(),
    "get-in" => "$getIn".to_owned(),
    "&get-in" => "$nativeGetIn".to_owned(),
    "assoc-in" => "$assocIn".to_owned(),
    "update-in" => "$updateIn".to_owned(),
    "contains-in?" => "$containsIn".to_owned(),
    "result:or-else" => "(($r, $f) => $r.tag === \"ok\" ? $r : $f())".to_owned(),
    "do" => "undefined".to_owned(),
    "destruct-list" => "$destructList".to_owned(),
    "JsString" => "$coreJsStringDef".to_owned(),
    "JsCallable" => "$coreJsCallableDef".to_owned(),
    "JsValue" => "$coreJsValueDef".to_owned(),
    "js-value:from" => "(($v) => $v)".to_owned(),
    "js-value:as-string" => "(($v) => typeof $v === \"string\" ? $some($v) : $noneVal())".to_owned(),
    "js-value:as-number" => "(($v) => typeof $v === \"number\" && Number.isFinite($v) ? $some($v) : $noneVal())".to_owned(),
    "js-value:as-bool" => "(($v) => typeof $v === \"boolean\" ? $some($v) : $noneVal())".to_owned(),
    "js-value:as-object" => {
      "(($v) => { try { return $v !== null && typeof $v === \"object\" && !Array.isArray($v) && !($v instanceof Map) && !($v instanceof Set) && !$isCirruQuote($v) && !$isUint8ArrayView($v) && !(\"__struct\" in $v || \"__enum\" in $v || \"__kind\" in $v) ? $some($v) : $noneVal(); } catch { return $noneVal(); } })".to_owned()
    }
    "js-value:as-array" => {
      "(($v) => { try { return Array.isArray($v) ? $some($v) : $noneVal(); } catch { return $noneVal(); } })".to_owned()
    }
    "js-value:as-buffer" => "$jsValueAsBuffer".to_owned(),
    "js-value:as-callable" => "(($v) => typeof $v === \"function\" ? $some($v) : $noneVal())".to_owned(),
    "js-value:nullish?" => "(($v) => $v === null || $v === undefined)".to_owned(),
    "FsPath" => "$coreFsPathDef".to_owned(),
    "MapEntry" => "$coreMapEntryDef".to_owned(),
    "fs:path" => "(($p) => Object.freeze({ __struct: \"calcit.core/FsPath\", value: $p }))".to_owned(),
    "get-args" => "$getArgs".to_owned(),
    "get-env" => "$getEnv".to_owned(),
    "quit!" => "$quit".to_owned(),
    "monotonic-time-ms" => "$monotonicTimeMs".to_owned(),
    "unix-time-ms" => "$unixTimeMs".to_owned(),
    "wait-ms" => "(($ms) => $waitMs($ms, \"wait-ms failed\"))".to_owned(),
    "secure-random-bytes" => "(($n) => $secureRandomBytes($n, \"secure-random-bytes failed\"))".to_owned(),
    "read-stdin-text" => {
      "(() => $readStdinText(\"read-stdin-text failed: host read error, invalid UTF-8, or input exceeds 4 MiB\"))".to_owned()
    }
    "enum-definition" => "$enumDefinition".to_owned(),
    "struct-definition" => "$structDefinition".to_owned(),
    "try-struct->map" => "$tryStructToMap".to_owned(),
    "try-struct-assoc" => "$tryStructAssoc".to_owned(),
    "read-file" => "$readFile".to_owned(),
    "write-file" => "$writeFile".to_owned(),
    "read-dir" => "$readDir".to_owned(),
    "to-lispy-string" => "$toLispyString".to_owned(),
    "inc" => "$fnInc".to_owned(),
    "dec" => "$fnDec".to_owned(),
    "negate" => "$fnNegate".to_owned(),
    "abs" => "Math.abs".to_owned(),
    "pow" => "$pow".to_owned(),
    "sin" => "Math.sin".to_owned(),
    "cos" => "Math.cos".to_owned(),
    "sqrt" => "Math.sqrt".to_owned(),
    "round" => "$round".to_owned(),
    "floor" => "Math.floor".to_owned(),
    "ceil" => "Math.ceil".to_owned(),
    "identity" => "$fnIdentity".to_owned(),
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
    "to-string" => "$toStringTrait".to_owned(),
    "to-tag" => "(($s) => Symbol.for(\":\" + $turnStr($s)))".to_owned(),
    "to-symbol" => "(($s) => $sym($turnStr($s)))".to_owned(),
    "map-entries" => "$mapEntries".to_owned(),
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
    "<" => "$ltChain".to_owned(),
    ">" => "$gtChain".to_owned(),
    "<=" => "$leChain".to_owned(),
    ">=" => "$geChain".to_owned(),
    "&<=" => "(($a, $b) => ($a <= $b))".to_owned(),
    "&>=" => "(($a, $b) => ($a >= $b))".to_owned(),
    "&max" => "$numMax".to_owned(),
    "&min" => "$numMin".to_owned(),
    "max" => "$maxFn".to_owned(),
    "min" => "$minFn".to_owned(),
    "&list:max" | "&set:max" => "$collMax".to_owned(),
    "&list:min" | "&set:min" => "$collMin".to_owned(),
    "blank?" => "(($s) => $s.trim().length === 0)".to_owned(),
    "strip-prefix" => "$stripPrefix".to_owned(),
    "strip-suffix" => "$stripSuffix".to_owned(),
    "str-spaced" => "$strSpaced".to_owned(),
    "empty" => "$emptyColl".to_owned(),
    "destruct-map" => "$mapDestruct".to_owned(),
    "destruct-set" => "$setDestruct".to_owned(),
    "destruct-str" => "$destructStr".to_owned(),
    "repeat" => "$repeat".to_owned(),
    "interleave" => "$interleave".to_owned(),
    "chunks" => "$chunks".to_owned(),
    "select-keys" => "$selectKeys".to_owned(),
    "unselect-keys" => "$unselectKeys".to_owned(),
    "fold-while" => "$foldWhile".to_owned(),
    "foldl-compare" => "$foldlCompare".to_owned(),
    "&list:find-last" => "$listFindLast".to_owned(),
    "&list:find-last-index" => "$listFindLastIndex".to_owned(),
    "&list:last-index-of" => "$listLastIndexOf".to_owned(),
    "&map:filter" => "$mapFilter".to_owned(),
    "&map:filter-kv" => "$mapFilterKv".to_owned(),
    "&list:map" => "$listMap".to_owned(),
    "&list:filter" => "$listFilter".to_owned(),
    "&set:map" => "$setMap".to_owned(),
    "&set:filter" => "$setFilter".to_owned(),
    "&map:to-list" => "(($m) => Array.from($m.entries()))".to_owned(),
    "&set:to-list" => "$toList".to_owned(),
    "&tuple:nth" => "$tupleNth".to_owned(),
    "&slice-list" | "&slice-string" => "$slice".to_owned(),
    "append" => "(($xs, $item) => [...$xs, $item])".to_owned(),
    "prepend" => "(($xs, $item) => [$item, ...$xs])".to_owned(),
    "range" => "$range".to_owned(),
    "sort" => "(($xs, $cmp = $compare) => $listSort($xs, $cmp))".to_owned(),
    "update" => "$update".to_owned(),
    "map-indexed" => "$listMapIndexed".to_owned(),
    "zip-with" => "$zipWith".to_owned(),
    "find" => "$listFind".to_owned(),
    "find-index" => "$listFindIndex".to_owned(),
    "index-of" => "$listIndexOf".to_owned(),
    "any?" => "$any".to_owned(),
    "every?" => "$every".to_owned(),
    "distinct" => "$listDistinct".to_owned(),
    "option:some?" => "(($o) => $o.tag === \"some\")".to_owned(),
    "option:none?" => "(($o) => $o.tag === \"none\")".to_owned(),
    "option:unwrap" => "$optionUnwrap".to_owned(),
    "option:unwrap-or" => "$optionUnwrapOr".to_owned(),
    "option:unwrap-or-else" => "$optionUnwrapOrElse".to_owned(),
    "option:or" => "$optionOr".to_owned(),
    "option:or-else" => "$optionOrElse".to_owned(),
    "option:filter" => "$optionFilter".to_owned(),
    "option:ok-or" => "$optionOkOr".to_owned(),
    "option:ok-or-else" => "$optionOkOrElse".to_owned(),
    "option:fold" => "$optionFold".to_owned(),
    "option:map" => "$optionMap".to_owned(),
    "option:and-then" => "$optionAndThen".to_owned(),
    "result:ok?" => "(($r) => $r.tag === \"ok\")".to_owned(),
    "result:err?" => "(($r) => $r.tag === \"err\")".to_owned(),
    "result:unwrap" => "$resultUnwrap".to_owned(),
    "result:unwrap-err" => "$resultUnwrapErr".to_owned(),
    "result:unwrap-or" => "$resultUnwrapOr".to_owned(),
    "result:unwrap-or-else" => "$resultUnwrapOrElse".to_owned(),
    "result:ok" => "$resultOk".to_owned(),
    "result:err" => "$resultErr".to_owned(),
    "result:map" => "$resultMap".to_owned(),
    "result:map-err" => "$resultMapErr".to_owned(),
    "result:and-then" => "$resultAndThen".to_owned(),
    "println" | "echo" => "((...$xs) => { console.log($printableLine(...$xs)); return undefined; })".to_owned(),
    "eprintln" => "((...$xs) => { console.error($printableLine(...$xs)); return undefined; })".to_owned(),
    "number->int8" | "number->int16" | "number->int32" | "number->int64" | "number->isize" | "number->uint8" | "number->uint16"
    | "number->uint32" | "number->uint64" | "number->usize" | "number->float32" | "number->float64" => {
      let kind = match def {
        "number->int8" => "i8",
        "number->int16" => "i16",
        "number->int32" => "i32",
        "number->int64" => "i64",
        "number->isize" => "isize",
        "number->uint8" => "u8",
        "number->uint16" => "u16",
        "number->uint32" => "u32",
        "number->uint64" => "u64",
        "number->usize" => "usize",
        "number->float32" => "f32",
        _ => "f64",
      };
      format!("(($n) => $numberConvert($n, {}, {}))", js_string(kind), js_string(def))
    }
    other => {
      if let Some(val) = calcit_core::program::lookup_runtime_ready(CORE_NS, other) {
        match val {
          calcit_core::calcit::Calcit::StructDef(s) => return emit_struct_def_js(&s, Some(CORE_NS), Some(other), true),
          calcit_core::calcit::Calcit::EnumDef(e) => return emit_enum_def_js(&e, Some(CORE_NS), Some(other), true),
          calcit_core::calcit::Calcit::Trait(t) => return emit_trait_def_js(&t, CORE_NS, other),
          calcit_core::calcit::Calcit::UnionDef(u) => {
            let id = u
              .definition_ref()
              .map(ToString::to_string)
              .unwrap_or_else(|| format!("{CORE_NS}/{other}"));
            return format!(
              "Object.freeze({{ __kind: \"union-def\", name: {}, shortName: {}, cmpKey: [{}] }})",
              js_string(&id),
              js_string(u.name.ref_str()),
              js_string(&id)
            );
          }
          _ => {}
        }
      }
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
    ("pow", [a, b]) => format!("$pow({a}, {b})"),
    ("sin", [x]) => format!("Math.sin({x})"),
    ("cos", [x]) => format!("Math.cos({x})"),
    ("sqrt", [x]) => format!("Math.sqrt({x})"),
    ("round", [x]) => format!("$round({x})"),
    ("floor", [x]) => format!("Math.floor({x})"),
    ("ceil", [x]) => format!("Math.ceil({x})"),
    ("&call-spread", [callee, rest @ ..]) if !rest.is_empty() => format!("$callSpread({callee}, {})", rest.join(", ")),
    ("&method-spread", [m, rest @ ..]) if !rest.is_empty() => format!("$methodSpread({m}, {})", rest.join(", ")),
    ("&apply-proc", [p, rest @ ..]) if !rest.is_empty() => format!("$applyProc({p}, {})", rest.join(", ")),
    ("apply", [f, xs]) => format!("$apply({f}, {xs})"),
    ("&list:apply", [xs, f]) => format!("$listApply({xs}, {f})"),
    ("parse-cirru-edn-as", [s, shape]) => {
      if let Some(TypedExpr {
        kind: TypedExprKind::Literal(TypedLiteral::Str(shape_json)),
        ..
      }) = args.get(1)
      {
        for id in extract_shape_json_nominal_ids(shape_json) {
          ctx.note_type_owner_module(&id);
        }
      }
      format!("$parseCirruEdnAs({s}, {shape})")
    }
    ("try-parse-cirru-edn-as", [s, shape]) => {
      if let Some(TypedExpr {
        kind: TypedExprKind::Literal(TypedLiteral::Str(shape_json)),
        ..
      }) = args.get(1)
      {
        for id in extract_shape_json_nominal_ids(shape_json) {
          ctx.note_type_owner_module(&id);
        }
      }
      format!("$tryParseCirruEdnAs({s}, {shape})")
    }
    ("decode-map-as", [v, shape]) => {
      if let Some(TypedExpr {
        kind: TypedExprKind::Literal(TypedLiteral::Str(shape_json)),
        ..
      }) = args.get(1)
      {
        for id in extract_shape_json_nominal_ids(shape_json) {
          ctx.note_type_owner_module(&id);
        }
      }
      format!("$decodeMapAs({v}, {shape})")
    }
    ("try-decode-map-as", [v, shape]) => {
      if let Some(TypedExpr {
        kind: TypedExprKind::Literal(TypedLiteral::Str(shape_json)),
        ..
      }) = args.get(1)
      {
        for id in extract_shape_json_nominal_ids(shape_json) {
          ctx.note_type_owner_module(&id);
        }
      }
      format!("$tryDecodeMapAs({v}, {shape})")
    }
    ("encode-map-as", [v, shape]) => {
      if let Some(TypedExpr {
        kind: TypedExprKind::Literal(TypedLiteral::Str(shape_json)),
        ..
      }) = args.get(1)
      {
        for id in extract_shape_json_nominal_ids(shape_json) {
          ctx.note_type_owner_module(&id);
        }
      }
      format!("$encodeMapAs({v}, {shape})")
    }
    ("hash", [v]) => format!("$hash({v})"),
    ("option->js-nullish", [v]) => format!("((($o) => $o.tag === \"some\" ? $o.fields[0] : undefined)({v}))"),
    ("js-value:from", [v]) => format!("({v})"),
    ("js-value:as-string", [v]) => format!("((($v) => typeof $v === \"string\" ? $some($v) : $noneVal())({v}))"),
    ("js-value:as-number", [v]) => format!("((($v) => typeof $v === \"number\" && Number.isFinite($v) ? $some($v) : $noneVal())({v}))"),
    ("js-value:as-bool", [v]) => format!("((($v) => typeof $v === \"boolean\" ? $some($v) : $noneVal())({v}))"),
    ("js-value:as-object", [v]) => format!(
      "((($v) => {{ try {{ return $v !== null && typeof $v === \"object\" && !Array.isArray($v) && !($v instanceof Map) && !($v instanceof Set) && !$isCirruQuote($v) && !$isUint8ArrayView($v) && !(\"__struct\" in $v || \"__enum\" in $v || \"__kind\" in $v) ? $some($v) : $noneVal(); }} catch {{ return $noneVal(); }} }})({v}))"
    ),
    ("js-value:as-array", [v]) => {
      format!("((($v) => {{ try {{ return Array.isArray($v) ? $some($v) : $noneVal(); }} catch {{ return $noneVal(); }} }})({v}))")
    }
    ("js-value:as-buffer", [v]) => format!("$jsValueAsBuffer({v})"),
    ("js-value:as-callable", [v]) => format!("((($v) => typeof $v === \"function\" ? $some($v) : $noneVal())({v}))"),
    ("js-value:nullish?", [v]) => format!("((($v) => $v === null || $v === undefined)({v}))"),
    ("format-cirru", [v]) => format!("$formatCirru({v}, false)"),
    ("format-cirru", [v, inline_opt]) => format!("$formatCirru({v}, {inline_opt})"),
    ("format-cirru-one-liner", [v]) => format!("$formatCirruOneLiner({v})"),
    ("parse-cirru", [s]) => format!("$parseCirru({s})"),
    ("try-parse-cirru", [s]) => format!("$tryParseCirru({s})"),
    ("parse-cirru-list", [s]) => format!("$parseCirruList({s})"),
    ("try-parse-cirru-list", [s]) => format!("$tryParseCirruList({s})"),
    ("cirru-quote?", [v]) => format!("$isCirruQuote({v})"),
    ("cirru-quote:to-list", [q]) => format!("$cirruQuoteToListOpt({q})"),
    ("cirru-quote:leaf-text", [q]) => format!("$cirruQuoteLeafTextOpt({q})"),
    ("cirru-quote:list?", [q]) => format!("$cirruQuoteIsList({q})"),
    ("cirru-quote:leaf?", [q]) => format!("$cirruQuoteIsLeaf({q})"),
    ("format-cirru-edn", [v]) => format!("$formatCirruEdn({v}, true)"),
    ("format-cirru-edn", [v, inline_opt]) => format!("$formatCirruEdn({v}, {inline_opt})"),
    ("parse-cirru-edn", [s]) => format!("$parseCirruEdnRaw({s})"),
    ("parse-cirru-edn", [s, _opts]) => format!("$parseCirruEdnRaw({s})"),
    ("try-parse-cirru-edn", [s]) => format!("$tryParseCirruEdnRaw({s})"),
    ("try-parse-cirru-edn", [s, _opts]) => format!("$tryParseCirruEdnRaw({s})"),
    ("edn:parse", [s]) => format!("$ednParseValue({s})"),
    ("edn:format", [v]) => format!("$ednFormatValue({v}, true)"),
    ("edn:format", [v, inline_opt]) => format!("$ednFormatValue({v}, {inline_opt})"),
    ("edn:from-dynamic", [v]) => format!("$ednFromDynamic({v})"),
    ("edn:distinct", [xs]) => format!("$ednDistinct({xs})"),
    ("edn:sort", [xs]) => format!("$ednSort({xs})"),
    ("'", xs) => format!("[{}]", xs.join(", ")),
    ("data-view", [v]) => format!("$dataView({v})"),
    ("&init-builtin-impls!", []) => "undefined".to_owned(),
    ("ffi:response", [h]) => format!("$ffiResponse({h})"),
    ("ffi-response:resolve", [r, v]) => format!("$ffiResponseResolve({r}, {v})"),
    ("ffi-response:reject", [r, e]) => format!("$ffiResponseReject({r}, {e})"),
    ("ffi:task", [h]) => format!("$ffiTask({h})"),
    ("ffi-task:cancel", [t]) => format!("$ffiTaskCancel({t})"),
    ("ffi-task:cancel-with", [t, reason]) => format!("$ffiTaskCancelWith({t}, {reason})"),
    ("json-stringify" | "json:stringify", [v]) => format!("$jsonStringify({v})"),
    ("json-pretty" | "json:pretty", [v]) => format!("$jsonPretty({v})"),
    ("json-parse", [s]) => format!("$jsonParseRaw({s})"),
    ("try-parse-json", [s]) => format!("$tryParseJson({s})"),
    ("json:parse", [s]) => format!("$jsonParseValue({s})"),
    (
      "number->int8" | "number->int16" | "number->int32" | "number->int64" | "number->isize" | "number->uint8" | "number->uint16"
      | "number->uint32" | "number->uint64" | "number->usize" | "number->float32" | "number->float64",
      [n],
    ) => {
      let kind = match def {
        "number->int8" => "i8",
        "number->int16" => "i16",
        "number->int32" => "i32",
        "number->int64" => "i64",
        "number->isize" => "isize",
        "number->uint8" => "u8",
        "number->uint16" => "u16",
        "number->uint32" => "u32",
        "number->uint64" => "u64",
        "number->usize" => "usize",
        "number->float32" => "f32",
        _ => "f64",
      };
      format!("$numberConvert({n}, {}, {})", js_string(kind), js_string(def))
    }
    ("contains-field?", [s, k]) => format!("$structContainsField({s}, {k})"),
    ("contains-index?", [coll, idx]) => format!("$containsIndex({coll}, {idx})"),
    ("to-tag", [s]) => format!("Symbol.for(\":\" + $turnStr({s}))"),
    ("to-symbol", [s]) => format!("$sym($turnStr({s}))"),
    ("map-entries", [m]) => format!("$mapEntries({m})"),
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
    ("min", [xs]) => format!("$collMin({xs})"),
    ("max", [xs]) => format!("$collMax({xs})"),
    ("min" | "&min", [a, b]) => format!("Math.min({a}, {b})"),
    ("max" | "&max", [a, b]) => format!("Math.max({a}, {b})"),
    ("compare", [a, b]) => format!("$compare({a}, {b})"),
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
    ("to-string", [x]) => format!("$toStringTrait({x})"),
    ("str", [x]) => format!("$toStr({x})"),
    ("str", xs) => format!("$strMulti({})", xs.join(", ")),
    ("str-spaced", xs) => format!("$strSpaced({})", xs.join(", ")),
    ("&str-spaced", [head_q, rest @ ..]) => {
      if rest.is_empty() {
        "\"\"".to_owned()
      } else {
        format!("$nativeStrSpaced({head_q}, {})", rest.join(", "))
      }
    }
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
    ("&number:empty", [x]) => format!("(({x}), 0)"),
    ("&str:empty", [x]) => format!("(({x}), \"\")"),
    ("destruct-list", [xs]) => format!("$destructList({xs})"),
    ("destruct-map", [m]) => format!("$mapDestruct({m})"),
    ("destruct-set", [s]) => format!("$setDestruct({s})"),
    ("destruct-str", [s]) => format!("$destructStr({s})"),
    ("nil->option", [v]) => format!("((($v) => $v === null ? $none : $some($v))({v}))"),
    ("repeat", [x, n]) => format!("$repeat({x}, {n})"),
    ("interleave", [xs, ys]) => format!("$interleave({xs}, {ys})"),
    ("chunks", [xs, n]) => format!("$chunks({xs}, {n})"),
    ("conj", [xs, rest @ ..]) if !rest.is_empty() => format!("$conj({xs}, {})", rest.join(", ")),
    ("select-keys", [m, ks]) => format!("$selectKeys({m}, {ks})"),
    ("unselect-keys", [m, ks]) => format!("$unselectKeys({m}, {ks})"),
    ("assoc-in", [coll, path, val]) => format!("$assocIn({coll}, {path}, {val})"),
    ("dissoc-in", [coll, path]) => format!("$dissocIn({coll}, {path})"),
    ("update-in", [coll, path, f]) => format!("$updateIn({coll}, {path}, {f})"),
    ("get-in", [coll, path]) => format!("$getIn({coll}, {path})"),
    ("&get-in", [coll, path]) => format!("$nativeGetIn({coll}, {path})"),
    ("contains-in?", [coll, path]) => format!("$containsIn({coll}, {path})"),
    ("fold-while", [xs, init, f]) => format!("$foldWhile({xs}, {init}, {f})"),
    ("foldl-compare", [xs, init, f]) => format!("$foldlCompare({xs}, {init}, {f})"),
    ("&list:sort-by", [xs, k]) => format!("$listSortBy({xs}, {k})"),
    ("&list:find-last", [xs, f]) => format!("$listFindLast({xs}, {f})"),
    ("&list:find-last-index", [xs, f]) => format!("$listFindLastIndex({xs}, {f})"),
    ("&list:last-index-of", [xs, item]) => format!("$listLastIndexOf({xs}, {item})"),
    ("&list:filter-pair", [xs, f]) => format!("$listFilterPair({xs}, {f})"),
    ("&list:map-pair", [xs, f]) => format!("$listMapPair({xs}, {f})"),
    ("&map:filter-kv", [m, f]) => format!("$mapFilterKv({m}, {f})"),
    ("&fn:map", [f, g]) => format!("$fnMap({f}, {g})"),
    ("&fn:bind", [m, f]) => format!("$fnBind({m}, {f})"),
    ("&fn:apply", [f, g]) => format!("$fnApply({f}, {g})"),
    ("&fn:mappend", [f, g]) => format!("$fnMappend({f}, {g})"),
    ("&dbg-print", [v]) => format!("(console.log($printable({v})), undefined)"),
    ("&edn:parse-pure", [s]) => format!("$ednParseValue({s})"),
    ("result:or-else", [res, f]) => format!("((($r, $f) => $r.tag === \"ok\" ? $r : $f())({res}, {f}))"),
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
    ("&list:foldl-shortcut", [xs, init, def, f]) => format!("$listFoldlShortcut({xs}, {init}, {def}, {f})"),
    ("foldr-shortcut", [xs, init, def, f]) => format!("$listFoldrShortcut({xs}, {init}, {def}, {f})"),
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
      format!("(console.log($printableLine({})), undefined)", xs.join(", "))
    }
    ("&assert-numeric", [val]) => val.clone(),
    ("eprintln", xs) => {
      format!("(console.error($printableLine({})), undefined)", xs.join(", "))
    }
    ("&try-catch", [thunk, handler]) => {
      let is_async = args
        .first()
        .is_some_and(|a| matches!(&a.kind, TypedExprKind::Lambda(f) if f.is_async))
        || args.iter().any(expr_has_await_js);
      if is_async {
        format!("(await $tryCatchAsync({thunk}, async () => ({handler})))")
      } else {
        format!("$tryCatch({thunk}, () => ({handler}))")
      }
    }
    ("fs:path", [p]) => format!("Object.freeze({{ __struct: \"calcit.core/FsPath\", value: {p} }})"),
    ("fs-path:to-string", [p]) => format!("({p}).value"),
    ("fs-path:read-text", [p]) => format!("$fsReadText(({p}).value, \"fs-path:read-text failed\")"),
    ("fs-path:write-text", [p, content]) => format!("$fsWriteText(({p}).value, {content}, \"fs-path:write-text failed\")"),
    ("fs-path:read-bytes", [p]) => format!("$fsReadBytes(({p}).value, \"fs-path:read-bytes failed\")"),
    ("fs-path:write-bytes", [p, content]) => format!("$fsWriteBytes(({p}).value, {content}, \"fs-path:write-bytes failed\")"),
    ("fs-path:read-dir", [p]) => format!("$fsReadDir(({p}).value, \"fs-path:read-dir failed\", false)"),
    ("fs-path:walk-dir", [p]) => format!("$fsReadDir(({p}).value, \"fs-path:walk-dir failed\", true)"),
    ("read-file", [p]) => format!("$readFile({p})"),
    ("write-file", [p, content]) => format!("$writeFile({p}, {content})"),
    ("read-dir", [p]) => format!("$readDir({p})"),
    ("read-dir", [p, rec]) => format!("$readDir({p}, {rec})"),
    ("try-read-dir", [p]) => format!("$tryReadDirStrings({p})"),
    ("try-read-dir", [p, rec]) => format!("$tryReadDirStrings({p}, {rec})"),
    ("read-stdin-text", []) => {
      "$readStdinText(\"read-stdin-text failed: host read error, invalid UTF-8, or input exceeds 4 MiB\")".to_owned()
    }
    ("enum-definition", [e]) => format!("$enumDefinition({e})"),
    ("struct-definition", [s]) => format!("$structDefinition({s})"),
    ("try-struct->map", [v]) => format!("$tryStructToMap({v})"),
    ("try-struct-assoc", [s, k, v]) => format!("$structTryWith({s}, {k}, {v})"),
    ("get-args", []) => "$getArgs()".to_owned(),
    ("get-env", [k]) => format!("$getEnv({k})"),
    ("quit!", [code]) => format!("$quit({code})"),
    ("monotonic-time-ms", []) => "$monotonicTimeMs()".to_owned(),
    ("unix-time-ms", []) => "$unixTimeMs()".to_owned(),
    ("wait-ms", [ms]) => format!("$waitMs({ms}, \"wait-ms failed\")"),
    ("secure-random-bytes", [size]) => format!("$secureRandomBytes({size}, \"secure-random-bytes failed\")"),
    ("to-lispy-string", xs) => format!("$toLispyString({})", xs.join(", ")),
    ("dbg", [x]) => format!("$dbg({x})"),
    ("dbg", [label, x]) => format!("$dbgLabeled({label}, {x})"),
    ("assert", [cond]) => format!("$assert({cond}, \"assertion failed\")"),
    ("assert", [cond, msg]) => format!("$assert({cond}, {msg})"),
    (other, [opt]) if other.starts_with("&option:empty?:impl-") => format!("(({opt}), false)"),
    (other, [res]) if other.starts_with("&result:empty?:impl-") => format!("(({res}), false)"),
    _ => {
      ctx.push_error(format!(
        "unsupported `calcit.core/{def}` call with {} argument(s) in typed-ir JS codegen",
        emitted.len()
      ));
      "undefined".to_owned()
    }
  }
}

fn emit_calcit_test_call_direct(def: &str, args: &[TypedExpr], ctx: &mut EmitContext<'_>) -> String {
  let emitted: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
  match (def, emitted.as_slice()) {
    ("fail", []) => "$raise(\"test failed\")".to_owned(),
    ("fail", [msg]) => format!("$raise({msg})"),
    ("is", [cond]) => format!("$assert({cond}, \"assertion failed\")"),
    ("is", [cond, msg]) => format!("$assert({cond}, {msg})"),
    ("is=", [a, b]) => format!("$assert($eq({a}, {b}), \"is= assertion failed\")"),
    ("is=", [a, b, msg]) => format!("$assert($eq({a}, {b}), {msg})"),
    ("is-not=", [a, b]) => format!("$assert(!$eq({a}, {b}), \"is-not= assertion failed\")"),
    ("is-not=", [a, b, msg]) => format!("$assert(!$eq({a}, {b}), {msg})"),
    ("throws?", [thunk]) => format!("(() => {{ try {{ ({thunk})(); return false; }} catch {{ return true; }} }})()"),
    ("is-throws", [thunk]) => format!(
      "(() => {{ let $threw = false; try {{ ({thunk})(); }} catch {{ $threw = true; }} if (!$threw) $raise(\"expected exception\"); return undefined; }})()"
    ),
    ("is-throws", [thunk, msg]) => format!(
      "(() => {{ let $threw = false; try {{ ({thunk})(); }} catch {{ $threw = true; }} if (!$threw) $raise({msg}); return undefined; }})()"
    ),
    _ => {
      ctx.push_error(format!(
        "unsupported `calcit.test/{def}` call with {} argument(s) in typed-ir JS codegen",
        emitted.len()
      ));
      "undefined".to_owned()
    }
  }
}

fn emit_struct_field_update(target: &TypedExpr, updates: &[TypedStructFieldUpdate], ctx: &mut EmitContext<'_>) -> String {
  let target_js = emit_expr(target, ctx);
  let mut parts = Vec::with_capacity(updates.len());
  for update in updates {
    let key = js_obj_literal_key(update.field.ref_str());
    let val = emit_expr(&update.value, ctx);
    parts.push(format!("{key}: {val}"));
  }
  format!("$cloneStruct({target_js}, {{ {} }})", parts.join(", "))
}

fn emit_lambda_expr(typed_fn: &TypedFn, ctx: &mut EmitContext<'_>) -> String {
  let (params_str, param_names, recur_target) = format_fn_params(typed_fn);
  let has_recur = body_has_recur(&typed_fn.body);
  let prev_recur = ctx.recur_params.take();
  if has_recur {
    ctx.recur_params = Some(recur_target);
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
  let async_kw = if typed_fn.is_async { "async " } else { "" };
  format!("({async_kw}({params_str}) => {{\n{body_out}}})")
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
      format!("$numberRem({}, {})", emitted[0], emitted[1])
    }
    NativeNumberFract => check_unary(proc, &emitted, ctx, |a| format!("$fract({a})")),
    NativeNumberFormat => check_binary(proc, &emitted, ctx, |a, n| format!("$numberFormat({a}, {n})")),
    NativeNumberDisplayBy => check_binary(proc, &emitted, ctx, |a, base| format!("$displayNumberBy({a}, {base})")),
    NativeNumberFits => check_binary(proc, &emitted, ctx, |a, tag| format!("$numberFits({a}, {tag})")),
    Round => check_unary(proc, &emitted, ctx, |a| format!("$round({a})")),
    Floor => check_unary(proc, &emitted, ctx, |a| format!("Math.floor({a})")),
    Ceil => check_unary(proc, &emitted, ctx, |a| format!("Math.ceil({a})")),
    Sqrt => check_unary(proc, &emitted, ctx, |a| format!("Math.sqrt({a})")),
    Sin => check_unary(proc, &emitted, ctx, |a| format!("Math.sin({a})")),
    Cos => check_unary(proc, &emitted, ctx, |a| format!("Math.cos({a})")),
    Pow => check_binary(proc, &emitted, ctx, |a, b| format!("$pow({a}, {b})")),
    IsInteger => check_unary(proc, &emitted, ctx, |a| format!("Number.isInteger({a})")),
    BitShl => check_binary(proc, &emitted, ctx, |a, b| format!("$bitOp({a}, {b}, \"<<\")")),
    BitShr => check_binary(proc, &emitted, ctx, |a, b| format!("$bitOp({a}, {b}, \">>\")")),
    BitAnd => check_binary(proc, &emitted, ctx, |a, b| format!("$bitOp({a}, {b}, \"&\")")),
    BitOr => check_binary(proc, &emitted, ctx, |a, b| format!("$bitOp({a}, {b}, \"|\")")),
    BitXor => check_binary(proc, &emitted, ctx, |a, b| format!("$bitOp({a}, {b}, \"^\")")),
    BitNot => check_unary(proc, &emitted, ctx, |a| format!("$bitNot({a})")),

    // Comparison & logic
    NativeEquals => check_binary(proc, &emitted, ctx, |a, b| format!("$eq({a}, {b})")),
    Identical => check_binary(proc, &emitted, ctx, |a, b| format!("(({a}) === ({b}))")),
    NativeLessThan => check_binary(proc, &emitted, ctx, |a, b| format!("({a} < {b})")),
    NativeGreaterThan => check_binary(proc, &emitted, ctx, |a, b| format!("({a} > {b})")),
    Not => check_unary(proc, &emitted, ctx, |a| format!("(!({a}))")),
    NativeCompare => check_binary(proc, &emitted, ctx, |a, b| format!("$compare({a}, {b})")),

    // Strings
    NativeStrConcat => check_binary(proc, &emitted, ctx, |a, b| format!("$strConcat2({a}, {b})")),
    NativeStr => match emitted.as_slice() {
      [] => "\"\"".to_owned(),
      [a] => format!("$toStr({a})"),
      xs => format!("((...$xs) => $toStr($xs[0]))({})", xs.join(", ")),
    },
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
    NativeStrNth => check_binary(proc, &emitted, ctx, |s, idx| format!("$strNthStrict({s}, {idx})")),
    IsBlank => check_unary(proc, &emitted, ctx, |s| format!("(({s}).trim().length === 0)")),
    NativeJsStrToUpperCase => check_unary(proc, &emitted, ctx, |s| format!("({s}).toUpperCase()")),
    NativeJsStrToLowerCase => check_unary(proc, &emitted, ctx, |s| format!("({s}).toLowerCase()")),
    ParseFloat => check_unary(proc, &emitted, ctx, |s| format!("$tryParseFloat({s})")),

    // Lists
    List => format!("[{}]", emitted.join(", ")),
    NativeListCount => check_unary(proc, &emitted, ctx, |xs| format!("({xs}).length")),
    NativeListEmpty => check_unary(proc, &emitted, ctx, |xs| format!("(({xs}).length === 0)")),
    NativeListNth => check_binary(proc, &emitted, ctx, |xs, idx| format!("$listNthStrict({xs}, {idx})")),
    NativeListFirst => check_unary(proc, &emitted, ctx, |xs| format!("$listFirst({xs})")),
    NativeListLast => check_unary(proc, &emitted, ctx, |xs| format!("$listLast({xs})")),
    NativeListRest => check_unary(proc, &emitted, ctx, |xs| format!("({xs}).slice(1)")),
    NativeListButlast | Butlast => check_unary(proc, &emitted, ctx, |xs| format!("({xs}).slice(0, -1)")),
    NativeListAppend | Append => check_binary(proc, &emitted, ctx, |xs, item| format!("[...({xs}), {item}]")),
    NativeListPrepend | Prepend => check_binary(proc, &emitted, ctx, |xs, item| format!("[{item}, ...({xs})]")),
    NativeListConcat => format!("[].concat({})", emitted.join(", ")),
    NativeListReverse => check_unary(proc, &emitted, ctx, |xs| format!("$listReverse({xs})")),
    NativeListSlice => match emitted.as_slice() {
      [xs, start] => format!("$listSliceStrict({xs}, {start})"),
      [xs, start, end] => format!("$listSliceStrict({xs}, {start}, {end})"),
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
    FoldrShortcut => {
      if emitted.len() != 4 {
        ctx.push_error(format!("proc `{proc}` expects 4 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$listFoldrShortcut({}, {}, {}, {})", emitted[0], emitted[1], emitted[2], emitted[3])
    }
    NativeListToSet => check_unary(proc, &emitted, ctx, |xs| format!("$listToSet({xs})")),
    NativeListRange | Range => format!("$range({})", emitted.join(", ")),
    NativeBufListNew => format!("$makeBufList({})", emitted.join(", ")),
    NativeBufListPush => check_binary(proc, &emitted, ctx, |b, x| format!("$bufListPush({b}, {x})")),
    NativeBufListConcat => check_binary(proc, &emitted, ctx, |b, xs| format!("$bufListConcat({b}, {xs})")),
    NativeBufListToList => check_unary(proc, &emitted, ctx, |b| format!("Array.from({b})")),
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
    NativeMapCommonKeys => check_binary(proc, &emitted, ctx, |a, b| format!("$mapCommonKeys({a}, {b})")),
    NativeMapDiffKeys => check_binary(proc, &emitted, ctx, |a, b| format!("$mapDiffKeys({a}, {b})")),
    NativeMapDiffNew => check_binary(proc, &emitted, ctx, |a, b| format!("$mapDiffNew({a}, {b})")),
    NativeMapDiffTriple => check_binary(proc, &emitted, ctx, |a, b| format!("$mapDiffTriple({a}, {b})")),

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
    NativeStruct => {
      if emitted.is_empty() {
        ctx.push_error(format!("proc `{proc}` expects at least 1 argument, got 0"));
        return "undefined".to_owned();
      }
      format!("$nativeStructConstruct({})", emitted.join(", "))
    }
    NativeStructNew => {
      if emitted.is_empty() {
        ctx.push_error(format!("proc `{proc}` expects at least 1 argument, got 0"));
        return "undefined".to_owned();
      }
      format!("$structDefNew({})", emitted.join(", "))
    }
    NativeEnumNew => {
      if emitted.len() < 2 {
        ctx.push_error(format!("proc `{proc}` expects at least 2 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$enumDefNew({})", emitted.join(", "))
    }
    NativeTraitNew => match emitted.as_slice() {
      [name, methods] => format!("$traitNew({name}, {methods})"),
      [name, methods, reqs] => format!("$traitNew({name}, {methods}, {reqs})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 2 or 3 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeImplNew => {
      if emitted.is_empty() {
        ctx.push_error(format!("proc `{proc}` expects at least 1 argument, got 0"));
        return "undefined".to_owned();
      }
      format!("$implNew({})", emitted.join(", "))
    }
    NativeImplOrigin => check_unary(proc, &emitted, ctx, |imp| format!("$implOrigin({imp})")),
    NativeImplGet => check_binary(proc, &emitted, ctx, |imp, k| format!("$implGet({imp}, {k})")),
    NativeImplNth => check_binary(proc, &emitted, ctx, |imp, i| format!("$implNth({imp}, {i})")),
    NativeEnumDefHasVariant => check_binary(proc, &emitted, ctx, |e, tag| format!("$enumDefHasVariant({e}, {tag})")),
    NativeEnumDefVariantArity => check_binary(proc, &emitted, ctx, |e, tag| format!("$enumDefVariantArity({e}, {tag})")),
    NativeStructCount => check_unary(proc, &emitted, ctx, |s| format!("(Object.keys({s}).length - 1)")),
    NativeStructContains => check_binary(proc, &emitted, ctx, |s, k| format!("$structContains({s}, {k})")),
    NativeStructToMap => check_unary(proc, &emitted, ctx, |s| format!("$structToMap({s})")),
    NativeStructTryToMap => check_unary(proc, &emitted, ctx, |s| format!("$tryStructToMap({s})")),
    NativeStructTryWith => {
      if emitted.len() < 3 || !(emitted.len() - 1).is_multiple_of(2) {
        ctx.push_error(format!(
          "proc `{proc}` expects a struct and one or more key/value pairs, got {} argument(s)",
          emitted.len()
        ));
        return "undefined".to_owned();
      }
      format!("$structTryWith({})", emitted.join(", "))
    }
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
    NativeEnumParams => check_unary(proc, &emitted, ctx, |e| format!("(({e}).fields.slice())")),
    NativeEnumDefinition => check_unary(proc, &emitted, ctx, |e| format!("$enumDefinition({e})")),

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
    SymbolQuestion => check_unary(proc, &emitted, ctx, |v| {
      format!("(($v) => $v !== null && typeof $v === \"object\" && $v.__kind === \"symbol\")({v})")
    }),
    ListQuestion | NativeListQ => check_unary(proc, &emitted, ctx, |v| format!("Array.isArray({v})")),
    MapQuestion => check_unary(proc, &emitted, ctx, |v| format!("(({v}) instanceof Map)")),
    SetQuestion => check_unary(proc, &emitted, ctx, |v| format!("(({v}) instanceof Set)")),
    FnQuestion => check_unary(proc, &emitted, ctx, |v| format!("(typeof ({v}) === \"function\")")),
    StructQuestion => check_unary(proc, &emitted, ctx, |v| format!("$isStruct({v})")),
    EnumQuestion => check_unary(proc, &emitted, ctx, |v| format!("$isEnum({v})")),

    // Control & metadata
    NativeAssertTraits => match emitted.as_slice() {
      [] => "undefined".to_owned(),
      [first] => format!("({first})"),
      [first, rest @ ..] => format!("((($v) => ({}, $v))({first}))", rest.join(", ")),
    },
    Raise | Unreachable | NativeUnreachable | Todo => {
      let msg = emitted.first().cloned().unwrap_or_else(|| js_string(&format!("trap: {proc}")));
      format!("$raise({msg})")
    }
    NativeHash => check_unary(proc, &emitted, ctx, |v| format!("$hash({v})")),
    TypeOf => check_unary(proc, &emitted, ctx, |v| format!("$typeOf({v})")),
    TurnTag => check_unary(proc, &emitted, ctx, |v| format!("Symbol.for(\":\" + $turnStr({v}))")),
    TurnSymbol => check_unary(proc, &emitted, ctx, |v| format!("$sym($turnStr({v}))")),
    NativeGetCalcitBackend | NativeGetCalcitRunningMode => "Symbol.for(\":js\")".to_owned(),
    NativeDisplayStack => {
      if emitted.is_empty() {
        "undefined".to_owned()
      } else {
        format!("((..._xs) => undefined)({})", emitted.join(", "))
      }
    }
    FormatToLisp => check_unary(proc, &emitted, ctx, |v| format!("$formatToLisp({v})")),
    FormatToCirru => check_unary(proc, &emitted, ctx, |v| format!("$formatToLisp({v})")),
    FormatCirru => match emitted.as_slice() {
      [v] => format!("$formatCirru({v}, false)"),
      [v, use_inline] => format!("$formatCirru({v}, {use_inline})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    FormatCirruOneLiner => check_unary(proc, &emitted, ctx, |v| format!("$formatCirruOneLiner({v})")),
    ParseCirru => check_unary(proc, &emitted, ctx, |s| format!("$parseCirru({s})")),
    ParseCirruList => check_unary(proc, &emitted, ctx, |s| format!("$parseCirruList({s})")),
    NativeTryParseCirru => check_binary(proc, &emitted, ctx, |res_def, s| format!("({res_def}, $tryParseCirru({s}))")),
    NativeTryParseCirruList => check_binary(proc, &emitted, ctx, |res_def, s| format!("({res_def}, $tryParseCirruList({s}))")),
    NativeCirruType => check_unary(proc, &emitted, ctx, |q| format!("$cirruType({q})")),
    NativeCirruNth => check_binary(proc, &emitted, ctx, |q, idx| format!("$cirruNth({q}, {idx})")),
    NativeCirruQuoteToList => check_unary(proc, &emitted, ctx, |q| format!("$cirruQuoteToListStrict({q})")),
    NativeCirruQuoteLeafText => check_unary(proc, &emitted, ctx, |q| format!("$cirruQuoteLeafTextStrict({q})")),
    PrStr => format!("$toLispyString({})", emitted.join(", ")),
    GenerateId => match emitted.as_slice() {
      [] => "$generateId()".to_owned(),
      [len] => format!("$generateId({len})"),
      [len, charset] => format!("$generateId({len}, {charset})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 0..=2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    FormatCirruEdn => match emitted.as_slice() {
      [v] => format!("$formatCirruEdn({v}, true)"),
      [v, use_inline] => format!("$formatCirruEdn({v}, {use_inline})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeTryParseCirruEdn => match emitted.as_slice() {
      [res_def, s] => format!("({res_def}, $tryParseCirruEdnRaw({s}))"),
      [res_def, s, _opts] => format!("({res_def}, $tryParseCirruEdnRaw({s}))"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 2 or 3 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeTryParseEdnValue => check_ternary(proc, &emitted, ctx, |res_def, edn_def, s| {
      format!("({res_def}, {edn_def}, $ednParseValue({s}))")
    }),
    JsonStringify => check_unary(proc, &emitted, ctx, |v| format!("$jsonStringify({v})")),
    JsonPretty => check_unary(proc, &emitted, ctx, |v| format!("$jsonPretty({v})")),
    NativeTryParseJson => check_binary(proc, &emitted, ctx, |res_def, s| format!("({res_def}, $tryParseJson({s}))")),
    NativeTryParseJsonValue => check_ternary(proc, &emitted, ctx, |res_def, json_def, s| {
      format!("({res_def}, {json_def}, $jsonParseValue({s}))")
    }),
    Quit => check_unary(proc, &emitted, ctx, |code| format!("$quit({code})")),
    GetArgs => {
      if !check_arity(0, ctx) {
        return "undefined".to_owned();
      }
      "$getArgs()".to_owned()
    }
    GetEnv => check_unary(proc, &emitted, ctx, |k| format!("$getEnv({k})")),
    MonotonicTimeMs => {
      if !check_arity(0, ctx) {
        return "undefined".to_owned();
      }
      "$monotonicTimeMs()".to_owned()
    }
    UnixTimeMs => {
      if !check_arity(0, ctx) {
        return "undefined".to_owned();
      }
      "$unixTimeMs()".to_owned()
    }
    NativeWaitMs => check_ternary(proc, &emitted, ctx, |res_def, ms, host_err| {
      format!("({res_def}, $waitMs({ms}, {host_err}))")
    }),
    NativeSecureRandomBytes => check_ternary(proc, &emitted, ctx, |res_def, size, host_err| {
      format!("({res_def}, $secureRandomBytes({size}, {host_err}))")
    }),
    ReadFile => check_unary(proc, &emitted, ctx, |p| format!("$readFile({p})")),
    WriteFile => check_binary(proc, &emitted, ctx, |p, content| format!("$writeFile({p}, {content})")),
    ReadDir => match emitted.as_slice() {
      [p] => format!("$readDir({p})"),
      [p, rec] => format!("$readDir({p}, {rec})"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 1 or 2 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeFsReadText => check_ternary(proc, &emitted, ctx, |res_def, p, host_err| {
      format!("({res_def}, $fsReadText({p}, {host_err}))")
    }),
    NativeFsWriteText => {
      if emitted.len() != 4 {
        ctx.push_error(format!("proc `{proc}` expects 4 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("({}, $fsWriteText({}, {}, {}))", emitted[0], emitted[1], emitted[2], emitted[3])
    }
    NativeFsReadBytes => check_ternary(proc, &emitted, ctx, |res_def, p, host_err| {
      format!("({res_def}, $fsReadBytes({p}, {host_err}))")
    }),
    NativeFsWriteBytes => {
      if emitted.len() != 4 {
        ctx.push_error(format!("proc `{proc}` expects 4 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("({}, $fsWriteBytes({}, {}, {}))", emitted[0], emitted[1], emitted[2], emitted[3])
    }
    NativeFsReadDir => match emitted.as_slice() {
      [res_def, path_def, p, host_err] => format!("({res_def}, {path_def}, $fsReadDir({p}, {host_err}, false))"),
      [res_def, path_def, p, host_err, rec] => format!("({res_def}, {path_def}, $fsReadDir({p}, {host_err}, {rec}))"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 4 or 5 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeReadStdinText => check_binary(proc, &emitted, ctx, |res_def, host_err| {
      format!("({res_def}, $readStdinText({host_err}))")
    }),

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

fn trait_cmp_key_js(t: &CalcitTrait, fallback_ns: &str, fallback_name: &str) -> String {
  if let Some(rid) = t.runtime_id {
    return format!("[1, 0, {rid}]");
  }
  let owner = t
    .definition_ref
    .as_deref()
    .map(str::to_owned)
    .or_else(|| (!fallback_ns.is_empty()).then(|| format!("{fallback_ns}/{fallback_name}")));
  let owner_js = owner.as_deref().map_or_else(|| "null".to_owned(), js_string);
  let methods: Vec<String> = t.methods.iter().map(|m| js_string(m.ref_str())).collect();
  format!("[0, {owner_js}, {}, [{}]]", js_string(t.name.ref_str()), methods.join(", "))
}

fn impl_cmp_key_js(imp: &calcit_core::calcit::CalcitImpl) -> String {
  let origin_js = match &imp.origin {
    Some(t) => trait_cmp_key_js(t, "", t.name.ref_str()),
    None => "null".to_owned(),
  };
  let fields: Vec<String> = imp.fields.iter().map(|f| js_string(f.ref_str())).collect();
  format!("[{}, {origin_js}, [{}]]", js_string(imp.name.ref_str()), fields.join(", "))
}

fn default_val_cmp_key_js(v: &Option<calcit_core::calcit::Calcit>) -> String {
  use calcit_core::calcit::Calcit;
  match v {
    None => "null".to_owned(),
    Some(Calcit::Bool(b)) => format!("[1, {b}]"),
    Some(Calcit::Number(n)) => format!("[2, {}]", emit_literal(&TypedLiteral::Number(*n))),
    Some(Calcit::Str(s)) => format!("[3, {}]", js_string(s)),
    Some(Calcit::Tag(t)) => format!("[4, {}]", js_string(t.ref_str())),
    Some(Calcit::List(_)) => "[5]".to_owned(),
    Some(Calcit::Map(_)) => "[6]".to_owned(),
    Some(Calcit::Set(_)) => "[7]".to_owned(),
    Some(other) => format!("[8, {}]", js_string(&other.lisp_str())),
  }
}

fn type_cmp_key_js(ty: &calcit_core::calcit::CalcitTypeAnnotation, depth: usize) -> String {
  use calcit_core::calcit::{CalcitTypeAnnotation as T, NullableOrigin, SchemaKind};
  if depth > 12 {
    return "[99]".to_owned();
  }
  match ty {
    T::Dynamic => "[0]".to_owned(),
    T::Nil => "[1, \"Nil\"]".to_owned(),
    T::Unit => "[1, \"Unit\"]".to_owned(),
    T::Bool => "[1, \"Bool\"]".to_owned(),
    T::Number => "[1, \"Number\"]".to_owned(),
    T::Numeric(k) => format!("[2, {}]", js_string(k.tag_name())),
    T::String => "[1, \"String\"]".to_owned(),
    T::Symbol => "[1, \"Symbol\"]".to_owned(),
    T::Tag => "[1, \"Tag\"]".to_owned(),
    T::Buffer => "[1, \"Buffer\"]".to_owned(),
    T::BufList => "[1, \"BufList\"]".to_owned(),
    T::CirruQuote => "[1, \"CirruQuote\"]".to_owned(),
    T::Method => "[1, \"Method\"]".to_owned(),
    T::FfiResource => "[1, \"FfiResource\"]".to_owned(),
    T::Any => "[1, \"Any\"]".to_owned(),
    T::JsObject => "[1, \"JsObject\"]".to_owned(),
    T::AnonymousEnum => "[12, \":enum\"]".to_owned(),
    T::Never => "[1, \"Never\"]".to_owned(),
    T::DynFn => "[3]".to_owned(),
    T::TypeVar(v) => format!("[4, {}]", js_string(v)),
    T::List(inner) => format!("[5, {}]", type_cmp_key_js(inner, depth + 1)),
    T::Set(inner) => format!("[6, {}]", type_cmp_key_js(inner, depth + 1)),
    T::Map(k, v) => format!("[7, {}, {}]", type_cmp_key_js(k, depth + 1), type_cmp_key_js(v, depth + 1)),
    T::Tuple(slots) => {
      let items: Vec<String> = slots.iter().map(|s| type_cmp_key_js(s, depth + 1)).collect();
      format!("[8, [{}]]", items.join(", "))
    }
    T::Ref(inner, _) => format!("[9, {}]", type_cmp_key_js(inner, depth + 1)),
    T::Variadic(inner) => format!("[10, {}]", type_cmp_key_js(inner, depth + 1)),
    T::Nullable(inner, origin) => {
      let tag = match origin {
        NullableOrigin::JsHost => "js-host",
        NullableOrigin::Inferred => "inferred",
      };
      format!("[11, {}, {}]", js_string(tag), type_cmp_key_js(inner, depth + 1))
    }
    T::Custom(c) => format!("[12, {}]", js_string(&c.lisp_str())),
    T::StructValue(s) => format!("[13, {}, []]", struct_cmp_key_js(s, None, None, depth + 1)),
    T::Struct(s, args) => {
      let items: Vec<String> = args.iter().map(|a| type_cmp_key_js(a, depth + 1)).collect();
      format!("[13, {}, [{}]]", struct_cmp_key_js(s, None, None, depth + 1), items.join(", "))
    }
    T::EnumValue(e) => format!("[14, {}, []]", enum_cmp_key_js(e, None, None, depth + 1)),
    T::Enum(e, args) => {
      let items: Vec<String> = args.iter().map(|a| type_cmp_key_js(a, depth + 1)).collect();
      format!("[14, {}, [{}]]", enum_cmp_key_js(e, None, None, depth + 1), items.join(", "))
    }
    T::StructDef(s) => format!("[15, {}]", struct_cmp_key_js(s, None, None, depth + 1)),
    T::EnumDef(e) => format!("[16, {}]", enum_cmp_key_js(e, None, None, depth + 1)),
    T::Trait(t) => format!("[17, {}]", trait_cmp_key_js(t, "", t.name.ref_str())),
    T::DynTrait(t) => format!("[18, {}]", trait_cmp_key_js(t, "", t.name.ref_str())),
    T::TraitSet(ts) => {
      let items: Vec<String> = ts.iter().map(|t| trait_cmp_key_js(t, "", t.name.ref_str())).collect();
      format!("[19, [{}]]", items.join(", "))
    }
    T::TypeRef(name, args) => {
      let items: Vec<String> = args.iter().map(|a| type_cmp_key_js(a, depth + 1)).collect();
      if let Some(s) = ty.resolve_to_struct() {
        format!("[13, {}, [{}]]", struct_cmp_key_js(&s, None, None, depth + 1), items.join(", "))
      } else if let Some(e) = ty.resolve_to_enum() {
        format!("[14, {}, [{}]]", enum_cmp_key_js(&e, None, None, depth + 1), items.join(", "))
      } else {
        format!("[20, {}, [{}]]", js_string(name.trim_start_matches('\'')), items.join(", "))
      }
    }
    T::TypeSlot(name) => format!("[21, {}]", js_string(name)),
    T::Syntax(_) => format!("[23, {}]", js_string(&ty.to_brief_string())),
    T::Macro(_) => format!("[24, {}]", js_string(&ty.to_brief_string())),
    T::Fn(info) => {
      let generics: Vec<String> = info.generics.iter().map(|g| js_string(g)).collect();
      let bounds: Vec<String> = info
        .where_bounds
        .iter()
        .map(|b| {
          let traits: Vec<String> = b.traits.iter().map(|t| trait_cmp_key_js(t, "", t.name.ref_str())).collect();
          format!("[{}, [{}]]", js_string(&b.name), traits.join(", "))
        })
        .collect();
      let args: Vec<String> = info.arg_types.iter().map(|a| type_cmp_key_js(a, depth + 1)).collect();
      let ret = type_cmp_key_js(&info.return_type, depth + 1);
      let kind_str = if matches!(info.fn_kind, SchemaKind::Macro) {
        "\"macro\""
      } else {
        "\"fn\""
      };
      let rest_js = info
        .rest_type
        .as_ref()
        .map_or_else(|| "null".to_owned(), |r| type_cmp_key_js(r, depth + 1));
      let is_async = info.is_async_invocation();
      let mut feats: Vec<String> = info.features.iter().map(|f| f.ref_str().to_owned()).collect();
      feats.sort();
      let feats_js: Vec<String> = feats.iter().map(|f| js_string(f)).collect();
      let open_js = info.open_reason.0.map_or_else(|| "null".to_owned(), |r| js_string(r.as_str()));
      format!(
        "[22, [{}], [{}], [{}], {ret}, {kind_str}, {rest_js}, {is_async}, [{}], {open_js}]",
        generics.join(", "),
        bounds.join(", "),
        args.join(", "),
        feats_js.join(", ")
      )
    }
  }
}

fn struct_cmp_key_js(s: &CalcitStructDef, fallback_ns: Option<&str>, fallback_name: Option<&str>, depth: usize) -> String {
  let owner = s
    .definition_ref
    .as_deref()
    .map(str::to_owned)
    .or_else(|| fallback_ns.zip(fallback_name).map(|(ns, name)| format!("{ns}/{name}")));
  let owner_js = owner.as_deref().map_or_else(|| "null".to_owned(), js_string);
  let fields: Vec<String> = s.fields.iter().map(|f| js_string(f.ref_str())).collect();
  if depth > 4 {
    return format!("[{owner_js}, {}, [{}]]", js_string(s.name.ref_str()), fields.join(", "));
  }
  let field_tys: Vec<String> = s.field_types.iter().map(|t| type_cmp_key_js(t, depth + 1)).collect();
  let generics: Vec<String> = s.generics.iter().map(|g| js_string(g)).collect();
  let bounds: Vec<String> = s
    .where_bounds
    .iter()
    .map(|b| {
      let traits: Vec<String> = b.traits.iter().map(|t| trait_cmp_key_js(t, "", t.name.ref_str())).collect();
      format!("[{}, [{}]]", js_string(&b.name), traits.join(", "))
    })
    .collect();
  let defaults: Vec<String> = s.field_defaults.iter().map(default_val_cmp_key_js).collect();
  let impls: Vec<String> = s.impls.iter().map(|i| impl_cmp_key_js(i)).collect();
  format!(
    "[{owner_js}, {}, [{}], [{}], [{}], [{}], [{}], [{}]]",
    js_string(s.name.ref_str()),
    fields.join(", "),
    field_tys.join(", "),
    generics.join(", "),
    bounds.join(", "),
    defaults.join(", "),
    impls.join(", ")
  )
}

fn enum_cmp_key_js(e: &CalcitEnumDef, fallback_ns: Option<&str>, fallback_name: Option<&str>, depth: usize) -> String {
  let owner = e
    .definition_ref()
    .map(ToString::to_string)
    .or_else(|| fallback_ns.zip(fallback_name).map(|(ns, name)| format!("{ns}/{name}")));
  let owner_js = owner.as_deref().map_or_else(|| "null".to_owned(), js_string);
  if depth > 4 {
    return format!("[{owner_js}, {}]", js_string(e.name().ref_str()));
  }
  let generics: Vec<String> = e.generics().iter().map(|g| js_string(g)).collect();
  let bounds: Vec<String> = e
    .where_bounds()
    .iter()
    .map(|b| {
      let traits: Vec<String> = b.traits.iter().map(|t| trait_cmp_key_js(t, "", t.name.ref_str())).collect();
      format!("[{}, [{}]]", js_string(&b.name), traits.join(", "))
    })
    .collect();
  let variants: Vec<String> = e
    .variants()
    .iter()
    .map(|v| {
      let payloads: Vec<String> = v.payload_types().iter().map(|t| type_cmp_key_js(t, depth + 1)).collect();
      format!("[{}, [{}]]", js_string(v.tag.ref_str()), payloads.join(", "))
    })
    .collect();
  let impls: Vec<String> = e.impls.iter().map(|i| impl_cmp_key_js(i)).collect();
  format!(
    "[{owner_js}, {}, [{}], [{}], [{}], [{}]]",
    js_string(e.name().ref_str()),
    generics.join(", "),
    bounds.join(", "),
    variants.join(", "),
    impls.join(", ")
  )
}

fn emit_calcit_impl_value(field_name: &str, val: &calcit_core::calcit::Calcit, ctx: &mut EmitContext<'_>) -> String {
  use calcit_core::calcit::Calcit;
  match val {
    Calcit::Nil => "null".to_owned(),
    Calcit::Unit => "undefined".to_owned(),
    Calcit::Bool(b) => b.to_string(),
    Calcit::Number(n) => emit_literal(&TypedLiteral::Number(*n)),
    Calcit::Str(s) => js_string(s),
    Calcit::Tag(t) => format!("Symbol.for({})", js_string(&format!(":{}", t.ref_str()))),
    Calcit::Symbol { sym, .. } => format!("$sym({})", js_string(sym)),
    Calcit::Import(imp) => {
      if ctx.program.modules.get(&imp.ns).is_some_and(|m| m.defs.contains_key(&imp.def)) {
        ctx.top_level_ident(&imp.ns, &imp.def)
      } else if imp.ns.as_ref() == CORE_NS {
        emit_core_global_ref(imp.def.as_ref(), ctx)
      } else {
        ctx.top_level_ident(&imp.ns, &imp.def)
      }
    }
    Calcit::Proc(proc) => {
      if let Some(arity) = proc.arity()
        && Some(arity.min) == arity.max
      {
        let mut params = Vec::with_capacity(arity.min);
        let mut args = Vec::with_capacity(arity.min);
        for i in 0..arity.min {
          let sym: Arc<str> = Arc::from(format!("_p{i}"));
          let idx = (60_900 + i) as u16;
          params.push(format!("_p{i}"));
          args.push(TypedExpr {
            ty: calcit_core::calcit::DYNAMIC_TYPE.clone(),
            kind: TypedExprKind::Local { sym, idx },
            location: None,
          });
        }
        let body_js = emit_call_proc(*proc, &args, ctx);
        format!("(({}) => {body_js})", params.join(", "))
      } else {
        format!("((..._xs) => $applyProc({}, _xs))", js_string(proc.as_ref()))
      }
    }
    other => {
      ctx.push_error(format!(
        "impl literal method `:{field_name}` carries unlowered value `{}` that cannot be emitted directly",
        other.lisp_str()
      ));
      "undefined".to_owned()
    }
  }
}

fn emit_trait_def_js(t: &CalcitTrait, fallback_ns: &str, fallback_name: &str) -> String {
  let id = trait_id(t, fallback_ns, fallback_name);
  let has_owner = t.definition_ref.is_some() || !fallback_ns.is_empty();
  let runtime_id = t.runtime_id.map_or_else(|| "null".to_owned(), |r| r.to_string());
  let methods: Vec<String> = t.methods.iter().map(|m| js_string(m.ref_str())).collect();
  let cmp_key = trait_cmp_key_js(t, fallback_ns, fallback_name);
  format!(
    "Object.freeze({{ __kind: \"trait-def\", name: {}, shortName: {}, hasOwner: {has_owner}, runtimeSource: 0, runtimeId: {runtime_id}, methods: [{}], cmpKey: {cmp_key} }})",
    js_string(&id),
    js_string(t.name.ref_str()),
    methods.join(", ")
  )
}

fn emit_struct_def_js(s: &CalcitStructDef, fallback_ns: Option<&str>, fallback_name: Option<&str>, register: bool) -> String {
  let id = struct_id(s, fallback_ns, fallback_name);
  let has_owner = s.definition_ref.is_some() || (fallback_ns.is_some() && fallback_name.is_some());
  let fields: Vec<String> = s.fields.iter().map(|f| js_string(f.ref_str())).collect();
  let cmp_key = struct_cmp_key_js(s, fallback_ns, fallback_name, 0);
  let obj = format!(
    "Object.freeze({{ __kind: \"struct-def\", name: {}, shortName: {}, hasOwner: {has_owner}, fields: [{}], cmpKey: {cmp_key} }})",
    js_string(&id),
    js_string(s.name.ref_str()),
    fields.join(", ")
  );
  if register { format!("$regStructDef({obj})") } else { obj }
}

fn emit_enum_def_js(e: &CalcitEnumDef, fallback_ns: Option<&str>, fallback_name: Option<&str>, register: bool) -> String {
  let id = enum_id(e, fallback_ns, fallback_name);
  let has_owner = e.definition_ref().is_some() || (fallback_ns.is_some() && fallback_name.is_some());
  let variants: Vec<String> = e
    .variants()
    .iter()
    .map(|v| {
      let payloads: Vec<String> = v.payload_types().iter().map(|t| js_string(&t.to_brief_string())).collect();
      format!("[{}, [{}]]", js_string(v.tag.ref_str()), payloads.join(", "))
    })
    .collect();
  let cmp_key = enum_cmp_key_js(e, fallback_ns, fallback_name, 0);
  let obj = format!(
    "Object.freeze({{ __kind: \"enum-def\", name: {}, shortName: {}, hasOwner: {has_owner}, variants: [{}], cmpKey: {cmp_key} }})",
    js_string(&id),
    js_string(e.name().ref_str()),
    variants.join(", ")
  );
  if register { format!("$regEnumDef({obj})") } else { obj }
}

fn mangle_local(param: &TypedParam) -> String {
  mangle_ident(&param.sym)
}

fn mangle_qualified_ident(ns: &str, def: &str) -> String {
  format!("{}__{}", mangle_ns_prefix(ns), mangle_ident(def))
}

fn mangle_ns_prefix(ns: &str) -> String {
  if ns.is_empty() {
    return "_".to_owned();
  }
  let mut out = String::with_capacity(ns.len() + 4);
  for (idx, ch) in ns.chars().enumerate() {
    match ch {
      '_' => out.push_str("$us"),
      'a'..='z' | 'A'..='Z' => out.push(ch),
      '0'..='9' => {
        if idx == 0 {
          out.push('_');
        }
        out.push(ch);
      }
      '-' => out.push('_'),
      '.' => out.push_str("$dot"),
      '/' => out.push_str("$slash"),
      ':' => out.push_str("$colon"),
      '$' => out.push_str("$dlr"),
      other => {
        let _ = write!(out, "$u{:x}", other as u32);
      }
    }
  }
  if is_js_reserved(&out) || out.starts_with('$') {
    format!("_{out}")
  } else {
    out
  }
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

fn js_obj_literal_key(name: &str) -> String {
  if name == "__proto__" {
    "[\"__proto__\"]".to_owned()
  } else {
    js_prop_key(name)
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

fn emit_checked_bool_cond(cond: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  let raw = emit_expr(cond, ctx);
  if expr_is_guaranteed_js_boolean(cond) {
    raw
  } else {
    format!("$assertBool({raw})")
  }
}

fn expr_is_guaranteed_js_boolean(expr: &TypedExpr) -> bool {
  use calcit_core::calcit::CalcitProc::*;
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Bool(_)) => true,
    TypedExprKind::CallProc { proc, .. } => matches!(
      proc,
      Not
        | Identical
        | NativeEquals
        | NativeLessThan
        | NativeGreaterThan
        | NilQuestion
        | BoolQuestion
        | NumberQuestion
        | StringQuestion
        | TagQuestion
        | SymbolQuestion
        | ListQuestion
        | NativeListQ
        | MapQuestion
        | SetQuestion
        | FnQuestion
        | StructQuestion
        | EnumQuestion
        | NativeEnumDefHasVariant
        | NativeStructMatches
        | NativeListEmpty
        | NativeListContains
        | NativeListIncludes
        | NativeMapEmpty
        | NativeMapContains
        | NativeMapIncludes
        | NativeSetEmpty
        | NativeSetIncludes
        | NativeStrEmpty
    ),
    _ => false,
  }
}

/// Minimal pure-JS runtime preamble for static-core Typed IR output.
const RUNTIME_PREAMBLE: &str = r#"// Calcit Typed Core IR — minimal static-core JS runtime preamble
const $none = Object.freeze({ __enum: "calcit.core/Option", tag: "none", fields: [] });
const $some = (v) => Object.freeze({ __enum: "calcit.core/Option", tag: "some", fields: [v] });
const $ok = (v) => Object.freeze({ __enum: "calcit.core/Result", tag: "ok", fields: [v] });
const $err = (e) => Object.freeze({ __enum: "calcit.core/Result", tag: "err", fields: [e] });
const $sym = (s) => Object.freeze({ __kind: "symbol", value: String(s) });
const $CIRRU_QUOTES = (globalThis[Symbol.for("calcit.typed_ir.cirru_quotes")] ??= new WeakSet());
const $CIRRU_QUOTE_SYM = Symbol.for("calcit.typed_ir.cirru_quote");
const $cirruQuote = (node) => {
  const q = Object.freeze({ [$CIRRU_QUOTE_SYM]: true, node });
  $CIRRU_QUOTES.add(q);
  return q;
};
const $isCirruQuote = (v) => v !== null && typeof v === "object" && $CIRRU_QUOTES.has(v);
function $assertBool(v) {
  if (typeof v !== "boolean") {
    throw new TypeError("if condition expects a Bool");
  }
  return v;
}
const $implsByType = (globalThis[Symbol.for("calcit.typed_ir.impls")] ??= new Map());
const $enumDefs = (globalThis[Symbol.for("calcit.typed_ir.enum_defs")] ??= new Map());
const $structDefs = (globalThis[Symbol.for("calcit.typed_ir.struct_defs")] ??= new Map());
const $traitIdBox = (globalThis[Symbol.for("calcit.typed_ir.trait_id")] ??= { next: 1 });
const $fnIds = (globalThis[Symbol.for("calcit.typed_ir.fn_ids")] ??= { map: new WeakMap(), next: 1 });
const $STRUCT_DEF_SYM = Symbol.for("calcit.typed_ir.struct_def");
const $IMPL_METHODS_SYM = Symbol.for("calcit.typed_ir.impl_methods");
function $fnId(fn) {
  let id = $fnIds.map.get(fn);
  if (id === undefined) {
    id = $fnIds.next++;
    $fnIds.map.set(fn, id);
  }
  return id;
}
function $regEnumDef(def) {
  if (def && def.name && def.name.includes("/")) {
    $enumDefs.set(def.name, def);
  }
  return def;
}
function $regStructDef(def) {
  if (def && def.name && def.name.includes("/")) {
    $structDefs.set(def.name, def);
  }
  return def;
}
function $withStructDef(obj, def) {
  Object.defineProperty(obj, $STRUCT_DEF_SYM, { value: def, enumerable: false });
  return Object.freeze(obj);
}
function $cloneStruct(base, patch) {
  const next = { ...base, ...patch };
  if (base && base[$STRUCT_DEF_SYM]) {
    Object.defineProperty(next, $STRUCT_DEF_SYM, { value: base[$STRUCT_DEF_SYM], enumerable: false });
  }
  return Object.freeze(next);
}
function $makeImplDef(name, origin, fields, cmpKey, methodsObj) {
  const out = {};
  const methods = Object.create(null);
  if (methodsObj && typeof methodsObj === "object") {
    for (const k of Object.getOwnPropertyNames(methodsObj)) {
      Object.defineProperty(methods, k, { value: methodsObj[k], enumerable: true, configurable: false, writable: false });
    }
  }
  Object.freeze(methods);
  Object.defineProperty(out, $IMPL_METHODS_SYM, { value: methods, enumerable: false });
  Object.defineProperty(out, "__kind", { value: "impl-def", enumerable: false });
  Object.defineProperty(out, "name", { value: name, enumerable: false });
  Object.defineProperty(out, "origin", { value: origin, enumerable: false });
  Object.defineProperty(out, "fields", { value: fields, enumerable: false });
  Object.defineProperty(out, "cmpKey", { value: cmpKey, enumerable: false });
  return Object.freeze(out);
}
function $implMethod(vtable, method) {
  if (!vtable) return undefined;
  const bag = vtable[$IMPL_METHODS_SYM];
  if (bag) return bag[method];
  return Object.prototype.hasOwnProperty.call(vtable, method) ? vtable[method] : undefined;
}
const $coreOptionDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/Option", shortName: "Option", hasOwner: true, variants: [["none", []], ["some", ["T"]]], cmpKey: ["calcit.core/Option", "Option", ["T"], [], [["none", []], ["some", [[4, "T"]]]], []] }));
const $coreResultDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/Result", shortName: "Result", hasOwner: true, variants: [["err", ["E"]], ["ok", ["T"]]], cmpKey: ["calcit.core/Result", "Result", ["T", "E"], [], [["err", [[4, "E"]]], ["ok", [[4, "T"]]]], []] }));
const $corePathErrorDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/PathError", shortName: "PathError", hasOwner: true, variants: [["missing", []], ["shape", ["String"]]], cmpKey: ["calcit.core/PathError", "PathError", [], [], [["missing", []], ["shape", [[1, "String"]]]], []] }));
const $coreListDestructDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/ListDestruct", shortName: "ListDestruct", hasOwner: true, variants: [["none", []], ["some", ["T", "(List T)"]]], cmpKey: ["calcit.core/ListDestruct", "ListDestruct", ["T"], [], [["none", []], ["some", [[4, "T"], [5, [4, "T"]]]]], []] }));
const $coreMapEntryDecisionDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/MapEntryDecision", shortName: "MapEntryDecision", hasOwner: true, variants: [["drop", []], ["keep", ["K", "V"]]], cmpKey: ["calcit.core/MapEntryDecision", "MapEntryDecision", ["K", "V"], [], [["drop", []], ["keep", [[4, "K"], [4, "V"]]]], []] }));
const $coreMapDestructDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/MapDestruct", shortName: "MapDestruct", hasOwner: true, variants: [["none", []], ["some", ["K", "V", "(Map K V)"]]], cmpKey: ["calcit.core/MapDestruct", "MapDestruct", ["K", "V"], [], [["none", []], ["some", [[4, "K"], [4, "V"], [7, [4, "K"], [4, "V"]]]]], []] }));
const $coreSetDestructDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/SetDestruct", shortName: "SetDestruct", hasOwner: true, variants: [["none", []], ["some", ["T", "(Set T)"]]], cmpKey: ["calcit.core/SetDestruct", "SetDestruct", ["T"], [], [["none", []], ["some", [[4, "T"], [6, [4, "T"]]]]], []] }));
const $coreStringDestructDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/StringDestruct", shortName: "StringDestruct", hasOwner: true, variants: [["none", []], ["some", ["String", "String"]]], cmpKey: ["calcit.core/StringDestruct", "StringDestruct", [], [], [["none", []], ["some", [[1, "String"], [1, "String"]]]], []] }));
const $coreJsonValueDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/JsonValue", shortName: "JsonValue", hasOwner: true, variants: [["array", ["(List JsonValue)"]], ["bool", ["Bool"]], ["null", []], ["number", ["Number"]], ["object", ["(Map String JsonValue)"]], ["string", ["String"]]], cmpKey: ["calcit.core/JsonValue", "JsonValue", [], [], [["array", []], ["bool", [[1, "Bool"]]], ["null", []], ["number", [[1, "Number"]]], ["object", []], ["string", [[1, "String"]]]], []] }));
const $coreEdnValueDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/EdnValue", shortName: "EdnValue", hasOwner: true, variants: [["bool", ["Bool"]], ["list", ["(List EdnValue)"]], ["map", ["(Map EdnValue EdnValue)"]], ["nil", []], ["number", ["Number"]], ["set", ["(Set EdnValue)"]], ["string", ["String"]], ["symbol", ["String"]], ["tag", ["String"]]], cmpKey: ["calcit.core/EdnValue", "EdnValue", [], [], [["bool", [[1, "Bool"]]], ["list", []], ["map", []], ["nil", []], ["number", [[1, "Number"]]], ["set", []], ["string", [[1, "String"]]], ["symbol", [[1, "String"]]], ["tag", [[1, "String"]]]], []] }));
const $coreDataDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/Data", shortName: "Data", hasOwner: true, variants: [["bool", ["Bool"]], ["enum", ["AnyEnum"]], ["fn", ["AnyFn"]], ["list", ["(List Dynamic)"]], ["map", ["(Map Dynamic Dynamic)"]], ["nil", []], ["number", ["Number"]], ["other", ["Dynamic"]], ["ref", ["(Ref Dynamic)"]], ["set", ["(Set Dynamic)"]], ["string", ["String"]], ["struct", ["AnyStruct"]], ["symbol", ["Symbol"]], ["tag", ["Tag"]]], cmpKey: ["calcit.core/Data", "Data", [], [], [], []] }));
const $coreFsPathDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/FsPath", shortName: "FsPath", hasOwner: true, fields: ["value"], cmpKey: ["calcit.core/FsPath", "FsPath", ["value"], [[1, "String"]], [], [], [], []] }));
const $coreMapEntryDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/MapEntry", shortName: "MapEntry", hasOwner: true, fields: ["key", "value"], cmpKey: ["calcit.core/MapEntry", "MapEntry", ["key", "value"], [[4, "K"], [4, "V"]], ["K", "V"], [], [], []] }));
const $coreJsStringDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/JsString", shortName: "JsString", hasOwner: true, fields: ["value"], cmpKey: ["calcit.core/JsString", "JsString", ["value"], [[1, "String"]], [], [], [], []] }));
const $coreJsCallableDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/JsCallable", shortName: "JsCallable", hasOwner: true, fields: [], cmpKey: ["calcit.core/JsCallable", "JsCallable", [], [], [], [], [], []] }));
const $coreJsValueDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/JsValue", shortName: "JsValue", hasOwner: true, fields: [], cmpKey: ["calcit.core/JsValue", "JsValue", [], [], [], [], [], []] }));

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

function $builtinTraitVtable(traitName) {
  switch (traitName) {
    case "calcit.core/Hash":
    case "Hash":
      return { hash: $hash };
    case "calcit.core/Debug":
    case "Debug":
      return { debug: $toStr };
    case "calcit.core/Show":
    case "Show":
    case "calcit.core/ToString":
    case "ToString":
      return { "to-string": $turnStr, show: $turnStr };
    case "calcit.core/Eq":
    case "Eq":
      return { "eq?": $eq };
    case "calcit.core/Compare":
    case "Compare":
      return { compare: $compare };
    case "calcit.core/Countable":
    case "Countable":
    case "calcit.core/Len":
    case "Len":
      return { len: $count, count: $count };
    case "calcit.core/Empty":
    case "Empty":
      return { "empty?": $isEmpty, empty: $emptyColl };
    case "calcit.core/Contains":
    case "Contains":
      return { "contains?": $builtinContains };
    case "calcit.core/Mappend":
    case "Mappend":
      return { mappend: $mappend, add: $mappend };
    default:
      return null;
  }
}

function $lookupImpl(value, traitName) {
  const typeName = $typeNameOf(value);
  if (typeName) {
    const table = $implsByType.get(typeName);
    const vtable = table && table.get(traitName);
    if (vtable) return vtable;
  }
  const builtin = $builtinTraitVtable(traitName);
  if (builtin) return builtin;
  if (!typeName) throw new Error(`No nominal type for trait lookup: ${traitName}`);
  throw new Error(`Missing impl of trait ${traitName} for ${typeName}`);
}

function $dynBox(value, traitName) {
  if (value && value.__kind === "dyn") {
    if (value.trait === traitName) return value;
    const inner = value.value;
    return Object.freeze({ __kind: "dyn", value: inner, trait: traitName, vtable: $lookupImpl(inner, traitName) });
  }
  const vtable = $lookupImpl(value, traitName);
  return Object.freeze({ __kind: "dyn", value, trait: traitName, vtable });
}

function $traitCall(traitName, method, receiver, ...args) {
  if (receiver && receiver.__kind === "dyn") {
    const fn = $implMethod(receiver.vtable, method) ?? $implMethod($lookupImpl(receiver.value, traitName), method);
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
    const fn = $implMethod(vtable, method);
    if (typeof fn !== "function") throw new Error(`Missing method ${method} on trait ${traitName}`);
    return fn(receiver, ...args);
  }
  if (traitName.startsWith("calcit.core/")) {
    const builtin = $builtinTraitVtable(traitName);
    if (builtin && typeof builtin[method] === "function") {
      return builtin[method](receiver, ...args);
    }
    return $callMethod(receiver, method, ...args);
  }
  throw new Error(`Missing impl of trait ${traitName} for ${typeName}`);
}

function $callMethod(receiver, method, ...args) {
  if (receiver && receiver.__kind === "dyn") {
    const fn = $implMethod(receiver.vtable, method);
    if (typeof fn !== "function") throw new Error(`Missing method ${method} on dyn ${receiver.trait}`);
    return fn(receiver.value, ...args);
  }
  const typeName = $typeNameOf(receiver);
  if (typeName) {
    const table = $implsByType.get(typeName);
    if (table) {
      let foundFn = null;
      let count = 0;
      for (const vtable of table.values()) {
        const mFn = $implMethod(vtable, method);
        if (typeof mFn === "function") {
          foundFn = mFn;
          count++;
        }
      }
      if (count > 1) {
        throw new Error(`ambiguous method .${method} on ${typeName}`);
      }
      if (count === 1) {
        return foundFn(receiver, ...args);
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
  if (receiver && receiver.__struct === "calcit.core/FsPath") {
    switch (method) {
      case "to-string": return receiver.value;
      case "read-text": return $fsReadText(receiver.value, "fs-path:read-text failed");
      case "write-text!": return $fsWriteText(receiver.value, args[0], "fs-path:write-text failed");
      case "read-bytes": return $fsReadBytes(receiver.value, "fs-path:read-bytes failed");
      case "write-bytes!": return $fsWriteBytes(receiver.value, args[0], "fs-path:write-bytes failed");
      case "read-dir": return $fsReadDir(receiver.value, "fs-path:read-dir failed", false);
      case "walk-dir": return $fsReadDir(receiver.value, "fs-path:walk-dir failed", true);
      case "eq?": return $eq(receiver, args[0]);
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
      case "get-in": return $getIn(receiver, args[0]);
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
      const hit = $mapFindKey(receiver, Symbol.for(":" + method));
      return hit.found ? receiver.get(hit.key) : null;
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
      case "nth": return $strNthStrict(receiver, args[0]);
      case "get": return $strNth(receiver, args[0]);
      case "find-index": return $strFindIndexOpt(receiver, args[0]);
      case "parse-float": return $parseFloatResult(receiver);
      case "parse-cirru": return $tryParseCirru(receiver);
      case "parse-cirru-list": return $tryParseCirruList(receiver);
      case "parse-cirru-edn": return $tryParseCirruEdnRaw(receiver);
      case "parse-json": return $tryParseJson(receiver);
      case "to-utf8-bytes": return $utf8Encode(receiver);
      case "escape": return JSON.stringify(receiver);
      case "pad-left": return $strPadLeft(receiver, args[0], args[1]);
      case "pad-right": return $strPadRight(receiver, args[0], args[1]);
      case "get-char-code": return $getCharCode(receiver);
      case "to-string": return receiver;
      case "add":
      case "mappend": return $strConcat2(receiver, args[0]);
      case "eq?": return receiver === args[0];
    }
  }
  if (typeof receiver === "number") {
    switch (method) {
      case "add":
      case "mappend": return receiver + args[0];
      case "fract": return $fract(receiver);
      case "rem": return $numberRem(receiver, args[0]);
      case "round": return $round(receiver);
      case "floor": return Math.floor(receiver);
      case "ceil": return Math.ceil(receiver);
      case "sqrt": return Math.sqrt(receiver);
      case "sin": return Math.sin(receiver);
      case "cos": return Math.cos(receiver);
      case "pow": return $pow(receiver, args[0]);
      case "integer?": return Number.isInteger(receiver);
      case "format": return $numberFormat(receiver, args[0]);
      case "display-by": return $displayNumberBy(receiver, args[0]);
      case "fits?": return $numberFits(receiver, args[0]);
      case "empty": return 0;
      case "to-string": return $formatNumber(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (typeof receiver === "boolean" || typeof receiver === "symbol") {
    if (method === "to-string") return $turnStr(receiver);
    if (method === "eq?") return receiver === args[0];
  }
  if (typeof receiver === "function") {
    switch (method) {
      case "map": return $fnMap(receiver, args[0]);
      case "bind": return $fnBind(receiver, args[0]);
      case "apply": return $fnApply(receiver, args[0]);
      case "mappend": return $fnMappend(receiver, args[0]);
      case "eq?": return receiver === args[0];
    }
  }
  if ($isCirruQuote(receiver)) {
    switch (method) {
      case "to-list": return $cirruQuoteToListOpt(receiver);
      case "leaf-text": return $cirruQuoteLeafTextOpt(receiver);
      case "list?": return $cirruQuoteIsList(receiver);
      case "leaf?": return $cirruQuoteIsLeaf(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver && receiver.__struct === "calcit.core/FfiResponse") {
    switch (method) {
      case "resolve!": return $ffiResponseResolve(receiver, args[0]);
      case "reject!": return $ffiResponseReject(receiver, args[0]);
    }
  }
  if (receiver && receiver.__struct === "calcit.core/FfiTask") {
    switch (method) {
      case "cancel!": return $ffiTaskCancel(receiver);
      case "cancel-with!": return $ffiTaskCancelWith(receiver, args[0]);
    }
  }
  if (receiver && receiver.__enum === "calcit.core/JsonValue") {
    switch (method) {
      case "to-json": return $jsonStringify(receiver);
      case "to-pretty-json": return $jsonPretty(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver && receiver.__enum === "calcit.core/EdnValue") {
    switch (method) {
      case "to-edn": return $ednFormatValue(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver && receiver.__kind === "symbol") {
    if (method === "to-string") return receiver.value;
    if (method === "eq?") return Boolean(args[0] && args[0].__kind === "symbol" && receiver.value === args[0].value);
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
  if (method === "hash" && args.length === 0) return $hash(receiver);
  if (method === "debug" && args.length === 0) return $toStr(receiver);
  if (method === "compare" && args.length === 1) return $compare(receiver, args[0]);
  if (method === "eq?" && args.length === 1) return $eq(receiver, args[0]);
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
  const text = n.toString();
  const exponentIndex = text.indexOf("e");
  if (exponentIndex < 0) return text;
  const mantissa = text.slice(0, exponentIndex);
  const exponent = Number(text.slice(exponentIndex + 1));
  const sign = mantissa.startsWith("-") ? "-" : "";
  const unsigned = sign ? mantissa.slice(1) : mantissa;
  const decimalPoint = unsigned.indexOf(".");
  const decimalIndex = (decimalPoint < 0 ? unsigned.length : decimalPoint) + exponent;
  const digits = unsigned.replace(".", "");
  if (decimalIndex <= 0) return `${sign}0.${"0".repeat(-decimalIndex)}${digits}`;
  if (decimalIndex >= digits.length) return `${sign}${digits}${"0".repeat(decimalIndex - digits.length)}`;
  return `${sign}${digits.slice(0, decimalIndex)}.${digits.slice(decimalIndex)}`;
}

function $isCjkCodepoint(cp) {
  return (cp >= 0x4E00 && cp <= 0x9FFF)
    || (cp >= 0x3400 && cp <= 0x4DBF)
    || (cp >= 0x3000 && cp <= 0x303F)
    || (cp >= 0xFF00 && cp <= 0xFFEF)
    || (cp >= 0x20000 && cp <= 0x2CEAF);
}

function $isSimpleCirruChar(cp) {
  return (cp >= 48 && cp <= 57) || (cp >= 65 && cp <= 90) || (cp >= 97 && cp <= 122)
    || cp === 45 || cp === 63 || cp === 46 || cp === 36 || cp === 44 || cp === 39
    || $isCjkCodepoint(cp);
}

function $isSimpleCirruStr(s) {
  for (let i = 0; i < s.length; ) {
    const cp = s.codePointAt(i);
    if (!$isSimpleCirruChar(cp)) return false;
    i += cp > 0xffff ? 2 : 1;
  }
  return true;
}

function $escapeCalcitStr(s) {
  let out = "\"|";
  for (let i = 0; i < s.length; ) {
    const cp = s.codePointAt(i);
    const ch = String.fromCodePoint(cp);
    i += cp > 0xffff ? 2 : 1;
    if ($isSimpleCirruChar(cp)) {
      out += ch;
    } else if (cp === 0x09) out += "\\t";
    else if (cp === 0x0a) out += "\\n";
    else if (cp === 0x0d) out += "\\r";
    else if (cp === 0x22) out += "\\\"";
    else if (cp === 0x5c) out += "\\\\";
    else if (cp >= 0x20 && cp <= 0x7e) out += ch;
    else out += `\\u{${cp.toString(16)}}`;
  }
  return out + "\"";
}

function $display(v) {
  if (v === null) return "nil";
  if (v === undefined) return "&unit";
  if (typeof v === "boolean") return String(v);
  if (typeof v === "number") return $formatNumber(v);
  if (typeof v === "string") {
    if ($isSimpleCirruStr(v)) return "|" + v;
    return $escapeCalcitStr(v);
  }
  if (typeof v === "symbol") return Symbol.keyFor(v) ?? v.toString();
  if (v && v.__kind === "symbol") return "'" + v.value;
  if ($isCirruQuote(v)) return `(&cirru-quote ${JSON.stringify(v.node)})`;
  if (v && v.__kind === "struct-def") return `(&struct ${v.shortName ?? v.name})`;
  if (v && v.__kind === "enum-def") return `(&enum ${v.shortName ?? v.name})`;
  if (v && v.__kind === "union-def") return `(&union ${v.shortName ?? v.name})`;
  if (v && v.__kind === "trait-def") return `(&trait ${v.shortName ?? v.name})`;
  if (v && v.__kind === "impl-def") return `(&impl ${v.name})`;
  if (typeof v === "function") return v.name ? `(&fn ${v.name})` : "(&fn)";
  if (v instanceof Uint8Array) {
    if (v.length === 0) return "(&buffer)";
    if (v.length > 8) {
      const head = Array.from(v.subarray(0, 8), (b) => b.toString(16).padStart(2, "0")).join(" ");
      return `(&buffer ${head} ..+${v.length - 8})`;
    }
    return "(&buffer " + Array.from(v, (b) => b.toString(16).padStart(2, "0")).join(" ") + ")";
  }
  if ($isRef(v)) return `(&ref ${v.path || ""} ...)`.replace("  ", " ");
  if (Array.isArray(v)) {
    if (v.__bufList) return `(&buf-list count=${v.length})`;
    return "([]" + v.map((x) => " " + $display(x)).join("") + ")";
  }
  if (v instanceof Set) {
    const sorted = Array.from(v).sort($compare);
    return "(#{}" + sorted.map((x) => " " + $display(x)).join("") + ")";
  }
  if (v instanceof Map) {
    const sorted = Array.from(v.entries()).sort(([a], [b]) => $compare(a, b));
    return "({}" + sorted.map(([k, val]) => ` (${$display(k)} ${$display(val)})`).join("") + ")";
  }
  if ($isStruct(v)) {
    const full = v.__struct;
    const short = full.includes("/") ? full.slice(full.indexOf("/") + 1) : full;
    const head = short === "_" || short === "AnonymousStruct" ? "(%{} _" : `(%{} '${short}`;
    const keys = Object.keys(v).filter((k) => k !== "__struct").sort();
    return head + keys.map((k) => ` (:${k} ${$display(v[k])})`).join("") + ")";
  }
  if ($isEnum(v)) {
    const full = v.__enum;
    const short = full === "AnonymousEnum" ? "_" : "'" + (full.includes("/") ? full.slice(full.indexOf("/") + 1) : full);
    return `(%:: ${short} :${v.tag}` + v.fields.map((x) => " " + $display(x)).join("") + ")";
  }
  if (v && v.__kind === "dyn") {
    const short = v.trait.includes("/") ? v.trait.slice(v.trait.lastIndexOf("/") + 1) : v.trait;
    return `(&dyn ${short})`;
  }
  if (v && v.__kind === "any") {
    return "(&any-box)";
  }
  return String(v);
}

const $fnInc = ($x) => $x + 1;
const $fnDec = ($x) => $x - 1;
const $fnNegate = ($x) => -$x;
const $fnIdentity = ($x) => $x;
function $fnMap(f, g) {
  return ($x) => f(g($x));
}
function $fnBind(m, f) {
  return ($x) => f(m($x), $x);
}
function $fnApply(f, g) {
  return ($x) => g($x, f($x));
}
function $mappend(a, b) {
  if (Array.isArray(a) && Array.isArray(b)) return a.concat(b);
  if (a instanceof Map && b instanceof Map) return $mapMerge(a, b);
  if (a instanceof Set && b instanceof Set) return $setUnion(a, b);
  if (typeof a === "string" && typeof b === "string") return a + b;
  if (typeof a === "number" && typeof b === "number") return a + b;
  if (typeof a === "function" && typeof b === "function") return $fnMappend(a, b);
  if ($isStruct(a) || $isEnum(a) || (a && a.__kind === "dyn")) {
    return $callMethod(a, "mappend", b);
  }
  throw new TypeError(`mappend requires matching monoidal values, got ${$typeLabel(a)} and ${$typeLabel(b)}`);
}
function $fnMappend(f, g) {
  if (typeof f !== "function" || typeof g !== "function") {
    throw new TypeError("&fn:mappend expected two functions");
  }
  return ($x) => {
    const v1 = f($x);
    const v2 = g($x);
    return $mappend(v1, v2);
  };
}
function $formatToLisp(v) {
  if (Array.isArray(v) && !v.__bufList) {
    return "(" + v.map($formatToLisp).join(" ") + ")";
  }
  if (v !== null && typeof v === "object" && v.__kind === "symbol") {
    return v.value;
  }
  return $display(v);
}
function $noneVal() {
  return Object.freeze({ __enum: "calcit.core/Option", tag: "none", fields: [] });
}
function $round(x) {
  if (!Number.isFinite(x) || x === 0) return x;
  return x < 0 ? -Math.round(-x) : Math.round(x);
}
function $pow(a, b) {
  if (a === 1 || (a === -1 && (b === Infinity || b === -Infinity))) return 1;
  return Math.pow(a, b);
}
function $numberRem(a, b) {
  if (!Number.isSafeInteger(a) || !Number.isSafeInteger(b)) {
    throw new Error(`&number:rem requires safe integers, but received: ${$formatNumber(a)} ${$formatNumber(b)}`);
  }
  if (b === 0) throw new Error("&number:rem divisor must not be zero");
  return (a % b) + 0;
}
function $numberFormat(a, n) {
  if (!Number.isInteger(n) || n < 0 || n > 100) {
    throw new Error(`&number:format expected 0 to 100 digits, but received: ${n}`);
  }
  return a.toFixed(n);
}
function $assertI32(x, op) {
  if (!Number.isInteger(x) || x < -2147483648 || x > 2147483647) {
    throw new Error(`${op} expected 32-bit signed integer, got ${x}`);
  }
}
function $bitOp(a, b, op) {
  $assertI32(a, op);
  $assertI32(b, op);
  switch (op) {
    case "&": return a & b;
    case "|": return a | b;
    case "^": return a ^ b;
    case "<<": return a << b;
    default: return a >> b;
  }
}
function $bitNot(a) {
  $assertI32(a, "bit-not");
  return ~a;
}

function $toStr(v) {
  if (v === null) return "";
  if (typeof v === "string") return v;
  return $display(v);
}
function $strConcat2(a, b) {
  if (a === null || b === null) throw new TypeError("&str:concat does not accept nil");
  return $toStr(a) + $toStr(b);
}
function $strMulti(...xs) {
  if (xs.length === 0) return "";
  if (xs.length === 1) return $toStr(xs[0]);
  for (const x of xs) {
    if (x === null) throw new TypeError("str does not accept nil in multi-argument form");
  }
  return xs.map($toStr).join("");
}
function $strSpaced(...xs) {
  return xs.filter((x) => x !== null).map($toStr).join(" ");
}
function $nativeStrSpaced(head, ...xs) {
  if (xs.length === 0) return "";
  return (head ? "" : " ") + xs.map($toStr).join(" ");
}

function $toLispyString(...xs) {
  return xs.map((x) => $display(x)).join(" ");
}

function $turnStr(v) {
  if (v === null) throw new TypeError("&turn-string does not accept nil");
  if (typeof v === "symbol") {
    const key = Symbol.keyFor(v);
    return key !== undefined ? key.replace(/^:/, "") : v.toString();
  }
  if (v !== null && typeof v === "object" && v.__kind === "symbol") {
    return v.value;
  }
  return $toStr(v);
}

function $toStringTrait(v) {
  if (v === null) throw new TypeError("cannot find impl for trait :ToString on nil");
  if (v === undefined) throw new TypeError("cannot find impl for trait :ToString on unit");
  if (v && v.__kind === "dyn") {
    const fn = $implMethod(v.vtable, "to-string");
    if (typeof fn === "function") return fn(v.value);
  }
  const typeName = $typeNameOf(v);
  if (typeName) {
    const table = $implsByType.get(typeName);
    const vtable = table && (table.get("calcit.core/ToString") ?? table.get("ToString"));
    const fn = $implMethod(vtable, "to-string");
    if (typeof fn === "function") {
      return fn(v);
    }
    throw new TypeError(`cannot find impl for trait :ToString on ${typeName}`);
  }
  return $turnStr(v);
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
    const sameTag = ("tagVal" in a || "tagVal" in b)
      ? $eq(a.tagVal !== undefined ? a.tagVal : Symbol.for(":" + a.tag), b.tagVal !== undefined ? b.tagVal : Symbol.for(":" + b.tag))
      : a.tag === b.tag;
    return sameTag && $eq(a.fields, b.fields);
  }
  if ($isCirruQuote(a) || $isCirruQuote(b)) {
    return $isCirruQuote(a) && $isCirruQuote(b) && $eq(a.node, b.node);
  }
  if ("__struct" in a && "__struct" in b) {
    if (a.__struct !== b.__struct) return false;
    const keysA = Object.keys(a);
    const keysB = Object.keys(b);
    if (keysA.length !== keysB.length) return false;
    for (const k of keysA) if (!$eq(a[k], b[k])) return false;
    return true;
  }
  if ("__kind" in a && "__kind" in b) {
    if (a.__kind !== b.__kind) return false;
    if (a.__kind === "symbol") return a.value === b.value;
    if (a.__kind === "any") {
      return a.typeHash === b.typeHash && a.typeKey === b.typeKey && $eq(a.value, b.value);
    }
    if (a.__kind === "dyn") {
      return a.trait === b.trait && $eq(a.value, b.value);
    }
    if (a.__kind === "trait-def") {
      return $eq($traitCmpKeyFromObj(a), $traitCmpKeyFromObj(b));
    }
    if (a.__kind === "struct-def" || a.__kind === "enum-def" || a.__kind === "union-def") {
      return $eq(a.cmpKey ?? a.name, b.cmpKey ?? b.name);
    }
    if (a.__kind === "impl-def") {
      if (!$eq(a.cmpKey, b.cmpKey)) return false;
      for (const f of a.fields ?? []) {
        if (!$eq($implMethod(a, f), $implMethod(b, f))) return false;
      }
      return true;
    }
  }
  return false;
}

function $cmpRank(v) {
  if (v === null) return 0;
  if (v === undefined) return 1;
  if (typeof v === "boolean") return 2;
  if (typeof v === "number") return 3;
  if (v !== null && typeof v === "object" && v.__kind === "symbol") return 3.5;
  if (typeof v === "symbol") return 4;
  if (typeof v === "string") return 5;
  if ($isCirruQuote(v)) return 5.5;
  if ($isRef(v)) return 6;
  if ($isEnum(v)) return 7;
  if (v instanceof Uint8Array) return 8;
  if (Array.isArray(v)) return 9;
  if (v instanceof Set) return 10;
  if (v instanceof Map) return 11;
  if ($isStruct(v)) return 12;
  if (v !== null && typeof v === "object" && v.__kind === "struct-def") return 12.2;
  if (v !== null && typeof v === "object" && v.__kind === "enum-def") return 12.4;
  if (v !== null && typeof v === "object" && v.__kind === "union-def") return 12.6;
  if (v !== null && typeof v === "object" && v.__kind === "trait-def") return 12.8;
  if (v !== null && typeof v === "object" && v.__kind === "dyn") return 14;
  if (v !== null && typeof v === "object" && v.__kind === "impl-def") return 14.2;
  if (v !== null && typeof v === "object" && v.__kind === "any") return 14.5;
  if (typeof v === "function") return 15;
  return 16;
}

function $cmpCirruNode(a, b) {
  const aLeaf = typeof a === "string";
  const bLeaf = typeof b === "string";
  if (aLeaf && bLeaf) return $cmpUnicode(a, b);
  if (aLeaf !== bLeaf) return aLeaf ? -1 : 1;
  const len = Math.min(a.length, b.length);
  for (let i = 0; i < len; i++) {
    const c = $cmpCirruNode(a[i], b[i]);
    if (c !== 0) return c;
  }
  return a.length < b.length ? -1 : (a.length > b.length ? 1 : 0);
}

function $compare(a, b) {
  if (Object.is(a, b)) return 0;
  const ra = $cmpRank(a);
  const rb = $cmpRank(b);
  if (ra !== rb) return ra < rb ? -1 : 1;
  switch (ra) {
    case 0:
    case 1:
      return 0;
    case 2:
      return a === b ? 0 : (a ? 1 : -1);
    case 3: {
      const nanA = Number.isNaN(a);
      const nanB = Number.isNaN(b);
      if (nanA && nanB) return 0;
      if (nanA) return 1;
      if (nanB) return -1;
      if (a === 0 && b === 0) return 0;
      return a < b ? -1 : (a > b ? 1 : 0);
    }
    case 3.5:
      return $cmpUnicode(a.value, b.value);
    case 4: {
      const sa = (Symbol.keyFor(a) ?? String(a)).replace(/^:/, "");
      const sb = (Symbol.keyFor(b) ?? String(b)).replace(/^:/, "");
      return $cmpUnicode(sa, sb);
    }
    case 5:
      return $cmpUnicode(a, b);
    case 5.5:
      return $cmpCirruNode(a.node, b.node);
    case 6:
      return $compare(a.value, b.value);
    case 7: {
      const tc = $cmpUnicode(String(a.tag), String(b.tag));
      if (tc !== 0) return tc;
      return $compare(a.fields, b.fields);
    }
    case 8: {
      const len = Math.min(a.length, b.length);
      for (let i = 0; i < len; i++) {
        if (a[i] !== b[i]) return a[i] < b[i] ? -1 : 1;
      }
      return a.length < b.length ? -1 : (a.length > b.length ? 1 : 0);
    }
    case 9: {
      const len = Math.min(a.length, b.length);
      for (let i = 0; i < len; i++) {
        const c = $compare(a[i], b[i]);
        if (c !== 0) return c;
      }
      return a.length < b.length ? -1 : (a.length > b.length ? 1 : 0);
    }
    case 10: {
      if (a.size !== b.size) return a.size < b.size ? -1 : 1;
      const sa = Array.from(a).sort($compare);
      const sb = Array.from(b).sort($compare);
      return $compare(sa, sb);
    }
    case 11: {
      if (a.size !== b.size) return a.size < b.size ? -1 : 1;
      const ea = Array.from(a.entries()).sort((x, y) => $compare(x[0], y[0]));
      const eb = Array.from(b.entries()).sort((x, y) => $compare(x[0], y[0]));
      for (let i = 0; i < ea.length; i++) {
        const kc = $compare(ea[i][0], eb[i][0]);
        if (kc !== 0) return kc;
        const vc = $compare(ea[i][1], eb[i][1]);
        if (vc !== 0) return vc;
      }
      return 0;
    }
    case 12: {
      if (a.__struct !== b.__struct) return a.__struct < b.__struct ? -1 : 1;
      const keys = Object.keys(a).filter((k) => k !== "__struct").sort();
      for (const k of keys) {
        const c = $compare(a[k], b[k]);
        if (c !== 0) return c;
      }
      return 0;
    }
    case 12.2:
    case 12.4:
    case 12.6:
      return $compare(a.cmpKey ?? a.name, b.cmpKey ?? b.name);
    case 12.8:
      return $compare($traitCmpKeyFromObj(a), $traitCmpKeyFromObj(b));
    case 14:
      if (a.trait !== b.trait) return a.trait < b.trait ? -1 : 1;
      return $compare(a.value, b.value);
    case 14.2: {
      const c = $compare(a.cmpKey, b.cmpKey);
      if (c !== 0) return c;
      for (const f of a.fields ?? []) {
        const fc = $compare($implMethod(a, f), $implMethod(b, f));
        if (fc !== 0) return fc;
      }
      return 0;
    }
    case 14.5: {
      const ka = `${a.typeKey}#${a.typeHash}`;
      const kb = `${b.typeKey}#${b.typeHash}`;
      if (ka !== kb) return ka < kb ? -1 : 1;
      return $compare(a.value, b.value);
    }
    case 15: {
      const sa = $toStr(a);
      const sb = $toStr(b);
      if (sa !== sb) return sa < sb ? -1 : 1;
      const ida = $fnId(a);
      const idb = $fnId(b);
      return ida < idb ? -1 : (ida > idb ? 1 : 0);
    }
    default: {
      const sa = $toStr(a);
      const sb = $toStr(b);
      return sa < sb ? -1 : (sa > sb ? 1 : 0);
    }
  }
}

function $cmpUnicode(a, b) {
  if (a === b) return 0;
  let ia = 0;
  let ib = 0;
  while (ia < a.length && ib < b.length) {
    const ca = a.codePointAt(ia);
    const cb = b.codePointAt(ib);
    if (ca !== cb) return ca < cb ? -1 : 1;
    ia += ca > 0xffff ? 2 : 1;
    ib += cb > 0xffff ? 2 : 1;
  }
  return ia < a.length ? 1 : (ib < b.length ? -1 : 0);
}

function $fract(n) {
  return n - Math.floor(n);
}

function $strContains(s, idx) {
  if (!Number.isInteger(idx) || idx < 0) {
    throw new Error("&str:contains? expected a valid index, but received: " + String(idx));
  }
  return idx < Array.from(s).length;
}

function $listContains(xs, idx) {
  return Number.isInteger(idx) && idx >= 0 && idx < xs.length;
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

function $strNthStrict(s, idx) {
  if (!Number.isInteger(idx) || idx < 0) {
    throw new Error("&str:nth expected a valid index, but received: " + String(idx));
  }
  const chars = Array.from(s);
  return idx < chars.length ? $some(chars[idx]) : $none;
}

function $mapEntries(m) {
  const out = [];
  for (const [k, v] of m.entries()) {
    out.push(Object.freeze({ __struct: "calcit.core/MapEntry", key: k, value: v }));
  }
  return out;
}

function $listFirst(xs) {
  return xs.length === 0 ? $none : $some(xs[0]);
}

function $listLast(xs) {
  return xs.length === 0 ? $none : $some(xs[xs.length - 1]);
}

function $listNthStrict(xs, idx) {
  if (!Number.isInteger(idx) || idx < 0 || idx >= xs.length) {
    throw new RangeError(`&list:nth invalid or out-of-bounds index ${idx} for length ${xs.length}`);
  }
  return xs[idx];
}

function $listSliceStrict(xs, start, end) {
  if (!Number.isInteger(start) || start < 0) {
    throw new RangeError(`&list:slice invalid start index ${start}`);
  }
  const stop = end === undefined ? xs.length : end;
  if (!Number.isInteger(stop) || stop < 0) {
    throw new RangeError(`&list:slice invalid end index ${stop}`);
  }
  if (start > stop) {
    throw new RangeError(`Invalid slice range ${start}..${stop}`);
  }
  if (stop > xs.length) {
    throw new RangeError(`Slice range too large ${stop} for list of size ${xs.length}`);
  }
  return xs.slice(start, stop);
}

function $listAssoc(xs, idx, val) {
  if (!Number.isInteger(idx) || idx < 0 || idx >= xs.length) {
    throw new RangeError(`&list:assoc index ${idx} out of bounds for length ${xs.length}`);
  }
  const next = xs.slice();
  next[idx] = val;
  return next;
}

function $listDissoc(xs, idx) {
  if (!Number.isInteger(idx) || idx < 0 || idx >= xs.length) {
    throw new RangeError(`&list:dissoc index ${idx} out of bounds for length ${xs.length}`);
  }
  return xs.slice(0, idx).concat(xs.slice(idx + 1));
}

function $range(a, b, step) {
  const start = b === undefined ? 0 : a;
  const end = b === undefined ? a : b;
  const s = step === undefined ? 1 : step;
  if (typeof start !== "number" || typeof end !== "number" || typeof s !== "number"
      || !Number.isFinite(start) || !Number.isFinite(end) || !Number.isFinite(s)) {
    throw new Error("&list:range expected finite numbers for base, bound, and step");
  }
  if (start === end) return [];
  if (s === 0 || (end > start && s < 0) || (end < start && s > 0)) {
    throw new Error("&list:range cannot construct list with a step of 0 or invalid step direction");
  }
  const maxRangeLen = 16777216;
  const est = ((start < 0) !== (end < 0))
    ? Math.ceil(Math.abs(start) / Math.abs(s) + Math.abs(end) / Math.abs(s))
    : Math.ceil((end - start) / s);
  if (!Number.isFinite(est) || est > maxRangeLen) {
    throw new Error(`&list:range result is too large: more than ${maxRangeLen} elements`);
  }
  const out = [];
  let i = start;
  if (s > 0) {
    while (i < end) {
      if (out.length >= maxRangeLen) throw new Error(`&list:range result is too large: more than ${maxRangeLen} elements`);
      out.push(i);
      const next = i + s;
      if (next === i) throw new Error("&list:range step does not advance the current value");
      i = next;
    }
  } else {
    while (i > end) {
      if (out.length >= maxRangeLen) throw new Error(`&list:range result is too large: more than ${maxRangeLen} elements`);
      out.push(i);
      const next = i + s;
      if (next === i) throw new Error("&list:range step does not advance the current value");
      i = next;
    }
  }
  return out;
}

function $isPrimitiveKey(k) {
  return k === null || (typeof k !== "object" && typeof k !== "function");
}

function $structContains(s, k) {
  const key = typeof k === "symbol"
    ? (Symbol.keyFor(k) ?? "").replace(/^:/, "")
    : (k !== null && typeof k === "object" && k.__kind === "symbol" ? k.value : String(k));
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
        Object.defineProperty(patch, field, {
          value: v,
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
    }
    return $cloneStruct(base, patch);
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
  if (v === null) return "";
  if (typeof v === "string") return v;
  return $toStr(v);
}

function $printableLine(...xs) {
  return xs.map((x) => $printable(x)).join(" ");
}

function $eqAll(...xs) {
  for (let i = 1; i < xs.length; i++) {
    if (!$eq(xs[0], xs[i])) return false;
  }
  return true;
}

function $strTrim(s, ch) {
  if (ch === undefined || ch === $none || ($isEnum(ch) && ch.__enum === "calcit.core/Option" && ch.tag === "none")) {
    return s.trim();
  }
  const pat = ($isEnum(ch) && ch.__enum === "calcit.core/Option" && ch.tag === "some") ? ch.fields[0] : ch;
  if (typeof pat !== "string" || Array.from(pat).length !== 1) {
    throw new Error(`trim expected a single-character string, got ${$toStr(pat)}`);
  }
  const chars = Array.from(s);
  let start = 0;
  let end = chars.length;
  while (start < end && chars[start] === pat) start++;
  while (end > start && chars[end - 1] === pat) end--;
  return chars.slice(start, end).join("");
}

function $strPadLeft(s, targetLen, pattern) {
  if (typeof targetLen !== "number" || targetLen > 536870888) {
    throw new Error("&str:pad-left expected a finite length up to 536870888, but received: " + String(targetLen));
  }
  const limit = Number.isNaN(targetLen) || targetLen <= 0 ? 0 : Math.floor(targetLen);
  const chars = Array.from(s);
  const pat = Array.from(pattern);
  if (pat.length === 0 || chars.length >= limit) return s;
  const needed = limit - chars.length;
  let pad = "";
  for (let i = 0; i < needed; i++) pad += pat[i % pat.length];
  return pad + s;
}

function $strPadRight(s, targetLen, pattern) {
  if (typeof targetLen !== "number" || targetLen > 536870888) {
    throw new Error("&str:pad-right expected a finite length up to 536870888, but received: " + String(targetLen));
  }
  const limit = Number.isNaN(targetLen) || targetLen <= 0 ? 0 : Math.floor(targetLen);
  const chars = Array.from(s);
  const pat = Array.from(pattern);
  if (pat.length === 0 || chars.length >= limit) return s;
  const needed = limit - chars.length;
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
  if ($isStruct(v)) return Object.keys(v).length <= 1;
  if ($isEnum(v)) return false;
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
  if ($isEnum(coll)) return $nth(coll, k);
  if ($isStruct(coll)) {
    if (!$structContains(coll, k)) return $none;
    const key = typeof k === "symbol"
      ? (Symbol.keyFor(k) ?? "").replace(/^:/, "")
      : (k !== null && typeof k === "object" && k.__kind === "symbol" ? k.value : String(k));
    return $some(coll[key]);
  }
  return $none;
}

function $assoc(coll, ...args) {
  if (coll instanceof Map) return $mapAssoc(coll, ...args);
  if (Array.isArray(coll) && args.length === 2) return $listAssoc(coll, args[0], args[1]);
  if ($isEnum(coll) && args.length === 2) return $enumAssoc(coll, args[0], args[1]);
  if ($isStruct(coll) && args.length === 2) {
    const k = args[0];
    const key = typeof k === "symbol"
      ? (Symbol.keyFor(k) ?? "").replace(/^:/, "")
      : (k !== null && typeof k === "object" && k.__kind === "symbol" ? k.value : String(k));
    if (key === "__struct" || !Object.prototype.hasOwnProperty.call(coll, key)) {
      throw new Error(`&struct:assoc unknown field :${key} on ${coll.__struct}`);
    }
    return $cloneStruct(coll, { [key]: args[1] });
  }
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
  if ($isStruct(coll)) {
    if (!$structContains(coll, k)) return coll;
    const key = typeof k === "symbol"
      ? (Symbol.keyFor(k) ?? "").replace(/^:/, "")
      : (k !== null && typeof k === "object" && k.__kind === "symbol" ? k.value : String(k));
    return $cloneStruct(coll, { [key]: f(coll[key]) });
  }
  throw new Error("update unsupported on receiver");
}

function $builtinContains(coll, k) {
  if (coll instanceof Map) return $mapHas(coll, k);
  if (coll instanceof Set) return $setHas(coll, k);
  if (Array.isArray(coll)) return $listContains(coll, k);
  if (typeof coll === "string") return $strContains(coll, k);
  if ($isStruct(coll)) return $structContains(coll, k);
  if ($isEnum(coll)) return $enumContains(coll, k);
  return false;
}

function $contains(coll, k) {
  if (coll instanceof Map) return $mapHas(coll, k);
  if (coll instanceof Set) return $setHas(coll, k);
  if (Array.isArray(coll)) return $listContains(coll, k);
  if (typeof coll === "string") return $strContains(coll, k);
  if ($isStruct(coll) || $isEnum(coll)) return $callMethod(coll, "contains?", k);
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
  if ($isStruct(xs) || $isEnum(xs)) {
    const opt = endOpt === undefined ? $none : (typeof endOpt === "number" ? $some(endOpt) : endOpt);
    return $callMethod(xs, "slice", start, opt);
  }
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

function $listFoldrShortcut(xs, init, defaultVal, f) {
  let state = init;
  for (let i = xs.length - 1; i >= 0; i--) {
    const res = f(state, xs[i]);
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
  if (iter.done) return Object.freeze({ __enum: "calcit.core/MapDestruct", tag: "none", fields: [] });
  const [k, v] = iter.value;
  const rest = new Map(m);
  rest.delete(k);
  return Object.freeze({ __enum: "calcit.core/MapDestruct", tag: "some", fields: [k, v, rest] });
}

function $setDestruct(s) {
  const iter = s.values().next();
  if (iter.done) return Object.freeze({ __enum: "calcit.core/SetDestruct", tag: "none", fields: [] });
  const elem = iter.value;
  const rest = new Set(s);
  rest.delete(elem);
  return Object.freeze({ __enum: "calcit.core/SetDestruct", tag: "some", fields: [elem, rest] });
}

function $destructStr(s) {
  const chars = Array.from(s);
  if (chars.length === 0) return Object.freeze({ __enum: "calcit.core/StringDestruct", tag: "none", fields: [] });
  return Object.freeze({ __enum: "calcit.core/StringDestruct", tag: "some", fields: [chars[0], chars.slice(1).join("")] });
}

function $structToMap(s) {
  const out = new Map();
  for (const k of Object.keys(s)) {
    if (k !== "__struct") out.set(Symbol.for(":" + k), s[k]);
  }
  return out;
}

function $tryStructToMap(v) {
  return $isStruct(v) ? $some($structToMap(v)) : $noneVal();
}

function $substCmpKey(ty, bindings) {
  if (!Array.isArray(ty) || ty.length === 0 || !bindings) return ty;
  switch (ty[0]) {
    case 4:
      return Object.prototype.hasOwnProperty.call(bindings, ty[1]) ? bindings[ty[1]] : ty;
    case 5:
    case 6:
    case 9:
      return [ty[0], $substCmpKey(ty[1], bindings)];
    case 7:
      return [7, $substCmpKey(ty[1], bindings), $substCmpKey(ty[2], bindings)];
    case 8:
      return [8, Array.isArray(ty[1]) ? ty[1].map((s) => $substCmpKey(s, bindings)) : []];
    case 11:
      return [11, ty[1], $substCmpKey(ty[2], bindings)];
    case 13:
    case 14:
      return [ty[0], ty[1], Array.isArray(ty[2]) ? ty[2].map((a) => $substCmpKey(a, bindings)) : []];
    default:
      return ty;
  }
}

function $matchesNumericRefinement(v, kind) {
  if (typeof v !== "number") return false;
  switch (kind) {
    case "int8": return Number.isInteger(v) && v >= -128 && v <= 127;
    case "uint8": return Number.isInteger(v) && v >= 0 && v <= 255;
    case "int16": return Number.isInteger(v) && v >= -32768 && v <= 32767;
    case "uint16": return Number.isInteger(v) && v >= 0 && v <= 65535;
    case "int32": return Number.isInteger(v) && v >= -2147483648 && v <= 2147483647;
    case "uint32": return Number.isInteger(v) && v >= 0 && v <= 4294967295;
    case "int64": return Number.isSafeInteger(v);
    case "uint64": return Number.isSafeInteger(v) && v >= 0;
    case "float32": return !Number.isNaN(v) && (v === Infinity || v === -Infinity || Math.abs(v) <= 3.4028234663852886e+38);
    case "float64": return true;
    default: return false;
  }
}

function $matchesCmpKeyType(v, ty) {
  if (!Array.isArray(ty) || ty.length === 0) return false;
  switch (ty[0]) {
    case 0:
      return true;
    case 4:
      return false;
    case 1:
      switch (ty[1]) {
        case "Nil": return v === null;
        case "Unit": return v === undefined;
        case "Bool": return typeof v === "boolean";
        case "Number": return typeof v === "number";
        case "String": return typeof v === "string";
        case "Tag": return typeof v === "symbol" && (Symbol.keyFor(v) ?? "").startsWith(":");
        case "Symbol": return v !== null && typeof v === "object" && v.__kind === "symbol";
        case "Buffer": return $isUint8ArrayView(v);
        case "CirruQuote": return $isCirruQuote(v);
        case "Any": return v !== null && typeof v === "object" && v.__kind === "any-box";
        case "Never": return false;
        default: return false;
      }
    case 2:
      return $matchesNumericRefinement(v, ty[1]);
    case 3:
      return typeof v === "function";
    case 5:
      return Array.isArray(v) && v.every((x) => $matchesCmpKeyType(x, ty[1]));
    case 6:
      return v instanceof Set && Array.from(v).every((x) => $matchesCmpKeyType(x, ty[1]));
    case 7:
      return v instanceof Map && Array.from(v.entries()).every(([mk, mv]) => $matchesCmpKeyType(mk, ty[1]) && $matchesCmpKeyType(mv, ty[2]));
    case 8:
      return Array.isArray(v) && Array.isArray(ty[1]) && v.length === ty[1].length && ty[1].every((st, i) => $matchesCmpKeyType(v[i], st));
    case 9:
      return v !== null && typeof v === "object" && v.__kind === "ref" && $matchesCmpKeyType(v.value, ty[1]);
    case 11:
      return v === null || v === undefined || $matchesCmpKeyType(v, ty[2]);
    case 13: {
      if (!$isStruct(v) || !Array.isArray(ty[1])) return false;
      const expectedName = ty[1][0] || ty[1][1];
      if (!expectedName || v.__struct !== expectedName) return false;
      const fields = Array.isArray(ty[1][2]) ? ty[1][2] : null;
      const fTypes = Array.isArray(ty[1][3]) ? ty[1][3] : null;
      const generics = Array.isArray(ty[1][4]) ? ty[1][4] : [];
      const applied = Array.isArray(ty[2]) ? ty[2] : [];
      if (generics.length > 0 && applied.length !== generics.length) return false;
      if (fields && fTypes) {
        let bindings = null;
        if (generics.length > 0) {
          bindings = Object.create(null);
          for (let i = 0; i < generics.length; i++) bindings[generics[i]] = applied[i];
        }
        for (let i = 0; i < fields.length; i++) {
          const fname = fields[i];
          if (!Object.prototype.hasOwnProperty.call(v, fname)) return false;
          const ft = bindings ? $substCmpKey(fTypes[i], bindings) : fTypes[i];
          if (!$matchesCmpKeyType(v[fname], ft)) return false;
        }
      }
      return true;
    }
    case 14: {
      if (!$isEnum(v) || !Array.isArray(ty[1])) return false;
      const expectedName = ty[1][0] || ty[1][1];
      if (!expectedName || v.__enum !== expectedName) return false;
      const generics = Array.isArray(ty[1][2]) ? ty[1][2] : [];
      const variants = Array.isArray(ty[1][4]) ? ty[1][4] : null;
      const applied = Array.isArray(ty[2]) ? ty[2] : [];
      if (!variants || (generics.length > 0 && applied.length !== generics.length)) return false;
      const hit = variants.find((entry) => Array.isArray(entry) && entry[0] === v.tag);
      if (!hit || !Array.isArray(hit[1])) return false;
      const payloadTys = hit[1];
      if (!Array.isArray(v.fields) || v.fields.length !== payloadTys.length) return false;
      let bindings = null;
      if (generics.length > 0) {
        bindings = Object.create(null);
        for (let i = 0; i < generics.length; i++) bindings[generics[i]] = applied[i];
      }
      for (let i = 0; i < payloadTys.length; i++) {
        const pt = bindings ? $substCmpKey(payloadTys[i], bindings) : payloadTys[i];
        if (!$matchesCmpKeyType(v.fields[i], pt)) return false;
      }
      return true;
    }
    case 22:
      return false;
    default:
      return false;
  }
}

function $structTryWith(proto, ...xs) {
  if (xs.length < 2 || xs.length % 2 !== 0) {
    throw new Error("&struct:try-with expected a struct and one or more key/value pairs");
  }
  if (!$isStruct(proto)) {
    return $err(`&struct:try-with requires a struct value as prototype, got ${typeof proto}`);
  }
  const def = proto[$STRUCT_DEF_SYM] ?? $structDefs.get(proto.__struct);
  const cmpFields = def && Array.isArray(def.cmpKey) && Array.isArray(def.cmpKey[2]) ? def.cmpKey[2] : null;
  const cmpTypes = def && Array.isArray(def.cmpKey) && Array.isArray(def.cmpKey[3]) ? def.cmpKey[3] : null;
  const patch = Object.create(null);
  for (let i = 0; i < xs.length; i += 2) {
    const rawKey = xs[i];
    let key;
    if (typeof rawKey === "symbol" && (Symbol.keyFor(rawKey) ?? "").startsWith(":")) {
      key = (Symbol.keyFor(rawKey) ?? "").slice(1);
    } else if (typeof rawKey === "string") {
      key = rawKey;
    } else if (rawKey !== null && typeof rawKey === "object" && rawKey.__kind === "symbol") {
      key = rawKey.value;
    } else {
      return $err(`&struct:try-with requires field in string/tag, got ${typeof rawKey}`);
    }
    if (key === "__struct" || !Object.prototype.hasOwnProperty.call(proto, key)) {
      return $err(`&struct:try-with unexpected field :${key} for struct ${proto.__struct}`);
    }
    const val = xs[i + 1];
    if (cmpFields && cmpTypes) {
      const fIdx = cmpFields.indexOf(key);
      if (fIdx >= 0 && fIdx < cmpTypes.length && !$matchesCmpKeyType(val, cmpTypes[fIdx])) {
        return $err(`&struct:try-with field :${key} value failed type validation on ${proto.__struct}`);
      }
    }
    patch[key] = val;
  }
  return $ok($cloneStruct(proto, patch));
}

function $tryStructAssoc(s, k, v) {
  return $structTryWith(s, k, v);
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
  throw new Error(`result:unwrap-received-err: ${$toStr(res?.fields?.[0])}`);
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
  if (!Number.isInteger(start) || start < 0) {
    throw new Error("&str:slice expected a valid index, but received: " + String(start));
  }
  const chars = Array.from(s);
  if (end === undefined) return chars.slice(start).join("");
  if (!Number.isInteger(end) || end < 0) {
    throw new Error("&str:slice expected a valid index, but received: " + String(end));
  }
  if (start >= end) return "";
  return chars.slice(start, end).join("");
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
  if (Array.isArray(xs)) return xs.reduce(($acc, $item) => f($acc, $item), init);
  let acc = init;
  if (xs instanceof Map) {
    for (const [k, v] of xs) acc = f(acc, [k, v]);
    return acc;
  }
  if (xs instanceof Set) {
    for (const item of xs) acc = f(acc, item);
    return acc;
  }
  throw new TypeError(`foldl expected a List, Map, or Set, got ${$toStr(xs)}`);
}

function $repeat(x, n) {
  if (!Number.isInteger(n) || n < 0) throw new RangeError(`repeat expected non-negative integer, got ${n}`);
  return Array.from({ length: n }, () => x);
}
function $interleave(xs, ys) {
  const len = Math.min(xs.length, ys.length);
  const out = [];
  for (let i = 0; i < len; i++) out.push(xs[i], ys[i]);
  return out;
}
function $chunks(xs, n) {
  if (!Number.isInteger(n) || n <= 0) throw new RangeError(`chunks expected positive integer, got ${n}`);
  const out = [];
  for (let i = 0; i < xs.length; i += n) out.push(xs.slice(i, i + n));
  return out;
}
function $conj(coll, ...items) {
  if (Array.isArray(coll)) return [...coll, ...items];
  if (coll instanceof Set) return $setInclude(coll, ...items);
  if (coll instanceof Map && items.length === 1 && Array.isArray(items[0]) && items[0].length === 2) {
    return $mapAssoc(coll, items[0][0], items[0][1]);
  }
  if (coll instanceof Map && items.length === 2) {
    return $mapAssoc(coll, items[0], items[1]);
  }
  throw new Error("conj unsupported on receiver");
}
function $selectKeys(m, ks) {
  const out = new Map();
  for (const k of ks) {
    const hit = $mapFindKey(m, k);
    if (hit.found) out.set(hit.key, m.get(hit.key));
  }
  return out;
}
function $unselectKeys(m, ks) {
  return $mapDissoc(m, ...ks);
}
function $nativeGetIn(coll, path) {
  if (!Array.isArray(path)) throw new Error(`expects path in a list, got: ${$toStr(path)}`);
  if (coll === null || coll === undefined) return $none;
  let cur = coll;
  for (const k of path) {
    if (cur === null || cur === undefined) return $none;
    if (cur instanceof Map) {
      const hit = $mapFindKey(cur, k);
      if (!hit.found) return $none;
      cur = cur.get(hit.key);
    } else if (Array.isArray(cur)) {
      if (!Number.isInteger(k) || k < 0 || k >= cur.length) return $none;
      cur = cur[k];
    } else if (typeof cur === "string") {
      if (!Number.isInteger(k) || k < 0) return $none;
      const opt = $strNth(cur, k);
      if (opt.tag === "none") return $none;
      cur = opt.fields[0];
    } else if ($isStruct(cur)) {
      const name = typeof k === "symbol" ? (Symbol.keyFor(k) ?? "").replace(/^:/, "") : String(k);
      if (!Object.prototype.hasOwnProperty.call(cur, name) || name === "__struct") return $none;
      cur = cur[name];
    } else if ($isEnum(cur)) {
      if (!Number.isInteger(k) || k < 0 || k > cur.fields.length) return $none;
      cur = k === 0 ? (cur.tagVal !== undefined ? cur.tagVal : Symbol.for(":" + cur.tag)) : cur.fields[k - 1];
    } else {
      return $none;
    }
  }
  return $some(cur);
}
function $getIn(coll, path) {
  if (!Array.isArray(path)) throw new Error(`expects path in a list, got: ${$toStr(path)}`);
  const missingErr = () => $err(Object.freeze({ __enum: "calcit.core/PathError", tag: "missing", fields: [] }));
  if (coll === null || coll === undefined) return missingErr();
  let cur = coll;
  for (const k of path) {
    if (cur === null || cur === undefined) return missingErr();
    if ($isStruct(cur)) {
      throw new Error("get-in does not traverse Struct fields; use (:field value) so the checker can enforce the declared type");
    }
    if (cur instanceof Map || Array.isArray(cur) || typeof cur === "string" || $isEnum(cur)) {
      const opt = $get(cur, k);
      if (opt.tag === "none") return missingErr();
      cur = opt.fields[0];
    } else {
      const ty = $typeOf(cur);
      const tyText = typeof ty === "symbol" ? (Symbol.keyFor(ty) ?? String(ty)) : $toStr(ty);
      return $err(Object.freeze({
        __enum: "calcit.core/PathError",
        tag: "shape",
        fields: [`get-in expected a map or indexed collection, got: ${tyText}`],
      }));
    }
  }
  return $ok(cur);
}
function $containsIn(coll, path) {
  if (path.length === 0) return true;
  let cur = coll;
  for (let i = 0; i < path.length; i++) {
    const k = path[i];
    if (cur instanceof Map) {
      const hit = $mapFindKey(cur, k);
      if (!hit.found) return false;
      cur = cur.get(hit.key);
    } else if (Array.isArray(cur)) {
      if (!Number.isInteger(k) || k < 0 || k >= cur.length) return false;
      cur = cur[k];
    } else if ($isStruct(cur)) {
      const name = typeof k === "symbol" ? (Symbol.keyFor(k) ?? "").replace(/^:/, "") : String(k);
      if (!Object.prototype.hasOwnProperty.call(cur, name) || name === "__struct") return false;
      cur = cur[name];
    } else if ($isEnum(cur)) {
      if (!Number.isInteger(k) || k < 0 || k > cur.fields.length) return false;
      cur = k === 0 ? (cur.tagVal !== undefined ? cur.tagVal : Symbol.for(":" + cur.tag)) : cur.fields[k - 1];
    } else {
      return false;
    }
  }
  return true;
}
function $assocInInner(coll, path, val) {
  if (path.length === 0) return val;
  const [head, ...rest] = path;
  if (rest.length === 0) {
    const base = coll === null || coll === undefined ? new Map() : coll;
    return $assoc(base, head, val);
  }
  const base = coll === null || coll === undefined ? new Map() : coll;
  let child = new Map();
  if (base instanceof Map) {
    const hit = $mapFindKey(base, head);
    if (hit.found) child = base.get(hit.key);
  } else if (Array.isArray(base)) {
    child = base[head];
  } else if ($isStruct(base)) {
    const name = typeof head === "symbol" ? (Symbol.keyFor(head) ?? "").replace(/^:/, "") : String(head);
    child = base[name];
  }
  return $assoc(base, head, $assocInInner(child, rest, val));
}
function $assocIn(coll, path, val) {
  if (path.length === 0) return val;
  if (coll === null || coll === undefined) {
    throw new Error("assoc-in does not work on nil; pass {} as the root map");
  }
  return $assocInInner(coll, path, val);
}
function $dissocIn(coll, path) {
  if (!Array.isArray(path)) throw new Error(`dissoc-in expected a list path, got ${$toStr(path)}`);
  if (path.length === 0 || coll === null || coll === undefined) return coll;
  if ($isStruct(coll)) {
    throw new Error("dissoc-in cannot remove declared Struct fields; use an optional field or convert the Struct to a map before removing keys");
  }
  const [head, ...rest] = path;
  if (rest.length === 0) return $dissoc(coll, head);
  const childOpt = $get(coll, head);
  if (childOpt.tag === "none") return coll;
  const child = childOpt.fields[0];
  if (child === null || child === undefined) return coll;
  return $assoc(coll, head, $dissocIn(child, rest));
}
function $updateIn(coll, path, f) {
  if (path.length === 0) return f($some(coll));
  if ($isStruct(coll)) {
    throw new Error("update-in does not traverse Struct fields; use update with a direct field key");
  }
  if (coll === null || coll === undefined) {
    throw new Error("update-in does not work on nil; pass {} as the root map");
  }
  const [head, ...rest] = path;
  const current = $get(coll, head);
  const updated = rest.length === 0
    ? f(current)
    : $updateIn(current.tag === "some" ? current.fields[0] : new Map(), rest, f);
  return $assoc(coll, head, updated);
}
function $foldWhile(xs, init, f) {
  let acc = init;
  for (const item of xs) {
    const step = f(acc, item);
    if ($isEnum(step)) {
      if (step.tag === "halt" || step.tag === "stop" || step.tag === "break") return step.fields[0];
      acc = step.fields[0];
    } else {
      acc = step;
    }
  }
  return acc;
}
function $foldlCompare(xs, init, f) {
  let prev = init;
  for (const item of xs) {
    if (!f(prev, item)) return false;
    prev = item;
  }
  return true;
}
function $listSortBy(xs, keyOrFn) {
  const project = typeof keyOrFn === "function"
    ? keyOrFn
    : (item) => {
        if ($isStruct(item) && typeof keyOrFn === "symbol") {
          const f = (Symbol.keyFor(keyOrFn) ?? "").replace(/^:/, "");
          return item[f];
        }
        return $get(item, keyOrFn);
      };
  return [...xs].sort((a, b) => $compare(project(a), project(b)));
}
function $listFindLast(xs, f) {
  for (let i = xs.length - 1; i >= 0; i--) {
    if (f(xs[i])) return $some(xs[i]);
  }
  return $none;
}
function $listFindLastIndex(xs, f) {
  for (let i = xs.length - 1; i >= 0; i--) {
    if (f(xs[i])) return $some(i);
  }
  return $none;
}
function $listLastIndexOf(xs, item) {
  for (let i = xs.length - 1; i >= 0; i--) {
    if ($eq(xs[i], item)) return $some(i);
  }
  return $none;
}
function $listFilterPair(xs, f) {
  if (!Array.isArray(xs)) throw new TypeError(`&list:filter-pair expected a List, got ${$toStr(xs)}`);
  const out = [];
  for (const pair of xs) {
    if (!Array.isArray(pair) || pair.length !== 2) {
      throw new TypeError(`&list:filter-pair expected 2-element pairs, got ${$toStr(pair)}`);
    }
    if ($assertBool(f(pair[0], pair[1]))) out.push(pair);
  }
  return out;
}
function $listMapPair(xs, f) {
  if (!Array.isArray(xs)) throw new TypeError(`&list:map-pair expected a List, got ${$toStr(xs)}`);
  const out = [];
  for (const pair of xs) {
    if (!Array.isArray(pair) || pair.length !== 2) {
      throw new TypeError(`&list:map-pair expected 2-element pairs, got ${$toStr(pair)}`);
    }
    out.push(f(pair[0], pair[1]));
  }
  return out;
}
function $mapFilterKv(m, f) {
  const out = new Map();
  for (const [k, v] of m) {
    if (f(k, v)) out.set(k, v);
  }
  return out;
}
function $mapCommonKeys(a, b) {
  const out = new Set();
  for (const k of a.keys()) {
    if ($mapHas(b, k)) out.add(k);
  }
  return out;
}
function $mapDiffKeys(a, b) {
  const out = new Set();
  for (const k of a.keys()) {
    if (!$mapHas(b, k)) out.add(k);
  }
  return out;
}
function $mapDiffNew(a, b) {
  const out = new Map();
  for (const [k, v] of a) {
    if (!$mapHas(b, k)) out.set(k, v);
  }
  return out;
}
function $mapDiffTriple(a, b) {
  const dropKeys = new Set();
  const commonTriples = [];
  for (const [k, va] of a) {
    const hit = $mapFindKey(b, k);
    if (hit.found) {
      commonTriples.push([k, va, b.get(hit.key)]);
    } else {
      dropKeys.add(k);
    }
  }
  const newDiff = new Map();
  for (const [k, vb] of b) {
    if (!$mapHas(a, k)) newDiff.set(k, vb);
  }
  return [dropKeys, newDiff, commonTriples];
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

function $makeBufList(...items) {
  const arr = items.slice();
  Object.defineProperty(arr, "__bufList", { value: true, enumerable: false });
  return arr;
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
      throw new Error(`expects pair for pairs-map, got: ${$toStr(pair)}`);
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
  if ($isCirruQuote(value)) return true;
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

function $wrapJsCastFn(value, returnsUnit, isAsync) {
  if (!returnsUnit) return value;
  if (isAsync) {
    return async (...args) => {
      await value(...args);
      return undefined;
    };
  }
  return (...args) => {
    value(...args);
    return undefined;
  };
}

function $jsCastFn(value, sigLabel, returnsUnit, isAsync) {
  if (typeof value !== "function") {
    throw new TypeError(`js-cast ${sigLabel}: expected a JavaScript function, got ${value === null ? "null" : typeof value}`);
  }
  return $wrapJsCastFn(value, returnsUnit, isAsync);
}

function $tryJsCastFn(value, returnsUnit, isAsync) {
  if (typeof value !== "function") return $none;
  return $some($wrapJsCastFn(value, returnsUnit, isAsync));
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

function $methodSpread(methodName, ...parts) {
  if (parts.length === 0) throw new TypeError(`&method-spread expected receiver and spread list`);
  const spreadList = parts[parts.length - 1];
  if (!Array.isArray(spreadList)) {
    throw new TypeError(`&method-spread expected a List as final spread argument, got ${$toStr(spreadList)}`);
  }
  const argsArr = [...parts.slice(0, -1), ...spreadList];
  return $callMethod(argsArr[0], methodName, ...argsArr.slice(1));
}

function $applyProc(procName, ...parts) {
  if (parts.length === 0) throw new TypeError(`&apply-proc expected spread list`);
  const spreadList = parts[parts.length - 1];
  if (!Array.isArray(spreadList)) {
    throw new TypeError(`&apply-proc expected a List as final spread argument, got ${$toStr(spreadList)}`);
  }
  const argsArr = [...parts.slice(0, -1), ...spreadList];
  switch (procName) {
    case "&+": return argsArr.reduce(($a, $b) => $a + $b, 0);
    case "&-": return argsArr.length === 1 ? -argsArr[0] : argsArr.slice(1).reduce(($a, $b) => $a - $b, argsArr[0]);
    case "&*": return argsArr.reduce(($a, $b) => $a * $b, 1);
    case "&/": return argsArr.length === 1 ? (1 / argsArr[0]) : argsArr.slice(1).reduce(($a, $b) => $a / $b, argsArr[0]);
    case "&list:concat": return [].concat(...argsArr);
    case "&list:nth": return $listNthStrict(argsArr[0], argsArr[1]);
    case "&map:dissoc": return $mapDissoc(...argsArr);
    case "&map:assoc": return $mapAssoc(...argsArr);
    case "&include": return $setInclude(...argsArr);
    case "&exclude": return $setExclude(...argsArr);
    case "&str:concat": return $strConcat2(argsArr[0], argsArr[1]);
    case "&str": return $strMulti(...argsArr);
    case "[]": return [...argsArr];
    case '#{}':
    case "&set": return $setInclude(new Set(), ...argsArr);
    case "&get-in": return $nativeGetIn(argsArr[0], argsArr[1]);
    case "&trait-call": {
      if (argsArr.length < 3) throw new Error("&trait-call expected trait, method, and receiver");
      const traitArg = argsArr[0];
      const traitName = traitArg && typeof traitArg === "object" && typeof traitArg.name === "string"
        ? traitArg.name
        : String(traitArg);
      const rawMethod = argsArr[1];
      const method = typeof rawMethod === "symbol"
        ? (Symbol.keyFor(rawMethod) ?? String(rawMethod)).replace(/^:/, "").replace(/^\./, "")
        : (rawMethod && rawMethod.__kind === "symbol"
          ? rawMethod.value.replace(/^:/, "").replace(/^\./, "")
          : String(rawMethod).replace(/^:/, "").replace(/^\./, ""));
      return $traitCall(traitName, method, argsArr[2], ...argsArr.slice(3));
    }
    case "format-cirru": return $formatCirru(argsArr[0], argsArr.length > 1 ? argsArr[1] : false);
    case "format-cirru-one-liner":
      if (argsArr.length !== 1) throw new Error("format-cirru-one-liner expected 1 argument");
      return $formatCirruOneLiner(argsArr[0]);
    default: throw new Error(`unsupported spread proc: ${procName}`);
  }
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
  const raw = typeof tag === "symbol" ? (Symbol.keyFor(tag) ?? "").replace(/^:/, "") : String(tag);
  const kind = raw.toLowerCase();
  if (kind === "f32" || kind === "float32") return Number.isFinite(n) && Object.is(Math.fround(n), n);
  if (kind === "f64" || kind === "float64") return Number.isFinite(n);
  if (!Number.isInteger(n)) return false;
  switch (kind) {
    case "i8":
    case "int8": return n >= -128 && n <= 127;
    case "i16":
    case "int16": return n >= -32768 && n <= 32767;
    case "i32":
    case "int32": return n >= -2147483648 && n <= 2147483647;
    case "i64":
    case "int64":
    case "isize": return Number.isSafeInteger(n);
    case "u8":
    case "uint8": return n >= 0 && n <= 255;
    case "u16":
    case "uint16": return n >= 0 && n <= 65535;
    case "u32":
    case "uint32": return n >= 0 && n <= 4294967295;
    case "u64":
    case "uint64":
    case "usize": return n >= 0 && Number.isSafeInteger(n);
    default: throw new Error(`&number:fits? unsupported numeric kind: ${raw}`);
  }
}

function $enumContains(e, k) {
  if (typeof k !== "number") {
    throw new TypeError(`Enum .contains? expected a Number index, got ${$toStr(k)}`);
  }
  return k >= 0 && k < e.fields.length + 1;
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
  if (!$isStruct(s) || s.__struct === "_" || s.__struct === "AnonymousStruct") return $none;
  if (s[$STRUCT_DEF_SYM]) return $some(s[$STRUCT_DEF_SYM]);
  const reg = $structDefs.get(s.__struct);
  if (reg) return $some(reg);
  const fields = Object.keys(s).filter((k) => k !== "__struct").sort();
  const hasOwner = s.__struct.includes("/");
  const shortName = hasOwner ? s.__struct.slice(s.__struct.lastIndexOf("/") + 1) : s.__struct;
  const cmpKey = [hasOwner ? s.__struct : null, shortName, fields, fields.map(() => [0]), [], [], [], []];
  return $some(Object.freeze({ __kind: "struct-def", name: s.__struct, shortName, hasOwner, fields, cmpKey }));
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
  if (!$isStruct(a)) {
    throw new TypeError(`&struct:matches? first argument requires a struct value, but received: ${$toStr(a)}`);
  }
  let rightDef = null;
  if (b && b.__kind === "struct-def") {
    rightDef = b;
  } else if ($isStruct(b)) {
    const opt = $structDefinition(b);
    if (opt.tag === "some") rightDef = opt.fields[0];
  } else {
    throw new TypeError(`&struct:matches? second argument requires a struct or struct-def, but received: ${$toStr(b)}`);
  }
  if (!rightDef) return false;
  if (!rightDef.hasOwner && !rightDef.name.includes("/")) {
    const aShort = a.__struct.includes("/") ? a.__struct.slice(a.__struct.lastIndexOf("/") + 1) : a.__struct;
    const bShort = rightDef.shortName ?? rightDef.name;
    if (aShort !== bShort) return false;
    const aKeys = Object.keys(a).filter((k) => k !== "__struct");
    return Array.isArray(rightDef.fields)
      && aKeys.length === rightDef.fields.length
      && rightDef.fields.every((f) => Object.prototype.hasOwnProperty.call(a, f));
  }
  if (a[$STRUCT_DEF_SYM]) return $eq(a[$STRUCT_DEF_SYM], rightDef);
  return a.__struct === rightDef.name;
}

function $nativeStructConstruct(proto, ...pairs) {
  if (!proto || proto.__kind !== "struct-def") {
    throw new TypeError(`&%{} requires a struct (from defstruct) as prototype, got ${$toStr(proto)}`);
  }
  if (pairs.length % 2 !== 0) throw new Error("&%{} expected field-value pairs");
  const expectedCount = proto.fields.length;
  if (pairs.length / 2 !== expectedCount) {
    throw new Error(`&%{} unexpected number of fields. Expected ${expectedCount}, but received ${pairs.length / 2}`);
  }
  const obj = { __struct: proto.name };
  const seen = new Set();
  for (let i = 0; i < pairs.length; i += 2) {
    const k = pairs[i];
    let field = null;
    if (typeof k === "symbol") field = (Symbol.keyFor(k) ?? "").replace(/^:/, "");
    else if (typeof k === "string") field = k;
    else if (k !== null && typeof k === "object" && k.__kind === "symbol") field = k.value;
    else throw new TypeError(`&%{} requires field in string/tag, but received: ${$toStr(k)}`);
    if (field === "__struct" || !proto.fields.includes(field)) {
      throw new TypeError(`&%{} unexpected field \`${field}\` for struct ${proto.name}`);
    }
    if (seen.has(field)) {
      throw new TypeError(`&%{} duplicate field: :${field}`);
    }
    seen.add(field);
    Object.defineProperty(obj, field, {
      value: pairs[i + 1],
      enumerable: true,
      configurable: true,
      writable: true,
    });
  }
  return !proto.hasOwner ? $withStructDef(obj, proto) : Object.freeze(obj);
}

function $traitCmpKeyFromObj(t) {
  if (Array.isArray(t.cmpKey)) return t.cmpKey;
  if (t.runtimeId !== null && t.runtimeId !== undefined) return [1, t.runtimeSource ?? 0, t.runtimeId];
  return [0, t.hasOwner ? t.name : null, t.shortName ?? t.name, t.methods ?? []];
}

function $parseRuntimeTypeExpr(expr, generics) {
  if (expr === null) return [1, "Nil"];
  if (expr === undefined) return [1, "Unit"];
  if (expr && expr.__kind === "trait-def") return [17, $traitCmpKeyFromObj(expr)];
  if (expr && expr.__kind === "struct-def") return [13, expr.cmpKey, []];
  if (expr && expr.__kind === "enum-def") return [14, expr.cmpKey, []];
  if ($isCirruQuote(expr)) return $parseRuntimeTypeExpr(expr.node, generics);
  const symText = (x) => {
    if (typeof x === "string") return x.replace(/^'/, "");
    if (x && x.__kind === "symbol") return x.value.replace(/^'/, "");
    if (typeof x === "symbol") return (Symbol.keyFor(x) ?? "").replace(/^:/, "");
    return null;
  };
  const parseFnSchemaMap = (m) => {
    if (m.size === 0) return [3];
    const argsList = $mapGet(m, Symbol.for(":args"));
    const retOpt = $mapGet(m, Symbol.for(":return"));
    const genOpt = $mapGet(m, Symbol.for(":generics"));
    const whereOpt = $mapGet(m, Symbol.for(":where"));
    const restOpt = $mapGet(m, Symbol.for(":rest"));
    const kindOpt = $mapGet(m, Symbol.for(":kind"));
    const asyncOpt = $mapGet(m, Symbol.for(":async"));
    const featOpt = $mapGet(m, Symbol.for(":features"));
    const openOpt = $mapGet(m, Symbol.for(":open"));
    const fnGens = genOpt.tag === "some" && Array.isArray(genOpt.fields[0])
      ? Array.from(new Set(genOpt.fields[0].map((g) => symText(g)).filter(Boolean)))
      : [];
    const allGens = [...generics, ...fnGens];
    const whereBounds = whereOpt.tag === "some" ? ($parseRuntimeWhereBounds(whereOpt.fields[0], allGens) ?? []) : [];
    const fnArgs = argsList.tag === "some" && Array.isArray(argsList.fields[0])
      ? argsList.fields[0].map((a) => $parseRuntimeTypeExpr(a, allGens))
      : [];
    const fnRet = retOpt.tag === "some" ? $parseRuntimeTypeExpr(retOpt.fields[0], allGens) : [0];
    const kindStr = kindOpt.tag === "some" && symText(kindOpt.fields[0])?.toLowerCase() === "macro" ? "macro" : "fn";
    const restKey = restOpt.tag === "some" ? $parseRuntimeTypeExpr(restOpt.fields[0], allGens) : null;
    const isAsync = asyncOpt.tag === "some" && Boolean(asyncOpt.fields[0]);
    const feats = featOpt.tag === "some" && featOpt.fields[0] instanceof Set
      ? Array.from(featOpt.fields[0], (f) => symText(f)).filter(Boolean).sort()
      : [];
    const openKey = openOpt.tag === "some" ? (symText(openOpt.fields[0]) ?? null) : null;
    return [22, fnGens, whereBounds, fnArgs, fnRet, kindStr, restKey, isAsync, feats, openKey];
  };
  if ($isEnum(expr) && symText(expr.tagVal ?? expr.tag) === "Fn" && expr.fields.length === 1 && expr.fields[0] instanceof Map) {
    return parseFnSchemaMap(expr.fields[0]);
  }
  if (Array.isArray(expr)) {
    if (expr.length === 2 && (symText(expr[0]) === "quote" || expr[0] === "quote")) {
      return $parseRuntimeTypeExpr(expr[1], generics);
    }
    const head = symText(expr[0]);
    if (head === "List") return [5, expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]];
    if (head === "Set") return [6, expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]];
    if (head === "Map") return [7, expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0], expr.length > 2 ? $parseRuntimeTypeExpr(expr[2], generics) : [0]];
    if (head === "Tuple") return [8, expr.slice(1).map((s) => $parseRuntimeTypeExpr(s, generics))];
    if (head === "Ref") return [9, expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]];
    if (head === "Variadic") return [10, expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]];
    if (head === "JsNullish") return [11, "js-host", expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]];
    if (head === "Option") return [14, $coreOptionDef.cmpKey, [expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]]];
    if (head === "Result") return [14, $coreResultDef.cmpKey, [expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0], expr.length > 2 ? $parseRuntimeTypeExpr(expr[2], generics) : [0]]];
    if (head === "::" && symText(expr[1]) === "Fn" && expr[2] instanceof Map) {
      return parseFnSchemaMap(expr[2]);
    }
    if (head) return [20, head, expr.slice(1).map((a) => $parseRuntimeTypeExpr(a, generics))];
  }
  const s = symText(expr);
  if (s !== null) {
    if (generics.includes(s)) return [4, s];
    if (s === "Dynamic") return [0];
    if (s === "AnyFn" || s === "fn") return [3];
    if (s === "List") return [5, [0]];
    if (s === "Set") return [6, [0]];
    if (s === "Map") return [7, [0], [0]];
    if (s === "Ref") return [9, [0]];
    if (["Nil", "Unit", "Bool", "Number", "String", "Symbol", "Tag", "Buffer", "BufList", "CirruQuote", "Method", "FfiResource", "Any", "JsObject", "Never"].includes(s)) {
      return [1, s];
    }
    if (s === "StructDef") return [12, ":struct-def"];
    if (s === "EnumDef") return [12, ":enum-def"];
    if (s === "Trait") return [12, ":trait"];
    if (s === "Impl") return [12, ":impl"];
    if (s === "AnyStruct") return [12, ":struct"];
    if (s === "AnyEnum") return [12, ":enum"];
    return [20, s, []];
  }
  return [0];
}

function $parseRuntimeGenerics(form) {
  if (!Array.isArray(form)) return null;
  const vars = [];
  for (const item of form) {
    if (item && item.__kind === "symbol") {
      vars.push(item.value.replace(/^'/, ""));
    } else if (Array.isArray(item) && item.length === 2 && item[0] && item[0].__kind === "symbol" && item[0].value === "quote" && item[1] && item[1].__kind === "symbol") {
      vars.push(item[1].value.replace(/^'/, ""));
    } else {
      return null;
    }
  }
  return Array.from(new Set(vars));
}

function $parseRuntimeWhereBounds(form, generics) {
  const m = form instanceof Map ? form : (Array.isArray(form) && form.length === 1 && form[0] instanceof Map ? form[0] : null);
  if (!m) return null;
  const bounds = [];
  for (const [k, v] of m.entries()) {
    let gName = null;
    if (k && k.__kind === "symbol") gName = k.value.replace(/^'/, "");
    else if (typeof k === "string") gName = k.replace(/^:/, "").replace(/^'/, "");
    if (!gName || !generics.includes(gName)) continue;
    let traitList = null;
    if (v && v.__kind === "trait-def") traitList = [v];
    else if (Array.isArray(v) && v.every((x) => x && x.__kind === "trait-def")) traitList = v;
    if (!traitList || traitList.length === 0) continue;
    bounds.push([gName, traitList.map($traitCmpKeyFromObj)]);
  }
  bounds.sort((a, b) => $cmpUnicode(a[0], b[0]));
  return bounds;
}

function $traitNew(nameArg, methodsArg, requiresArg) {
  let shortName = null;
  if (typeof nameArg === "symbol") shortName = (Symbol.keyFor(nameArg) ?? "").replace(/^:/, "");
  else if (nameArg && nameArg.__kind === "symbol") shortName = nameArg.value;
  else throw new TypeError(`&trait::new expects a tag/symbol as name, got ${$toStr(nameArg)}`);
  if (!Array.isArray(methodsArg)) throw new TypeError(`&trait::new expects a list of method specs, got ${$toStr(methodsArg)}`);
  const methods = [];
  for (const entry of methodsArg) {
    if (!Array.isArray(entry) || entry.length !== 2) {
      throw new TypeError(`&trait::new expects (method type) pairs, got ${$toStr(entry)}`);
    }
    const m = entry[0];
    if (typeof m === "symbol") methods.push((Symbol.keyFor(m) ?? "").replace(/^:/, ""));
    else if (m && m.__kind === "symbol") methods.push(m.value);
    else throw new TypeError(`&trait::new expects method names as tags/symbols, got ${$toStr(m)}`);
  }
  if (requiresArg !== undefined) {
    if (!Array.isArray(requiresArg) || !requiresArg.every((r) => r && r.__kind === "trait-def")) {
      throw new TypeError(`trait ${shortName} expects requires entries as a list of traits`);
    }
  }
  const runtimeId = $traitIdBox.next++;
  return Object.freeze({
    __kind: "trait-def",
    name: shortName,
    shortName,
    hasOwner: false,
    runtimeSource: 1,
    runtimeId,
    methods,
    cmpKey: [1, 1, runtimeId],
  });
}

function $implNew(head, ...items) {
  let name = null;
  let origin = null;
  if (head && head.__kind === "trait-def") {
    name = head.shortName ?? head.name;
    origin = head;
  } else if (typeof head === "symbol") {
    name = (Symbol.keyFor(head) ?? "").replace(/^:/, "");
  } else if (head && head.__kind === "symbol") {
    name = head.value;
  } else if (typeof head === "string") {
    name = head;
  } else {
    throw new TypeError(`&impl::new requires a trait or name, got ${$toStr(head)}`);
  }
  const pairs = [];
  const srcItems = items.length === 1 && items[0] && items[0].__kind === "impl-def"
    ? (items[0].fields ?? []).map((f) => [Symbol.for(":" + f), $implMethod(items[0], f)])
    : items;
  for (const item of srcItems) {
    let kRaw;
    let fnVal;
    if (Array.isArray(item) && item.length === 2) {
      [kRaw, fnVal] = item;
    } else if ($isEnum(item) && item.fields.length === 1) {
      kRaw = item.tagVal !== undefined ? item.tagVal : Symbol.for(":" + item.tag);
      fnVal = item.fields[0];
    } else {
      throw new TypeError(`&impl::new expects (field value) pairs, got ${$toStr(item)}`);
    }
    const fName = typeof kRaw === "symbol"
      ? (Symbol.keyFor(kRaw) ?? "").replace(/^:/, "")
      : (kRaw && kRaw.__kind === "symbol" ? kRaw.value : String(kRaw));
    pairs.push([fName, fnVal]);
  }
  pairs.sort((a, b) => $cmpUnicode(a[0], b[0]));
  for (let i = 1; i < pairs.length; i++) {
    if (pairs[i - 1][0] === pairs[i][0]) throw new Error(`&impl::new duplicated field: :${pairs[i][0]}`);
  }
  const fields = pairs.map((p) => p[0]);
  const methodsObj = {};
  for (const [k, v] of pairs) {
    Object.defineProperty(methodsObj, k, {
      value: v,
      enumerable: true,
      configurable: true,
      writable: true,
    });
  }
  const originKey = origin ? $traitCmpKeyFromObj(origin) : null;
  return $makeImplDef(name, origin, fields, [name, originKey, fields], methodsObj);
}

function $implOrigin(imp) {
  if (!imp || imp.__kind !== "impl-def") throw new TypeError(`&impl:origin expected an impl, got ${$toStr(imp)}`);
  return imp.origin ? $some(imp.origin) : $none;
}

function $implGet(imp, k) {
  if (!imp || imp.__kind !== "impl-def") throw new TypeError(`&impl:get expected an impl, got ${$toStr(imp)}`);
  const name = typeof k === "symbol"
    ? (Symbol.keyFor(k) ?? "").replace(/^:/, "")
    : (k && k.__kind === "symbol" ? k.value : String(k));
  if (!(imp.fields ?? []).includes(name)) throw new Error(`&impl:get cannot find method \`${name}\` in impl \`${imp.name}\``);
  return $implMethod(imp, name);
}

function $implNth(imp, idx) {
  if (!imp || imp.__kind !== "impl-def") throw new TypeError(`&impl:nth expected an impl, got ${$toStr(imp)}`);
  if (!Number.isInteger(idx) || idx < 0 || idx >= (imp.fields ?? []).length) {
    throw new RangeError(`&impl:nth index ${idx} out of bounds for impl \`${imp.name}\``);
  }
  return $implMethod(imp, imp.fields[idx]);
}

function $parseStructFieldDefault(rawForm, fTy) {
  let form = rawForm;
  while (true) {
    if ($isCirruQuote(form)) {
      form = form.node;
      continue;
    }
    if (Array.isArray(form) && form.length === 2) {
      const h = form[0];
      const hName = typeof h === "string" ? h : (h && h.__kind === "symbol" ? h.value : null);
      if (hName === "quote") {
        form = form[1];
        continue;
      }
    }
    break;
  }
  let defKey = null;
  if (typeof form === "boolean") {
    defKey = [1, form];
  } else if (typeof form === "number") {
    defKey = [2, form];
  } else if (typeof form === "symbol") {
    defKey = [4, (Symbol.keyFor(form) ?? String(form)).replace(/^:/, "")];
  } else if (typeof form === "string") {
    if (rawForm !== form) {
      if (form === "true" || form === "false") defKey = [1, form === "true"];
      else if (form.startsWith(":")) defKey = [4, form.slice(1)];
      else if (form.startsWith("|") || form.startsWith("\"")) defKey = [3, form.slice(1)];
      else if (/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(form)) defKey = [2, Number(form)];
    } else {
      defKey = [3, form];
    }
  } else if (Array.isArray(form)) {
    if (form.length === 0) {
      defKey = [5];
    } else if (form.length === 1) {
      const h = form[0];
      const hName = typeof h === "string" ? h : (h && h.__kind === "symbol" ? h.value : null);
      if (hName === "[]") defKey = [5];
      else if (hName === "{}" || hName === "&{}") defKey = [6];
      else if (hName === '#{}') defKey = [7];
    }
  } else if (form instanceof Map && form.size === 0) {
    defKey = [6];
  } else if (form instanceof Set && form.size === 0) {
    defKey = [7];
  }
  if (!defKey) {
    throw new TypeError(`&struct-def:new expected a literal Number, String, Tag, Bool, or empty [], {}, #{}, got ${$toStr(rawForm)}`);
  }
  if (fTy[0] === 4) {
    throw new TypeError("a field typed by a generic parameter cannot have a literal default");
  }
  if ((fTy[0] === 14 && $eq(fTy[1], $coreOptionDef.cmpKey)) || (fTy[0] === 20 && (fTy[1] === "Option" || fTy[1] === "calcit.core/Option"))) {
    throw new TypeError("an Option field already defaults to Option :none");
  }
  if (fTy[0] === 1) {
    const prim = fTy[1];
    const ok = (prim === "Bool" && defKey[0] === 1)
      || (prim === "Number" && defKey[0] === 2)
      || (prim === "String" && defKey[0] === 3)
      || (prim === "Tag" && defKey[0] === 4);
    if (!ok) throw new TypeError(`&struct-def:new field default does not match field type ${prim}`);
  } else if ((fTy[0] === 5 && defKey[0] !== 5) || (fTy[0] === 6 && defKey[0] !== 7) || (fTy[0] === 7 && defKey[0] !== 6)) {
    throw new TypeError("&struct-def:new field default does not match container field type");
  }
  return defKey;
}

function $structDefNew(nameArg, ...rest) {
  if (typeof nameArg !== "symbol") throw new TypeError(`&struct-def:new expects a tag name, got ${$toStr(nameArg)}`);
  const shortName = (Symbol.keyFor(nameArg) ?? "").replace(/^:/, "");
  let idx = 0;
  let generics = [];
  if (idx < rest.length) {
    const maybeGen = $parseRuntimeGenerics(rest[idx]);
    if (maybeGen !== null) {
      generics = maybeGen;
      idx++;
    }
  }
  let whereBounds = [];
  if (idx < rest.length) {
    const maybeWhere = $parseRuntimeWhereBounds(rest[idx], generics);
    if (maybeWhere !== null) {
      whereBounds = maybeWhere;
      idx++;
    }
  }
  const entries = [];
  for (; idx < rest.length; idx++) {
    const item = rest[idx];
    if (!Array.isArray(item) || item.length < 2 || item.length > 3) {
      throw new TypeError(`&struct-def:new expects field pair lists, got ${$toStr(item)}`);
    }
    const fRaw = item[0];
    const fName = typeof fRaw === "symbol"
      ? (Symbol.keyFor(fRaw) ?? "").replace(/^:/, "")
      : (fRaw && fRaw.__kind === "symbol" ? fRaw.value : String(fRaw));
    const fTy = $parseRuntimeTypeExpr(item[1], generics);
    const fDef = item.length === 3 ? $parseStructFieldDefault(item[2], fTy) : null;
    entries.push([fName, fTy, fDef]);
  }
  entries.sort((a, b) => $cmpUnicode(a[0], b[0]));
  for (let i = 1; i < entries.length; i++) {
    if (entries[i - 1][0] === entries[i][0]) throw new Error(`&struct-def:new duplicated field: :${entries[i][0]}`);
  }
  const fields = entries.map((e) => e[0]);
  const fieldTypes = entries.map((e) => e[1]);
  const fieldDefaults = entries.some((e) => e[2] !== null) ? entries.map((e) => e[2]) : [];
  const cmpKey = [null, shortName, fields, fieldTypes, generics, whereBounds, fieldDefaults, []];
  return Object.freeze({ __kind: "struct-def", name: shortName, shortName, hasOwner: false, fields, cmpKey });
}

function $enumDefNew(nameArg, ...rest) {
  if (typeof nameArg !== "symbol") throw new TypeError(`&enum-def:new expects a tag name, got ${$toStr(nameArg)}`);
  const shortName = (Symbol.keyFor(nameArg) ?? "").replace(/^:/, "");
  let idx = 0;
  let generics = [];
  if (idx < rest.length) {
    const maybeGen = $parseRuntimeGenerics(rest[idx]);
    if (maybeGen !== null) {
      generics = maybeGen;
      idx++;
    }
  }
  let whereBounds = [];
  if (idx < rest.length) {
    const maybeWhere = $parseRuntimeWhereBounds(rest[idx], generics);
    if (maybeWhere !== null) {
      whereBounds = maybeWhere;
      idx++;
    }
  }
  if (idx >= rest.length) throw new Error("&enum-def:new expects at least one variant");
  const rawVariants = [];
  for (; idx < rest.length; idx++) {
    const item = rest[idx];
    if (!Array.isArray(item) || item.length === 0) {
      throw new TypeError(`&enum-def:new expects non-empty variant lists, got ${$toStr(item)}`);
    }
    const vRaw = item[0];
    const vTag = typeof vRaw === "symbol"
      ? (Symbol.keyFor(vRaw) ?? "").replace(/^:/, "")
      : (vRaw && vRaw.__kind === "symbol" ? vRaw.value : null);
    if (!vTag) throw new TypeError(`&enum-def:new variant expects a tag, got ${$toStr(vRaw)}`);
    const payloads = item.slice(1);
    rawVariants.push([vTag, payloads]);
  }
  rawVariants.sort((a, b) => $cmpUnicode(a[0], b[0]));
  for (let i = 1; i < rawVariants.length; i++) {
    if (rawVariants[i - 1][0] === rawVariants[i][0]) throw new Error(`&enum-def:new duplicated variant: :${rawVariants[i][0]}`);
  }
  const variants = rawVariants.map(([tag, ps]) => [tag, ps.map((p) => $toStr(p))]);
  const cmpVariants = rawVariants.map(([tag, ps]) => [tag, ps.map((p) => $parseRuntimeTypeExpr(p, generics))]);
  const cmpKey = [null, shortName, generics, whereBounds, cmpVariants, []];
  return Object.freeze({ __kind: "enum-def", name: shortName, shortName, hasOwner: false, variants, cmpKey });
}

function $enumDefHasVariant(enumDef, tagVal) {
  if (!enumDef || enumDef.__kind !== "enum-def") throw new TypeError(`&enum-def:has-variant? expected an EnumDef, got ${$toStr(enumDef)}`);
  if (typeof tagVal !== "symbol") throw new TypeError(`&enum-def:has-variant? expected a tag, got ${$toStr(tagVal)}`);
  const t = (Symbol.keyFor(tagVal) ?? "").replace(/^:/, "");
  return enumDef.variants.some((v) => v[0] === t);
}

function $enumDefVariantArity(enumDef, tagVal) {
  if (!enumDef || enumDef.__kind !== "enum-def") throw new TypeError(`&enum-def:variant-arity expected an EnumDef, got ${$toStr(enumDef)}`);
  if (typeof tagVal !== "symbol") throw new TypeError(`&enum-def:variant-arity expected a tag, got ${$toStr(tagVal)}`);
  const t = (Symbol.keyFor(tagVal) ?? "").replace(/^:/, "");
  const found = enumDef.variants.find((v) => v[0] === t);
  if (!found) throw new Error(`&enum-def:variant-arity: enum \`${enumDef.shortName ?? enumDef.name}\` does not have variant \`${t}\``);
  return found[1].length;
}

function $typeOf(v) {
  if (v === null) return Symbol.for(":nil");
  if (v === undefined) return Symbol.for(":unit");
  if (typeof v === "boolean") return Symbol.for(":bool");
  if (typeof v === "number") return Symbol.for(":number");
  if (typeof v === "string") return Symbol.for(":string");
  if (typeof v === "symbol") return Symbol.for(":tag");
  if (typeof v === "function") return Symbol.for(":fn");
  if (Array.isArray(v)) return v.__bufList ? Symbol.for(":buf-list") : Symbol.for(":list");
  if (v instanceof Map) return Symbol.for(":map");
  if (v instanceof Set) return Symbol.for(":set");
  if (v instanceof Uint8Array) return Symbol.for(":buffer");
  if ($isRef(v)) return Symbol.for(":ref");
  if ($isStruct(v)) return Symbol.for(":struct");
  if ($isEnum(v)) return Symbol.for(":enum");
  if ($isCirruQuote(v)) return Symbol.for(":cirru-quote");
  if (v && v.__kind === "symbol") return Symbol.for(":symbol");
  if (v && v.__kind === "any") return Symbol.for(":any-box");
  if (v && v.__kind === "dyn") return Symbol.for(":dyn-trait");
  if (v && v.__kind === "struct-def") return Symbol.for(":struct-def");
  if (v && v.__kind === "enum-def") return Symbol.for(":enum-def");
  if (v && v.__kind === "union-def") return Symbol.for(":union-def");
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
  if (v !== null && typeof v === "object" && v.__kind === "symbol") return $fnv1a32("sym:" + v.value);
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
    const tv = v.tagVal !== undefined ? v.tagVal : Symbol.for(":" + v.tag);
    let h = $mixHash(0x30000005, $hash(tv));
    for (const f of v.fields) h = $mixHash(h, $hash(f));
    return h;
  }
  if (v !== null && typeof v === "object" && v.__kind === "any") {
    return $mixHash($fnv1a32(`any:${v.typeKey}#${v.typeHash}`), $hash(v.value));
  }
  if (v !== null && typeof v === "object" && v.__kind === "dyn") {
    const hFn = $implMethod(v.vtable, "hash");
    if (typeof hFn === "function") return hFn(v.value) >>> 0;
    return $mixHash($fnv1a32("dyn:" + v.trait), $hash(v.value));
  }
  if ($isCirruQuote(v)) {
    return $mixHash(0x30000006, $hash(v.node));
  }
  if (v !== null && typeof v === "object" && v.__kind === "struct-def") {
    return $mixHash(0x40000001, $hash(v.cmpKey ?? v.name));
  }
  if (v !== null && typeof v === "object" && v.__kind === "enum-def") {
    return $mixHash(0x40000002, $hash(v.cmpKey ?? v.name));
  }
  if (v !== null && typeof v === "object" && v.__kind === "union-def") {
    return $mixHash(0x40000005, $hash(v.cmpKey ?? v.name));
  }
  if (v !== null && typeof v === "object" && v.__kind === "trait-def") {
    return $mixHash(0x40000003, $hash($traitCmpKeyFromObj(v)));
  }
  if (v !== null && typeof v === "object" && v.__kind === "impl-def") {
    return $mixHash(0x40000004, $hash(v.cmpKey));
  }
  if (typeof v === "function") {
    return $fnv1a32("fn:" + String($fnId(v)));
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
  if (typeof tok !== "string" || !tok.startsWith("\"")) return tok;
  if (tok.length < 2 || !tok.endsWith("\"")) throw new Error(`Unclosed string literal: ${tok}`);
  let out = "";
  for (let i = 1; i < tok.length - 1; i++) {
    const c = tok[i];
    if (c !== "\\") {
      out += c;
      continue;
    }
    i++;
    if (i >= tok.length - 1) throw new Error("Incomplete escape sequence");
    const esc = tok[i];
    if (esc === "\"") out += "\"";
    else if (esc === "'") out += "'";
    else if (esc === "t") out += "\t";
    else if (esc === "n") out += "\n";
    else if (esc === "r") out += "\r";
    else if (esc === "\\") out += "\\";
    else if (esc === "u") throw new Error("Unicode escape sequences (\\u) are not supported");
    else throw new Error(`Invalid escape sequence: \\${esc}`);
  }
  return out;
}

function $parseEdnScalar(rawTok) {
  const tok = $unquoteCirruLeaf(rawTok);
  if (tok === "nil") return null;
  if (tok === "true") return true;
  if (tok === "false") return false;
  if (tok.startsWith(":")) return Symbol.for(tok);
  if (tok.startsWith("|") || tok.startsWith("\"")) return tok.slice(1);
  if (tok.startsWith("'")) return $sym(tok.slice(1));
  if (/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(tok)) return Number(tok);
  throw new Error(`Invalid Cirru EDN token: ${rawTok}`);
}

function $tokenizeEdnLine(line) {
  const tokens = [];
  let i = 0;
  while (i < line.length) {
    const ch = line[i];
    if (ch === "\t") throw new Error("Tab is not allowed in Cirru EDN");
    if (ch === " " || ch === ",") {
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
    while (j < line.length && line[j] !== " " && line[j] !== "(" && line[j] !== ")") {
      if (line[j] === "\t") throw new Error("Tab is not allowed in Cirru EDN");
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
    if (rest.trim().length === 0) {
      if (line.includes("\t")) throw new Error("Tab is not allowed in Cirru EDN");
      continue;
    }
    if (rest.trimStart().startsWith(";")) continue;
    const leadingComma = rest.startsWith(",");
    lines.push({ indent, leadingComma, tokens: $tokenizeEdnLine(rest) });
  }
  if (lines.length === 0) throw new Error("Empty Cirru EDN input");

  function parseInlineTokens(tokens, posRef) {
    const items = [];
    while (posRef.idx < tokens.length) {
      const tok = tokens[posRef.idx++];
      if (tok === ")") break;
      if (tok === "$") {
        const sub = parseInlineTokens(tokens, posRef);
        Object.defineProperty(sub, "__fromDollar", { value: true, enumerable: false });
        items.push(sub);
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

  function attachBlockChild(target, child) {
    const last = target[target.length - 1];
    if (Array.isArray(last) && last.__fromDollar) {
      attachBlockChild(last, child);
    } else {
      target.push(child);
    }
  }

  function parseBlock(lineIdxRef, minIndent) {
    const line = lines[lineIdxRef.idx++];
    const posRef = { idx: 0 };
    const headItems = parseInlineTokens(line.tokens, posRef);
    while (lineIdxRef.idx < lines.length && lines[lineIdxRef.idx].indent > line.indent) {
      attachBlockChild(headItems, parseBlock(lineIdxRef, lines[lineIdxRef.idx].indent));
    }
    if (line.leadingComma && headItems.length === 1) {
      return headItems[0];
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

function $evalEdnNode(node, strictRecords = false) {
  if (!Array.isArray(node)) return $parseEdnScalar(node);
  if (node.length === 0) return [];
  const evalChild = (child) => $evalEdnNode(child, strictRecords);
  const head = $unquoteCirruLeaf(node[0]);
  if (head === "[]") return node.slice(1).map(evalChild);
  if (head === '#{}') return $setInclude(new Set(), ...node.slice(1).map(evalChild));
  if (head === "{}") {
    const out = new Map();
    for (const entry of node.slice(1)) {
      if (!Array.isArray(entry) || entry.length < 2) throw new Error("Invalid map entry in Cirru EDN");
      const k = evalChild(entry[0]);
      const v = evalChild(entry[1]);
      const hit = $mapFindKey(out, k);
      out.set(hit.found ? hit.key : k, v);
    }
    return out;
  }
  if (head === "::") {
    const rawTag = evalChild(node[1]);
    const tagName = typeof rawTag === "symbol"
      ? (Symbol.keyFor(rawTag) ?? "").replace(/^:/, "")
      : (rawTag && rawTag.__kind === "symbol" ? rawTag.value : String(rawTag));
    const fields = node.slice(2).map(evalChild);
    return $anonEnum(Symbol.for(":" + tagName), ...fields);
  }
  if (head === "%::") {
    const rawEnum = evalChild(node[1]);
    const enumName = typeof rawEnum === "symbol"
      ? (Symbol.keyFor(rawEnum) ?? "").replace(/^:/, "")
      : (rawEnum && rawEnum.__kind === "symbol" ? rawEnum.value : String(rawEnum));
    const tagSym = evalChild(node[2]);
    const tag = typeof tagSym === "symbol"
      ? (Symbol.keyFor(tagSym) ?? "").replace(/^:/, "")
      : (tagSym && tagSym.__kind === "symbol" ? tagSym.value : String(tagSym));
    const fields = node.slice(3).map(evalChild);
    return Object.freeze({ __enum: enumName, tag, fields });
  }
  if (head === "%{}") {
    const rawStruct = evalChild(node[1]);
    const structName = typeof rawStruct === "symbol"
      ? (Symbol.keyFor(rawStruct) ?? "").replace(/^:/, "")
      : (rawStruct && rawStruct.__kind === "symbol" ? rawStruct.value : String(rawStruct));
    const obj = { __struct: structName };
    for (const entry of node.slice(2)) {
      if (!Array.isArray(entry) || entry.length < 2) throw new Error("Invalid record entry in Cirru EDN");
      const k = evalChild(entry[0]);
      const field = typeof k === "symbol" ? (Symbol.keyFor(k) ?? "").replace(/^:/, "") : String(k);
      if (field === "__struct") throw new Error("Reserved field `__struct` in Cirru EDN record");
      if (strictRecords && Object.hasOwn(obj, field)) {
        throw new Error(`struct :${structName} has duplicate field :${field}`);
      }
      Object.defineProperty(obj, field, {
        value: evalChild(entry[1]),
        enumerable: true,
        configurable: true,
        writable: true,
      });
    }
    return Object.freeze(obj);
  }
  if (head === "quote") {
    const unq = (n) => (Array.isArray(n) ? n.map(unq) : $unquoteCirruLeaf(n));
    return $cirruQuote(unq(node[1]));
  }
  if (head === "do" && node.length === 2) return evalChild(node[1]);
  return node.map(evalChild);
}

function $typeLabel(v) {
  if (v === null) return "nil";
  if (v === undefined) return "&unit";
  if (typeof v === "boolean") return "bool";
  if (typeof v === "number") return "number";
  if (typeof v === "string") return "string";
  if (typeof v === "symbol") return "tag";
  if (v && v.__kind === "symbol") return "symbol";
  if ($isCirruQuote(v)) return "cirru-quote";
  if (Array.isArray(v)) return v.__bufList ? "buf-list" : "list";
  if (v instanceof Map) return "map";
  if (v instanceof Set) return "set";
  if (v instanceof Uint8Array) return "buffer";
  if ($isRef(v)) return "ref";
  if ($isStruct(v)) return "struct";
  if ($isEnum(v)) return "enum";
  return typeof v;
}

function $isClosedWireEnum(val) {
  return $isEnum(val) && (val.__enum === "calcit.core/JsonValue" || val.__enum === "calcit.core/EdnValue");
}

const $MAX_DECODE_DEPTH = 1024;

class $DecodeDepthError extends Error {
  constructor(path) {
    super(`${path}: decode nesting exceeds ${$MAX_DECODE_DEPTH}`);
  }
}

function $unwrapClosedWireMap(entries, normalizeMapKeys, path) {
  if (!normalizeMapKeys) return new Map(entries);
  const out = new Map();
  for (const [key, value] of entries) {
    const normalized = $unwrapClosedWireShallow(key, false, path);
    if ($mapFindKey(out, normalized).found) throw new Error(`${path}: duplicate decoded map key`);
    out.set(normalized, value);
  }
  return out;
}

function $unwrapClosedWireShallow(val, normalizeMapKeys = false, path = "$") {
  if (!$isClosedWireEnum(val)) return val;
  const fields = Array.isArray(val.fields) ? val.fields : null;
  if (typeof val.tag !== "string" || fields === null) {
    throw new Error(`${path}: wire value variant must be a tag`);
  }
  if (val.__enum === "calcit.core/JsonValue") {
    if (val.tag === "null" && fields.length === 0) return null;
    if (val.tag === "bool" && fields.length === 1 && typeof fields[0] === "boolean") return fields[0];
    if (val.tag === "number" && fields.length === 1 && typeof fields[0] === "number") return fields[0];
    if (val.tag === "string" && fields.length === 1 && typeof fields[0] === "string") return fields[0];
    if (val.tag === "array" && fields.length === 1 && Array.isArray(fields[0])) return fields[0];
    if (val.tag === "object" && fields.length === 1 && fields[0] instanceof Map) {
      return $unwrapClosedWireMap(fields[0], normalizeMapKeys, path);
    }
    throw new Error(`${path}: invalid ${val.__enum} :${val.tag} payload`);
  }
  if (val.tag === "nil" && fields.length === 0) return null;
  if (val.tag === "bool" && fields.length === 1 && typeof fields[0] === "boolean") return fields[0];
  if (val.tag === "number" && fields.length === 1 && typeof fields[0] === "number") return fields[0];
  if (val.tag === "string" && fields.length === 1 && typeof fields[0] === "string") return fields[0];
  if (val.tag === "tag" && fields.length === 1 && typeof fields[0] === "string") return Symbol.for(":" + fields[0]);
  if (val.tag === "symbol" && fields.length === 1 && typeof fields[0] === "string") return $sym(fields[0]);
  if (val.tag === "list" && fields.length === 1 && Array.isArray(fields[0])) return fields[0];
  if (val.tag === "set" && fields.length === 1 && fields[0] instanceof Set) return new Set(fields[0]);
  if (val.tag === "map" && fields.length === 1 && fields[0] instanceof Map) {
    return $unwrapClosedWireMap(fields[0], normalizeMapKeys, path);
  }
  throw new Error(`${path}: invalid ${val.__enum} :${val.tag} payload`);
}

function $unwrapClosedWireEnum(val, path = "$", depth = 0) {
  if (depth > $MAX_DECODE_DEPTH) throw new $DecodeDepthError(path);
  if (!$isClosedWireEnum(val)) return val;
  const shallow = $unwrapClosedWireShallow(val, false, path);
  if (Array.isArray(shallow)) {
    return shallow.map((item) => $unwrapClosedWireEnum(item, path, depth + 1));
  }
  if (shallow instanceof Set) {
    const out = new Set();
    for (const item of shallow) {
      const decoded = $unwrapClosedWireEnum(item, path, depth + 1);
      if ($setHas(out, decoded)) throw new Error(`${path}: duplicate decoded set value`);
      out.add(decoded);
    }
    return out;
  }
  if (shallow instanceof Map) {
    const out = new Map();
    for (const [k, v] of shallow) {
      const uk = $unwrapClosedWireEnum(k, path, depth + 1);
      if ($mapFindKey(out, uk).found) throw new Error(`${path}: duplicate decoded map key`);
      out.set(uk, $unwrapClosedWireEnum(v, path, depth + 1));
    }
    return out;
  }
  return shallow;
}

function $nodeAcceptsRuntimeKind(node, val) {
  if (!node) return false;
  switch (node.k) {
    case "number":
    case "numeric": return typeof val === "number";
    case "bool": return typeof val === "boolean";
    case "string": return typeof val === "string";
    case "symbol": return val !== null && typeof val === "object" && val.__kind === "symbol";
    case "tag": return typeof val === "symbol";
    case "nil": return val === null;
    case "unit": return val === undefined;
    case "buffer": return $isUint8ArrayView(val);
    case "quote": return $isCirruQuote(val);
    case "ffi_resource": return val !== null && typeof val === "object" && val.__ffiResource === true;
    case "list":
    case "tuple": return Array.isArray(val);
    case "set": return val instanceof Set;
    case "map": return val instanceof Map;
    case "ref": return $isRef(val);
    case "struct": {
      if (!$isStruct(val)) return false;
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      return val.__struct === node.id || val.__struct === shortExpected;
    }
    case "enum": {
      if (!$isEnum(val)) return false;
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      return val.__enum === node.id || val.__enum === shortExpected;
    }
    case "map_option":
      return $isEnum(val) && val.__enum === "calcit.core/Option";
    default:
      return false;
  }
}

function $unionCandidates(members, nodes, val, mapToStruct) {
  const exact = [];
  const fallback = [];
  for (const mIdx of members) {
    const mNode = nodes[mIdx];
    if (!mNode) continue;
    if ($nodeAcceptsRuntimeKind(mNode, val)) {
      exact.push(mIdx);
    } else if (mapToStruct && val instanceof Map && mNode.k === "struct") {
      fallback.push(mIdx);
    }
  }
  return exact.concat(fallback);
}

function $decodeWithNode(rawVal, nodeIdx, nodes, path, fromWire = true, depth = 0) {
  if (depth > $MAX_DECODE_DEPTH) throw new $DecodeDepthError(path);
  const node = nodes[nodeIdx];
  const shortEnumExpected = node?.k === "enum"
    ? (node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id))
    : null;
  const preserveExactWireEnum = node?.k === "enum" && $isEnum(rawVal) && (rawVal.__enum === node.id || rawVal.__enum === shortEnumExpected);
  const unwrappedClosedWire = !fromWire && $isClosedWireEnum(rawVal) && node?.k !== "union" && node?.k !== "map_option" && !preserveExactWireEnum;
  const val = unwrappedClosedWire
    ? (node?.k === "dynamic" ? $unwrapClosedWireEnum(rawVal, path, depth) : $unwrapClosedWireShallow(rawVal, node?.k === "struct", path))
    : rawVal;
  switch (node.k) {
    case "dynamic":
      return val;
    case "unit":
      if (val === undefined || (fromWire && val === null)) return undefined;
      throw new Error(`${path}: expected &unit, got ${$typeLabel(val)}`);
    case "nil":
      if (val === null) return null;
      throw new Error(`${path}: expected nil, got ${$typeLabel(val)}`);
    case "bool":
      if (typeof val === "boolean") return val;
      throw new Error(`${path}: expected bool, got ${$typeLabel(val)}`);
    case "number":
      if (typeof val === "number" && (!fromWire || !Number.isNaN(val))) return val;
      throw new Error(`${path}: expected number, got ${$typeLabel(val)}`);
    case "numeric":
      if (typeof val === "number" && $numberFits(val, node.kind)) return val;
      throw new Error(`${path}: expected ${node.kind}, got ${$typeLabel(val)}`);
    case "string":
      if (typeof val === "string") return val;
      throw new Error(`${path}: expected string, got ${$typeLabel(val)}`);
    case "symbol":
      if (val && val.__kind === "symbol") return val;
      throw new Error(`${path}: expected symbol, got ${$typeLabel(val)}`);
    case "tag":
      if (typeof val === "symbol") return val;
      throw new Error(`${path}: expected tag, got ${$typeLabel(val)}`);
    case "buffer":
      if ($isUint8ArrayView(val)) {
        const out = new Uint8Array(val.byteLength);
        out.set(val);
        return out;
      }
      throw new Error(`${path}: expected Buffer, got ${$toStr(val)}`);
    case "quote":
      if ($isCirruQuote(val)) return val;
      throw new Error(`${path}: expected cirru-quote, got ${$typeLabel(val)}`);
    case "ffi_resource":
      if (val !== null && typeof val === "object" && val.__ffiResource === true) return val;
      throw new Error(`encode-map-as: expected FfiResource, got ${$toStr(val)}`);
    case "ref":
      if ($isRef(val)) return new $Ref($decodeWithNode(val.value, node.inner, nodes, `${path}.value`, fromWire, depth + 1));
      if (!fromWire) throw new Error(`${path}: expected ref, got ${$typeLabel(val)}`);
      return new $Ref($decodeWithNode(val, node.inner, nodes, path, fromWire, depth + 1));
    case "map_option": {
      if (val === undefined) return $none;
      const wireNil = !fromWire && $isClosedWireEnum(val) && $unwrapClosedWireShallow(val, false, path) === null;
      if (val === null || wireNil) {
        try {
          return $some($decodeWithNode(val, node.inner, nodes, path, fromWire, depth + 1));
        } catch (error) {
          if (error instanceof $DecodeDepthError) throw error;
          return $none;
        }
      }
      if ($isEnum(val) && val.__enum === "calcit.core/Option") {
        if (val.tag === "none" && Array.isArray(val.fields) && val.fields.length === 0) return val;
        if (val.tag === "some" && Array.isArray(val.fields) && val.fields.length === 1) {
          const inner = $decodeWithNode(val.fields[0], node.inner, nodes, path, fromWire, depth + 1);
          return Object.is(inner, val.fields[0]) ? val : $some(inner);
        }
        throw new Error(`${path}: invalid Option value`);
      }
      return $some($decodeWithNode(val, node.inner, nodes, path, fromWire, depth + 1));
    }
    case "list": {
      if (!Array.isArray(val)) throw new Error(`${path}: expected list, got ${$typeLabel(val)}`);
      let changed = false;
      const out = val.map((el, i) => {
        const d = $decodeWithNode(el, node.inner, nodes, `${path}[${i}]`, fromWire, depth + 1);
        if (!Object.is(d, el)) changed = true;
        return d;
      });
      return changed ? out : val;
    }
    case "set": {
      const items = val instanceof Set ? Array.from(val) : (fromWire && Array.isArray(val) ? val : null);
      if (!items) throw new Error(`${path}: expected set, got ${$typeLabel(val)}`);
      let changed = !(val instanceof Set);
      const out = new Set();
      for (let i = 0; i < items.length; i++) {
        const d = $decodeWithNode(items[i], node.inner, nodes, `${path}.item`, fromWire, depth + 1);
        if (!Object.is(d, items[i])) changed = true;
        if ($setHas(out, d)) {
          if (!fromWire) throw new Error(`${path}: duplicate decoded set value`);
        } else {
          out.add(d);
        }
      }
      return (!changed && val instanceof Set && out.size === val.size) ? val : out;
    }
    case "tuple": {
      if (!Array.isArray(val) || val.length !== node.slots.length) {
        throw new Error(`${path}: expected tuple of length ${node.slots.length}`);
      }
      let changed = false;
      const out = node.slots.map((elemIdx, i) => {
        const d = $decodeWithNode(val[i], elemIdx, nodes, `${path}[${i}]`, fromWire, depth + 1);
        if (!Object.is(d, val[i])) changed = true;
        return d;
      });
      return changed ? out : val;
    }
    case "map": {
      if (!(val instanceof Map)) throw new Error(`${path}: expected map, got ${$typeLabel(val)}`);
      const out = new Map();
      let changed = false;
      for (const [k, v] of val) {
        const dk = $decodeWithNode(k, node.key, nodes, `${path}.key`, fromWire, depth + 1);
        const dv = $decodeWithNode(v, node.value, nodes, `${path}.value`, fromWire, depth + 1);
        if (!Object.is(dk, k) || !Object.is(dv, v)) changed = true;
        const hit = $mapFindKey(out, dk);
        if (hit.found && !fromWire) throw new Error(`${path}: duplicate decoded map key`);
        out.set(hit.found ? hit.key : dk, dv);
      }
      return (!changed && out.size === val.size) ? val : out;
    }
    case "struct": {
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      if (fromWire && !$isStruct(val)) {
        throw new Error(`${path}: expected struct :${shortExpected}, got ${$typeLabel(val)}`);
      }
      if ($isStruct(val)) {
        if (val.__struct !== shortExpected && (fromWire || val.__struct !== node.id)) {
          throw new Error(`${path}: expected struct ${node.id}, got ${val.__struct}`);
        }
        if (fromWire) {
          const expected = new Set(node.fields.map(([name]) => name));
          const actual = new Set(Object.keys(val).filter((name) => name !== "__struct"));
          const missing = [...expected].filter((name) => !actual.has(name)).sort();
          const unknown = [...actual].filter((name) => !expected.has(name)).sort();
          if (missing.length !== 0 || unknown.length !== 0) {
            throw new Error(`${path}: struct :${shortExpected} fields mismatch; missing [${missing.join(", ")}], unknown [${unknown.join(", ")}]`);
          }
        }
        const out = { __struct: node.id };
        let changed = val.__struct !== node.id;
        for (const [fName, fTy] of node.fields) {
          if (!Object.prototype.hasOwnProperty.call(val, fName)) {
            if (nodes[fTy]?.k === "map_option") {
              Object.defineProperty(out, fName, { value: $none, enumerable: true, configurable: true, writable: true });
              changed = true;
              continue;
            }
            throw new Error(`${path}: missing required field :${fName} for ${node.id}`);
          }
          const d = $decodeWithNode(val[fName], fTy, nodes, `${path}.${fName}`, fromWire, depth + 1);
          if (!Object.is(d, val[fName])) changed = true;
          Object.defineProperty(out, fName, { value: d, enumerable: true, configurable: true, writable: true });
        }
        return !changed ? val : Object.freeze(out);
      }
      const isMap = val instanceof Map;
      const isPlain = val !== null && typeof val === "object" && !Array.isArray(val) && !isMap && !$isStruct(val) && !$isEnum(val);
      if (!isMap && !isPlain) throw new Error(`${path}: expected map or struct for ${node.id}, got ${$typeLabel(val)}`);
      if (!unwrappedClosedWire) {
        const expectedFields = new Set(node.fields.map(([fName]) => fName));
        if (isMap) {
          const seenFields = new Set();
          for (const k of val.keys()) {
            let keyName = null;
            if (typeof k === "symbol" && (Symbol.keyFor(k) ?? "").startsWith(":")) {
              keyName = (Symbol.keyFor(k) ?? "").slice(1);
            } else if (typeof k === "string") {
              keyName = k;
            }
            if (keyName === null || !expectedFields.has(keyName)) {
              throw new Error(`${path}: unexpected field ${$toStr(k)} for ${node.id}`);
            }
            if (seenFields.has(keyName)) {
              throw new Error(`${path}: duplicate field :${keyName} for ${node.id}`);
            }
            seenFields.add(keyName);
          }
        } else {
          for (const k of Object.keys(val)) {
            if (!expectedFields.has(k)) {
              throw new Error(`${path}: unexpected field :${k} for ${node.id}`);
            }
          }
        }
      }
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
            Object.defineProperty(out, fName, { value: $none, enumerable: true, configurable: true, writable: true });
            continue;
          }
          throw new Error(`${path}: missing required field :${fName} for ${node.id}`);
        }
        Object.defineProperty(out, fName, {
          value: $decodeWithNode(rawFieldVal, fTy, nodes, `${path}.${fName}`, fromWire, depth + 1),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
      return Object.freeze(out);
    }
    case "enum": {
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      if (!fromWire) {
        if (!$isEnum(val) || val.__enum === "AnonymousEnum") {
          throw new Error(`${path}: expected enum ${node.id}, got ${$typeLabel(val)}`);
        }
        if (val.__enum !== node.id && val.__enum !== shortExpected) {
          throw new Error(`${path}: expected enum ${node.id}, got ${val.__enum}`);
        }
      }
      let vTag = null;
      let rawPayloads = [];
      if ($isEnum(val)) {
        if (val.__enum !== "AnonymousEnum" && val.__enum !== node.id && val.__enum !== shortExpected) {
          throw new Error(`${path}: expected enum ${node.id}, got ${val.__enum}`);
        }
        vTag = String(val.tag).replace(/^:/, "");
        rawPayloads = val.fields;
      } else if (typeof val === "symbol") {
        vTag = (Symbol.keyFor(val) ?? "").replace(/^:/, "");
      } else if (typeof val === "string") {
        vTag = val.replace(/^:/, "");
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
      const decodedPayloads = specPayloads.map((pIdx, i) => $decodeWithNode(rawPayloads[i], pIdx, nodes, `${path}:${vTag}[${i}]`, fromWire, depth + 1));
      if ($isEnum(val) && val.__enum === node.id && val.tag === spec[0]
          && decodedPayloads.every((d, i) => Object.is(d, rawPayloads[i]))) {
        return val;
      }
      return Object.freeze({ __enum: node.id, tag: spec[0], fields: decodedPayloads });
    }
    case "union": {
      let candidates;
      if (fromWire) {
        candidates = $unionCandidates(node.members, nodes, val, false);
      } else {
        const wireArms = $isClosedWireEnum(val)
          ? node.members.filter((mIdx) => nodes[mIdx]?.k === "enum" && $nodeAcceptsRuntimeKind(nodes[mIdx], val))
          : [];
        if (wireArms.length > 0) {
          candidates = wireArms;
        } else {
          const probe = $isClosedWireEnum(val) ? $unwrapClosedWireShallow(val, false, path) : val;
          if (probe === null && node.members.some((mIdx) => nodes[mIdx]?.k === "map_option")) {
            const baseSet = new Set($unionCandidates(node.members, nodes, probe, true));
            candidates = node.members.filter((mIdx) => baseSet.has(mIdx) || nodes[mIdx]?.k === "map_option");
          } else {
            candidates = $unionCandidates(node.members, nodes, probe, true);
          }
        }
      }
      let firstErr = null;
      for (const memberIdx of candidates) {
        try {
          return $decodeWithNode(val, memberIdx, nodes, path, fromWire, depth + 1);
        } catch (err) {
          if (!firstErr) firstErr = err;
        }
      }
      if (firstErr) throw firstErr;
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
      if (val !== undefined) throw new Error(`encode-map-as failed at $: expected &unit, got ${$typeLabel(val)}`);
      return undefined;
    case "nil":
      if (val !== null) throw new Error(`encode-map-as failed at $: expected nil, got ${$typeLabel(val)}`);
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
      return val;
    case "ffi_resource":
      if (val !== null && typeof val === "object" && val.__ffiResource === true) return val;
      throw new Error(`encode-map-as: expected FfiResource, got ${$toStr(val)}`);
    case "ref":
      if (!$isRef(val)) throw new Error(`encode-map-as failed at $: expected ref, got ${$typeLabel(val)}`);
      return new $Ref($encodeWithNode(val.value, node.inner, nodes));
    case "map_option": {
      if (val === null || val === undefined) return $none;
      if ($isEnum(val) && val.__enum === "calcit.core/Option") {
        if (val.tag === "none") return val;
        const encoded = $encodeWithNode(val.fields[0], node.inner, nodes);
        return ($isEnum(encoded) && encoded.__enum === "calcit.core/Option") ? $some(encoded) : encoded;
      }
      return $encodeWithNode(val, node.inner, nodes);
    }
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
        const fVal = val[fName];
        if (nodes[fTy]?.k === "map_option" && ($isEnum(fVal) && fVal.__enum === "calcit.core/Option" && fVal.tag === "none")) {
          continue;
        }
        out.set(Symbol.for(":" + fName), $encodeWithNode(fVal, fTy, nodes));
      }
      return out;
    }
    case "enum": {
      const spec = node.variants.find((vr) => vr[0] === val.tag);
      const encodedPayloads = spec ? spec[1].map((pIdx, i) => $encodeWithNode(val.fields[i], pIdx, nodes)) : val.fields;
      if (val.__enum === "AnonymousEnum") {
        const tv = val.tagVal !== undefined ? val.tagVal : Symbol.for(":" + val.tag);
        return $anonEnum(tv, ...encodedPayloads);
      }
      return Object.freeze({ __enum: val.__enum, tag: val.tag, fields: encodedPayloads });
    }
    case "union": {
      const selectCandidates = $unionCandidates(node.members, nodes, val, false);
      let memberIdx = -1;
      for (const cand of selectCandidates) {
        try {
          $decodeWithNode(val, cand, nodes, "$", false);
          memberIdx = cand;
          break;
        } catch (_) {}
      }
      if (memberIdx < 0) {
        throw new Error(`encode-map-as failed at $: value did not match any union arm of ${node.name}`);
      }
      const mNode = nodes[memberIdx];
      const encoded = (mNode?.k === "map_option" && $isEnum(val) && val.__enum === "calcit.core/Option")
        ? (val.tag === "none" ? val : $some($encodeWithNode(val.fields[0], mNode.inner, nodes)))
        : $encodeWithNode(val, memberIdx, nodes);
      for (const cand of $unionCandidates(node.members, nodes, encoded, true)) {
        if (cand === memberIdx) {
          $decodeWithNode(encoded, cand, nodes, "$", false);
          return encoded;
        }
        try {
          $decodeWithNode(encoded, cand, nodes, "$", false);
          break;
        } catch (_) {}
      }
      throw new Error("encode-map-as failed at $: the encoded value would decode as another union member; the union has members that share one shape");
    }
    default:
      return val;
  }
}

function $tryParseCirruEdnAs(raw, shapeJson) {
  try {
    if (typeof raw !== "string") return $err(`expected String input, got ${$toStr(raw)}`);
    const tree = $parseCirruTree(raw);
    const ednVal = $evalEdnNode(tree, true);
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
    return $ok($decodeWithNode(val, g.root, g.nodes, "$", false));
  } catch (err) {
    return $err(`decode-map-as failed at ${err instanceof Error ? err.message : String(err)}`);
  }
}

function $decodeMapAs(val, shapeJson) {
  const res = $tryDecodeMapAs(val, shapeJson);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(res.fields[0]);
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
  if (typeof v === "number") return 0;
  throw new Error(`empty unsupported on value: ${$toStr(v)}`);
}

function $numMax(a, b) {
  return Math.max(a, b);
}

function $numMin(a, b) {
  return Math.min(a, b);
}

function $maxFn(a, ...rest) {
  return rest.length === 0 ? $collMax(a) : Math.max(a, ...rest);
}

function $minFn(a, ...rest) {
  return rest.length === 0 ? $collMin(a) : Math.min(a, ...rest);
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

const $inNodeJs = typeof globalThis.process === "object"
  && globalThis.process !== null
  && typeof globalThis.process.versions?.node === "string";

function $tryCatch(thunk, getHandler) {
  try {
    return thunk();
  } catch (err) {
    const handler = getHandler();
    return handler(typeof err?.message === "string" ? err.message : String(err));
  }
}

function $jsValueAsBuffer(v) {
  try {
    if (!$isUint8ArrayView(v)) return $none;
    if (v instanceof Uint8Array) return $some(v);
    const out = new Uint8Array(v.byteLength);
    out.set(v);
    return $some(out);
  } catch {
    return $none;
  }
}

function $jsErrorMessage(err) {
  try {
    if (err !== null && (typeof err === "object" || typeof err === "function")) {
      const msg = err.message;
      if (typeof msg === "string") return msg;
    }
    return String(err);
  } catch {
    return "JavaScript host error";
  }
}

function $tryJs(thunk) {
  try {
    return $ok(thunk());
  } catch (err) {
    return $err($jsErrorMessage(err));
  }
}

function $assert(cond, msg) {
  if (!cond) throw new Error(msg);
  return undefined;
}

function $dbg(v) {
  console.log($display(v));
  return v;
}

function $dbgLabeled(label, v) {
  console.log(`${$printable(label)}: ${$display(v)}`);
  return v;
}

function $getArgs() {
  return $inNodeJs && Array.isArray(globalThis.process.argv) ? globalThis.process.argv.slice() : [];
}

function $getEnv(name) {
  let v = undefined;
  if ($inNodeJs && globalThis.process.env) {
    v = globalThis.process.env[name];
  } else if (typeof URLSearchParams !== "undefined" && typeof location !== "undefined") {
    v = new URLSearchParams(location.search).get(name);
  }
  return v == null ? $none : $some(String(v));
}

function $quit(code) {
  if (!Number.isInteger(code) || code < 0 || code > 255) {
    throw new TypeError(`quit! expected an integer exit code in 0..255, got: ${code}`);
  }
  if ($inNodeJs) {
    globalThis.process.exit(code);
  }
  throw new Error(`quit!(${code})`);
}

function $monotonicTimeMs() {
  if ($inNodeJs && typeof globalThis.process.uptime === "function") {
    return globalThis.process.uptime() * 1000;
  }
  return performance.now();
}

function $unixTimeMs() {
  const ms = Date.now();
  if (ms < 0) {
    throw new Error("unix-time-ms failed: system clock is before the Unix epoch");
  }
  return ms;
}

function $waitMs(milliseconds, hostError) {
  if (!Number.isInteger(milliseconds) || milliseconds < 0 || milliseconds > 4294967295) {
    return $err(`wait-ms expected an integer millisecond duration in 0..4294967295, got: ${milliseconds}`);
  }
  if (milliseconds === 0) return $ok(undefined);
  try {
    const injection = globalThis.__calcit_injections__?.wait_ms;
    if (typeof injection === "function") {
      const outcome = injection(milliseconds);
      if (outcome != null && (typeof outcome === "object" || typeof outcome === "function") && typeof outcome.then === "function") {
        void Promise.resolve(outcome).catch(() => {});
        return $err(`${hostError}: wait_ms injection must complete synchronously`);
      }
      return $ok(undefined);
    }
    if (typeof SharedArrayBuffer === "undefined" || typeof Atomics?.wait !== "function") {
      return $err(`${hostError}: blocking wait is unavailable in this JavaScript host`);
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, milliseconds);
    return $ok(undefined);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $secureRandomBytes(size, hostError) {
  if (!Number.isInteger(size) || size < 0 || size > 65536) {
    return $err(`secure-random-bytes expected an integer byte count in 0..65536, got: ${size}`);
  }
  if (globalThis.crypto?.getRandomValues == null) {
    return $err(`${hostError}: Web Crypto getRandomValues is unavailable`);
  }
  try {
    const bytes = new Uint8Array(size);
    globalThis.crypto.getRandomValues(bytes);
    return $ok(bytes);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $getFileInjection(name) {
  const fn = globalThis.__calcit_injections__?.[name];
  if (typeof fn !== "function") {
    throw new Error(`${name} is unavailable: the JavaScript host did not provide a __calcit_injections__.${name} function`);
  }
  return fn;
}

function $requireSyncFileResult(value, operation) {
  if (value != null && typeof value.then === "function") {
    void Promise.resolve(value).catch(() => {});
    throw new TypeError(`${operation} injection must complete synchronously`);
  }
  return value;
}

function $readFile(path) {
  if ($inNodeJs) {
    const content = $getFileInjection("read_file")(path);
    if (typeof content !== "string") {
      throw new TypeError(`read_file injection expected a string result, got ${typeof content}`);
    }
    return content;
  }
  const content = localStorage.getItem(path);
  if (content === null) {
    throw new Error(`read-file failed at ${path}: key not found in localStorage`);
  }
  return content;
}

function $writeFile(path, content) {
  if ($inNodeJs) {
    $requireSyncFileResult($getFileInjection("write_file")(path, content), "write_file");
  } else {
    localStorage.setItem(path, content);
  }
  return undefined;
}

function $readDir(path, ...rest) {
  if (!$inNodeJs) {
    throw new Error("read_dir is unavailable in browser JavaScript hosts");
  }
  const fn = $getFileInjection("read_dir");
  const paths = rest.length === 0 ? fn(path) : fn(path, rest[0]);
  if (!Array.isArray(paths) || !paths.every((item) => typeof item === "string")) {
    throw new TypeError("read_dir injection expected an array of strings");
  }
  return [...paths].sort();
}

function $tryReadDirStrings(path, ...rest) {
  try {
    return $ok($readDir(path, ...rest));
  } catch (cause) {
    return $err(`try-read-dir failed: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsReadText(path, hostError) {
  try {
    return $ok($readFile(path));
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsWriteText(path, content, hostError) {
  try {
    $writeFile(path, content);
    return $ok(undefined);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsReadBytes(path, hostError) {
  try {
    const bytes = $requireSyncFileResult($getFileInjection("read_bytes")(path), "read_bytes");
    if (!(bytes instanceof Uint8Array)) throw new TypeError("read_bytes injection must return Uint8Array");
    return $ok(new Uint8Array(bytes));
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsWriteBytes(path, content, hostError) {
  try {
    if (!(content instanceof Uint8Array)) throw new TypeError("write_bytes expects a Calcit Buffer");
    $requireSyncFileResult($getFileInjection("write_bytes")(path, new Uint8Array(content)), "write_bytes");
    return $ok(undefined);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsReadDir(path, hostError, recursive = false) {
  if (typeof recursive !== "boolean") {
    throw new TypeError(`&fs-read-dir expected a boolean recursive flag, got ${typeof recursive}`);
  }
  try {
    const paths = $readDir(path, recursive).map((child) => Object.freeze({ __struct: "calcit.core/FsPath", value: child }));
    return $ok(paths);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $readStdinText(hostError) {
  if (!$inNodeJs) {
    return $err("read-stdin-text is unsupported in browser JavaScript hosts");
  }
  try {
    const limit = 4 * 1024 * 1024;
    const bytes = $getFileInjection("read_stdin")(limit + 1);
    if (!(bytes instanceof Uint8Array) || bytes.byteLength > limit) {
      return $err(hostError);
    }
    const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    return $ok(text);
  } catch {
    return $err(hostError);
  }
}

async function $tryCatchAsync(thunk, getHandler) {
  try {
    return await thunk();
  } catch (err) {
    const handler = await getHandler();
    return await handler(typeof err?.message === "string" ? err.message : String(err));
  }
}

async function $tryJsAsync(thunk) {
  try {
    return $ok(await thunk());
  } catch (err) {
    return $err($jsErrorMessage(err));
  }
}

async function $jsForAwait(stream, fn) {
  if (typeof fn !== "function") throw new TypeError("js-for-await expected a callback function");
  let ret = null;
  for await (const item of stream) {
    ret = await fn(item);
  }
  return ret;
}

function $jsDelete(target, key) {
  return delete target[$jsKeyName(key)];
}

function $enumDefinition(e) {
  if (!$isEnum(e) || e.__enum === "AnonymousEnum" || e.__enum === "_") return $none;
  if (e.__enumDef) return $some(e.__enumDef);
  const reg = $enumDefs.get(e.__enum);
  if (reg) return $some(reg);
  const hasOwner = e.__enum.includes("/");
  const shortName = hasOwner ? e.__enum.slice(e.__enum.lastIndexOf("/") + 1) : e.__enum;
  const cmpKey = [hasOwner ? e.__enum : null, shortName, [], [], [[e.tag, e.fields.map(() => [0])]], []];
  return $some(Object.freeze({ __kind: "enum-def", name: e.__enum, shortName, hasOwner, variants: [[e.tag, []]], cmpKey }));
}

function $numberConvert(n, kind, opName) {
  if (typeof n !== "number") return $err(`${opName} expected a Number, got ${$toStr(n)}`);
  if (kind === "f32") {
    if (!Number.isFinite(n)) return $err(`${opName}: non-finite number ${n}`);
    const f32 = Math.fround(n);
    if (!Number.isFinite(f32) || !Object.is(f32, n)) return $err(`${opName} cannot represent ${n}`);
    return $ok(f32);
  }
  if (kind === "f64") {
    return Number.isFinite(n) ? $ok(n) : $err(`${opName}: non-finite number ${n}`);
  }
  return $numberFits(n, kind) ? $ok(n) : $err(`${opName}: ${n} is out of range for ${kind}`);
}

let $genIdCounter = 0;
function $generateId(len = 21, charset = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789") {
  if (typeof len !== "number" || !Number.isFinite(len) || !Number.isInteger(len) || len < 0) {
    throw new TypeError(`generate-id! expected a non-negative integer size, got ${$toStr(len)}`);
  }
  const n = len;
  const chars = Array.from(charset);
  if (chars.length === 0) throw new Error("generate-id! charset cannot be empty");
  let out = "";
  for (let i = 0; i < n; i++) {
    $genIdCounter = ($genIdCounter + 1) >>> 0;
    const idx = Math.floor(Math.random() * chars.length);
    out += chars[idx];
  }
  return out;
}

function $toJsDataInner(x, addColon) {
  if (x === null || x === undefined || typeof x === "boolean" || typeof x === "number" || typeof x === "string" || typeof x === "function") {
    return x;
  }
  if (typeof x === "symbol") {
    const raw = (Symbol.keyFor(x) ?? String(x)).replace(/^:/, "");
    return addColon ? `:${raw}` : raw;
  }
  if (x instanceof Uint8Array) return x;
  if ($isRef(x)) throw new Error("Cannot convert ref to plain data");
  if (Array.isArray(x)) return x.map((el) => $toJsDataInner(el, addColon));
  if (x instanceof Set) {
    const out = new Set();
    for (const el of x) out.add($toJsDataInner(el, addColon));
    return out;
  }
  if (x instanceof Map) {
    const out = {};
    for (const [k, v] of x) {
      Object.defineProperty(out, String($toJsDataInner(k, addColon)), {
        value: $toJsDataInner(v, addColon),
        enumerable: true,
        configurable: true,
        writable: true,
      });
    }
    return out;
  }
  if ($isStruct(x)) {
    const out = {};
    for (const k of Object.keys(x)) {
      if (k !== "__struct") {
        Object.defineProperty(out, k, {
          value: $toJsDataInner(x[k], false),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
    }
    return out;
  }
  if ($isEnum(x)) {
    if (x.__enum === "calcit.core/Option") {
      return x.tag === "none" ? null : $toJsDataInner(x.fields[0], addColon);
    }
    return [x.tag, ...x.fields.map((f) => $toJsDataInner(f, false))];
  }
  return x;
}

function $toJsData(x, options) {
  if (typeof options === "boolean") {
    throw new Error("to-js-data no longer accepts a boolean second argument; pass an options map with :add-colon instead");
  }
  if (options !== undefined) {
    const jsOpts = $toJsDataInner(options, false);
    const addColon = Boolean(jsOpts?.[":add-colon"] || jsOpts?.["add-colon"]);
    return $toJsDataInner(x, addColon);
  }
  return $toJsDataInner(x, false);
}

function $toCalcitData(x, noKeyword = false) {
  if (x == null) return null;
  if (typeof x === "number" || typeof x === "boolean" || typeof x === "function") return x;
  if (typeof x === "symbol") return x;
  if (typeof x === "string") {
    if (!noKeyword && x.startsWith(":") && /^[\w\d_?!-]+$/.test(x.slice(1))) {
      return Symbol.for(x);
    }
    return x;
  }
  if (x instanceof Uint8Array || x instanceof Map || $isStruct(x) || $isEnum(x) || $isRef(x)) return x;
  if (Array.isArray(x)) return x.map((el) => $toCalcitData(el, noKeyword));
  if (x instanceof Set) return $setInclude(new Set(), ...Array.from(x, (el) => $toCalcitData(el, noKeyword)));
  if (typeof x === "object") {
    const out = new Map();
    for (const k of Object.keys(x)) {
      const ck = $toCalcitData(k, noKeyword);
      const cv = $toCalcitData(x[k], noKeyword);
      const hit = $mapFindKey(out, ck);
      out.set(hit.found ? hit.key : ck, cv);
    }
    return out;
  }
  return null;
}

function $toJsonPlain(x) {
  if (x === null || typeof x === "boolean" || typeof x === "string") return x;
  if (typeof x === "number") {
    if (!Number.isFinite(x)) throw new Error(`json-stringify cannot encode number: ${x}`);
    return x;
  }
  if (typeof x === "symbol") {
    return (Symbol.keyFor(x) ?? String(x)).replace(/^:/, "");
  }
  if (Array.isArray(x)) return x.map($toJsonPlain);
  if (x instanceof Set) return Array.from(x, $toJsonPlain);
  if (x instanceof Map) {
    const out = {};
    for (const [k, v] of x) {
      if (typeof k === "string") {
        Object.defineProperty(out, k, {
          value: $toJsonPlain(v),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      } else if (typeof k === "symbol") {
        const key = (Symbol.keyFor(k) ?? String(k)).replace(/^:/, "");
        Object.defineProperty(out, key, {
          value: $toJsonPlain(v),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      } else {
        throw new Error(`json-stringify expected object keys to be tags or strings, got: ${$toStr(k)}`);
      }
    }
    return out;
  }
  if ($isStruct(x)) {
    const out = {};
    for (const k of Object.keys(x)) {
      if (k !== "__struct") {
        Object.defineProperty(out, k, {
          value: $toJsonPlain(x[k]),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
    }
    return out;
  }
  if ($isEnum(x)) {
    if (x.__enum === "calcit.core/JsonValue") {
      switch (x.tag) {
        case "null": return null;
        case "bool":
        case "number":
        case "string": return x.fields[0];
        case "array": return x.fields[0].map($toJsonPlain);
        case "object": return $toJsonPlain(x.fields[0]);
      }
    }
    if (x.__enum === "calcit.core/Option") {
      return x.tag === "none" ? null : $toJsonPlain(x.fields[0]);
    }
    return x.fields.length === 0 ? x.tag : [x.tag, ...x.fields.map($toJsonPlain)];
  }
  throw new Error(`json-stringify cannot encode value of type: ${String($typeOf(x))}`);
}

function $jsonStringify(x) {
  return JSON.stringify($toJsonPlain(x));
}

function $jsonPretty(x) {
  return JSON.stringify($toJsonPlain(x), null, 2);
}

function $fromJsonPlainToCalcit(x) {
  if (x === null || typeof x === "boolean" || typeof x === "number" || typeof x === "string") return x;
  if (Array.isArray(x)) return x.map($fromJsonPlainToCalcit);
  if (typeof x === "object") {
    const out = new Map();
    for (const [k, v] of Object.entries(x)) {
      out.set(k, $fromJsonPlainToCalcit(v));
    }
    return out;
  }
  return null;
}

function $fromJsonPlainToJsonValue(x) {
  if (x === null) return Object.freeze({ __enum: "calcit.core/JsonValue", tag: "null", fields: [] });
  if (typeof x === "boolean") return Object.freeze({ __enum: "calcit.core/JsonValue", tag: "bool", fields: [x] });
  if (typeof x === "number") return Object.freeze({ __enum: "calcit.core/JsonValue", tag: "number", fields: [x] });
  if (typeof x === "string") return Object.freeze({ __enum: "calcit.core/JsonValue", tag: "string", fields: [x] });
  if (Array.isArray(x)) {
    return Object.freeze({ __enum: "calcit.core/JsonValue", tag: "array", fields: [x.map($fromJsonPlainToJsonValue)] });
  }
  const m = new Map();
  for (const [k, v] of Object.entries(x)) {
    m.set(k, $fromJsonPlainToJsonValue(v));
  }
  return Object.freeze({ __enum: "calcit.core/JsonValue", tag: "object", fields: [m] });
}

function $tryParseJson(raw) {
  if (typeof raw !== "string") return $err(`try-parse-json expected a String, got ${$toStr(raw)}`);
  try {
    return $ok($fromJsonPlainToCalcit(JSON.parse(raw)));
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $jsonParseRaw(raw) {
  const res = $tryParseJson(raw);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(`json-parse failed: ${res.fields[0]}`);
}

function $jsonParseValue(raw) {
  if (typeof raw !== "string") return $err(`json:parse expected a String, got ${$toStr(raw)}`);
  try {
    const parsed = JSON.parse(raw);
    const checkFinite = (v) => {
      if (typeof v === "number" && !Number.isFinite(v)) throw new Error("JSON number overflow");
      if (Array.isArray(v)) for (const x of v) checkFinite(x);
      else if (v && typeof v === "object") for (const k of Object.keys(v)) checkFinite(v[k]);
    };
    checkFinite(parsed);
    return $ok($fromJsonPlainToJsonValue(parsed));
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $tryParseCirruEdnRaw(raw) {
  try {
    if (typeof raw !== "string") return $err(`expected String input, got ${$toStr(raw)}`);
    const tree = $parseCirruTree(raw);
    return $ok($evalEdnNode(tree));
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $parseCirruEdnRaw(raw) {
  const res = $tryParseCirruEdnRaw(raw);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(`parse-cirru-edn failed: ${res.fields[0]}`);
}

function $evalEdnValueNode(node) {
  const mk = (tag, ...fields) => Object.freeze({ __enum: "calcit.core/EdnValue", tag, fields });
  if (!Array.isArray(node)) {
    const tok = $unquoteCirruLeaf(node);
    if (tok === "nil") return mk("nil");
    if (tok === "true") return mk("bool", true);
    if (tok === "false") return mk("bool", false);
    if (tok.startsWith("|") || tok.startsWith("\"")) return mk("string", tok.slice(1));
    if (tok.startsWith(":")) return mk("tag", tok.slice(1));
    if (tok.startsWith("'")) return mk("symbol", tok.slice(1));
    if (/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(tok)) {
      const n = Number(tok);
      if (!Number.isFinite(n)) throw new Error(`edn:parse number must be finite, got: ${tok}`);
      return mk("number", n);
    }
    throw new Error(`unknown syntax for EDN: ${tok}`);
  }
  if (node.length === 0) throw new Error("Cannot be empty form");
  const head = $unquoteCirruLeaf(node[0]);
  if (head === "do" && node.length === 2) return $evalEdnValueNode(node[1]);
  if (head === "[]") return mk("list", node.slice(1).map($evalEdnValueNode));
  if (head === '#{}') return mk("set", $setInclude(new Set(), ...node.slice(1).map($evalEdnValueNode)));
  if (head === "{}") {
    const out = new Map();
    for (const pair of node.slice(1)) {
      if (!Array.isArray(pair) || pair.length !== 2) throw new Error("Expected map pair in EDN");
      const k = $evalEdnValueNode(pair[0]);
      const v = $evalEdnValueNode(pair[1]);
      const hit = $mapFindKey(out, k);
      out.set(hit.found ? hit.key : k, v);
    }
    return mk("map", out);
  }
  throw new Error(`edn:parse unsupported Cirru EDN construct: ${head}`);
}

function $ednParseValue(raw) {
  try {
    if (typeof raw !== "string") return $err(`edn:parse expected String, got ${$toStr(raw)}`);
    const tree = $parseCirruTree(raw);
    return $ok($evalEdnValueNode(tree));
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $toCirruEdnTree(v) {
  if (v === null || v === undefined) return "nil";
  if (typeof v === "boolean") return String(v);
  if (typeof v === "number") return $formatNumber(v);
  if (typeof v === "string") return "|" + v;
  if (typeof v === "symbol") {
    const key = Symbol.keyFor(v) ?? String(v);
    return key.startsWith(":") ? key : ":" + key;
  }
  if (v && v.__kind === "symbol") return "'" + v.value;
  if ($isCirruQuote(v)) return ["quote", v.node];
  if ($isRef(v)) return ["atom", $toCirruEdnTree(v.value)];
  if (Array.isArray(v)) return ["[]", ...v.map($toCirruEdnTree)];
  if (v instanceof Set) {
    const sorted = Array.from(v).map($toCirruEdnTree).sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b)));
    return ['#{}', ...sorted];
  }
  if (v instanceof Map) {
    const entries = Array.from(v.entries())
      .map(([k, val]) => [$toCirruEdnTree(k), $toCirruEdnTree(val)])
      .sort(([ak], [bk]) => {
        const aLeaf = !Array.isArray(ak);
        const bLeaf = !Array.isArray(bk);
        if (aLeaf !== bLeaf) return aLeaf ? -1 : 1;
        return JSON.stringify(ak).localeCompare(JSON.stringify(bk));
      });
    return ["{}", ...entries];
  }
  if ($isStruct(v)) {
    const full = v.__struct;
    const short = full.includes("/") ? full.slice(full.lastIndexOf("/") + 1) : full;
    const keys = Object.keys(v).filter((k) => k !== "__struct").sort();
    return ["%{}", "'" + short, ...keys.map((k) => [":" + k, $toCirruEdnTree(v[k])])];
  }
  if ($isEnum(v)) {
    if (v.__enum === "calcit.core/EdnValue") {
      switch (v.tag) {
        case "nil": return "nil";
        case "bool": return String(v.fields[0]);
        case "number": return $formatNumber(v.fields[0]);
        case "string": return "|" + v.fields[0];
        case "symbol": return "'" + v.fields[0];
        case "tag": return ":" + v.fields[0];
        case "list": return ["[]", ...v.fields[0].map($toCirruEdnTree)];
        case "set": return ['#{}', ...Array.from(v.fields[0], $toCirruEdnTree).sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b)))];
        case "map": return $toCirruEdnTree(v.fields[0]);
      }
    }
    if (v.__enum === "AnonymousEnum") {
      const headTag = v.tagVal !== undefined
        ? (typeof v.tagVal === "symbol"
          ? "'" + (Symbol.keyFor(v.tagVal) ?? String(v.tagVal)).replace(/^:/, "")
          : $toCirruEdnTree(v.tagVal))
        : "'" + v.tag;
      return ["::", headTag, ...v.fields.map($toCirruEdnTree)];
    }
    const short = v.__enum.includes("/") ? v.__enum.slice(v.__enum.lastIndexOf("/") + 1) : v.__enum;
    return ["%::", "'" + short, "'" + v.tag, ...v.fields.map($toCirruEdnTree)];
  }
  return "|" + String(v);
}

function $cirruEdnLeaf(text) {
  if (
    text !== ""
    && text !== "$"
    && !text.startsWith(";")
    && !text.startsWith(",")
    && /^[A-Za-z0-9$\-:<>\[\]{}*=+.,\\/!?~_@#&%^|;']+$/.test(text)
  ) {
    return text;
  }
  let out = "\"";
  for (const ch of text) {
    if (ch === "\n") out += "\\n";
    else if (ch === "\t") out += "\\t";
    else if (ch === "\r") out += "\\r";
    else if (ch === "\"") out += "\\\"";
    else if (ch === "\\") out += "\\\\";
    else out += ch;
  }
  return out + "\"";
}

function $cirruEdnInline(xs) {
  return `(${xs.map((x) => (typeof x === "string" ? $cirruEdnLeaf(x) : $cirruEdnInline(x))).join(" ")})`;
}

function $cirruEdnKind(node) {
  if (typeof node === "string" || node.length === 0) return "leaf";
  if (node.length <= 8 && node.every((x) => typeof x === "string" && x.length <= 16)) return "simple";
  if (node.every((x) => Array.isArray(x))) return "boxed";
  return "expr";
}

function $writeCirruEdnTree(xs, insistHead, useInline, baseLevel, tailFolds) {
  let previousKind = "nil";
  let level = baseLevel;
  let result = "";
  const pad = (n) => "  ".repeat(n);
  for (let index = 0; index < xs.length; index++) {
    const cursor = xs[index];
    const kind = $cirruEdnKind(cursor);
    const nextLevel = level + 1;
    const childInsistHead = previousKind === "boxed" || previousKind === "expr" || index > 1;
    const atTail = index !== 0 && tailFolds < 2 && previousKind === "leaf" && index === xs.length - 1;
    let child;
    if (typeof cursor === "string") {
      child = $cirruEdnLeaf(cursor);
    } else if (atTail) {
      if (cursor.length === 0) child = "$";
      else {
        const content = $writeCirruEdnTree(cursor, false, useInline, level, tailFolds + 1);
        child = content.startsWith("\n") ? `$${content}` : `$ ${content}`;
      }
    } else if (index === 0 && insistHead) {
      child = $cirruEdnInline(cursor);
    } else if (kind === "leaf") {
      child = index === 0 ? `\n${pad(level)}()` : "()";
    } else if (kind === "simple") {
      if (previousKind === "leaf") child = $cirruEdnInline(cursor);
      else if (useInline && previousKind === "simple") child = ` ${$cirruEdnInline(cursor)}`;
      else child = `\n${pad(nextLevel)}${$writeCirruEdnTree(cursor, childInsistHead, useInline, nextLevel, 0)}`;
    } else if (kind === "expr") {
      const content = $writeCirruEdnTree(cursor, childInsistHead, useInline, nextLevel, 0);
      child = content.startsWith("\n") ? content : `\n${pad(nextLevel)}${content}`;
    } else {
      const content = $writeCirruEdnTree(cursor, childInsistHead, useInline, nextLevel, 0);
      if (childInsistHead) child = `\n${pad(nextLevel)}${content}`;
      else if (previousKind === "nil" || previousKind === "leaf" || previousKind === "simple") child = content;
      else child = `\n${pad(nextLevel)}${content}`;
    }
    const bended = kind === "leaf" && (previousKind === "boxed" || previousKind === "expr");
    if (atTail || (previousKind === "leaf" && (kind === "leaf" || kind === "simple")) || (previousKind === "simple" && kind === "leaf")) {
      result += ` ${child}`;
    } else if (bended) {
      result += `\n${pad(nextLevel)}, ${child}`;
    } else {
      result += child;
    }
    if (kind === "simple") {
      if (index === 0 && insistHead) previousKind = "simple";
      else if (useInline && (previousKind === "leaf" || previousKind === "simple")) previousKind = "simple";
      else previousKind = "expr";
    } else {
      previousKind = kind;
    }
    if (bended) level += 1;
  }
  return result;
}

function $formatCirruEdn(data, useInline = true) {
  if (typeof useInline !== "boolean") throw new Error("format-cirru-edn requires a boolean inline option");
  const node = $toCirruEdnTree(data);
  if (typeof node === "string") {
    return `\ndo ${$cirruEdnLeaf(node)}\n`;
  }
  return `\n${$writeCirruEdnTree(node, true, useInline, 0, 0)}\n`;
}

function $ednFormatExpr(v) {
  if (!$isEnum(v) || v.__enum !== "calcit.core/EdnValue") return $cirruEdnLeaf($toCirruEdnTree(v));
  switch (v.tag) {
    case "nil": return "nil";
    case "bool": return v.fields[0] ? "true" : "false";
    case "number": return JSON.stringify(v.fields[0]);
    case "string": return $cirruEdnLeaf("|" + v.fields[0]);
    case "tag": return $cirruEdnLeaf(":" + v.fields[0]);
    case "symbol": return $cirruEdnLeaf("'" + v.fields[0]);
    case "list": {
      const xs = v.fields[0];
      return xs.length === 0 ? "([])" : `([] ${xs.map($ednFormatExpr).join(" ")})`;
    }
    case "set": {
      const xs = Array.from(v.fields[0]);
      return xs.length === 0 ? "(#{})" : `(#{} ${xs.map($ednFormatExpr).join(" ")})`;
    }
    case "map": {
      const entries = Array.from(v.fields[0].entries());
      return entries.length === 0
        ? "({})"
        : `({} ${entries.map(([k, val]) => `(${$ednFormatExpr(k)} ${$ednFormatExpr(val)})`).join(" ")})`;
    }
    default:
      return "nil";
  }
}

function $ednFormatValue(val) {
  if ($isEnum(val) && val.__enum === "calcit.core/EdnValue") {
    switch (val.tag) {
      case "nil": return "do nil";
      case "bool": return val.fields[0] ? "do true" : "do false";
      case "number": return "do " + JSON.stringify(val.fields[0]);
      case "string": return "do " + $cirruEdnLeaf("|" + val.fields[0]);
      case "tag": return "do " + $cirruEdnLeaf(":" + val.fields[0]);
      case "symbol": return "do " + $cirruEdnLeaf("'" + val.fields[0]);
      case "list": {
        const xs = val.fields[0];
        return xs.length === 0 ? "[]" : `[] ${xs.map($ednFormatExpr).join(" ")}`;
      }
      case "set": {
        const xs = Array.from(val.fields[0]);
        return xs.length === 0 ? '#{}' : `#{} ${xs.map($ednFormatExpr).join(" ")}`;
      }
      case "map": {
        const entries = Array.from(val.fields[0].entries());
        return entries.length === 0
          ? "{}"
          : `{} ${entries.map(([k, v]) => `(${$ednFormatExpr(k)} ${$ednFormatExpr(v)})`).join(" ")}`;
      }
    }
  }
  return $formatCirruEdn(val, true);
}

const $CIRRU_DOLLAR_TOK = Object.freeze({ __cirruSyntax: "$" });
const $CIRRU_COMMA_TOK = Object.freeze({ __cirruSyntax: "," });

function $lexCirruCode(rawCode) {
  const code = rawCode.replace(/\r\n/g, "\n");
  const acc = [];
  let state = "indent";
  let buf = "";
  const emitToken = (s) => {
    if (s === "$") acc.push({ k: "leaf", v: $CIRRU_DOLLAR_TOK });
    else if (s === ",") acc.push({ k: "leaf", v: $CIRRU_COMMA_TOK });
    else acc.push({ k: "leaf", v: s });
  };
  const checkIndent = (len) => {
    if (len % 2 !== 0) throw new Error(`Invalid indentation: ${len}`);
    return { k: "indent", n: len >> 1 };
  };
  for (let i = 0; i < code.length; i++) {
    const c = code[i];
    if (state === "space") {
      if (c === " ") {
        buf = "";
      } else if (c === "\n") {
        state = "indent";
        buf = "";
      } else if (c === "(") {
        acc.push({ k: "open" });
        buf = "";
      } else if (c === ")") {
        acc.push({ k: "close" });
        buf = "";
      } else if (c === "\"") {
        state = "str";
        buf = "";
      } else {
        state = "token";
        buf = c;
      }
    } else if (state === "token") {
      if (c === " ") {
        emitToken(buf);
        state = "space";
        buf = "";
      } else if (c === "\"") {
        emitToken(buf);
        state = "str";
        buf = "";
      } else if (c === "\n") {
        emitToken(buf);
        state = "indent";
        buf = "";
      } else if (c === "(") {
        emitToken(buf);
        acc.push({ k: "open" });
        state = "space";
        buf = "";
      } else if (c === ")") {
        emitToken(buf);
        acc.push({ k: "close" });
        state = "space";
        buf = "";
      } else {
        buf += c;
      }
    } else if (state === "str") {
      if (c === "\"") {
        acc.push({ k: "leaf", v: buf });
        state = "space";
        buf = "";
      } else if (c === "\\") {
        state = "escape";
      } else if (c === "\n") {
        throw new Error("Unexpected newline in string literal");
      } else {
        buf += c;
      }
    } else if (state === "escape") {
      if (c === "\"") buf += "\"";
      else if (c === "'") buf += "'";
      else if (c === "t") buf += "\t";
      else if (c === "n") buf += "\n";
      else if (c === "r") buf += "\r";
      else if (c === "\\") buf += "\\";
      else if (c === "u") throw new Error("Unicode escape sequences (\\u) are not supported");
      else throw new Error(`Invalid escape sequence: \\${c}`);
      state = "str";
    } else {
      if (c === " ") {
        buf += c;
      } else if (c === "\n") {
        buf = "";
      } else if (c === "\"") {
        acc.push(checkIndent(buf.length));
        state = "str";
        buf = "";
      } else if (c === "(") {
        acc.push(checkIndent(buf.length));
        acc.push({ k: "open" });
        state = "space";
        buf = "";
      } else if (c === ")") {
        throw new Error("Unexpected closing `)` at line start");
      } else {
        acc.push(checkIndent(buf.length));
        state = "token";
        buf = c;
      }
    }
  }
  if (state === "token") emitToken(buf);
  else if (state === "escape") throw new Error("Incomplete escape sequence");
  else if (state === "str") throw new Error("Unclosed string literal");
  return acc;
}

function $resolveCirruIndentations(tokens) {
  if (tokens.length === 0) return [];
  const acc = [];
  let level = 0;
  for (const tok of tokens) {
    if (tok.k === "indent") {
      if (tok.n > level) {
        for (let d = 0; d < tok.n - level; d++) acc.push({ k: "open" });
      } else if (tok.n < level) {
        for (let d = 0; d < level - tok.n; d++) acc.push({ k: "close" });
        acc.push({ k: "close" });
        acc.push({ k: "open" });
      } else if (acc.length > 0) {
        acc.push({ k: "close" });
        acc.push({ k: "open" });
      }
      level = tok.n;
    } else {
      acc.push(tok);
    }
  }
  if (acc.length === 0) return [];
  const out = [{ k: "open" }, ...acc];
  for (let d = 0; d < level; d++) out.push({ k: "close" });
  out.push({ k: "close" });
  return out;
}

function $buildCirruExprs(tokens) {
  const acc = [];
  let idx = 0;
  while (idx < tokens.length) {
    const ck = tokens[idx++];
    if (ck.k === "open") {
      let pointer = [];
      const stack = [];
      while (true) {
        if (idx >= tokens.length) throw new Error("Unexpected EOF in Cirru");
        const c = tokens[idx++];
        if (c.k === "close") {
          if (stack.length === 0) {
            acc.push(pointer);
            break;
          }
          const prev = pointer;
          pointer = stack.pop();
          pointer.push(prev);
        } else if (c.k === "open") {
          stack.push(pointer);
          pointer = [];
        } else if (c.k === "leaf") {
          pointer.push(c.v);
        } else {
          throw new Error("Unexpected indent token in Cirru");
        }
      }
    } else if (ck.k === "close") {
      throw new Error("Unexpected closing `)` in Cirru");
    } else {
      throw new Error("Unexpected top-level token in Cirru");
    }
  }
  return acc;
}

function $resolveCirruDollar(xs) {
  for (const x of xs) {
    if (Array.isArray(x)) $resolveCirruDollar(x);
  }
  while (true) {
    let dollarPos = -1;
    for (let i = xs.length - 1; i >= 0; i--) {
      if (xs[i] === $CIRRU_DOLLAR_TOK) {
        dollarPos = i;
        break;
      }
    }
    if (dollarPos < 0) break;
    const tail = xs.splice(dollarPos + 1);
    xs.length = dollarPos;
    xs.push(tail);
  }
}

function $resolveCirruComma(xs) {
  while (true) {
    let commaPos = -1;
    for (let i = 0; i < xs.length; i++) {
      if (Array.isArray(xs[i]) && xs[i].length > 0 && xs[i][0] === $CIRRU_COMMA_TOK) {
        commaPos = i;
        break;
      }
    }
    if (commaPos < 0) break;
    const sub = xs[commaPos].slice(1);
    xs.splice(commaPos, 1, ...sub);
  }
  for (let i = xs.length - 1; i >= 0; i--) {
    if (xs[i] === $CIRRU_COMMA_TOK) xs.splice(i, 1);
  }
  for (const x of xs) {
    if (Array.isArray(x)) $resolveCirruComma(x);
  }
}

function $parseCirruListRaw(raw) {
  if (typeof raw !== "string") throw new TypeError(`parse-cirru expected a String, got ${$toStr(raw)}`);
  const lexed = $lexCirruCode(raw);
  const resolved = $resolveCirruIndentations(lexed);
  const tree = $buildCirruExprs(resolved);
  $resolveCirruDollar(tree);
  $resolveCirruComma(tree);
  return tree;
}

function $tryParseCirruList(s) {
  if (typeof s !== "string") return $err(`&try-parse-cirru-list expected a String, got ${$toStr(s)}`);
  try {
    return $ok($parseCirruListRaw(s));
  } catch (err) {
    return $err(`parse-cirru-list failed:\n${err instanceof Error ? err.message : String(err)}`);
  }
}

function $parseCirruList(s) {
  const res = $tryParseCirruList(s);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(res.fields[0]);
}

function $tryParseCirru(s) {
  if (typeof s !== "string") return $err(`&try-parse-cirru expected a String, got ${$toStr(s)}`);
  try {
    return $ok($cirruQuote($parseCirruListRaw(s)));
  } catch (err) {
    return $err(`parse-cirru failed:\n${err instanceof Error ? err.message : String(err)}`);
  }
}

function $parseCirru(s) {
  const res = $tryParseCirru(s);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(res.fields[0]);
}

function $calcitDataToCirru(x, opName) {
  if ($isCirruQuote(x)) return $cloneCirruNode(x.node);
  if (x === null) return "nil";
  if (x === undefined) return "&unit";
  if (typeof x === "boolean" || typeof x === "number") return String(x);
  if (typeof x === "string") return x;
  if (Array.isArray(x)) return x.map((child) => $calcitDataToCirru(child, opName));
  throw new Error(`${opName} failed: unknown data for cirru: ${$toStr(x)}`);
}

function $formatCirru(rawTree, useInline = false) {
  if (typeof useInline !== "boolean") throw new TypeError("format-cirru requires a boolean inline option");
  const tree = $calcitDataToCirru(rawTree, "format-cirru");
  if (!Array.isArray(tree)) throw new TypeError(`format-cirru expected a list for Cirru formatting, but received: ${$toStr(tree)}`);
  for (const line of tree) {
    if (!Array.isArray(line)) throw new Error("format-cirru failed: expected an exprs at top level");
  }
  if (tree.length === 0) return "";
  const rendered = tree.map((line) => {
    if (line.length === 0) return "";
    return $writeCirruEdnTree(line, true, useInline, 0, 0);
  });
  return `\n${rendered.join("\n\n")}\n`;
}

function $formatCirruOneLiner(rawExpr) {
  if (!Array.isArray(rawExpr)) {
    throw new TypeError(`format-cirru-one-liner expected a list for Cirru formatting, but received: ${$toStr(rawExpr)}`);
  }
  const expr = $calcitDataToCirru(rawExpr, "format-cirru-one-liner");
  if (expr.length === 0) return "";
  if (expr.length >= 2 && Array.isArray(expr[expr.length - 1])) {
    const tail = expr[expr.length - 1];
    const prefix = expr
      .slice(0, -1)
      .map((item) => (typeof item === "string" ? $cirruEdnLeaf(item) : $cirruEdnInline(item)))
      .join(" ");
    return tail.length === 0 ? `${prefix} $` : `${prefix} $ ${$formatCirruOneLiner(tail)}`;
  }
  return expr.map((item) => (typeof item === "string" ? $cirruEdnLeaf(item) : $cirruEdnInline(item))).join(" ");
}

function $cloneCirruNode(node) {
  return Array.isArray(node) ? node.map($cloneCirruNode) : node;
}

function $cirruType(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`&cirru-type expected a CirruQuote, got ${$toStr(q)}`);
  return Array.isArray(q.node) ? Symbol.for(":list") : Symbol.for(":leaf");
}

function $cirruNth(q, idx) {
  if (!$isCirruQuote(q) || !Array.isArray(q.node)) {
    throw new TypeError(`&cirru-nth expected a list CirruQuote, got ${$toStr(q)}`);
  }
  if (!Number.isInteger(idx) || idx < 0 || idx >= q.node.length) {
    throw new RangeError(`&cirru-nth index ${idx} out of bounds for length ${q.node.length}`);
  }
  return $cirruQuote(q.node[idx]);
}

function $cirruQuoteToListStrict(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`&cirru-quote:to-list requires a Cirru quote, got ${$toStr(q)}`);
  if (!Array.isArray(q.node)) {
    throw new TypeError(`&cirru-quote:to-list requires a list root, but received the leaf \`${q.node}\``);
  }
  return $cloneCirruNode(q.node);
}

function $cirruQuoteLeafTextStrict(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`&cirru-quote:leaf-text requires a Cirru quote, got ${$toStr(q)}`);
  if (typeof q.node !== "string") {
    throw new TypeError("&cirru-quote:leaf-text requires a leaf root, but received a list");
  }
  return q.node;
}

function $cirruQuoteToListOpt(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`cirru-quote:to-list requires a CirruQuote, got ${$toStr(q)}`);
  return Array.isArray(q.node) ? $some($cloneCirruNode(q.node)) : $none;
}

function $cirruQuoteLeafTextOpt(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`cirru-quote:leaf-text requires a CirruQuote, got ${$toStr(q)}`);
  return typeof q.node === "string" ? $some(q.node) : $none;
}

function $cirruQuoteIsList(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`cirru-quote:list? requires a CirruQuote, got ${$toStr(q)}`);
  return Array.isArray(q.node);
}

function $cirruQuoteIsLeaf(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`cirru-quote:leaf? requires a CirruQuote, got ${$toStr(q)}`);
  return typeof q.node === "string";
}

function $dataView(v) {
  const mk = (tag, ...fields) => Object.freeze({ __enum: "calcit.core/Data", tag, fields });
  if (v === null) return mk("nil");
  if (typeof v === "boolean") return mk("bool", v);
  if (typeof v === "number") return mk("number", v);
  if (typeof v === "string") return mk("string", v);
  if (typeof v === "symbol") return mk("tag", v);
  if (v && v.__kind === "symbol") return mk("symbol", v);
  if (Array.isArray(v) && !v.__bufList) return mk("list", v);
  if (v instanceof Map) return mk("map", v);
  if (v instanceof Set) return mk("set", v);
  if (typeof v === "function") return mk("fn", v);
  if ($isEnum(v)) return mk("enum", v);
  if ($isStruct(v)) return mk("struct", v);
  if ($isRef(v)) return mk("ref", v);
  return mk("other", v);
}

function $validateClosedEdnDynamic(v) {
  if (v === null || typeof v === "boolean" || typeof v === "string" || typeof v === "symbol") return null;
  if (typeof v === "number") {
    return Number.isFinite(v) ? null : `non-finite number is not representable in Cirru EDN: ${v}`;
  }
  if (v === undefined) return "&unit is not representable in Cirru EDN";
  if (v && v.__kind === "symbol") return null;
  if ($isCirruQuote(v)) return null;
  if ($isEnum(v) && v.__enum === "AnonymousEnum") {
    const tagErr = $validateClosedEdnDynamic(v.tagVal !== undefined ? v.tagVal : Symbol.for(":" + v.tag));
    if (tagErr) return tagErr;
    for (const f of v.fields) {
      const err = $validateClosedEdnDynamic(f);
      if (err) return err;
    }
    return null;
  }
  if (Array.isArray(v) && !v.__bufList) {
    for (const item of v) {
      const err = $validateClosedEdnDynamic(item);
      if (err) return err;
    }
    return null;
  }
  if (v instanceof Set) {
    for (const item of v) {
      const err = $validateClosedEdnDynamic(item);
      if (err) return err;
    }
    return null;
  }
  if (v instanceof Map) {
    for (const [k, val] of v) {
      const kErr = $validateClosedEdnDynamic(k);
      if (kErr) return kErr;
      const vErr = $validateClosedEdnDynamic(val);
      if (vErr) return vErr;
    }
    return null;
  }
  return `value of type ${$typeLabel(v)} is not a plain Cirru EDN value`;
}

function $ednFromDynamicInner(v) {
  const mk = (tag, ...fields) => Object.freeze({ __enum: "calcit.core/EdnValue", tag, fields });
  if (v === null) return mk("nil");
  if (typeof v === "boolean") return mk("bool", v);
  if (typeof v === "number") {
    if (!Number.isFinite(v)) throw new Error(`edn:from-dynamic number must be finite, got: ${v}`);
    return mk("number", v === 0 ? 0 : v);
  }
  if (typeof v === "string") return mk("string", v);
  if (typeof v === "symbol") return mk("tag", (Symbol.keyFor(v) ?? String(v)).replace(/^:/, ""));
  if (v && v.__kind === "symbol") return mk("symbol", v.value);
  if (Array.isArray(v) && !v.__bufList) return mk("list", v.map($ednFromDynamicInner));
  if (v instanceof Set) return mk("set", $setInclude(new Set(), ...Array.from(v, $ednFromDynamicInner)));
  if (v instanceof Map) {
    const out = new Map();
    for (const [k, val] of v) {
      const ek = $ednFromDynamicInner(k);
      const ev = $ednFromDynamicInner(val);
      const hit = $mapFindKey(out, ek);
      out.set(hit.found ? hit.key : ek, ev);
    }
    return mk("map", out);
  }
  throw new Error(`edn:from-dynamic unsupported value of type ${$typeLabel(v)}`);
}

function $ednFromDynamic(v) {
  try {
    return $ok($ednFromDynamicInner(v));
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $ednDistinct(xs) {
  if (!Array.isArray(xs) || xs.__bufList) return $err(`edn:distinct expected a List, got ${$typeLabel(xs)}`);
  for (const item of xs) {
    const err = $validateClosedEdnDynamic(item);
    if (err) return $err(`edn:distinct: ${err}`);
  }
  const out = [];
  for (const item of xs) {
    if (!out.some((existing) => (existing === 0 && item === 0) || $eq(existing, item))) {
      out.push(item);
    }
  }
  return $ok(out);
}

function $ednSort(xs) {
  if (!Array.isArray(xs) || xs.__bufList) return $err(`edn:sort expected a List, got ${$typeLabel(xs)}`);
  for (const item of xs) {
    const err = $validateClosedEdnDynamic(item);
    if (err) return $err(`edn:sort: ${err}`);
  }
  return $ok([...xs].sort($compare));
}

function $ffiResponse(handle) {
  return Object.freeze({ __struct: "calcit.core/FfiResponse", handle });
}

function $ffiResponseResolve(resp, _val) {
  if (!resp || resp.__struct !== "calcit.core/FfiResponse") {
    throw new TypeError(`ffi-response:resolve expected FfiResponse, got ${$toStr(resp)}`);
  }
  throw new Error("ffi-response:resolve requires an active FFI response capability (&ffi-response-resolve is unavailable on empty handle)");
}

function $ffiResponseReject(resp, _err) {
  if (!resp || resp.__struct !== "calcit.core/FfiResponse") {
    throw new TypeError(`ffi-response:reject expected FfiResponse, got ${$toStr(resp)}`);
  }
  throw new Error("ffi-response:reject requires an active FFI response capability (&ffi-response-reject is unavailable on empty handle)");
}

function $ffiTask(handle) {
  return Object.freeze({ __struct: "calcit.core/FfiTask", handle });
}

function $ffiTaskCancel(task) {
  if (!task || task.__struct !== "calcit.core/FfiTask") {
    throw new TypeError(`ffi-task:cancel expected FfiTask, got ${$toStr(task)}`);
  }
  throw new Error("ffi-task:cancel requires an active FFI task capability (&ffi-task-cancel is unavailable on empty handle)");
}

function $ffiTaskCancelWith(task, _reason) {
  if (!task || task.__struct !== "calcit.core/FfiTask") {
    throw new TypeError(`ffi-task:cancel-with expected FfiTask, got ${$toStr(task)}`);
  }
  throw new Error("ffi-task:cancel-with requires an active FFI task capability (&ffi-task-cancel is unavailable on empty handle)");
}

const $compatToTag = (s) => Symbol.for(":" + $turnStr(s));
const $compatNewTag = (s) => (typeof s === "symbol" ? s : Symbol.for(":" + $turnStr(s).replace(/^:/, "")));
const $compatInitTags = (names) => Object.fromEntries(Array.from(names ?? [], (n) => [String(n), Symbol.for(":" + String(n).replace(/^:/, ""))]));
const $compatToSymbol = (s) => $sym($turnStr(s));
const $compatOptionNoneQ = (v) => Boolean(v && v.__enum === "calcit.core/Option" && v.tag === "none");
const $compatOptionSomeQ = (v) => Boolean(v && v.__enum === "calcit.core/Option" && v.tag === "some");
const $compatResultOkQ = (v) => Boolean(v && v.__enum === "calcit.core/Result" && v.tag === "ok");
const $compatResultErrQ = (v) => Boolean(v && v.__enum === "calcit.core/Result" && v.tag === "err");
const $compatNilToOption = (v) => (v === null || v === undefined ? $none : $some(v));
const $compatListToArray = (xs) => (Array.isArray(xs) ? [...xs] : typeof xs?.toArray === "function" ? xs.toArray() : Array.from(xs ?? []));
const $compatArrayToList = (xs) => (Array.isArray(xs) ? [...xs] : Array.from(xs ?? []));
const $compatList = (...xs) => xs;
const $compatMap = (...kvs) => {
  if (kvs.length % 2 !== 0) throw new Error("&{} expected even number of arguments");
  return $mapAssoc(new Map(), ...kvs);
};
const $compatConcat = (...lists) => lists.flatMap((xs) => (Array.isArray(xs) ? xs : Array.from(xs ?? [])));
function $compatEnumConstruct(enumDef, rawTag, ...payloads) {
  const t = typeof rawTag === "symbol" ? (Symbol.keyFor(rawTag) ?? String(rawTag)).replace(/^:/, "") : String(rawTag).replace(/^:/, "");
  if (enumDef?.name === "calcit.core/Option") return t === "none" ? $none : $some(payloads[0]);
  if (enumDef?.name === "calcit.core/Result") return t === "ok" ? $ok(payloads[0]) : $err(payloads[0]);
  return Object.freeze({
    __enum: enumDef?.name ?? "AnonymousEnum",
    ...(enumDef ? { __enumDef: enumDef } : {}),
    tag: t,
    fields: payloads,
  });
}
function $compatCalcitEnumValue(rawTag, fields = [], enumDef = null) {
  const tagVal = typeof rawTag === "string"
    ? (rawTag.startsWith(":") ? Symbol.for(rawTag) : (enumDef ? Symbol.for(":" + rawTag) : rawTag))
    : rawTag;
  const t = typeof tagVal === "symbol" ? (Symbol.keyFor(tagVal) ?? String(tagVal)).replace(/^:/, "") : $toStr(tagVal);
  const arr = Array.isArray(fields) ? fields : Array.from(fields ?? []);
  if (enumDef?.name === "calcit.core/Option") return t === "none" ? $none : $some(arr[0]);
  if (enumDef?.name === "calcit.core/Result") return t === "ok" ? $ok(arr[0]) : $err(arr[0]);
  return Object.freeze({
    __enum: enumDef?.name ?? "AnonymousEnum",
    ...(enumDef ? { __enumDef: enumDef } : {}),
    tag: t,
    tagVal,
    fields: arr,
  });
}
"#;

const CORE_SHIM_EXPORTS: &str = r#"export const Option = $coreOptionDef;
export const Result = $coreResultDef;
export const PathError = $corePathErrorDef;
export const JsonValue = $coreJsonValueDef;
export const EdnValue = $coreEdnValueDef;
export const Data = $coreDataDef;
export const FsPath = $coreFsPathDef;
export const MapEntry = $coreMapEntryDef;
export const JsString = $coreJsStringDef;
export const JsCallable = $coreJsCallableDef;
export const JsValue = $coreJsValueDef;
export const monotonic_time_ms = $monotonicTimeMs;
export const unix_time_ms = $unixTimeMs;
export const to_string = $toStringTrait;
export const to_tag = $compatToTag;
export const turn_tag = $compatToTag;
export const newTag = $compatNewTag;
export const init_tags = $compatInitTags;
export const to_symbol = $compatToSymbol;
export const option$colonnone$q = $compatOptionNoneQ;
export const option_$o_none_$q_ = $compatOptionNoneQ;
export const option$colonsome$q = $compatOptionSomeQ;
export const option_$o_some_$q_ = $compatOptionSomeQ;
export const option$colonunwrap = $optionUnwrap;
export const option_$o_unwrap = $optionUnwrap;
export const option$colonunwrap_or = $optionUnwrapOr;
export const option_$o_unwrap_or = $optionUnwrapOr;
export const result$colonok$q = $compatResultOkQ;
export const result_$o_ok_$q_ = $compatResultOkQ;
export const result$colonerr$q = $compatResultErrQ;
export const result_$o_err_$q_ = $compatResultErrQ;
export const result$colonunwrap = $resultUnwrap;
export const result_$o_unwrap = $resultUnwrap;
export const nil_$gtoption = $compatNilToOption;
export const nil__GT_option = $compatNilToOption;
export const to_js_data = $toJsData;
export const to_calcit_data = $toCalcitData;
export const listToArray = $compatListToArray;
export const arrayToList = $compatArrayToList;
export const _$L_ = $compatList;
export const _$n__$M_ = $compatMap;
export const _$n_map_$o_get = $mapGet;
export const get = $get;
export const assoc_in = $assocIn;
export const count = $count;
export const concat = $compatConcat;
export const deref = $deref;
export const reset$bang = $resetRef;
export const reset_$x_ = $resetRef;
export const str = $strMulti;
export const format_cirru_edn = $formatCirruEdn;
export const parse_cirru_edn = $parseCirruEdnRaw;
export const _$n_hash = $hash;
export const hashFunction = $hash;
export const _$n_struct_$o_definition = $structDefinition;
export const _$n__PCT__$M_ = $nativeStructConstruct;
export const _PCT__$o__$o_ = $compatEnumConstruct;
export const _$o__$o_ = $anonEnum;
export const _$n_enum_$o_nth = $tupleNth;
export const _$e_ = $eqAll;
export const _$n__$e_ = $eq;
export const CalcitEnumValue = $compatCalcitEnumValue;
"#;

fn append_filtered_core_shim_exports(emitted_defs: &HashSet<Arc<str>>, out: &mut String) {
  let mut emitted_js_idents: HashSet<String> = HashSet::with_capacity(emitted_defs.len() * 2);
  for name in emitted_defs {
    emitted_js_idents.insert(mangle_ident(name));
    if !calcit_core::util::string::has_ns_part(name) {
      let compat_name = crate::emit_js::escape_symbol_for_js(name);
      if is_valid_js_prop_ident(&compat_name) {
        emitted_js_idents.insert(compat_name);
      }
    }
  }
  for line in CORE_SHIM_EXPORTS.lines() {
    if let Some(rest) = line.strip_prefix("export const ")
      && let Some((ident, _)) = rest.split_once(" =")
      && emitted_js_idents.contains(ident.trim())
    {
      continue;
    }
    let _ = writeln!(out, "{line}");
  }
}

fn runtime_exported_symbols() -> &'static BTreeSet<String> {
  static SYMBOLS: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    let mut set = BTreeSet::new();
    for line in RUNTIME_PREAMBLE.lines() {
      let rest = line
        .strip_prefix("const ")
        .or_else(|| line.strip_prefix("let "))
        .or_else(|| line.strip_prefix("var "))
        .or_else(|| line.strip_prefix("function "))
        .or_else(|| line.strip_prefix("async function "))
        .or_else(|| line.strip_prefix("class "));
      let Some(rest) = rest else {
        continue;
      };
      let ident: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
        .collect();
      if ident.starts_with('$') {
        set.insert(ident);
      }
    }
    set
  });
  &SYMBOLS
}

fn shared_runtime_mjs() -> &'static str {
  static RUNTIME_MJS: LazyLock<String> = LazyLock::new(|| {
    let mut out = String::with_capacity(RUNTIME_PREAMBLE.len() + 4096);
    out.push_str(RUNTIME_PREAMBLE);
    if !out.ends_with('\n') {
      out.push('\n');
    }
    let exports: Vec<&str> = runtime_exported_symbols().iter().map(String::as_str).collect();
    let _ = writeln!(out, "export {{ {} }};", exports.join(", "));
    out
  });
  &RUNTIME_MJS
}

fn collect_used_runtime_helpers(js_code: &str) -> Vec<&'static str> {
  let known = runtime_exported_symbols();
  let bytes = js_code.as_bytes();
  let mut used: BTreeSet<&'static str> = BTreeSet::new();
  let mut idx = 0;
  while idx < bytes.len() {
    if bytes[idx] == b'$' {
      let preceded_by_ident_or_dot =
        idx > 0 && (bytes[idx - 1].is_ascii_alphanumeric() || matches!(bytes[idx - 1], b'_' | b'$' | b'.'));
      let mut end = idx + 1;
      while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'$')) {
        end += 1;
      }
      if !preceded_by_ident_or_dot
        && end > idx + 1
        && let Some(found) = known.get(&js_code[idx..end])
      {
        used.insert(found.as_str());
      }
      idx = end;
    } else {
      idx += 1;
    }
  }
  used.into_iter().collect()
}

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
    use std::io::Write;
    use std::process::Stdio;

    let check = Command::new("node").arg("--version").output().ok()?;
    if !check.status.success() {
      return None;
    }
    let combined = format!("{module_js}\n{driver_js}\n");
    let mut child = Command::new("node")
      .args(["--input-type=module", "-"])
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .expect("spawn node");
    child
      .stdin
      .take()
      .expect("node stdin")
      .write_all(combined.as_bytes())
      .expect("write JS module to node stdin");
    let output = child.wait_with_output().expect("wait for node");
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
          location: None,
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
          location: None,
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
          location: None,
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
                location: None,
              },
              TypedExpr {
                ty: Arc::new(CalcitTypeAnnotation::Number),
                kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
                location: None,
              },
            ],
          },
          location: None,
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
      per_module["demo.a"].contains("function $builtinTraitVtable") && !per_module["demo.a"].contains("./$runtime.mjs"),
      "public emit_typed_modules_to_js wrapper must stay self-contained without requiring ./$runtime.mjs"
    );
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
    assert!(
      !index_src.contains("await ") && !index_src.contains("import(") && !index_src.contains("node:"),
      "index.mjs must be a synchronous ES module with zero top-level await and zero node:* imports:\n{index_src}"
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

  #[test]
  fn runtime_helpers_preserve_get_in_proto_safety_and_generate_id_bounds() {
    let driver = r#"
      const m = new Map([[Symbol.for(":a"), new Map([[Symbol.for(":b"), 42]])]]);
      const gOk = $getIn(m, [Symbol.for(":a"), Symbol.for(":b")]);
      const gMiss = $getIn(m, [Symbol.for(":a"), Symbol.for(":nope")]);
      const gShape = $getIn(new Map([[Symbol.for(":a"), 7]]), [Symbol.for(":a"), Symbol.for(":b")]);
      const nOk = $nativeGetIn(m, [Symbol.for(":a"), Symbol.for(":b")]);
      const nMiss = $nativeGetIn(m, [Symbol.for(":a"), Symbol.for(":nope")]);
      const protoMap = new Map([["__proto__", new Map([["injected", 1]])]]);
      const plainJson = $toJsonPlain(protoMap);
      const plainJs = $toJsDataInner(protoMap, false);
      let nanThrew = false;
      try { $generateId(NaN); } catch { nanThrew = true; }
      let infThrew = false;
      try { $generateId(Infinity); } catch { infThrew = true; }
      let ffiEncErr = "";
      try { $encodeWithNode(123, 0, [{ k: "ffi_resource" }]); } catch (err) { ffiEncErr = String(err); }
      console.log(JSON.stringify({
        gOk: gOk.__enum === "calcit.core/Result" && gOk.tag === "ok" && gOk.fields[0] === 42,
        gMiss: gMiss.tag === "err" && gMiss.fields[0].__enum === "calcit.core/PathError" && gMiss.fields[0].tag === "missing",
        gShape: gShape.tag === "err" && gShape.fields[0].__enum === "calcit.core/PathError" && gShape.fields[0].tag === "shape",
        nOk: nOk.__enum === "calcit.core/Option" && nOk.tag === "some" && nOk.fields[0] === 42,
        nMiss: nMiss.__enum === "calcit.core/Option" && nMiss.tag === "none",
        jsonProtoSafe: Object.prototype.hasOwnProperty.call(plainJson, "__proto__") && plainJson.injected === undefined,
        jsProtoSafe: Object.prototype.hasOwnProperty.call(plainJs, "__proto__") && plainJs.injected === undefined,
        nanThrew,
        infThrew,
        ffiEncOk: ffiEncErr.includes("encode-map-as: expected FfiResource") && !ffiEncErr.includes("ReferenceError"),
      }));
    "#;
    if let Some(stdout) = run_in_node(RUNTIME_PREAMBLE, driver) {
      assert_eq!(
        stdout,
        r#"{"gOk":true,"gMiss":true,"gShape":true,"nOk":true,"nMiss":true,"jsonProtoSafe":true,"jsProtoSafe":true,"nanThrew":true,"infThrew":true,"ffiEncOk":true}"#
      );
    }
  }

  #[test]
  fn literal_impl_type_value_emits_callable_methods() {
    use calcit_core::calcit::{Calcit, CalcitImpl, CalcitImport, CalcitTypeAnnotation, ImportInfo};
    use calcit_core::typed_ir::{TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedFn, TypedModule, TypedProgram};
    use cirru_edn::EdnTag;

    let imp = Arc::new(CalcitImpl {
      name: EdnTag::new("Runner"),
      origin: None,
      fields: Arc::new(vec![EdnTag::new("run")]),
      values: Arc::new(vec![Calcit::Import(CalcitImport {
        ns: Arc::from("calcit.core"),
        def: Arc::from("inc"),
        info: Arc::new(ImportInfo::SameFile {
          at_def: Arc::from("run-impl"),
        }),
        def_id: None,
      })]),
    });
    let impl_expr = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("impl"))))),
      kind: TypedExprKind::TypeValue(TypedTypeValue::Impl(imp)),
      location: None,
    };
    let get_expr = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Dynamic),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeImplGet,
        args: vec![
          impl_expr,
          TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Tag),
            kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("run"))),
            location: None,
          },
        ],
      },
      location: None,
    };
    let call_expr = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::CallDynamic {
        callee: Box::new(get_expr),
        args: vec![TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Number),
          kind: TypedExprKind::Literal(TypedLiteral::Number(41.0)),
          location: None,
        }],
      },
      location: None,
    };
    let mut defs = BTreeMap::new();
    defs.insert(
      Arc::from("run-impl"),
      TypedDef {
        ns: Arc::from("demo.imp"),
        name: Arc::from("run-impl"),
        schema: Arc::new(CalcitTypeAnnotation::Dynamic),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(TypedFn {
          params: vec![],
          rest_param: None,
          return_ty: Arc::new(CalcitTypeAnnotation::Number),
          body: vec![call_expr],
          export_kind: TypedExportKind::Normal,
          is_async: false,
        }),
      },
    );
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from("demo.imp"),
      TypedModule {
        namespace: Arc::from("demo.imp"),
        defs,
      },
    );
    let prog = TypedProgram {
      modules,
      ..Default::default()
    };
    let mut ctx = EmitContext::new(&prog, false, None);
    let mut out = String::new();
    out.push_str(RUNTIME_PREAMBLE);
    let def = &ctx.program.modules["demo.imp"].defs["run-impl"];
    if let TypedDefKind::Function(f) = &def.kind {
      emit_function_def(def, "run_impl", f, &mut ctx, &mut out);
    }
    assert!(ctx.errors.is_empty(), "unexpected codegen errors: {:?}", ctx.errors);
    if let Some(stdout) = run_in_node(&out, "console.log(JSON.stringify(run_impl()));") {
      assert_eq!(stdout, "42");
    }
  }

  #[test]
  fn topo_sort_module_values_orders_transitive_ref_reads_and_ignores_deferred_lambdas() {
    let ns: Arc<str> = Arc::from("demo.init");
    let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);

    // Scenario 1: `(def a (fn () b))` then `(def b a)` -> `a` must initialize before `b`.
    let def_a = TypedDef {
      ns: ns.clone(),
      name: Arc::from("a"),
      schema: dyn_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: dyn_ty.clone(),
        kind: TypedExprKind::Lambda(TypedFn {
          params: vec![],
          rest_param: None,
          return_ty: dyn_ty.clone(),
          export_kind: TypedExportKind::Normal,
          is_async: false,
          body: vec![TypedExpr {
            ty: dyn_ty.clone(),
            kind: TypedExprKind::GlobalRef {
              ns: ns.clone(),
              def: Arc::from("b"),
              def_id: None,
            },
            location: None,
          }],
        }),
        location: None,
      }),
    };
    let def_b = TypedDef {
      ns: ns.clone(),
      name: Arc::from("b"),
      schema: dyn_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: dyn_ty.clone(),
        kind: TypedExprKind::GlobalRef {
          ns: ns.clone(),
          def: Arc::from("a"),
          def_id: None,
        },
        location: None,
      }),
    };

    // Scenario 2: `(def init-seed 7)`, `(defref r init-seed)`, `(defn read-r () (deref r))`, `(def snapshot (read-r))`
    // -> `init-seed` before `r`, and `r` before `snapshot`.
    let def_seed = TypedDef {
      ns: ns.clone(),
      name: Arc::from("init-seed"),
      schema: dyn_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
        location: None,
      }),
    };
    let def_r = TypedDef {
      ns: ns.clone(),
      name: Arc::from("r"),
      schema: dyn_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::GlobalRef {
        value_ty: dyn_ty.clone(),
        init: Box::new(TypedExpr {
          ty: dyn_ty.clone(),
          kind: TypedExprKind::GlobalRef {
            ns: ns.clone(),
            def: Arc::from("init-seed"),
            def_id: None,
          },
          location: None,
        }),
      },
    };
    let def_read_r = TypedDef {
      ns: ns.clone(),
      name: Arc::from("read-r"),
      schema: dyn_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: dyn_ty.clone(),
        export_kind: TypedExportKind::Normal,
        is_async: false,
        body: vec![TypedExpr {
          ty: dyn_ty.clone(),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::AtomDeref,
            args: vec![TypedExpr {
              ty: dyn_ty.clone(),
              kind: TypedExprKind::GlobalRef {
                ns: ns.clone(),
                def: Arc::from("r"),
                def_id: None,
              },
              location: None,
            }],
          },
          location: None,
        }],
      }),
    };
    let def_snapshot = TypedDef {
      ns: ns.clone(),
      name: Arc::from("snapshot"),
      schema: dyn_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: dyn_ty,
        kind: TypedExprKind::CallDirect {
          callee_ns: ns.clone(),
          callee_def: Arc::from("read-r"),
          args: vec![],
        },
        location: None,
      }),
    };

    let mut module_defs = BTreeMap::new();
    for d in [def_a, def_b, def_seed, def_r, def_read_r, def_snapshot] {
      module_defs.insert(d.name.clone(), d);
    }
    let module = TypedModule {
      namespace: ns.clone(),
      defs: module_defs,
    };
    let mut program_modules = BTreeMap::new();
    program_modules.insert(ns.clone(), module);
    let program = TypedProgram {
      modules: program_modules,
      ..Default::default()
    };
    let mut ctx = EmitContext::new(&program, false, Some(ns.clone()));
    let mut out = String::new();
    emit_module_definitions(&program.modules[&ns], &mut ctx, &mut out);
    assert!(ctx.errors.is_empty(), "unexpected errors: {:?}", ctx.errors);

    let pos_a = out.find("export const a =").expect("emitted a");
    let pos_b = out.find("export const b =").expect("emitted b");
    let pos_seed = out.find("export const init_seed =").expect("emitted init_seed");
    let pos_r = out.find("export const r =").expect("emitted r");
    let pos_snapshot = out.find("export const snapshot =").expect("emitted snapshot");
    assert!(pos_a < pos_b, "deferred lambda `a` must emit before eager alias `b`:\n{out}");
    assert!(pos_seed < pos_r, "`init_seed` must emit before `r`:\n{out}");
    assert!(pos_r < pos_snapshot, "`r` must emit before `snapshot = (read-r)`:\n{out}");
  }

  #[test]
  fn core_shim_exports_dedup_compat_aliases_and_preserve_variadic_list_and_enum_semantics() {
    let mut emitted = HashSet::new();
    emitted.insert(Arc::from("option:none?"));
    emitted.insert(Arc::from("reset!"));
    let mut out = String::new();
    append_filtered_core_shim_exports(&emitted, &mut out);
    assert!(!out.contains("export const option$colonnone$q ="));
    assert!(!out.contains("export const option_$o_none_$q_ ="));
    assert!(!out.contains("export const reset$bang ="));
    assert!(!out.contains("export const reset_$x_ ="));

    let mut full_shim = String::new();
    full_shim.push_str(RUNTIME_PREAMBLE);
    full_shim.push('\n');
    append_filtered_core_shim_exports(&HashSet::new(), &mut full_shim);
    let non_export_shim = full_shim.replace("export const ", "const ");
    let probe = r#"
      const xs = _$L_(1, 2, 3);
      const anon1 = _PCT__$o__$o_(null, ":hit", 9);
      const anon2 = new CalcitEnumValue(":hit", [9]);
      const anonNum = new CalcitEnumValue(42, [9]);
      const anonStr = new CalcitEnumValue("ready", [9]);
      const anonDirectStr = _$o__$o_("ready", 9);
      const unprefixedSome = new CalcitEnumValue("some", [42], Option);
      const unownedDef = Object.freeze({ __kind: "enum-def", name: "Choice", shortName: "Choice", hasOwner: false, variants: [["a", []], ["b", []]] });
      const unownedVal = new CalcitEnumValue("a", [], unownedDef);
      const reflectedDef = $enumDefinition(unownedVal);
      const someTag = _$n_enum_$o_nth($some(42), 0);
      const somePayload = _$n_enum_$o_nth($some(42), 1);
      const anon2Head = _$n_enum_$o_nth(anon2, 0);
      const anonNumHead = _$n_enum_$o_nth(anonNum, 0);
      const anonStrHead = _$n_enum_$o_nth(anonStr, 0);
      const unprefixedHead = _$n_enum_$o_nth(unprefixedSome, 0);
      const anonType = $typeOf(anon1);
      let oddMapRejected = false;
      try { _$n__$M_(Symbol.for(":id")); } catch { oddMapRejected = true; }
      const okMap = _$n__$M_(turn_tag(":id"), 7);
      console.log(JSON.stringify([
        xs,
        anon1.__enum,
        anon2.__enum,
        Symbol.keyFor(someTag),
        somePayload,
        Symbol.keyFor(anon2Head),
        anonNumHead,
        anonStrHead,
        $eq(anonStr, anonDirectStr),
        Symbol.keyFor(unprefixedHead),
        $eq(unprefixedSome, $some(42)),
        reflectedDef.fields[0] === unownedDef,
        Symbol.keyFor(anonType),
        Symbol.keyFor(turn_tag(":id")),
        Symbol.keyFor(newTag(":id")),
        oddMapRejected,
        $mapGet(okMap, Symbol.for("::id")).fields[0],
      ]));
    "#;
    if let Some(stdout) = run_in_node(&non_export_shim, probe) {
      assert_eq!(
        stdout,
        r#"[[1,2,3],"AnonymousEnum","AnonymousEnum",":some",42,":hit",42,"ready",true,":some",true,true,":enum","::id",":id",true,7]"#
      );
    }
  }

  #[test]
  fn topo_sort_module_value_defs_does_not_reverse_definite_dep_on_untaken_fn_branch() {
    let ns: Arc<str> = Arc::from("demo.init");
    let num_ty = Arc::new(CalcitTypeAnnotation::Number);
    let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);

    // defn choose(flag) = if flag b 7
    let choose_fn = TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("flag"),
        idx: 0,
        ty: bool_ty.clone(),
      }],
      rest_param: None,
      return_ty: num_ty.clone(),
      body: vec![TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::If {
          cond: Box::new(TypedExpr {
            ty: bool_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("flag"),
              idx: 0,
            },
            location: None,
          }),
          then_branch: Box::new(TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::GlobalRef {
              ns: ns.clone(),
              def: Arc::from("b"),
              def_id: None,
            },
            location: None,
          }),
          else_branch: Box::new(TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
            location: None,
          }),
        },
        location: None,
      }],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    };
    let choose_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("choose"),
      schema: num_ty.clone(),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::Function(choose_fn),
    };
    // def a = choose(false)
    let a_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("a"),
      schema: num_ty.clone(),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::CallDirect {
          callee_ns: ns.clone(),
          callee_def: Arc::from("choose"),
          args: vec![TypedExpr {
            ty: bool_ty,
            kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
            location: None,
          }],
        },
        location: None,
      }),
    };
    // def b = a
    let b_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("b"),
      schema: num_ty.clone(),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: num_ty,
        kind: TypedExprKind::GlobalRef {
          ns: ns.clone(),
          def: Arc::from("a"),
          def_id: None,
        },
        location: None,
      }),
    };

    let mut module_defs = BTreeMap::new();
    module_defs.insert(Arc::from("choose"), choose_def);
    module_defs.insert(Arc::from("a"), a_def.clone());
    module_defs.insert(Arc::from("b"), b_def.clone());

    let sorted = topo_sort_module_value_defs(&ns, &module_defs, vec![&a_def, &b_def]);
    let names: Vec<&str> = sorted.iter().map(|d| d.name.as_ref()).collect();
    assert_eq!(names, vec!["a", "b"], "definite dependency `b -> a` must not be inverted");

    // Round-3 regression: `a = read-c()`, `b = choose-c(@flag-src)` (`if flag c 7`), `c = read-b()`
    // must preserve unconditional transitive read `c -> b` and emit `[flag-src, b, c, a]` regardless of order.
    let num_ty2 = Arc::new(CalcitTypeAnnotation::Number);
    let bool_ty2 = Arc::new(CalcitTypeAnnotation::Bool);
    let make_reader_fn = |name: &str, target: &str| TypedDef {
      ns: ns.clone(),
      name: Arc::from(name),
      schema: num_ty2.clone(),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: num_ty2.clone(),
        body: vec![TypedExpr {
          ty: num_ty2.clone(),
          kind: TypedExprKind::GlobalRef {
            ns: ns.clone(),
            def: Arc::from(target),
            def_id: None,
          },
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    };
    let choose_c_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("choose-c"),
      schema: num_ty2.clone(),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![TypedParam {
          sym: Arc::from("flag"),
          idx: 0,
          ty: bool_ty2.clone(),
        }],
        rest_param: None,
        return_ty: num_ty2.clone(),
        body: vec![TypedExpr {
          ty: num_ty2.clone(),
          kind: TypedExprKind::If {
            cond: Box::new(TypedExpr {
              ty: bool_ty2.clone(),
              kind: TypedExprKind::Local {
                sym: Arc::from("flag"),
                idx: 0,
              },
              location: None,
            }),
            then_branch: Box::new(TypedExpr {
              ty: num_ty2.clone(),
              kind: TypedExprKind::GlobalRef {
                ns: ns.clone(),
                def: Arc::from("c"),
                def_id: None,
              },
              location: None,
            }),
            else_branch: Box::new(TypedExpr {
              ty: num_ty2.clone(),
              kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
              location: None,
            }),
          },
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    };
    let flag_src = TypedDef {
      ns: ns.clone(),
      name: Arc::from("flag-src"),
      schema: bool_ty2.clone(),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::GlobalRef {
        init: Box::new(TypedExpr {
          ty: bool_ty2.clone(),
          kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
          location: None,
        }),
        value_ty: bool_ty2.clone(),
      },
    };
    let a3 = TypedDef {
      ns: ns.clone(),
      name: Arc::from("a"),
      schema: num_ty2.clone(),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: num_ty2.clone(),
        kind: TypedExprKind::CallDirect {
          callee_ns: ns.clone(),
          callee_def: Arc::from("read-c"),
          args: vec![],
        },
        location: None,
      }),
    };
    let ref_bool_ty2 = Arc::new(CalcitTypeAnnotation::Ref(bool_ty2.clone(), Default::default()));
    let b3 = TypedDef {
      ns: ns.clone(),
      name: Arc::from("b"),
      schema: num_ty2.clone(),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: num_ty2.clone(),
        kind: TypedExprKind::CallDirect {
          callee_ns: ns.clone(),
          callee_def: Arc::from("choose-c"),
          args: vec![TypedExpr {
            ty: bool_ty2,
            kind: TypedExprKind::CallProc {
              proc: CalcitProc::AtomDeref,
              args: vec![TypedExpr {
                ty: ref_bool_ty2,
                kind: TypedExprKind::GlobalRef {
                  ns: ns.clone(),
                  def: Arc::from("flag-src"),
                  def_id: None,
                },
                location: None,
              }],
            },
            location: None,
          }],
        },
        location: None,
      }),
    };
    let c3 = TypedDef {
      ns: ns.clone(),
      name: Arc::from("c"),
      schema: num_ty2.clone(),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: num_ty2.clone(),
        kind: TypedExprKind::CallDirect {
          callee_ns: ns.clone(),
          callee_def: Arc::from("read-b"),
          args: vec![],
        },
        location: None,
      }),
    };
    let mut defs3 = BTreeMap::new();
    defs3.insert(Arc::from("read-c"), make_reader_fn("read-c", "c"));
    defs3.insert(Arc::from("read-b"), make_reader_fn("read-b", "b"));
    defs3.insert(Arc::from("choose-c"), choose_c_def);
    defs3.insert(Arc::from("flag-src"), flag_src.clone());
    defs3.insert(Arc::from("a"), a3.clone());
    defs3.insert(Arc::from("b"), b3.clone());
    defs3.insert(Arc::from("c"), c3.clone());

    let sorted3 = topo_sort_module_value_defs(&ns, &defs3, vec![&a3, &b3, &c3, &flag_src]);
    let names3: Vec<&str> = sorted3.iter().map(|d| d.name.as_ref()).collect();
    assert_eq!(names3, vec!["flag-src", "b", "c", "a"]);

    let mut program_modules3 = BTreeMap::new();
    program_modules3.insert(
      ns.clone(),
      TypedModule {
        namespace: ns.clone(),
        defs: defs3,
      },
    );
    let program3 = TypedProgram {
      modules: program_modules3,
      ..Default::default()
    };
    let mut ctx3 = EmitContext::new(&program3, false, Some(ns.clone()));
    let mut mod_js3 = String::new();
    emit_module_definitions(&program3.modules[&ns], &mut ctx3, &mut mod_js3);
    assert!(ctx3.errors.is_empty(), "unexpected errors: {:?}", ctx3.errors);
    let runnable3 = format!(
      "{RUNTIME_PREAMBLE}\n{}\nconsole.log(JSON.stringify([b, c, a]));",
      mod_js3.replace("export const ", "const ").replace("export function ", "function ")
    );
    if let Some(stdout) = run_in_node(&runnable3, "") {
      assert_eq!(stdout, "[7,7,7]");
    }
  }

  #[test]
  fn topo_sort_module_value_defs_handles_try_catch_abruptness_memo_and_call_guards() {
    let ns: Arc<str> = Arc::from("demo.round4");
    let num_ty = Arc::new(CalcitTypeAnnotation::Number);
    let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);
    let str_ty = Arc::new(CalcitTypeAnnotation::String);
    let ref_num_ty = Arc::new(CalcitTypeAnnotation::Ref(num_ty.clone(), Default::default()));

    // 1. 4835719508 & 4835719515:
    //    r1 = try(do(fail(), snapshot1), handler1), snapshot1 = deref(r1)
    //    r2 = try(7, h2), h2 = make_handler(deref(r2))
    let fail_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("fail"),
      schema: num_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: num_ty.clone(),
        body: vec![TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Never),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::Raise,
            args: vec![TypedExpr {
              ty: str_ty.clone(),
              kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("boom"))),
              location: None,
            }],
          },
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    };
    let r1_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("r1"),
      schema: ref_num_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::GlobalRef {
        value_ty: num_ty.clone(),
        init: Box::new(TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from(CORE_NS),
            callee_def: Arc::from("&try-catch"),
            args: vec![
              TypedExpr {
                ty: num_ty.clone(),
                kind: TypedExprKind::Lambda(TypedFn {
                  params: vec![],
                  rest_param: None,
                  return_ty: num_ty.clone(),
                  body: vec![TypedExpr {
                    ty: num_ty.clone(),
                    kind: TypedExprKind::Do(vec![
                      TypedExpr {
                        ty: num_ty.clone(),
                        kind: TypedExprKind::CallDirect {
                          callee_ns: ns.clone(),
                          callee_def: Arc::from("fail"),
                          args: vec![],
                        },
                        location: None,
                      },
                      TypedExpr {
                        ty: num_ty.clone(),
                        kind: TypedExprKind::GlobalRef {
                          ns: ns.clone(),
                          def: Arc::from("snapshot1"),
                          def_id: None,
                        },
                        location: None,
                      },
                    ]),
                    location: None,
                  }],
                  export_kind: TypedExportKind::Normal,
                  is_async: false,
                }),
                location: None,
              },
              TypedExpr {
                ty: num_ty.clone(),
                kind: TypedExprKind::Lambda(TypedFn {
                  params: vec![TypedParam {
                    sym: Arc::from("err"),
                    idx: 0,
                    ty: str_ty.clone(),
                  }],
                  rest_param: None,
                  return_ty: num_ty.clone(),
                  body: vec![TypedExpr {
                    ty: num_ty.clone(),
                    kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
                    location: None,
                  }],
                  export_kind: TypedExportKind::Normal,
                  is_async: false,
                }),
                location: None,
              },
            ],
          },
          location: None,
        }),
      },
    };
    let snapshot1_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("snapshot1"),
      schema: num_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::AtomDeref,
          args: vec![TypedExpr {
            ty: ref_num_ty.clone(),
            kind: TypedExprKind::GlobalRef {
              ns: ns.clone(),
              def: Arc::from("r1"),
              def_id: None,
            },
            location: None,
          }],
        },
        location: None,
      }),
    };
    let r2_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("r2"),
      schema: ref_num_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::GlobalRef {
        value_ty: num_ty.clone(),
        init: Box::new(TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from(CORE_NS),
            callee_def: Arc::from("&try-catch"),
            args: vec![
              TypedExpr {
                ty: num_ty.clone(),
                kind: TypedExprKind::Lambda(TypedFn {
                  params: vec![],
                  rest_param: None,
                  return_ty: num_ty.clone(),
                  body: vec![TypedExpr {
                    ty: num_ty.clone(),
                    kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
                    location: None,
                  }],
                  export_kind: TypedExportKind::Normal,
                  is_async: false,
                }),
                location: None,
              },
              TypedExpr {
                ty: num_ty.clone(),
                kind: TypedExprKind::GlobalRef {
                  ns: ns.clone(),
                  def: Arc::from("h2"),
                  def_id: None,
                },
                location: None,
              },
            ],
          },
          location: None,
        }),
      },
    };
    let h2_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("h2"),
      schema: num_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::Let {
          binding: TypedParam {
            sym: Arc::from("seed"),
            idx: 0,
            ty: num_ty.clone(),
          },
          init: Box::new(TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::CallProc {
              proc: CalcitProc::AtomDeref,
              args: vec![TypedExpr {
                ty: ref_num_ty.clone(),
                kind: TypedExprKind::GlobalRef {
                  ns: ns.clone(),
                  def: Arc::from("r2"),
                  def_id: None,
                },
                location: None,
              }],
            },
            location: None,
          }),
          body: vec![TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::Lambda(TypedFn {
              params: vec![TypedParam {
                sym: Arc::from("_err"),
                idx: 1,
                ty: str_ty,
              }],
              rest_param: None,
              return_ty: num_ty.clone(),
              body: vec![TypedExpr {
                ty: num_ty.clone(),
                kind: TypedExprKind::Local {
                  sym: Arc::from("seed"),
                  idx: 0,
                },
                location: None,
              }],
              export_kind: TypedExportKind::Normal,
              is_async: false,
            }),
            location: None,
          }],
        },
        location: None,
      }),
    };

    let mut try_defs = BTreeMap::new();
    for d in [fail_def, r1_def, snapshot1_def, r2_def, h2_def] {
      try_defs.insert(d.name.clone(), d);
    }
    let mut try_modules = BTreeMap::new();
    try_modules.insert(
      ns.clone(),
      TypedModule {
        namespace: ns.clone(),
        defs: try_defs,
      },
    );
    let try_prog = TypedProgram {
      modules: try_modules,
      ..Default::default()
    };
    let mut try_ctx = EmitContext::new(&try_prog, false, Some(ns.clone()));
    let mut try_js = String::new();
    emit_module_definitions(&try_prog.modules[&ns], &mut try_ctx, &mut try_js);
    assert!(try_ctx.errors.is_empty(), "unexpected errors: {:?}", try_ctx.errors);
    let runnable_try = format!(
      "{RUNTIME_PREAMBLE}\n{}\nconsole.log(JSON.stringify([snapshot1, h2(\"e\")]));",
      try_js.replace("export const ", "const ").replace("export function ", "function ")
    );
    if let Some(stdout) = run_in_node(&runnable_try, "") {
      assert_eq!(stdout, "[7,7]");
    }

    // 2. 4835719527: off() -> false, on() -> true across all 6 input permutations of [a-trigger, b-cell, snapshot]
    let mk_bool_fn = |name: &str, val: bool| TypedDef {
      ns: ns.clone(),
      name: Arc::from(name),
      schema: bool_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: bool_ty.clone(),
        body: vec![TypedExpr {
          ty: bool_ty.clone(),
          kind: TypedExprKind::Literal(TypedLiteral::Bool(val)),
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    };
    let mk_guarded_ref = |name: &str, else_val: f64| TypedDef {
      ns: ns.clone(),
      name: Arc::from(name),
      schema: ref_num_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::GlobalRef {
        value_ty: num_ty.clone(),
        init: Box::new(TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::If {
            cond: Box::new(TypedExpr {
              ty: bool_ty.clone(),
              kind: TypedExprKind::CallDirect {
                callee_ns: ns.clone(),
                callee_def: Arc::from("off"),
                args: vec![],
              },
              location: None,
            }),
            then_branch: Box::new(TypedExpr {
              ty: num_ty.clone(),
              kind: TypedExprKind::GlobalRef {
                ns: ns.clone(),
                def: Arc::from("snapshot"),
                def_id: None,
              },
              location: None,
            }),
            else_branch: Box::new(TypedExpr {
              ty: num_ty.clone(),
              kind: TypedExprKind::Literal(TypedLiteral::Number(else_val)),
              location: None,
            }),
          },
          location: None,
        }),
      },
    };
    let a_trigger = mk_guarded_ref("a-trigger", 0.0);
    let b_cell = mk_guarded_ref("b-cell", 7.0);
    let snapshot_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("snapshot"),
      schema: num_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::If {
          cond: Box::new(TypedExpr {
            ty: bool_ty.clone(),
            kind: TypedExprKind::CallDirect {
              callee_ns: ns.clone(),
              callee_def: Arc::from("on"),
              args: vec![],
            },
            location: None,
          }),
          then_branch: Box::new(TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::CallProc {
              proc: CalcitProc::AtomDeref,
              args: vec![TypedExpr {
                ty: ref_num_ty.clone(),
                kind: TypedExprKind::GlobalRef {
                  ns: ns.clone(),
                  def: Arc::from("b-cell"),
                  def_id: None,
                },
                location: None,
              }],
            },
            location: None,
          }),
          else_branch: Box::new(TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::Literal(TypedLiteral::Number(0.0)),
            location: None,
          }),
        },
        location: None,
      }),
    };
    let mut guard_defs = BTreeMap::new();
    for d in [
      mk_bool_fn("off", false),
      mk_bool_fn("on", true),
      a_trigger.clone(),
      b_cell.clone(),
      snapshot_def.clone(),
    ] {
      guard_defs.insert(d.name.clone(), d);
    }
    for perm in [
      vec![&a_trigger, &b_cell, &snapshot_def],
      vec![&a_trigger, &snapshot_def, &b_cell],
      vec![&b_cell, &a_trigger, &snapshot_def],
      vec![&b_cell, &snapshot_def, &a_trigger],
      vec![&snapshot_def, &a_trigger, &b_cell],
      vec![&snapshot_def, &b_cell, &a_trigger],
    ] {
      let (sorted, cycles) = topo_sort_module_value_defs_checked(&ns, &guard_defs, perm);
      assert!(cycles.is_empty(), "expected no unresolved cycles, got {cycles:?}");
      let names: Vec<&str> = sorted.iter().map(|d| d.name.as_ref()).collect();
      let pos_b = names.iter().position(|n| *n == "b-cell").unwrap();
      let pos_s = names.iter().position(|n| *n == "snapshot").unwrap();
      assert!(pos_b < pos_s, "b-cell must precede snapshot in {names:?}");
    }
    let mut guard_modules = BTreeMap::new();
    guard_modules.insert(
      ns.clone(),
      TypedModule {
        namespace: ns.clone(),
        defs: guard_defs,
      },
    );
    let guard_prog = TypedProgram {
      modules: guard_modules,
      ..Default::default()
    };
    let mut guard_ctx = EmitContext::new(&guard_prog, false, Some(ns.clone()));
    let mut guard_js = String::new();
    emit_module_definitions(&guard_prog.modules[&ns], &mut guard_ctx, &mut guard_js);
    assert!(guard_ctx.errors.is_empty(), "unexpected errors: {:?}", guard_ctx.errors);
    let runnable_guard = format!(
      "{RUNTIME_PREAMBLE}\n{}\nconsole.log(JSON.stringify([snapshot]));",
      guard_js.replace("export const ", "const ").replace("export function ", "function ")
    );
    if let Some(stdout) = run_in_node(&runnable_guard, "") {
      assert_eq!(stdout, "[7]");
    }

    // Also verify unresolvable dynamic mutual `may` cycle reports an ambiguity diagnostic instead of silently misordering.
    let mut opaque_defs = BTreeMap::new();
    for name in ["off", "on"] {
      opaque_defs.insert(
        Arc::from(name),
        TypedDef {
          ns: ns.clone(),
          name: Arc::from(name),
          schema: bool_ty.clone(),
          effects: TypedEffects::default(),
          kind: TypedDefKind::Function(TypedFn {
            params: vec![],
            rest_param: None,
            return_ty: bool_ty.clone(),
            body: vec![TypedExpr {
              ty: bool_ty.clone(),
              kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::GlobalCall {
                name: Arc::from("externalBool"),
                args: vec![],
              }),
              location: None,
            }],
            export_kind: TypedExportKind::Normal,
            is_async: false,
          }),
        },
      );
    }
    opaque_defs.insert(a_trigger.name.clone(), a_trigger);
    opaque_defs.insert(b_cell.name.clone(), b_cell);
    opaque_defs.insert(snapshot_def.name.clone(), snapshot_def);
    let mut opaque_modules = BTreeMap::new();
    opaque_modules.insert(
      ns.clone(),
      TypedModule {
        namespace: ns.clone(),
        defs: opaque_defs,
      },
    );
    let opaque_prog = TypedProgram {
      modules: opaque_modules,
      ..Default::default()
    };
    let mut opaque_ctx = EmitContext::new(&opaque_prog, false, Some(ns.clone()));
    let mut opaque_js = String::new();
    emit_module_definitions(&opaque_prog.modules[&ns], &mut opaque_ctx, &mut opaque_js);
    assert!(
      opaque_ctx
        .errors
        .iter()
        .any(|e| e.contains("ambiguous or cyclic module value initialization")),
      "expected ambiguity diagnostic, got {:?}",
      opaque_ctx.errors
    );

    // 3. 4835719521: 32-level doubled literal specialization chain completes linearly (< 1s, not 2^32 visits).
    let mut chain_defs = BTreeMap::new();
    let target_def = TypedDef {
      ns: ns.clone(),
      name: Arc::from("z-target"),
      schema: num_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
        location: None,
      }),
    };
    chain_defs.insert(target_def.name.clone(), target_def.clone());
    let depth_n = 32_usize;
    for i in (0..=depth_n).rev() {
      let fn_name: Arc<str> = Arc::from(format!("f{i}"));
      let body_expr = if i == depth_n {
        TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::If {
            cond: Box::new(TypedExpr {
              ty: bool_ty.clone(),
              kind: TypedExprKind::Local {
                sym: Arc::from("flag"),
                idx: 0,
              },
              location: None,
            }),
            then_branch: Box::new(TypedExpr {
              ty: num_ty.clone(),
              kind: TypedExprKind::GlobalRef {
                ns: ns.clone(),
                def: Arc::from("z-target"),
                def_id: None,
              },
              location: None,
            }),
            else_branch: Box::new(TypedExpr {
              ty: num_ty.clone(),
              kind: TypedExprKind::Literal(TypedLiteral::Number(0.0)),
              location: None,
            }),
          },
          location: None,
        }
      } else {
        let next_fn: Arc<str> = Arc::from(format!("f{}", i + 1));
        let mk_call = || TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: ns.clone(),
            callee_def: next_fn.clone(),
            args: vec![TypedExpr {
              ty: bool_ty.clone(),
              kind: TypedExprKind::Local {
                sym: Arc::from("flag"),
                idx: 0,
              },
              location: None,
            }],
          },
          location: None,
        };
        TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeAdd,
            args: vec![mk_call(), mk_call()],
          },
          location: None,
        }
      };
      chain_defs.insert(
        fn_name.clone(),
        TypedDef {
          ns: ns.clone(),
          name: fn_name,
          schema: num_ty.clone(),
          effects: TypedEffects::default(),
          kind: TypedDefKind::Function(TypedFn {
            params: vec![TypedParam {
              sym: Arc::from("flag"),
              idx: 0,
              ty: bool_ty.clone(),
            }],
            rest_param: None,
            return_ty: num_ty.clone(),
            body: vec![body_expr],
            export_kind: TypedExportKind::Normal,
            is_async: false,
          }),
        },
      );
    }
    let entry_val = TypedDef {
      ns: ns.clone(),
      name: Arc::from("a-entry"),
      schema: num_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: num_ty,
        kind: TypedExprKind::CallDirect {
          callee_ns: ns.clone(),
          callee_def: Arc::from("f0"),
          args: vec![TypedExpr {
            ty: bool_ty,
            kind: TypedExprKind::Literal(TypedLiteral::Bool(true)),
            location: None,
          }],
        },
        location: None,
      }),
    };
    chain_defs.insert(entry_val.name.clone(), entry_val.clone());
    let sorted_chain = topo_sort_module_value_defs(&ns, &chain_defs, vec![&entry_val, &target_def]);
    let chain_names: Vec<&str> = sorted_chain.iter().map(|d| d.name.as_ref()).collect();
    assert_eq!(chain_names, vec!["z-target", "a-entry"]);
  }

  #[test]
  fn try_struct_assoc_and_try_with_runtime_js() {
    let _guard = calcit_core::program::lock_program_test_state();
    let snapshot_text = r#"
{} (:about |) (:package |demo.trystruct) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.trystruct/main!) (:mode :js) (:reload-fn 'demo.trystruct/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.trystruct
    %{} 'FileEntry
      :defs $ {}
        'Person $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Person (:name String) (:age Number)
          :examples $ []
          :schema $ quote StructDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Person :name |Ada :age 20
                ok-age $ match (try-struct-assoc p :age 21)
                  (:ok next) (:age next)
                  (:err _) -1
                ok-name $ match (try-struct-assoc p |name |Grace)
                  (:ok next) (if (&= (:name next) |Grace) 1 0)
                  (:err _) 0
                err-missing $ if (.err? (try-struct-assoc p :unknown 1)) 1 0
                err-type $ if (.err? (try-struct-assoc p :age |wrong)) 1 0
                err-key $ if (.err? (try-struct-assoc p 0 |bad)) 1 0
                err-recv $ if (.err? (try-struct-assoc 42 :age 1)) 1 0
                ok-multi $ match (&struct:try-with p :name |Lin :age 30)
                  (:ok next) (if (and (&= (:name next) |Lin) (&= (:age next) 30)) 1 0)
                  (:err _) 0
                err-multi $ if (.err? (&struct:try-with p :name |Lin :age |bad)) 1 0
              &+ ok-age (&+ ok-name (&+ err-missing (&+ err-type (&+ err-key (&+ err-recv (&+ ok-multi err-multi))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.trystruct
"#;
    let ir = compile_and_lower_snapshot(snapshot_text, "demo.trystruct", &["Person", "main!"]);
    let js = emit_typed_program_to_js(&ir).expect("emit try-struct-assoc typed JS");
    if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
      // 21 + 1 + 1 + 1 + 1 + 1 + 1 + 1 = 28
      assert_eq!(stdout, "28");
    }
  }

  #[test]
  fn generic_external_host_method_returning_ref_preserves_type_relationship_in_typed_js() {
    let _guard = calcit_core::program::lock_program_test_state();
    let snapshot_text = r#"
{} (:about |) (:package |demo.hooks) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hooks/use-atom) (:mode :js) (:reload-fn 'demo.hooks/use-atom) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.hooks
    %{} 'FileEntry
      :defs $ {}
        'ReactHooksHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal ReactHooksHost (:target :browser)
            .use-cell $ Fn ReactHooksHost T (-> T) (:generics T)
            .use-ref-cell $ Fn ReactHooksHost (Ref Cell) (-> (Ref Cell)) (:generics Cell)
          :examples $ []
          :schema $ quote Trait
        'AtomState $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct AtomState (T)
            :cell $ Ref T
          :examples $ []
          :schema $ quote StructDef
        'use-atom $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-atom (hooks value)
            let
                host $ js-cast hooks ReactHooksHost
                cell $ .use-cell host $ ref value
                cell2 $ .use-ref-cell host cell
              AtomState :cell cell2
          :examples $ []
          :schema $ quote $ Fn JsObject T (-> (AtomState T)) (:generics T) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hooks
"#;
    let ir = compile_and_lower_snapshot(snapshot_text, "demo.hooks", &["ReactHooksHost", "AtomState", "use-atom"]);
    calcit_core::typed_ir::validate_reachable_typed_js_target(&ir, &[("demo.hooks", "use-atom")])
      .unwrap_or_else(|err| panic!("generic external host method returning Ref must pass JS-target validation, got: {err:#?}"));
    let js = emit_typed_program_to_js(&ir).expect("emit generic external host method typed JS");
    if let Some(stdout) = run_in_node(
      &js,
      "const host = { useCell: (x) => x, useRefCell: (x) => x }; const state = use_atom(host, 42); console.log(JSON.stringify(state.cell.value));",
    ) {
      assert_eq!(stdout, "42");
    }
  }

  #[test]
  fn nested_unqualified_named_type_and_union_key_roundtrip_in_typed_js() {
    let _guard = calcit_core::program::lock_program_test_state();
    let snapshot_text = r#"
{} (:about |) (:package |app.types) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.types/main!) (:mode :js) (:reload-fn 'app.types/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.types
    %{} 'FileEntry
      :defs $ {}
        'Store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Store (:count Number)
          :examples $ []
          :schema $ quote StructDef
        'CoordKey $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion CoordKey Tag String
          :examples $ []
          :schema $ quote UnionDef
        'as-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn as-key (k) k
          :examples $ []
          :schema $ quote $ Fn CoordKey (-> CoordKey)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                opt-ok $ match (try-parse-cirru-edn-as "|%:: :Option :some (%{} :Store (:count 7))" (Option Store))
                  (:ok opt)
                    match opt
                      (:some s) (:count s)
                      (:none) -1
                  (:err _) -2
                res-ok $ match (try-parse-cirru-edn-as "|%:: :Result :ok (%{} :Store (:count 5))" (Result Store String))
                  (:ok inner)
                    match inner
                      (:ok s) (:count s)
                      (:err _) -1
                  (:err _) -2
                map-raw $ format-cirru-edn ({} ((as-key :tag-a) 1) ((as-key |code-a) 2))
                union-map-ok $ match (try-parse-cirru-edn-as map-raw (Map CoordKey Number))
                  (:ok m)
                    let
                        v-tag $ match (get m (as-key :tag-a))
                          (:some n) n
                          (:none) 0
                        v-str $ match (get m (as-key |code-a))
                          (:some n) n
                          (:none) 0
                        v-wrong-tag $ match (get m (as-key :code-a))
                          (:some _) 100
                          (:none) 0
                      &+ v-tag (&+ v-str v-wrong-tag)
                  (:err _) -10
                strict-tag-err $ if (.err? (try-parse-cirru-edn-as "|do |code-a" Tag)) 1 0
                strict-sym-err $ if (.err? (try-parse-cirru-edn-as "|do |code-a" Symbol)) 1 0
              &+ opt-ok (&+ res-ok (&+ union-map-ok (&+ strict-tag-err strict-sym-err)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.types
"#;
    let ir = compile_and_lower_snapshot(snapshot_text, "app.types", &["Store", "CoordKey", "as-key", "main!"]);
    let js = emit_typed_program_to_js(&ir).expect("emit nested decoder + union key typed JS");
    if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
      // 7 + 5 + (1 + 2 + 0) + 1 + 1 = 17
      assert_eq!(stdout, "17");
    }
  }

  #[test]
  fn first_class_core_max_min_and_comparison_refs_in_typed_js() {
    let _guard = calcit_core::program::lock_program_test_state();
    let snapshot_text = r#"
{} (:about |) (:package |demo.firstclass) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.firstclass/main!) (:mode :js) (:reload-fn 'demo.firstclass/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.firstclass
    %{} 'FileEntry
      :defs $ {}
        'apply2 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply2 (f a b) (f a b)
          :examples $ []
          :schema $ quote $ Fn (Fn Number Number (-> Number)) Number Number (-> Number)
        'apply2-cmp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply2-cmp (f a b) (f a b)
          :examples $ []
          :schema $ quote $ Fn (Fn Number Number (-> Bool)) Number Number (-> Bool)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                hi $ .foldl ([] 1 9 3) 0 &max
                lo $ .foldl ([] 5 2 8) 10 &min
                hi2 $ apply2 &max 4 6
                lo2 $ apply2 &min 4 6
                lt-ok $ if (apply2-cmp < 1 2) 1 0
                le-ok $ if (apply2-cmp <= 2 2) 1 0
                gt-ok $ if (apply2-cmp > 3 2) 1 0
                ge-ok $ if (apply2-cmp >= 2 2) 1 0
                blank-count $ .len (.filter ([] |a "|  " |b "|") blank?)
              &+ hi (&+ lo (&+ hi2 (&+ lo2 (&+ lt-ok (&+ le-ok (&+ gt-ok (&+ ge-ok blank-count)))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.firstclass
"#;
    let ir = compile_and_lower_snapshot(snapshot_text, "demo.firstclass", &["apply2", "apply2-cmp", "main!"]);
    let js = emit_typed_program_to_js(&ir).expect("emit first-class core refs typed JS");
    if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
      // 9 + 2 + 6 + 4 + 1 + 1 + 1 + 1 + 2 = 27
      assert_eq!(stdout, "27");
    }
  }
}
