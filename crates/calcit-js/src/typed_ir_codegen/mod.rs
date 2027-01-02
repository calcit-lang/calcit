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
use std::sync::Arc;

use base64::Engine as _;

use calcit_core::calcit::CORE_NS;
use calcit_core::typed_ir::{TypedDef, TypedDefKind, TypedModule, TypedProgram, collect_reachable_typed_defs};

mod defs;
mod expr;
mod fast_paths;
mod init_order;
mod linear_loop;
mod mangle;
mod nominal;
mod opt_sroa;
mod preamble;
mod procs;
mod reachability;

#[cfg(test)]
mod tests;

use defs::emit_module_definitions;
#[cfg(test)]
use init_order::topo_sort_module_value_defs;
use mangle::{js_string, mangle_impl_method_ident, mangle_local_sym, mangle_qualified_ident, mangle_qualified_impl_method_ident};
pub use mangle::{mangle_file_stem, mangle_ident};
use nominal::DevirtIndex;
use preamble::{
  CORE_SHIM_EXPORTS, RUNTIME_PREAMBLE, append_filtered_core_shim_exports, collect_used_runtime_helpers, shared_runtime_mjs,
};
use reachability::{
  collect_reachable_modules, collect_unreachable_defs_referencing_omitted, collect_unreached_wasm_imports, finish_post_opt_js_lint,
  finish_post_opt_reachable_js_lint, pre_opt_audit_reachable_defs, pre_opt_audit_whole_program, resolve_reload_entry,
};

/// Structured optimization tags recorded directly by JS codegen passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JsOptFlag {
  FlatPrototypeEnum,
  ZeroArityEnumSingleton,
  LinearCowLoop,
  FreshContainerOwnInit,
  InterproceduralCowHandoff,
  StructLoopSroa,
  HelperInlining,
  UnboxedTypedArrayBacking,
}

impl JsOptFlag {
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::FlatPrototypeEnum => "flat-prototype-enum",
      Self::ZeroArityEnumSingleton => "zero-arity-enum-singleton",
      Self::LinearCowLoop => "linear-cow-loop",
      Self::FreshContainerOwnInit => "fresh-container-own-init",
      Self::InterproceduralCowHandoff => "interprocedural-cow-handoff",
      Self::StructLoopSroa => "struct-loop-sroa",
      Self::HelperInlining => "helper-inlining",
      Self::UnboxedTypedArrayBacking => "unboxed-typed-array-backing",
    }
  }
}

/// Emitted byte and line span for a single definition within its JS module output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JsDefSpan {
  pub byte_start: usize,
  pub byte_end: usize,
  pub line_start: usize,
  pub line_end: usize,
}

#[derive(Clone, Debug)]
pub(super) struct EmittedDefMetadata {
  pub(super) js_ident: String,
  pub(super) span: JsDefSpan,
  pub(super) optimizations: BTreeSet<JsOptFlag>,
}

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
  let pre_audit = options.strict_audit.then(|| pre_opt_audit_whole_program(program));
  let mut optimized = program.clone();
  let _ = calcit_core::typed_ir_opt::optimize_typed_program(&mut optimized);
  let sroa_opt_flags = opt_sroa::optimize_typed_program_for_js(&mut optimized);
  if let Some(findings) = pre_audit {
    finish_post_opt_js_lint(&optimized, findings)?;
  }
  let program = &optimized;

  let multi_module = program.modules.len() > 1;
  let mut ctx = EmitContext::new(program, multi_module, None);
  ctx.sroa_opt_flags = Some(&sroa_opt_flags);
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
  if !ctx.source_map.is_empty() {
    out.push_str(&ctx.source_map.build_inline_comment("bundle.mjs", prefix_lines));
  }
  Ok(out)
}

struct EmittedJsModule {
  js_code: String,
  source_map_json: Option<String>,
  def_metadata: BTreeMap<Arc<str>, EmittedDefMetadata>,
}

/// Developer troubleshooting inspection payload for a single definition compiled to JS.
#[derive(Clone, Debug)]
pub struct JsDefInspection {
  pub ns: String,
  pub def: String,
  pub js_ident: String,
  pub optimizations: Vec<String>,
  pub js_code: String,
  pub span: JsDefSpan,
}

