//! Module and top-level definition emission (functions, JS FFI functions, impls, and recur/mutation helpers).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::Arc;

use calcit_core::calcit::{CORE_NS, CalcitTypeAnnotation};
use calcit_core::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedJsHostOp, TypedModule, TypedParam,
  TypedProgram, audit_typed_def_for_js,
};

use super::expr::{emit_body_return, emit_expr};
use super::init_order::topo_sort_module_value_defs_checked;
use super::mangle::{is_valid_js_prop_ident, js_obj_literal_key, js_string, mangle_ident, mangle_local};
use super::nominal::{emit_enum_def_js, emit_struct_def_js, emit_trait_def_js, enum_id, struct_id, trait_cmp_key_js, trait_id};
use super::{EmitContext, EmittedDefMetadata, FnSourceMapScope, JsDefSpan, JsOptFlag, RecurTarget};

/// Emit all definitions in a [`TypedModule`] in a declaration-safe order:
/// traits -> structs/enums -> functions -> impls -> topologically ordered constants & global refs.
pub(super) fn emit_module_definitions(module: &TypedModule, ctx: &mut EmitContext<'_>, out: &mut String) -> HashSet<Arc<str>> {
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
    if !is_reachable
      && ctx
        .skipped_unreachable_defs
        .is_some_and(|skipped| skipped.contains(&(def.ns.clone(), def.name.clone())))
    {
      continue;
    }
    let is_unreached_wasm_import = matches!(
      &def.kind,
      TypedDefKind::Function(f) if matches!(f.export_kind, TypedExportKind::WasmImport { .. })
    ) && !is_reachable;
    if !is_reachable && !is_unreached_wasm_import && audit_typed_def_for_js(def, policy_allows_js_ffi).is_err() {
      continue;
    }
    if is_reachable {
      let byte_start = out.len();
      let line_start = ctx.current_generated_line(out);
      ctx.current_def_name = Some(def.name.clone());
      ctx.current_def_opts = ctx
        .sroa_opt_flags
        .and_then(|flags| flags.get(&(def.ns.clone(), def.name.clone())))
        .cloned()
        .unwrap_or_default();
      emit_typed_def(def, ctx, out);
      let opts = std::mem::take(&mut ctx.current_def_opts);
      ctx.current_def_name = None;
      if out.len() > byte_start {
        let byte_end = out.len();
        let line_end = ctx.current_generated_line(out);
        ctx.def_metadata.insert(
          def.name.clone(),
          EmittedDefMetadata {
            js_ident: mangle_ident(&def.name),
            span: JsDefSpan {
              byte_start,
              byte_end,
              line_start,
              line_end,
            },
            optimizations: opts,
          },
        );
        emitted_defs.insert(def.name.clone());
      }
    } else {
      let saved_js_imports = ctx.js_module_imports.clone();
      let saved_ext_imports = ctx.external_imports.clone();
      let saved_ext_impl_imports = ctx.external_impl_method_imports.clone();
      let saved_side_effects = ctx.side_effect_imports.clone();
      let saved_self_aliases = ctx.self_aliases.clone();
      let saved_err_len = ctx.errors.len();
      let saved_sm_len = ctx.source_map.len();
      let saved_tracked_bytes = ctx.tracked_out_bytes;
      let saved_tracked_lines = ctx.tracked_out_lines;
      let saved_out_len = out.len();
      let line_start = ctx.current_generated_line(out);
      ctx.current_def_name = Some(def.name.clone());
      ctx.current_def_opts = ctx
        .sroa_opt_flags
        .and_then(|flags| flags.get(&(def.ns.clone(), def.name.clone())))
        .cloned()
        .unwrap_or_default();
      emit_typed_def(def, ctx, out);
      let opts = std::mem::take(&mut ctx.current_def_opts);
      ctx.current_def_name = None;
      if ctx.errors.len() > saved_err_len {
        ctx.js_module_imports = saved_js_imports;
        ctx.external_imports = saved_ext_imports;
        ctx.external_impl_method_imports = saved_ext_impl_imports;
        ctx.side_effect_imports = saved_side_effects;
        ctx.self_aliases = saved_self_aliases;
        ctx.errors.truncate(saved_err_len);
        ctx.source_map.truncate(saved_sm_len);
        ctx.tracked_out_bytes = saved_tracked_bytes;
        ctx.tracked_out_lines = saved_tracked_lines;
        out.truncate(saved_out_len);
      } else if out.len() > saved_out_len {
        let byte_end = out.len();
        let line_end = ctx.current_generated_line(out);
        ctx.def_metadata.insert(
          def.name.clone(),
          EmittedDefMetadata {
            js_ident: mangle_ident(&def.name),
            span: JsDefSpan {
              byte_start: saved_out_len,
              byte_end,
              line_start,
              line_end,
            },
            optimizations: opts,
          },
        );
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

pub(super) fn emit_typed_def(def: &TypedDef, ctx: &mut EmitContext<'_>, out: &mut String) {
  ctx.current_ns = def.ns.clone();
  ctx.current_owner = format!("{}/{}", def.ns, def.name);
  ctx.lambda_counter = 0;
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
      let full_id = enum_id(enum_def, Some(&def.ns), Some(&def.name));
      for variant in enum_def.variants() {
        if variant.arity() == 0 {
          ctx.record_opt(JsOptFlag::ZeroArityEnumSingleton);
          let v_ident = super::mangle::mangle_ident(variant.tag.ref_str());
          let _ = writeln!(
            out,
            "const {js_name}$v_{v_ident} = Object.freeze(new $Enum0({}, {}));",
            js_string(&full_id),
            js_string(variant.tag.ref_str())
          );
        }
      }
    }
    TypedDefKind::Function(typed_fn) => {
      emit_function_def(def, &js_name, typed_fn, ctx, out);
    }
    TypedDefKind::ImplDef(impl_def) => {
      emit_impl_def(def, &js_name, impl_def, ctx, out);
    }
    TypedDefKind::GlobalRef { init, .. } => {
      let record_map = def.ns.as_ref() != CORE_NS;
      let generated_line = record_map.then(|| ctx.current_generated_line(out));
      let start_byte = out.len();
      let init_js = emit_expr(init, ctx);
      let ref_path = format!("{}/{}", def.ns, def.name);
      let _ = writeln!(
        out,
        "export const {js_name} = $defref({}, () => ({init_js}));",
        js_string(&ref_path)
      );
      if let Some(generated_line) = generated_line {
        record_top_level_def_line_mapping(def, &out[start_byte..], "defref", generated_line, ctx);
      }
    }
    TypedDefKind::Const(expr) => {
      let record_map = def.ns.as_ref() != CORE_NS;
      let generated_line = record_map.then(|| ctx.current_generated_line(out));
      let start_byte = out.len();
      let expr_js = emit_expr(expr, ctx);
      let _ = writeln!(out, "export const {js_name} = {expr_js};");
      if let Some(generated_line) = generated_line {
        record_top_level_def_line_mapping(def, &out[start_byte..], "def", generated_line, ctx);
      }
    }
  }
}

pub(super) fn emit_function_def(def: &TypedDef, js_name: &str, typed_fn: &TypedFn, ctx: &mut EmitContext<'_>, out: &mut String) {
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
    TypedExportKind::JsFfi { .. } => {
      emit_js_ffi_function_def(def, js_name, typed_fn, ctx, out);
      return;
    }
  }

  let (params_str, param_names, mut recur_target) = format_fn_params(typed_fn);
  let has_recur = body_has_recur(&typed_fn.body);
  let prev_recur = ctx.recur_params.take();
  if has_recur {
    recur_target.linear_slots = super::linear_loop::analyze_linear_loop_params(typed_fn, ctx);
    ctx.recur_params = Some(recur_target.clone());
  }

  let cow_companion = ctx.cow_companions.get(&(def.ns.clone(), def.name.clone())).copied();
  if let Some(cow_info) = cow_companion
    && !has_recur
  {
    ctx.record_opt(JsOptFlag::InterproceduralCowHandoff);
    let cow_params_str = if params_str.is_empty() {
      "$own_in".to_owned()
    } else {
      format!("{params_str}, $own_in")
    };
    let record_defn_map = def.ns.as_ref() != CORE_NS;
    let fn_header_line = record_defn_map.then(|| ctx.current_generated_line(out));
    let prev_fn_map = if record_defn_map {
      let (source_content, coord_map) = format_calcit_defn_source_with_map(&def.ns, &def.name, typed_fn);
      let source_name = crate::emit_js::format_calcit_defn_source_uri(&def.ns, &def.name, &source_content);
      ctx.active_fn_map.replace(FnSourceMapScope::new(
        def.ns.clone(),
        def.name.clone(),
        source_name,
        source_content,
        format!("{}/{}", def.ns, def.name),
        0,
        coord_map,
      ))
    } else {
      None
    };
    let _ = writeln!(out, "export function {js_name}$cow({cow_params_str}) {{");
    let prev_scope = ctx.in_scope.clone();
    let prev_hoisted = ctx.hoisted_temps.replace(Vec::new());
    let prev_own_flags = ctx.local_own_flags.clone();
    let prev_cow_ret = std::mem::replace(&mut ctx.cow_return_mode, true);
    let mut bound: HashSet<String> = param_names.iter().cloned().collect();
    bound.insert("$own_in".to_owned());
    ctx.in_scope.extend(bound.iter().cloned());
    if let Some(p) = typed_fn.params.get(cow_info.param_idx) {
      ctx.local_own_flags.insert((p.sym.clone(), p.idx), "$own_in".to_owned());
    }
    let mut body_out = String::new();
    emit_body_return(&typed_fn.body, 2, &mut bound, ctx, &mut body_out);
    let finished_fn_map = if record_defn_map {
      let scope = ctx.active_fn_map.take();
      ctx.active_fn_map = prev_fn_map;
      scope
    } else {
      None
    };
    let hoisted = ctx.hoisted_temps.take().unwrap_or_default();
    ctx.hoisted_temps = prev_hoisted;
    ctx.in_scope = prev_scope;
    ctx.local_own_flags = prev_own_flags;
    ctx.cow_return_mode = prev_cow_ret;
    ctx.recur_params = prev_recur;
    let hoisted_line = if !hoisted.is_empty() {
      let hl = ctx.current_generated_line(out);
      let _ = writeln!(out, "  let {};", hoisted.join(", "));
      Some(hl)
    } else {
      None
    };
    let body_start_line = ctx.current_generated_line(out);
    out.push_str(&body_out);
    let tail_start_line = ctx.current_generated_line(out);
    let tail_start_byte = out.len();
    out.push_str("}\n");
    let call_args = if param_names.is_empty() {
      "false".to_owned()
    } else {
      format!("{}, false", param_names.join(", "))
    };
    let _ = writeln!(out, "export function {js_name}({params_str}) {{");
    let _ = writeln!(out, "  return {js_name}$cow({call_args});");
    out.push_str("}\n");
    if let (Some(fn_header_line), Some(fn_map)) = (fn_header_line, finished_fn_map) {
      let mapping = fn_map.finish(
        fn_header_line,
        hoisted_line,
        body_start_line,
        &body_out,
        tail_start_line,
        &out[tail_start_byte..],
      );
      ctx.source_map.push_explicit(mapping);
    }
    return;
  }

  let async_kw = if typed_fn.is_async { "async " } else { "" };
  let record_defn_map = def.ns.as_ref() != CORE_NS;
  let fn_header_line = record_defn_map.then(|| ctx.current_generated_line(out));
  let prev_fn_map = if record_defn_map {
    let (source_content, coord_map) = format_calcit_defn_source_with_map(&def.ns, &def.name, typed_fn);
    let source_name = crate::emit_js::format_calcit_defn_source_uri(&def.ns, &def.name, &source_content);
    ctx.active_fn_map.replace(FnSourceMapScope::new(
      def.ns.clone(),
      def.name.clone(),
      source_name,
      source_content,
      format!("{}/{}", def.ns, def.name),
      0,
      coord_map,
    ))
  } else {
    None
  };
  let _ = writeln!(out, "export {async_kw}function {js_name}({params_str}) {{");
  let prev_scope = ctx.in_scope.clone();
  let prev_hoisted = ctx.hoisted_temps.replace(Vec::new());
  let mut bound: HashSet<String> = param_names.into_iter().collect();
  ctx.in_scope.extend(bound.iter().cloned());
  let mut body_out = String::new();
  if has_recur {
    super::linear_loop::emit_own_flag_decls(&recur_target.linear_slots, 2, ctx, &mut body_out);
    body_out.push_str("  while (true) {\n");
    emit_body_return(&typed_fn.body, 4, &mut bound, ctx, &mut body_out);
    body_out.push_str("  }\n");
  } else {
    emit_body_return(&typed_fn.body, 2, &mut bound, ctx, &mut body_out);
  }
  let finished_fn_map = if record_defn_map {
    let scope = ctx.active_fn_map.take();
    ctx.active_fn_map = prev_fn_map;
    scope
  } else {
    None
  };
  let hoisted = ctx.hoisted_temps.take().unwrap_or_default();
  ctx.hoisted_temps = prev_hoisted;
  let hoisted_line = if !hoisted.is_empty() {
    let hl = ctx.current_generated_line(out);
    let _ = writeln!(out, "  let {};", hoisted.join(", "));
    Some(hl)
  } else {
    None
  };
  let body_start_line = ctx.current_generated_line(out);
  out.push_str(&body_out);
  let tail_start_line = ctx.current_generated_line(out);
  let tail_start_byte = out.len();
  out.push_str("}\n");

  if let (Some(fn_header_line), Some(fn_map)) = (fn_header_line, finished_fn_map) {
    let mapping = fn_map.finish(
      fn_header_line,
      hoisted_line,
      body_start_line,
      &body_out,
      tail_start_line,
      &out[tail_start_byte..],
    );
    ctx.source_map.push_explicit(mapping);
  }

  ctx.in_scope = prev_scope;
  ctx.recur_params = prev_recur;
}

