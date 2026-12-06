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

/// Configuration options for [`emit_typed_program_to_js_with_options`] and
/// [`emit_typed_modules_to_js`].
#[derive(Clone, Debug)]
pub struct TypedJsEmitOptions {
  /// When `true` (default), run [`audit_static_core_ir`] first and reject any
  /// program that still contains `Dynamic` types or `Opaque` expressions.
  ///
  /// Note: even when `strict_audit` is `false`, `TypedExprKind::Opaque` nodes
  /// and unsupported procs always return explicit errors instead of emitting
  /// broken JavaScript.
  pub strict_audit: bool,
  /// When `true` (default), prepend the minimal pure-JS runtime helper preamble
  /// so the emitted ES module can execute standalone under Node.js or browsers.
  pub include_runtime_preamble: bool,
}

impl Default for TypedJsEmitOptions {
  fn default() -> Self {
    Self {
      strict_audit: true,
      include_runtime_preamble: true,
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
  if options.strict_audit {
    check_static_core_audit(program)?;
  }

  let mut results = BTreeMap::new();
  let mut all_errors = Vec::new();

  for (ns, module) in &program.modules {
    let mut ctx = EmitContext::new(program, false, Some(ns.clone()));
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

/// Emit a [`TypedProgram`] into per-namespace `.mjs` files plus a `main.mjs`
/// entry runner inside `emit_path`, returning the written file paths in
/// deterministic order.
pub fn emit_typed_js_to_dir(
  program: &TypedProgram,
  init_ns: &str,
  init_def: &str,
  emit_path: &Path,
  options: &TypedJsEmitOptions,
) -> Result<Vec<PathBuf>, Vec<String>> {
  let modules = emit_typed_modules_to_js(program, options)?;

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

  std::fs::create_dir_all(emit_path).map_err(|e| {
    vec![format!(
      "failed to prepare JavaScript output directory {}: {e}",
      emit_path.display()
    )]
  })?;

  let mut written = Vec::with_capacity(modules.len() + 1);
  for (ns, js_code) in &modules {
    let file_path = emit_path.join(format!("{}.mjs", mangle_file_stem(ns)));
    std::fs::write(&file_path, js_code).map_err(|e| vec![format!("failed to write {}: {e}", file_path.display())])?;
    written.push(file_path);
  }

  let entry_stem = mangle_file_stem(init_ns);
  if entry_stem != "main" {
    let entry_ident = mangle_ident(init_def);
    let invoke = match &entry_def.kind {
      TypedDefKind::Function(_) => "const __result = __calcit_entry();\n",
      _ => "const __result = __calcit_entry;\n",
    };
    let mut impl_imports = String::new();
    for (ns, module) in &program.modules {
      if ns.as_ref() == init_ns {
        continue;
      }
      if module.defs.values().any(|d| matches!(d.kind, TypedDefKind::ImplDef(_))) {
        let dep_file = format!("./{}.mjs", mangle_file_stem(ns));
        let _ = writeln!(impl_imports, "import {};", js_string(&dep_file));
      }
    }
    let runner_js = format!(
      "// Calcit Typed Core IR — entry runner for {init_ns}/{init_def}\n\
       {impl_imports}\
       import {{ {entry_ident} as __calcit_entry }} from {};\n\n\
       {invoke}\
       if (__result !== undefined) {{\n\
       \x20\x20console.log(__result);\n\
       }}\n",
      js_string(&format!("./{entry_stem}.mjs")),
    );
    let runner_path = emit_path.join("main.mjs");
    std::fs::write(&runner_path, runner_js).map_err(|e| vec![format!("failed to write {}: {e}", runner_path.display())])?;
    written.push(runner_path);
  }

  Ok(written)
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
      emit_function_def(&js_name, typed_fn, ctx, out);
    }
    TypedDefKind::ImplDef(impl_def) => {
      emit_impl_def(def, &js_name, impl_def, ctx, out);
    }
    TypedDefKind::GlobalRef { init, .. } => {
      let init_js = emit_expr(init, ctx);
      let _ = writeln!(out, "export const {js_name} = {{ __kind: \"ref\", value: {init_js} }};");
    }
    TypedDefKind::Const(expr) => {
      let expr_js = emit_expr(expr, ctx);
      let _ = writeln!(out, "export const {js_name} = {expr_js};");
    }
  }
}

fn emit_function_def(js_name: &str, typed_fn: &TypedFn, ctx: &mut EmitContext<'_>, out: &mut String) {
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
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::SetLiteral { elements, .. } => elements.iter().any(expr_has_recur),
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
    TypedExprKind::ListLiteral { elements, .. } => {
      let elems_js: Vec<String> = elements.iter().map(|e| emit_expr(e, ctx)).collect();
      format!("[{}]", elems_js.join(", "))
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      if entries.is_empty() {
        "new Map()".to_owned()
      } else {
        let pairs: Vec<String> = entries
          .iter()
          .map(|(k, v)| format!("[{}, {}]", emit_expr(k, ctx), emit_expr(v, ctx)))
          .collect();
        format!("new Map([{}])", pairs.join(", "))
      }
    }
    TypedExprKind::SetLiteral { elements, .. } => {
      if elements.is_empty() {
        "new Set()".to_owned()
      } else {
        let elems_js: Vec<String> = elements.iter().map(|e| emit_expr(e, ctx)).collect();
        format!("new Set([{}])", elems_js.join(", "))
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
    "JsString" => "Object.freeze({ __kind: \"struct-def\", name: \"calcit.core/JsString\", fields: [\"value\"] })".to_owned(),
    "JsCallable" => "Object.freeze({ __kind: \"struct-def\", name: \"calcit.core/JsCallable\", fields: [] })".to_owned(),
    "inc" => "(($x) => $x + 1)".to_owned(),
    "dec" => "(($x) => $x - 1)".to_owned(),
    "negate" => "(($x) => -$x)".to_owned(),
    "abs" => "Math.abs".to_owned(),
    "identity" => "(($x) => $x)".to_owned(),
    "deref" => "(($r) => $r.value)".to_owned(),
    "str" | "to-string" => "$toStr".to_owned(),
    "count" => "$count".to_owned(),
    "empty?" => "$isEmpty".to_owned(),
    "first" => "$first".to_owned(),
    "last" => "$listLast".to_owned(),
    "rest" => "$rest".to_owned(),
    "nth" => "$nth".to_owned(),
    "get" => "$get".to_owned(),
    "concat" => "((...$xs) => [].concat(...$xs))".to_owned(),
    "slice" => "$slice".to_owned(),
    "map" => "$map".to_owned(),
    "filter" => "$filter".to_owned(),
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
    ("deref", [r]) => format!("({r}).value"),
    ("Some", [v]) => format!("$some({v})"),
    ("Ok", [v]) => format!("$ok({v})"),
    ("Err", [e]) => format!("$err({e})"),
    ("identity", [x]) => format!("({x})"),
    ("constantly", [x]) => format!("(($v) => () => $v)({x})"),
    ("inc", [x]) => format!("(({x}) + 1)"),
    ("dec", [x]) => format!("(({x}) - 1)"),
    ("negate", [x]) => format!("(-({x}))"),
    ("abs", [x]) => format!("Math.abs({x})"),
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
    (">", [a, b]) => format!("(({a}) > ({b}))"),
    ("<=" | "&<=", [a, b]) => format!("(({a}) <= ({b}))"),
    (">=" | "&>=", [a, b]) => format!("(({a}) >= ({b}))"),
    ("str", []) => "\"\"".to_owned(),
    ("str" | "to-string", [x]) => format!("$toStr({x})"),
    ("str", xs) => {
      let parts: Vec<String> = xs.iter().map(|x| format!("$toStr({x})")).collect();
      format!("({})", parts.join(" + "))
    }
    ("str-spaced" | "&str-spaced", xs) => format!("$strSpaced({})", xs.join(", ")),
    ("join" | "join-str" | "join-string", [xs, sep]) => format!("({xs}).map($toStr).join({sep})"),
    ("subs", [s, start]) => format!("Array.from({s}).slice({start}).join(\"\")"),
    ("subs", [s, start, end]) => format!("Array.from({s}).slice({start}, {end}).join(\"\")"),
    ("count", [x]) => format!("$count({x})"),
    ("empty?", [x]) => format!("$isEmpty({x})"),
    ("first", [x]) => format!("$first({x})"),
    ("last", [xs]) => format!("$listLast({xs})"),
    ("rest", [x]) => format!("$rest({x})"),
    ("butlast", [xs]) => format!("({xs}).slice(0, -1)"),
    ("reverse", [xs]) => format!("[...({xs})].reverse()"),
    ("nth", [x, idx]) => format!("$nth({x}, {idx})"),
    ("get", [m, k]) => format!("$get({m}, {k})"),
    ("assoc", [coll, rest @ ..]) if !rest.is_empty() => format!("$assoc({coll}, {})", rest.join(", ")),
    ("dissoc", [coll, rest @ ..]) if !rest.is_empty() => format!("$dissoc({coll}, {})", rest.join(", ")),
    ("contains?", [coll, k]) => format!("$contains({coll}, {k})"),
    ("includes?", [coll, v]) => format!("$includes({coll}, {v})"),
    ("concat", []) => "[]".to_owned(),
    ("concat", xs) => format!("[].concat({})", xs.join(", ")),
    ("slice" | "&slice-list" | "&slice-string", [xs, start]) => format!("$slice({xs}, {start}, $none)"),
    ("slice" | "&slice-list" | "&slice-string", [xs, start, end]) => format!("$slice({xs}, {start}, {end})"),
    ("&list:map", [xs, f]) => format!("({xs}).map(($item) => ({f})($item))"),
    ("&list:filter", [xs, f]) => format!("({xs}).filter(($item) => Boolean(({f})($item)))"),
    ("&set:map", [xs, f]) => format!("$setMap({xs}, {f})"),
    ("&set:filter", [xs, f]) => format!("$setFilter({xs}, {f})"),
    ("&map:map", [xs, f]) => format!("$mapMap({xs}, {f})"),
    ("&map:filter", [xs, f]) => format!("$mapFilter({xs}, {f})"),
    ("map", [xs, f]) => format!("$map({xs}, {f})"),
    ("filter", [xs, f]) => format!("$filter({xs}, {f})"),
    ("map-indexed", [xs, f]) => format!("({xs}).map(($item, $idx) => ({f})($idx, $item))"),
    ("zip-with", [xs, ys, f]) => format!("$zipWith({xs}, {ys}, {f})"),
    ("reduce", [xs, init, f]) => format!("({xs}).reduce(($acc, $item) => ({f})($acc, $item), {init})"),
    ("any?", [xs, f]) => format!("$any({xs}, {f})"),
    ("every?", [xs, f]) => format!("$every({xs}, {f})"),
    ("distinct", [xs]) => format!("$listDistinct({xs})"),
    ("option:some?", [opt]) => format!("(({opt}).tag === \"some\")"),
    ("option:none?", [opt]) => format!("(({opt}).tag === \"none\")"),
    ("option:unwrap", [opt]) => format!("$optionUnwrap({opt})"),
    ("option:unwrap-or", [opt, fb]) => format!("$optionUnwrapOr({opt}, {fb})"),
    ("option:map", [opt, f]) => format!("$optionMap({opt}, {f})"),
    ("result:ok?", [res]) => format!("(({res}).tag === \"ok\")"),
    ("result:err?", [res]) => format!("(({res}).tag === \"err\")"),
    ("result:unwrap", [res]) => format!("$resultUnwrap({res})"),
    ("result:unwrap-or", [res, fb]) => format!("$resultUnwrapOr({res}, {fb})"),
    ("result:map", [res, f]) => format!("$resultMap({res}, {f})"),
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
    NativeNumberDisplayBy => check_binary(proc, &emitted, ctx, |a, base| format!("({a}).toString({base})")),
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
    NativeStr | TurnString => check_unary(proc, &emitted, ctx, |a| format!("$toStr({a})")),
    NativeStrCompare => check_binary(proc, &emitted, ctx, |a, b| format!("$compare({a}, {b})")),
    NativeStrCount => check_unary(proc, &emitted, ctx, |a| format!("Array.from({a}).length")),
    NativeStrUtf8ByteCount => check_unary(proc, &emitted, ctx, |a| format!("$utf8ByteCount({a})")),
    NativeStrEmpty => check_unary(proc, &emitted, ctx, |a| format!("(({a}).length === 0)")),
    NativeStrContains => check_binary(proc, &emitted, ctx, |s, idx| format!("$strContains({s}, {idx})")),
    NativeStrIncludes => check_binary(proc, &emitted, ctx, |s, sub| format!("({s}).includes({sub})")),
    StartsWith => check_binary(proc, &emitted, ctx, |s, p| format!("({s}).startsWith({p})")),
    EndsWith => check_binary(proc, &emitted, ctx, |s, p| format!("({s}).endsWith({p})")),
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
    Split => check_binary(proc, &emitted, ctx, |s, sep| format!("({s}).split({sep})")),
    SplitLines => check_unary(proc, &emitted, ctx, |s| format!("({s}).split(/\\r?\\n/)")),
    NativeStrReplace => check_ternary(proc, &emitted, ctx, |s, from, to| format!("({s}).replaceAll({from}, {to})")),
    NativeStrSlice => match emitted.as_slice() {
      [s, start] => format!("Array.from({s}).slice({start}).join(\"\")"),
      [s, start, end] => format!("Array.from({s}).slice({start}, {end}).join(\"\")"),
      _ => {
        ctx.push_error(format!("proc `{proc}` expects 2 or 3 arguments, got {}", emitted.len()));
        "undefined".to_owned()
      }
    },
    NativeStrFindIndex => check_binary(proc, &emitted, ctx, |s, sub| format!("({s}).indexOf({sub})")),
    NativeStrFirst => check_unary(proc, &emitted, ctx, |s| format!("$strFirst({s})")),
    NativeStrRest => check_unary(proc, &emitted, ctx, |s| format!("Array.from({s}).slice(1).join(\"\")")),
    NativeStrNth => check_binary(proc, &emitted, ctx, |s, idx| format!("$strNth({s}, {idx})")),
    IsBlank => check_unary(proc, &emitted, ctx, |s| format!("(({s}).trim().length === 0)")),
    NativeJsStrToUpperCase => check_unary(proc, &emitted, ctx, |s| format!("({s}).toUpperCase()")),
    NativeJsStrToLowerCase => check_unary(proc, &emitted, ctx, |s| format!("({s}).toLowerCase()")),
    ParseFloat => check_unary(proc, &emitted, ctx, |s| format!("Number.parseFloat({s})")),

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
    NativeListReverse => check_unary(proc, &emitted, ctx, |xs| format!("[...({xs})].reverse()")),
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
    NativeListIncludes => check_binary(proc, &emitted, ctx, |xs, item| format!("({xs}).some(($el) => $eq($el, {item}))")),
    NativeListFoldl | Foldl => check_ternary(proc, &emitted, ctx, |xs, init, f| {
      format!("({xs}).reduce(($acc, $item) => ({f})($acc, $item), {init})")
    }),
    NativeListFoldlShortcut => {
      if emitted.len() != 4 {
        ctx.push_error(format!("proc `{proc}` expects 4 arguments, got {}", emitted.len()));
        return "undefined".to_owned();
      }
      format!("$listFoldlShortcut({}, {}, {}, {})", emitted[0], emitted[1], emitted[2], emitted[3])
    }
    NativeListToSet => check_unary(proc, &emitted, ctx, |xs| format!("new Set({xs})")),
    NativeListRange | Range => format!("$range({})", emitted.join(", ")),
    NativeBufListNew => format!("[{}]", emitted.join(", ")),
    NativeBufListPush => check_binary(proc, &emitted, ctx, |b, x| format!("(({b}).push({x}), {b})")),
    NativeBufListConcat => check_binary(proc, &emitted, ctx, |b, xs| format!("(({b}).push(...({xs})), {b})")),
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
    NativeMapKeys => check_unary(proc, &emitted, ctx, |m| format!("Array.from(({m}).keys())")),
    NativeMapVals => check_unary(proc, &emitted, ctx, |m| format!("Array.from(({m}).values())")),
    NativeMapToList | ToPairs => check_unary(proc, &emitted, ctx, |m| format!("Array.from(({m}).entries())")),
    NativeMapFoldKv => check_ternary(proc, &emitted, ctx, |m, init, f| format!("$mapFoldKv({m}, {init}, {f})")),
    NativeMapDestruct => check_unary(proc, &emitted, ctx, |m| format!("$mapDestruct({m})")),

    // Sets
    Set => format!("new Set([{}])", emitted.join(", ")),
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

    // Nominal struct/enum reflection procs
    NativeStructCount => check_unary(proc, &emitted, ctx, |s| format!("(Object.keys({s}).length - 1)")),
    NativeStructContains => check_binary(proc, &emitted, ctx, |s, k| format!("$structContains({s}, {k})")),
    NativeStructToMap => check_unary(proc, &emitted, ctx, |s| format!("$structToMap({s})")),
    NativeEnumCount => check_unary(proc, &emitted, ctx, |e| format!("({e}).fields.length")),
    NativeEnumNth => check_binary(proc, &emitted, ctx, |e, idx| format!("({e}).fields[{idx}]")),

    // Buffers
    NativeBufferCount => check_unary(proc, &emitted, ctx, |b| format!("({b}).length")),
    NativeBufferFromUtf8 => check_unary(proc, &emitted, ctx, |s| format!("$utf8Encode({s})")),
    NativeBufferToUtf8 => check_unary(proc, &emitted, ctx, |b| format!("$utf8Decode({b})")),

    // Refs
    Ref => check_unary(proc, &emitted, ctx, |v| format!("({{ __kind: \"ref\", value: {v} }})")),
    AtomDeref => check_unary(proc, &emitted, ctx, |r| format!("({r}).value")),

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
    TurnTag => check_unary(proc, &emitted, ctx, |v| format!("Symbol.for(\":\" + $toStr({v}))")),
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
  const vtable = $lookupImpl(receiver, traitName);
  const fn = vtable[method];
  if (typeof fn !== "function") throw new Error(`Missing method ${method} on trait ${traitName}`);
  return fn(receiver, ...args);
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
  if (receiver && receiver.__kind === "ref" && method === "deref" && args.length === 0) {
    return receiver.value;
  }
  if (receiver && receiver.__enum === "calcit.core/Option") {
    switch (method) {
      case "some?": return receiver.tag === "some";
      case "none?": return receiver.tag === "none";
      case "unwrap": return $optionUnwrap(receiver);
      case "unwrap-or": return $optionUnwrapOr(receiver, args[0]);
      case "map": return $optionMap(receiver, args[0]);
    }
  }
  if (receiver && receiver.__enum === "calcit.core/Result") {
    switch (method) {
      case "ok?": return receiver.tag === "ok";
      case "err?": return receiver.tag === "err";
      case "unwrap": return $resultUnwrap(receiver);
      case "unwrap-or": return $resultUnwrapOr(receiver, args[0]);
      case "map": return $resultMap(receiver, args[0]);
    }
  }
  if (Array.isArray(receiver)) {
    switch (method) {
      case "count": return receiver.length;
      case "empty?": return receiver.length === 0;
      case "first": return $listFirst(receiver);
      case "last": return $listLast(receiver);
      case "rest": return receiver.slice(1);
      case "butlast": return receiver.slice(0, -1);
      case "nth":
      case "get": return $nth(receiver, args[0]);
      case "slice": return $slice(receiver, args[0], args.length > 1 ? args[1] : $none);
      case "append": return [...receiver, args[0]];
      case "prepend": return [args[0], ...receiver];
      case "concat": return [].concat(receiver, ...args);
      case "reverse": return [...receiver].reverse();
      case "assoc": return $listAssoc(receiver, args[0], args[1]);
      case "dissoc": return $listDissoc(receiver, args[0]);
      case "contains?": return $listContains(receiver, args[0]);
      case "includes?": return receiver.some(($el) => $eq($el, args[0]));
      case "map": return receiver.map(($item) => args[0]($item));
      case "filter": return receiver.filter(($item) => Boolean(args[0]($item)));
      case "foldl":
      case "reduce": return receiver.reduce(($acc, $item) => args[1]($acc, $item), args[0]);
      case "to-set": return new Set(receiver);
      case "distinct": return $listDistinct(receiver);
      case "sort": return $listSort(receiver, args.length > 0 ? args[0] : $compare);
      case "any?": return $any(receiver, args[0]);
      case "every?": return $every(receiver, args[0]);
    }
  }
  if (receiver instanceof Set) {
    switch (method) {
      case "count": return receiver.size;
      case "empty?": return receiver.size === 0;
      case "includes?": return $setHas(receiver, args[0]);
      case "include": return $setInclude(receiver, ...args);
      case "exclude": return $setExclude(receiver, ...args);
      case "union": return $setUnion(receiver, args[0]);
      case "difference": return $setDiff(receiver, args[0]);
      case "intersection": return $setInter(receiver, args[0]);
      case "to-list": return Array.from(receiver);
      case "map": return $setMap(receiver, args[0]);
      case "filter": return $setFilter(receiver, args[0]);
    }
  }
  if (receiver instanceof Map) {
    switch (method) {
      case "count": return receiver.size;
      case "empty?": return receiver.size === 0;
      case "get": return $mapGet(receiver, args[0]);
      case "contains?": return $mapHas(receiver, args[0]);
      case "includes?": return $mapIncludes(receiver, args[0]);
      case "assoc": return $mapAssoc(receiver, ...args);
      case "dissoc": return $mapDissoc(receiver, ...args);
      case "merge": return $mapMerge(receiver, args[0]);
      case "keys": return Array.from(receiver.keys());
      case "vals": return Array.from(receiver.values());
      case "to-list":
      case "to-pairs": return Array.from(receiver.entries());
      case "map": return $mapMap(receiver, args[0]);
      case "filter": return $mapFilter(receiver, args[0]);
      case "destruct": return $mapDestruct(receiver);
    }
    if (args.length === 0) {
      const key = Symbol.for(":" + method);
      return receiver.has(key) ? $some(receiver.get(key)) : $none;
    }
  }
  if (typeof receiver === "string") {
    switch (method) {
      case "count": return Array.from(receiver).length;
      case "utf8-byte-count": return $utf8ByteCount(receiver);
      case "empty?": return receiver.length === 0;
      case "blank?": return receiver.trim().length === 0;
      case "trim": return args.length === 0 ? receiver.trim() : $strTrim(receiver, args[0]);
      case "split": return receiver.split(args[0]);
      case "split-lines": return receiver.split(/\r?\n/);
      case "starts-with?": return receiver.startsWith(args[0]);
      case "ends-with?": return receiver.endsWith(args[0]);
      case "includes?": return receiver.includes(args[0]);
      case "contains?": return $strContains(receiver, args[0]);
      case "replace": return receiver.replaceAll(args[0], args[1]);
      case "slice": return $slice(receiver, args[0], args.length > 1 ? args[1] : $none);
      case "first": return $strFirst(receiver);
      case "rest": return Array.from(receiver).slice(1).join("");
      case "nth": return $strNth(receiver, args[0]);
      case "find-index": return receiver.indexOf(args[0]);
      case "escape": return JSON.stringify(receiver);
      case "pad-left": return $strPadLeft(receiver, args[0], args[1]);
      case "pad-right": return $strPadRight(receiver, args[0], args[1]);
      case "to-string": return receiver;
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
      case "display-by": return receiver.toString(args[0]);
      case "to-string": return String(receiver);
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

function $resetRef(target, value) {
  target.value = value;
  return value;
}

function $raise(msg) {
  throw new Error($toStr(msg));
}

function $toStr(v) {
  if (v === null) return "nil";
  if (v === undefined) return "unit";
  if (typeof v === "symbol") return Symbol.keyFor(v) ?? v.toString();
  return String(v);
}

function $eq(a, b) {
  if (a === b) return true;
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
    return a.__enum === b.__enum && a.tag === b.tag && $eq(a.fields, b.fields);
  }
  if ("__struct" in a && "__struct" in b) {
    if (a.__struct !== b.__struct) return false;
    const keysA = Object.keys(a);
    const keysB = Object.keys(b);
    if (keysA.length !== keysB.length) return false;
    for (const k of keysA) if (!$eq(a[k], b[k])) return false;
    return true;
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
  const chars = Array.from(s);
  return idx >= 0 && idx < chars.length ? $some(chars[idx]) : $none;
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

function $mapMerge(a, b) {
  const next = new Map(a);
  for (const [k, v] of b) {
    const hit = $mapFindKey(next, k);
    next.set(hit.found ? hit.key : k, v);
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

function $setUnion(a, b) {
  const next = new Set(a);
  for (const x of b) {
    if (!$setHas(next, x)) next.add(x);
  }
  return next;
}

function $setDiff(a, b) {
  const next = new Set();
  for (const x of a) if (!$setHas(b, x)) next.add(x);
  return next;
}

function $setInter(a, b) {
  const next = new Set();
  for (const x of a) if ($setHas(b, x)) next.add(x);
  return next;
}

let $textEncoder = null;
let $textDecoder = null;

function $utf8Encode(s) {
  if (!$textEncoder) $textEncoder = new TextEncoder();
  return $textEncoder.encode(s);
}

function $utf8ByteCount(s) {
  return $utf8Encode(s).length;
}

function $utf8Decode(bytes) {
  if (!$textDecoder) $textDecoder = new TextDecoder();
  return $textDecoder.decode(bytes);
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
  if ($isEnum(v)) return v.fields.length;
  throw new Error(`count unsupported on value: ${$toStr(v)}`);
}

function $isEmpty(v) {
  if (Array.isArray(v)) return v.length === 0;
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

function $nth(v, idx) {
  if (!Number.isInteger(idx) || idx < 0) return $none;
  if (Array.isArray(v)) return idx < v.length ? $some(v[idx]) : $none;
  if (typeof v === "string") return $strNth(v, idx);
  if ($isEnum(v)) return idx < v.fields.length ? $some(v.fields[idx]) : $none;
  return $none;
}

function $get(coll, k) {
  if (coll instanceof Map) return $mapGet(coll, k);
  if (Array.isArray(coll)) return $nth(coll, k);
  return $none;
}

function $assoc(coll, ...args) {
  if (coll instanceof Map) return $mapAssoc(coll, ...args);
  if (Array.isArray(coll) && args.length === 2) return $listAssoc(coll, args[0], args[1]);
  throw new Error("assoc unsupported on receiver");
}

function $dissoc(coll, ...args) {
  if (coll instanceof Map) return $mapDissoc(coll, ...args);
  if (Array.isArray(coll) && args.length === 1) return $listDissoc(coll, args[0]);
  throw new Error("dissoc unsupported on receiver");
}

function $contains(coll, k) {
  if (coll instanceof Map) return $mapHas(coll, k);
  if (Array.isArray(coll)) return $listContains(coll, k);
  if (typeof coll === "string") return $strContains(coll, k);
  if ($isStruct(coll)) return $structContains(coll, k);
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
    let program = TypedProgram { modules };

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
    let program = TypedProgram { modules };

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
}