/// Compile `program` with JS optimizations enabled and extract the generated JS code
/// plus structured optimization summary for a single `ns/def_name` definition.
pub fn inspect_typed_js_def(program: &TypedProgram, ns: &str, def_name: &str) -> Result<JsDefInspection, Vec<String>> {
  let options = TypedJsEmitOptions {
    strict_audit: false,
    include_runtime_preamble: false,
    reload_fn: None,
  };
  let mut optimized = program.clone();
  let _ = calcit_core::typed_ir_opt::optimize_typed_program(&mut optimized);
  let sroa_opt_flags = opt_sroa::optimize_typed_program_for_js(&mut optimized);
  let modules = emit_typed_modules_to_js_internal(&optimized, &options, &sroa_opt_flags, None, None, false)?;
  let Some(emitted_mod) = modules.get(ns) else {
    return Err(vec![format!("Namespace `{ns}` not found in emitted JS modules.")]);
  };
  let Some(meta) = emitted_mod.def_metadata.get(def_name) else {
    let js_ident = mangle_ident(def_name);
    return Err(vec![format!(
      "Definition `{ns}/{def_name}` (JS ident `{js_ident}`) not found in emitted JS module."
    )]);
  };
  let js_code = emitted_mod.js_code[meta.span.byte_start..meta.span.byte_end].trim_end().to_owned();
  let optimizations = meta.optimizations.iter().map(|flag| flag.as_str().to_owned()).collect();

  Ok(JsDefInspection {
    ns: ns.to_owned(),
    def: def_name.to_owned(),
    js_ident: meta.js_ident.clone(),
    optimizations,
    js_code,
    span: meta.span,
  })
}

/// Compile each namespace in a [`TypedProgram`] into its own ES Module string,
/// keyed by namespace name in deterministic order.
pub fn emit_typed_modules_to_js(
  program: &TypedProgram,
  options: &TypedJsEmitOptions,
) -> Result<BTreeMap<Arc<str>, String>, Vec<String>> {
  let pre_audit = options.strict_audit.then(|| pre_opt_audit_whole_program(program));
  let mut optimized = program.clone();
  let _ = calcit_core::typed_ir_opt::optimize_typed_program(&mut optimized);
  let sroa_opt_flags = opt_sroa::optimize_typed_program_for_js(&mut optimized);
  if let Some(findings) = pre_audit {
    finish_post_opt_js_lint(&optimized, findings)?;
  }
  emit_typed_modules_to_js_internal(&optimized, options, &sroa_opt_flags, None, None, false)
    .map(|modules| modules.into_iter().map(|(ns, m)| (ns, m.js_code)).collect())
}

type ExternalImports = BTreeMap<Arc<str>, BTreeSet<Arc<str>>>;
type ExternalImplMethodImports = BTreeMap<Arc<str>, BTreeSet<(Arc<str>, Arc<str>)>>;
pub(super) type DefOptFlagsMap = BTreeMap<(Arc<str>, Arc<str>), BTreeSet<JsOptFlag>>;

struct SingleModuleEmitResult {
  emitted_defs: HashSet<Arc<str>>,
  external_imports: ExternalImports,
  external_cow_imports: ExternalImports,
  external_impl_method_imports: ExternalImplMethodImports,
  outcome: Result<EmittedJsModule, Vec<String>>,
}