pub(super) fn lookup_formatted_calcit_def_source_with_map(
  ns: &str,
  def_name: &str,
) -> Option<(String, crate::emit_js::source_map::CirruCoordLineMap)> {
  if let Some(code) = calcit_core::program::lookup_def_code(ns, def_name)
    && let Ok(cirru_node) = calcit_core::data::cirru::calcit_to_cirru(&code)
  {
    let wrapped = calcit_core::calcit::Calcit::from(vec![calcit_core::calcit::Calcit::CirruQuote(cirru_node.clone())]);
    if let Ok(calcit_core::calcit::Calcit::Str(formatted)) = calcit_core::builtins::meta::format_cirru(&[wrapped]) {
      let trimmed = formatted.trim_matches('\n');
      if !trimmed.is_empty() {
        let source = format!("{trimmed}\n");
        let coord_map = crate::emit_js::source_map::CirruCoordLineMap::from_cirru_and_source(&cirru_node, &source);
        return Some((source, coord_map));
      }
    }
  }
  None
}

pub(super) fn lookup_formatted_calcit_def_source(ns: &str, def_name: &str) -> Option<String> {
  lookup_formatted_calcit_def_source_with_map(ns, def_name).map(|(s, _)| s)
}

pub(super) fn format_calcit_defn_source_with_map(
  ns: &str,
  def_name: &str,
  typed_fn: &TypedFn,
) -> (String, Option<crate::emit_js::source_map::CirruCoordLineMap>) {
  if let Some((formatted, coord_map)) = lookup_formatted_calcit_def_source_with_map(ns, def_name) {
    return (formatted, Some(coord_map));
  }
  let mut params: Vec<&str> = typed_fn.params.iter().map(|p| p.sym.as_ref()).collect();
  let rest_rendered;
  if let Some(rest) = &typed_fn.rest_param {
    rest_rendered = format!("& {}", rest.sym);
    params.push(&rest_rendered);
  }
  (format!("defn {def_name} ({})\n", params.join(" ")), None)
}

fn record_top_level_def_line_mapping(
  def: &TypedDef,
  emitted_slice: &str,
  fallback_head: &str,
  generated_line: usize,
  ctx: &mut EmitContext<'_>,
) {
  let emitted_code = emitted_slice.trim_end_matches('\n').to_owned();
  let source_content =
    lookup_formatted_calcit_def_source(&def.ns, &def.name).unwrap_or_else(|| format!("{fallback_head} {}\n", def.name));
  let source_name = crate::emit_js::format_calcit_defn_source_uri(&def.ns, &def.name, &source_content);
  ctx.source_map.push_ffi(crate::emit_js::source_map::FfiLineMapping {
    generated_line,
    original_line: 0,
    original_first_column: 0,
    code: emitted_code,
    source_name,
    source_content,
    symbol_name: Some(format!("{}/{}", def.ns, def.name)),
    line_only: true,
  });
}

fn emit_impl_lambda_fn(
  def: &TypedDef,
  method_name: &str,
  method_fn_ident: &str,
  typed_fn: &TypedFn,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  let prev_owner = std::mem::replace(&mut ctx.current_owner, format!("{}/{}#.{method_name}", def.ns, def.name));
  let prev_lambda_counter = std::mem::replace(&mut ctx.lambda_counter, 0);
  let (params_str, param_names, mut recur_target) = format_fn_params(typed_fn);
  let has_recur = body_has_recur(&typed_fn.body);
  let prev_recur = ctx.recur_params.take();
  if has_recur {
    recur_target.linear_slots = super::linear_loop::analyze_linear_loop_params(typed_fn, ctx);
    ctx.recur_params = Some(recur_target.clone());
  }
  let async_kw = if typed_fn.is_async { "async " } else { "" };
  let record_map = def.ns.as_ref() != CORE_NS;
  let fn_header_line = record_map.then(|| ctx.current_generated_line(out));
  let prev_fn_map = if record_map {
    let (source_content, coord_map) = match lookup_formatted_calcit_def_source_with_map(&def.ns, &def.name) {
      Some((s, cm)) => (s, Some(cm)),
      None => (format!("defimpl {} (.{method_name})\n", def.name), None),
    };
    let method_pat = format!(".{method_name}");
    let original_line = source_content
      .lines()
      .position(|line| {
        let trimmed = line.trim_start();
        trimmed == method_pat || trimmed.starts_with(&format!("{method_pat} "))
      })
      .unwrap_or(0);
    let source_name = crate::emit_js::format_calcit_defn_source_uri(&def.ns, &def.name, &source_content);
    ctx.active_fn_map.replace(FnSourceMapScope::new(
      def.ns.clone(),
      def.name.clone(),
      source_name,
      source_content,
      format!("{}/{}#.{method_name}", def.ns, def.name),
      original_line,
      coord_map,
    ))
  } else {
    None
  };
  let _ = writeln!(out, "export {async_kw}function {method_fn_ident}({params_str}) {{");
  let prev_scope = ctx.in_scope.clone();
  let prev_hoisted = ctx.hoisted_temps.replace(Vec::new());
  let mut bound: HashSet<String> = param_names.into_iter().collect();
  ctx.in_scope.extend(bound.iter().cloned());
  let mut body_out = String::new();
  if has_recur {
    super::linear_loop::emit_own_flag_decls(&recur_target.linear_slots, 2, ctx, &mut body_out);
    body_out.push_str("  while (true) {\n");
    emit_body_return(&typed_fn.body, 4, &mut bound, ctx, &mut body_out);
    body_out.push_str("  }\n");
  } else {
    emit_body_return(&typed_fn.body, 2, &mut bound, ctx, &mut body_out);
  }
  let finished_fn_map = if record_map {
    let scope = ctx.active_fn_map.take();
    ctx.active_fn_map = prev_fn_map;
    scope
  } else {
    None
  };
  let hoisted = ctx.hoisted_temps.take().unwrap_or_default();
  ctx.hoisted_temps = prev_hoisted;
  let hoisted_line = if !hoisted.is_empty() {
    let hl = ctx.current_generated_line(out);
    let _ = writeln!(out, "  let {};", hoisted.join(", "));
    Some(hl)
  } else {
    None
  };
  let body_start_line = ctx.current_generated_line(out);
  out.push_str(&body_out);
  let tail_start_line = ctx.current_generated_line(out);
  let tail_start_byte = out.len();
  out.push_str("}\n");

  if let (Some(fn_header_line), Some(fn_map)) = (fn_header_line, finished_fn_map) {
    let mapping = fn_map.finish(
      fn_header_line,
      hoisted_line,
      body_start_line,
      &body_out,
      tail_start_line,
      &out[tail_start_byte..],
    );
    ctx.source_map.push_explicit(mapping);
  }

  ctx.in_scope = prev_scope;
  ctx.recur_params = prev_recur;
  ctx.current_owner = prev_owner;
  ctx.lambda_counter = prev_lambda_counter;
}