#[allow(clippy::too_many_arguments)]
fn emit_single_typed_js_module(
  ns: &Arc<str>,
  module: &TypedModule,
  program: &TypedProgram,
  options: &TypedJsEmitOptions,
  sroa_opt_flags: &DefOptFlagsMap,
  unreached_wasm_imports: Option<&HashSet<(Arc<str>, Arc<str>)>>,
  reachable_defs: Option<&BTreeSet<(Arc<str>, Arc<str>)>>,
  skipped_unreachable_defs: Option<&HashSet<(Arc<str>, Arc<str>)>>,
  shared_runtime: bool,
) -> SingleModuleEmitResult {
  let mut ctx = EmitContext::new(program, false, Some(ns.clone()));
  ctx.sroa_opt_flags = Some(sroa_opt_flags);
  ctx.unreached_wasm_imports = unreached_wasm_imports;
  ctx.reachable_defs = reachable_defs;
  ctx.skipped_unreachable_defs = skipped_unreachable_defs;
  let mut body = String::new();
  let emitted_defs = emit_module_definitions(module, &mut ctx, &mut body);
  let external_imports = ctx.external_imports.clone();
  let external_cow_imports = ctx.external_cow_imports.clone();
  let external_impl_method_imports = ctx.external_impl_method_imports.clone();

  if !ctx.errors.is_empty() {
    return SingleModuleEmitResult {
      emitted_defs,
      external_imports,
      external_cow_imports,
      external_impl_method_imports,
      outcome: Err(ctx.errors),
    };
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
  let all_dep_namespaces: BTreeSet<Arc<str>> = ctx
    .external_imports
    .keys()
    .chain(ctx.external_cow_imports.keys())
    .chain(ctx.external_impl_method_imports.keys())
    .cloned()
    .collect();
  for dep_ns in &all_dep_namespaces {
    let mut imports: Vec<String> = Vec::new();
    if let Some(dep_defs) = ctx.external_imports.get(dep_ns) {
      for def in dep_defs {
        let local_ident = mangle_ident(def);
        let qualified_ident = mangle_qualified_ident(dep_ns, def);
        imports.push(format!("{local_ident} as {qualified_ident}"));
      }
    }
    if let Some(cow_defs) = ctx.external_cow_imports.get(dep_ns) {
      for def in cow_defs {
        let local_ident = format!("{}$cow", mangle_ident(def));
        let qualified_ident = format!("{}$cow", mangle_qualified_ident(dep_ns, def));
        imports.push(format!("{local_ident} as {qualified_ident}"));
      }
    }
    if let Some(impl_methods) = ctx.external_impl_method_imports.get(dep_ns) {
      for (impl_def, method) in impl_methods {
        let local_ident = mangle_impl_method_ident(impl_def, method);
        let qualified_ident = mangle_qualified_impl_method_ident(dep_ns, impl_def, method);
        imports.push(format!("{local_ident} as {qualified_ident}"));
      }
    }
    let dep_file = format!("./{}.mjs", mangle_file_stem(dep_ns));
    let _ = writeln!(out, "import {{ {} }} from {};", imports.join(", "), js_string(&dep_file));
  }
  for dep_ns in &ctx.side_effect_imports {
    if !all_dep_namespaces.contains(dep_ns) {
      let dep_file = format!("./{}.mjs", mangle_file_stem(dep_ns));
      let _ = writeln!(out, "import {};", js_string(&dep_file));
    }
  }
  if !used_runtime_helpers.is_empty()
    || !ctx.js_module_imports.is_empty()
    || !all_dep_namespaces.is_empty()
    || !ctx.side_effect_imports.is_empty()
  {
    out.push('\n');
  }
  if options.include_runtime_preamble && !shared_runtime {
    out.push_str(RUNTIME_PREAMBLE);
    out.push('\n');
  }
  let prefix_bytes = out.len();
  let prefix_lines = crate::emit_js::source_map::js_line_slices(&out).len() - 1;
  out.push_str(&body);
  let mut def_metadata = ctx.def_metadata;
  for meta in def_metadata.values_mut() {
    meta.span.byte_start += prefix_bytes;
    meta.span.byte_end += prefix_bytes;
    meta.span.line_start += prefix_lines;
    meta.span.line_end += prefix_lines;
  }
  let source_map_json = if !ctx.source_map.is_empty() {
    let file_name = format!("{}.mjs", mangle_file_stem(ns));
    let raw_json = ctx.source_map.build_json(&file_name, prefix_lines);
    if shared_runtime {
      let _ = writeln!(out, "\n//# sourceMappingURL={file_name}.map");
    } else {
      let encoded = base64::engine::general_purpose::STANDARD.encode(&raw_json);
      let _ = writeln!(out, "\n//# sourceMappingURL=data:application/json;base64,{encoded}");
    }
    Some(raw_json)
  } else {
    None
  };
  SingleModuleEmitResult {
    emitted_defs,
    external_imports,
    external_cow_imports,
    external_impl_method_imports,
    outcome: Ok(EmittedJsModule {
      js_code: out,
      source_map_json,
      def_metadata,
    }),
  }
}

fn emit_typed_modules_to_js_internal(
  program: &TypedProgram,
  options: &TypedJsEmitOptions,
  sroa_opt_flags: &DefOptFlagsMap,
  unreached_wasm_imports: Option<&HashSet<(Arc<str>, Arc<str>)>>,
  reachable_defs: Option<&BTreeSet<(Arc<str>, Arc<str>)>>,
  shared_runtime: bool,
) -> Result<BTreeMap<Arc<str>, EmittedJsModule>, Vec<String>> {
  let mut results = BTreeMap::new();
  let mut module_errors: BTreeMap<Arc<str>, Vec<String>> = BTreeMap::new();
  let mut emitted_by_ns: BTreeMap<Arc<str>, HashSet<Arc<str>>> = BTreeMap::new();
  let mut imports_by_ns: BTreeMap<Arc<str>, ExternalImports> = BTreeMap::new();
  let mut cow_imports_by_ns: BTreeMap<Arc<str>, ExternalImports> = BTreeMap::new();
  let mut impl_imports_by_ns: BTreeMap<Arc<str>, ExternalImplMethodImports> = BTreeMap::new();

  for (ns, module) in &program.modules {
    let emitted = emit_single_typed_js_module(
      ns,
      module,
      program,
      options,
      sroa_opt_flags,
      unreached_wasm_imports,
      reachable_defs,
      None,
      shared_runtime,
    );
    emitted_by_ns.insert(ns.clone(), emitted.emitted_defs);
    imports_by_ns.insert(ns.clone(), emitted.external_imports);
    cow_imports_by_ns.insert(ns.clone(), emitted.external_cow_imports);
    impl_imports_by_ns.insert(ns.clone(), emitted.external_impl_method_imports);
    match emitted.outcome {
      Ok(emitted_mod) => {
        results.insert(ns.clone(), emitted_mod);
      }
      Err(errs) => {
        module_errors.insert(ns.clone(), errs);
      }
    }
  }

  if let Some(reachable_defs) = reachable_defs {
    let skipped_unreachable = collect_unreachable_defs_referencing_omitted(program, &emitted_by_ns, reachable_defs);
    if !skipped_unreachable.is_empty() {
      let affected_ns: BTreeSet<Arc<str>> = skipped_unreachable.iter().map(|(ns, _)| ns.clone()).collect();
      for ns in affected_ns {
        if let Some(module) = program.modules.get(&ns) {
          let emitted = emit_single_typed_js_module(
            &ns,
            module,
            program,
            options,
            sroa_opt_flags,
            unreached_wasm_imports,
            Some(reachable_defs),
            Some(&skipped_unreachable),
            shared_runtime,
          );
          emitted_by_ns.insert(ns.clone(), emitted.emitted_defs);
          imports_by_ns.insert(ns.clone(), emitted.external_imports);
          cow_imports_by_ns.insert(ns.clone(), emitted.external_cow_imports);
          impl_imports_by_ns.insert(ns.clone(), emitted.external_impl_method_imports);
          match emitted.outcome {
            Ok(emitted_mod) => {
              module_errors.remove(&ns);
              results.insert(ns, emitted_mod);
            }
            Err(errs) => {
              results.remove(&ns);
              module_errors.insert(ns, errs);
            }
          }
        }
      }
    }
  }

  let mut all_errors: Vec<String> = module_errors.into_values().flatten().collect();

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
  for (ns, ext_cow_imports) in &cow_imports_by_ns {
    for (dep_ns, dep_defs) in ext_cow_imports {
      if dep_ns.as_ref() == CORE_NS {
        continue;
      }
      if let Some(dep_emitted) = emitted_by_ns.get(dep_ns) {
        for dep_def in dep_defs {
          if !dep_emitted.contains(dep_def) {
            all_errors.push(format!(
              "{ns}: imports `{dep_ns}/{dep_def}$cow` which was omitted by JavaScript target validation"
            ));
          }
        }
      }
    }
  }
  for (ns, ext_impl_imports) in &impl_imports_by_ns {
    for (dep_ns, impl_methods) in ext_impl_imports {
      if dep_ns.as_ref() == CORE_NS {
        continue;
      }
      if let Some(dep_emitted) = emitted_by_ns.get(dep_ns) {
        for (impl_def, _) in impl_methods {
          if !dep_emitted.contains(impl_def) {
            all_errors.push(format!(
              "{ns}: imports `{dep_ns}/{impl_def}` which was omitted by JavaScript target validation"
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
  let pre_audit = if options.strict_audit {
    Some(pre_opt_audit_reachable_defs(&pruned_program, &entry_roots)?)
  } else {
    None
  };
  let _ = calcit_core::typed_ir_opt::optimize_typed_program(&mut pruned_program);
  let sroa_opt_flags = opt_sroa::optimize_typed_program_for_js(&mut pruned_program);
  let reachable_defs = collect_reachable_typed_defs(&pruned_program, &entry_roots);
  if let Some(findings) = pre_audit {
    finish_post_opt_reachable_js_lint(&pruned_program, &reachable_defs, findings)?;
  }
  let unreached_wasm_imports = collect_unreached_wasm_imports(
    &pruned_program,
    init_ns,
    init_def,
    reload_target.as_ref().map(|(r_ns, r_def, _)| (*r_ns, *r_def)),
  );
  let modules = emit_typed_modules_to_js_internal(
    &pruned_program,
    options,
    &sroa_opt_flags,
    Some(&unreached_wasm_imports),
    Some(&reachable_defs),
    true,
  )?;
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
  for ns in reachability::topo_sort_impl_modules(&pruned_program, init_ns, reload_target.as_ref().map(|(r_ns, _, _)| *r_ns)) {
    let dep_file = format!("./{}.mjs", mangle_file_stem(&ns));
    let _ = writeln!(impl_imports, "import {};", js_string(&dep_file));
  }

  // Protect emitted ES modules (especially cross-module `defimpl` side-effect
  // imports) from being tree-shaken when an ancestor `package.json` sets
  // `"sideEffects": false`. Only write `package.json` when none exists or when
  // it matches our own generated marker so we never overwrite a user manifest.
  const GENERATED_JS_OUT_PACKAGE_JSON: &str = "{\n  \"type\": \"module\",\n  \"sideEffects\": true\n}\n";
  let pkg_path = emit_path.join("package.json");
  let can_write_pkg = match std::fs::read_to_string(&pkg_path) {
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
    Ok(existing) => existing == GENERATED_JS_OUT_PACKAGE_JSON,
    Err(_) => false,
  };
  if can_write_pkg {
    planned_writes.push((pkg_path.clone(), GENERATED_JS_OUT_PACKAGE_JSON.as_bytes().to_vec()));
    active_files.insert(pkg_path);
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

#[derive(Clone)]
pub(super) struct RecurTarget {
  fixed_params: Vec<(String, bool)>,
  rest_param: Option<String>,
  linear_slots: Vec<Option<linear_loop::LinearParamSlot>>,
}

impl RecurTarget {
  fn contains_ident(&self, ident: &str) -> bool {
    self.fixed_params.iter().any(|(n, _)| n == ident)
      || self.rest_param.as_deref() == Some(ident)
      || self.linear_slots.iter().flatten().any(|slot| slot.own_flag_ident == ident)
  }

  fn has_linear_slots(&self) -> bool {
    self.linear_slots.iter().any(Option::is_some)
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnboxedListKind {
  BoolU8,
  Float64,
  Int32,
  UInt8,
}

impl UnboxedListKind {
  pub(super) fn js_ctor(self) -> &'static str {
    match self {
      Self::BoolU8 | Self::UInt8 => "Uint8Array",
      Self::Float64 => "Float64Array",
      Self::Int32 => "Int32Array",
    }
  }
}

pub(super) struct EmitContext<'a> {
  program: &'a TypedProgram,
  multi_module: bool,
  current_module_only: Option<Arc<str>>,
  current_ns: Arc<str>,
  current_owner: String,
  js_module_imports: BTreeSet<String>,
  external_imports: BTreeMap<Arc<str>, BTreeSet<Arc<str>>>,
  external_cow_imports: BTreeMap<Arc<str>, BTreeSet<Arc<str>>>,
  external_impl_method_imports: ExternalImplMethodImports,
  side_effect_imports: BTreeSet<Arc<str>>,
  devirt: DevirtIndex,
  errors: Vec<String>,
  tmp_counter: usize,
  /// Per-definition deterministic counter for named lambda function expressions
  /// (`<sanitized_owner>$fn_<counter>`).
  lambda_counter: usize,
  /// Active tail-recursion parameter metadata for the innermost `TypedFn` loop, if any.
  recur_params: Option<RecurTarget>,
  /// Local bindings introduced inside the current loop body that hold a linearly transferred
  /// container from `recur_params.linear_slots[slot_idx]`, preserving ownership across `recur`.
  linear_transferred: BTreeMap<(Arc<str>, u16), usize>,
  /// Lexical bindings currently in scope in enclosing blocks/functions, used to
  /// avoid JS Temporal Dead Zone errors when `let` shadows an outer name.
  in_scope: HashSet<String>,
  /// Per-local `(sym, idx)` JS identifier overrides used when an inner binding
  /// shadows an active tail-`recur` loop parameter.
  local_renames: BTreeMap<(Arc<str>, u16), String>,
  /// Same-module definitions referenced while shadowed by a local binding.
  self_aliases: BTreeSet<Arc<str>>,
  /// Function-scoped hoisted `let $mv_N;` temporaries allocated by inline single-lookup
  /// expression fast paths (`(($mv_N = m.get(k)) !== undefined ? $mv_N : fb)`).
  hoisted_temps: Option<Vec<String>>,
  /// Conservative upper bound `B >= 0` (`B <= 9_007_199_254_740_991`) on `|val|` for
  /// intra-function proven safe-integer locals.
  local_int_bounds: HashMap<(Arc<str>, u16), i64>,
  /// Conservative upper bound `B >= 0` on `|val|` for fields of non-mutated locals initialized
  /// directly from a `StructConstruct` (enabling SROA scalarized loop-init bounds).
  local_struct_field_int_bounds: HashMap<(Arc<str>, u16), HashMap<Arc<str>, i64>>,
  /// Locals proven to hold a guaranteed JS boolean (`true` or `false`).
  proven_bool_locals: HashSet<(Arc<str>, u16)>,
  /// Whole-program set of top-level functions proven to always return a freshly allocated
  /// unaliased container (`List`, `Map`, or `Set`).
  returns_fresh_coll: HashSet<(Arc<str>, Arc<str>)>,
  /// Whole-program map of top-level `List<Number>` functions whose returned elements are
  /// all proven safe integers with `|elem| <= B`.
  returns_int_elem_list: HashMap<(Arc<str>, Arc<str>), i64>,
  /// Whole-program map of top-level `List` builder functions whose returned elements all come
  /// from parameter index `param_idx` (e.g. `make-number-list(n, val)` -> `1`).
  returns_param_fill_list: HashMap<(Arc<str>, Arc<str>), usize>,
  /// Local `List<Number>` variables whose elements are proven safe integers with `|elem| <= B`.
  local_int_elem_lists: HashMap<(Arc<str>, u16), i64>,
  /// Local numeric variables proven to satisfy `val <= U` (e.g. after an array-length loop
  /// bounded by `val` completes without `RangeError`, `val <= 4_294_967_295`).
  local_numeric_upper_bounds: HashMap<(Arc<str>, u16), i64>,
  /// Local variables initialized from a fresh unaliased container (tracked for `$own = true`).
  fresh_coll_locals: HashSet<(Arc<str>, u16)>,
  /// Whole-program map of top-level functions that emit a `<js_name>$cow(..., $own_in)` companion.
  cow_companions: HashMap<(Arc<str>, Arc<str>), linear_loop::CowCompanionInfo>,
  /// Maps a single-use unmutated local `(sym, idx)` to the JS boolean identifier tracking its runtime COW ownership.
  local_own_flags: HashMap<(Arc<str>, u16), String>,
  /// True while emitting the body of a `<js_name>$cow` companion so `StmtTarget::Return` writes `$cowState.own`.
  cow_return_mode: bool,
  /// Non-escaping fixed-length linear homogeneous scalar `List` locals backed by JS TypedArrays.
  unboxed_list_locals: HashMap<(Arc<str>, u16), UnboxedListKind>,
  /// In directory-bundle mode (`emit_typed_js_to_dir`), unreferenced `WasmImport`
  /// definitions emit a throwing stub so unrelated host imports in the same
  /// namespace do not block JS compilation of static-core entrypoints.
  unreached_wasm_imports: Option<&'a HashSet<(Arc<str>, Arc<str>)>>,
  reachable_defs: Option<&'a BTreeSet<(Arc<str>, Arc<str>)>>,
  skipped_unreachable_defs: Option<&'a HashSet<(Arc<str>, Arc<str>)>>,
  sroa_opt_flags: Option<&'a DefOptFlagsMap>,
  current_def_name: Option<Arc<str>>,
  current_def_opts: BTreeSet<JsOptFlag>,
  def_metadata: BTreeMap<Arc<str>, EmittedDefMetadata>,
  source_map: crate::emit_js::source_map::SourceMapBuilder,
  active_fn_map: Option<FnSourceMapScope>,
  tracked_out_bytes: usize,
  tracked_out_lines: usize,
}

pub(super) struct FnSourceMapScope {
  def_ns: Arc<str>,
  def_name: Arc<str>,
  source_name: String,
  source_content: String,
  symbol_name: String,
  default_orig_line: usize,
  coord_map: Option<crate::emit_js::source_map::CirruCoordLineMap>,
  line_positions: Vec<Option<(usize, usize)>>,
  tracked_body_bytes: usize,
  tracked_body_lines: usize,
}

impl FnSourceMapScope {
  pub(super) fn new(
    def_ns: Arc<str>,
    def_name: Arc<str>,
    source_name: String,
    source_content: String,
    symbol_name: String,
    default_orig_line: usize,
    coord_map: Option<crate::emit_js::source_map::CirruCoordLineMap>,
  ) -> Self {
    Self {
      def_ns,
      def_name,
      source_name,
      source_content,
      symbol_name,
      default_orig_line,
      coord_map,
      line_positions: Vec::new(),
      tracked_body_bytes: 0,
      tracked_body_lines: 0,
    }
  }

  fn current_body_line(&mut self, body_out: &str) -> usize {
    if body_out.len() < self.tracked_body_bytes || !body_out.is_char_boundary(self.tracked_body_bytes) {
      self.tracked_body_bytes = 0;
      self.tracked_body_lines = 0;
    }
    if body_out.len() > self.tracked_body_bytes {
      let split_crlf = self.tracked_body_bytes > 0
        && body_out.as_bytes()[self.tracked_body_bytes - 1] == b'\r'
        && body_out.as_bytes()[self.tracked_body_bytes] == b'\n';
      let delta = &body_out[self.tracked_body_bytes..];
      let added = crate::emit_js::source_map::js_line_slices(delta).len() - 1;
      self.tracked_body_lines += if split_crlf { added.saturating_sub(1) } else { added };
      self.tracked_body_bytes = body_out.len();
    }
    self.tracked_body_lines
  }

  fn resolve_location(&self, loc: &calcit_core::calcit::NodeLocation) -> Option<(usize, usize)> {
    if loc.ns != self.def_ns || loc.def != self.def_name {
      return None;
    }
    self.coord_map.as_ref()?.lookup(&loc.coord)
  }

  fn fill_unmapped_lines(&mut self, start_line: usize, end_line: usize, pos: (usize, usize)) {
    if end_line > self.line_positions.len() {
      self.line_positions.resize(end_line, None);
    }
    for slot in &mut self.line_positions[start_line..end_line] {
      if slot.is_none() {
        *slot = Some(pos);
      }
    }
  }

  pub(super) fn finish(
    self,
    fn_header_line: usize,
    hoisted_line: Option<usize>,
    body_start_line: usize,
    body_out: &str,
    closing_and_wrapper_start: usize,
    closing_and_wrapper_text: &str,
  ) -> crate::emit_js::source_map::ExplicitLineMapping {
    use crate::emit_js::source_map::{ExplicitLineMapping, ExplicitLinePoint, js_line_slices};

    let mut points = Vec::new();
    points.push(ExplicitLinePoint {
      generated_line: fn_header_line,
      generated_indent_utf16: 0,
      original_line: self.default_orig_line,
      original_column: 0,
      symbol_name: Some(self.symbol_name),
    });
    if let Some(hl) = hoisted_line {
      points.push(ExplicitLinePoint {
        generated_line: hl,
        generated_indent_utf16: 2,
        original_line: self.default_orig_line,
        original_column: 0,
        symbol_name: None,
      });
    }
    let body_slices = js_line_slices(body_out);
    let body_line_count = if body_slices.last() == Some(&"") {
      body_slices.len().saturating_sub(1)
    } else {
      body_slices.len()
    };
    for (offset, line) in body_slices.iter().take(body_line_count).enumerate() {
      let (orig_line, orig_col) = self
        .line_positions
        .get(offset)
        .copied()
        .flatten()
        .unwrap_or((self.default_orig_line, 0));
      let indent_utf16 = line[..line.len() - line.trim_start().len()].encode_utf16().count();
      points.push(ExplicitLinePoint {
        generated_line: body_start_line + offset,
        generated_indent_utf16: indent_utf16,
        original_line: orig_line,
        original_column: orig_col,
        symbol_name: None,
      });
    }
    let tail_slices = js_line_slices(closing_and_wrapper_text);
    let tail_count = if tail_slices.last() == Some(&"") {
      tail_slices.len().saturating_sub(1)
    } else {
      tail_slices.len()
    };
    for (offset, line) in tail_slices.iter().take(tail_count).enumerate() {
      let indent_utf16 = line[..line.len() - line.trim_start().len()].encode_utf16().count();
      points.push(ExplicitLinePoint {
        generated_line: closing_and_wrapper_start + offset,
        generated_indent_utf16: indent_utf16,
        original_line: self.default_orig_line,
        original_column: 0,
        symbol_name: None,
      });
    }
    ExplicitLineMapping {
      source_name: self.source_name,
      source_content: self.source_content,
      points,
    }
  }
}

impl<'a> EmitContext<'a> {
  fn new(program: &'a TypedProgram, multi_module: bool, current_module_only: Option<Arc<str>>) -> Self {
    let current_ns = current_module_only.clone().unwrap_or_else(|| Arc::from(""));
    let returns_fresh_coll = linear_loop::analyze_fresh_return_fns(program);
    let cow_companions = linear_loop::analyze_cow_companions(program);
    let (returns_int_elem_list, returns_param_fill_list) = expr::analyze_int_elem_list_fns(program);
    Self {
      program,
      multi_module,
      current_module_only,
      current_ns,
      current_owner: String::new(),
      js_module_imports: BTreeSet::new(),
      external_imports: BTreeMap::new(),
      external_cow_imports: BTreeMap::new(),
      external_impl_method_imports: BTreeMap::new(),
      side_effect_imports: BTreeSet::new(),
      devirt: DevirtIndex::build(program),
      errors: Vec::new(),
      tmp_counter: 0,
      lambda_counter: 0,
      recur_params: None,
      linear_transferred: BTreeMap::new(),
      in_scope: HashSet::new(),
      local_renames: BTreeMap::new(),
      self_aliases: BTreeSet::new(),
      hoisted_temps: None,
      local_int_bounds: HashMap::new(),
      local_struct_field_int_bounds: HashMap::new(),
      proven_bool_locals: HashSet::new(),
      returns_fresh_coll,
      returns_int_elem_list,
      returns_param_fill_list,
      local_int_elem_lists: HashMap::new(),
      local_numeric_upper_bounds: HashMap::new(),
      fresh_coll_locals: HashSet::new(),
      cow_companions,
      local_own_flags: HashMap::new(),
      cow_return_mode: false,
      unboxed_list_locals: HashMap::new(),
      unreached_wasm_imports: None,
      reachable_defs: None,
      skipped_unreachable_defs: None,
      sroa_opt_flags: None,
      current_def_name: None,
      current_def_opts: BTreeSet::new(),
      def_metadata: BTreeMap::new(),
      source_map: crate::emit_js::source_map::SourceMapBuilder::default(),
      active_fn_map: None,
      tracked_out_bytes: 0,
      tracked_out_lines: 0,
    }
  }

  pub(super) fn record_opt(&mut self, flag: JsOptFlag) {
    if self.current_def_name.is_some() {
      self.current_def_opts.insert(flag);
    }
  }

  pub(super) fn body_line_before(&mut self, body_out: &str) -> Option<usize> {
    self.active_fn_map.as_mut().map(|scope| scope.current_body_line(body_out))
  }

  pub(super) fn record_stmt_location(
    &mut self,
    start_line: Option<usize>,
    body_out: &str,
    location: Option<&calcit_core::calcit::NodeLocation>,
  ) {
    let (Some(start), Some(loc), Some(scope)) = (start_line, location, self.active_fn_map.as_mut()) else {
      return;
    };
    let end = scope.current_body_line(body_out);
    if let Some(pos) = scope.resolve_location(loc) {
      scope.fill_unmapped_lines(start, end.max(start + 1), pos);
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
      mangle_local_sym(sym)
    }
  }

  fn fresh_tmp(&mut self, prefix: &str) -> String {
    let id = self.tmp_counter;
    self.tmp_counter += 1;
    format!("${prefix}_{id}")
  }

  pub(super) fn next_lambda_name(&mut self) -> Option<String> {
    if self.current_owner.is_empty() {
      return None;
    }
    let id = self.lambda_counter;
    self.lambda_counter += 1;
    Some(format!("{}$fn_{id}", mangle::mangle_lambda_owner(&self.current_owner)))
  }

  fn try_alloc_hoisted_temp(&mut self, prefix: &str) -> Option<String> {
    if self.hoisted_temps.is_some() {
      let tmp = self.fresh_tmp(prefix);
      if let Some(temps) = &mut self.hoisted_temps {
        temps.push(tmp.clone());
      }
      Some(tmp)
    } else {
      None
    }
  }

  pub(super) fn push_error(&mut self, msg: impl Into<String>) {
    self.errors.push(format!("{}: {}", self.current_owner, msg.into()));
  }

  pub(super) fn site_arg_suffix(&self) -> String {
    if self.current_owner.is_empty() {
      String::new()
    } else {
      format!(", {}", js_string(&self.current_owner))
    }
  }

  pub(super) fn non_exhaustive_match_err_js(&self, scrut_tmp: &str) -> String {
    if self.current_owner.is_empty() {
      format!("new Error(`Non-exhaustive match on tag: ${{{scrut_tmp}?.tag}}`)")
    } else {
      let suffix = js_string(&format!(" ({})", self.current_owner));
      format!("new Error(\"Non-exhaustive match on tag: \" + ({scrut_tmp}?.tag) + {suffix})")
    }
  }

  fn is_def_guaranteed_emitted(&self, ns: &Arc<str>, def: &Arc<str>) -> bool {
    if !self.program.modules.get(ns).is_some_and(|m| m.defs.contains_key(def)) {
      return false;
    }
    if self
      .skipped_unreachable_defs
      .is_some_and(|skipped| skipped.contains(&(ns.clone(), def.clone())))
    {
      return false;
    }
    self
      .reachable_defs
      .is_none_or(|reached| reached.contains(&(ns.clone(), def.clone())))
  }

  fn define_impl_method_ident(&self, ns: &Arc<str>, impl_def: &Arc<str>, method: &str) -> String {
    if self.current_module_only.is_some() || !self.multi_module {
      mangle_impl_method_ident(impl_def, method)
    } else {
      mangle_qualified_impl_method_ident(ns, impl_def, method)
    }
  }

  fn ref_impl_method_ident(&mut self, ns: &Arc<str>, impl_def: &Arc<str>, method: &str) -> String {
    if let Some(current_ns) = &self.current_module_only {
      if current_ns.as_ref() == ns.as_ref() {
        mangle_impl_method_ident(impl_def, method)
      } else {
        self
          .external_impl_method_imports
          .entry(ns.clone())
          .or_default()
          .insert((impl_def.clone(), Arc::from(method)));
        mangle_qualified_impl_method_ident(ns, impl_def, method)
      }
    } else if self.multi_module {
      mangle_qualified_impl_method_ident(ns, impl_def, method)
    } else {
      mangle_impl_method_ident(impl_def, method)
    }
  }

  pub(super) fn cow_companion_ident(&mut self, ns: &Arc<str>, def: &Arc<str>) -> String {
    if let Some(current_ns) = &self.current_module_only {
      if current_ns.as_ref() == ns.as_ref() {
        format!("{}$cow", mangle_ident(def))
      } else if self.program.modules.contains_key(ns.as_ref()) {
        self.external_cow_imports.entry(ns.clone()).or_default().insert(def.clone());
        format!("{}$cow", mangle_qualified_ident(ns, def))
      } else {
        self.push_error(format!("unsupported reference `{ns}/{def}$cow` in typed-ir JS codegen"));
        "undefined".to_owned()
      }
    } else if self.multi_module {
      format!("{}$cow", mangle_qualified_ident(ns, def))
    } else {
      format!("{}$cow", mangle_ident(def))
    }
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