pub(super) fn emit_impl_def(def: &TypedDef, js_name: &str, impl_def: &TypedImplDef, ctx: &mut EmitContext<'_>, out: &mut String) {
  let mut raw_methods: Vec<(&str, &TypedExpr)> = impl_def
    .methods
    .iter()
    .map(|(method_tag, method_expr)| (method_tag.ref_str(), method_expr))
    .collect();
  raw_methods.sort_by(|a, b| a.0.cmp(b.0));

  let mut sorted_methods: Vec<(&str, String)> = Vec::with_capacity(raw_methods.len());
  for (method_name, method_expr) in raw_methods {
    let val_js = if let TypedExprKind::Lambda(typed_fn) = &method_expr.kind {
      // Hoist inline `defimpl` lambdas as named `export function` declarations so
      // statically devirtualized trait/method calls invoke them directly without
      // runtime vtable lookup or TDZ hazards, while preserving function identity.
      let method_fn_ident = ctx.define_impl_method_ident(&def.ns, &def.name, method_name);
      emit_impl_lambda_fn(def, method_name, &method_fn_ident, typed_fn, ctx, out);
      method_fn_ident
    } else {
      emit_expr(method_expr, ctx)
    };
    sorted_methods.push((method_name, val_js));
  }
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

pub(super) fn infer_impl_target_type_id(program: &TypedProgram, def: &TypedDef, impl_def: &TypedImplDef) -> Option<String> {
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
        T::Struct(s, _) => return Some(struct_id(s, Some(&def.ns), None)),
        T::Enum(e, _) => return Some(enum_id(e, Some(&def.ns), None)),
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

pub(super) fn resolve_nominal_type_id(program: &TypedProgram, ns: &Arc<str>, type_short: &str) -> String {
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

pub(super) fn is_core_option_param_type(ty: &Arc<calcit_core::calcit::CalcitTypeAnnotation>) -> bool {
  use calcit_core::calcit::CalcitTypeAnnotation as T;
  let expanded = T::expand_schema_alias(ty);
  match expanded.as_ref() {
    T::Enum(e, _) => {
      e.name().ref_str() == "Option"
        && e
          .definition_ref()
          .is_none_or(|r| matches!(r.as_ref(), "calcit.core/Option" | "Option"))
    }
    T::TypeRef(name, _) => matches!(name.trim_start_matches('\''), "Option" | "calcit.core/Option"),
    _ => false,
  }
}

pub(super) fn format_fn_params(typed_fn: &TypedFn) -> (String, Vec<String>, RecurTarget) {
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
  (
    parts.join(", "),
    names,
    RecurTarget {
      fixed_params,
      rest_param,
      linear_slots: Vec::new(),
    },
  )
}

pub(super) fn body_has_recur(exprs: &[TypedExpr]) -> bool {
  exprs.iter().any(expr_has_recur)
}

pub(super) fn exprs_mutate_local(exprs: &[TypedExpr], target_param: &TypedParam) -> bool {
  exprs.iter().any(|e| expr_mutates_local(e, target_param))
}

pub(super) fn expr_mutates_local(expr: &TypedExpr, target_param: &TypedParam) -> bool {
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

pub(super) fn expr_has_recur(expr: &TypedExpr) -> bool {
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

fn js_ffi_return_check_expr(return_ty: &CalcitTypeAnnotation, value_expr: &str, context: &str) -> Option<String> {
  match return_ty {
    CalcitTypeAnnotation::Buffer => Some(format!("$assertBuffer({value_expr}, {})", js_string(context))),
    CalcitTypeAnnotation::Nullable(inner) => {
      let inner_check = js_ffi_return_check_expr(inner, "$v", context)?;
      Some(format!(
        "(($v) => ($v === null || $v === undefined ? $v : {inner_check}))({value_expr})"
      ))
    }
    CalcitTypeAnnotation::JsPromise(inner) => {
      let inner_check = js_ffi_return_check_expr(inner, "$v", context)?;
      Some(format!("Promise.resolve({value_expr}).then(($v) => {inner_check})"))
    }
    _ => None,
  }
}

pub(super) fn emit_js_ffi_function_def(def: &TypedDef, js_name: &str, typed_fn: &TypedFn, ctx: &mut EmitContext<'_>, out: &mut String) {
  let TypedExportKind::JsFfi { source, modules, target } = &typed_fn.export_kind else {
    return;
  };
  if let (Some(expected), Some(active)) = (*target, calcit_core::program::active_entry_target())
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

  let context = format!("{}/{}", def.ns, def.name);
  let return_check = js_ffi_return_check_expr(&typed_fn.return_ty, "$r", &context);
  let impl_binding = format!("$ffi_impl_{js_name}");

  let _ = writeln!(out, "// JS FFI: {}/{} ({})", def.ns, def.name, expr.source_name);
  let decl_head = if return_check.is_some() {
    format!("const {impl_binding}")
  } else {
    format!("export const {js_name}")
  };
  if modules.is_empty() {
    let _ = writeln!(out, "{decl_head} = (");
  } else {
    let _ = writeln!(out, "{decl_head} = (({}) => (", aliases.join(", "));
  }
  let generated_line = ctx.current_generated_line(out);
  ctx.source_map.push_ffi(crate::emit_js::source_map::FfiLineMapping {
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
  if let Some(checked_return) = return_check {
    let _ = writeln!(
      out,
      "export const {js_name} = (...$args) => {{ const $r = {impl_binding}(...$args); return {checked_return}; }};"
    );
  }
}

pub(super) fn expr_has_await_js(expr: &TypedExpr) -> bool {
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
