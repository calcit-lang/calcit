use calcit_core::calcit::{Calcit, CalcitProc, CalcitStructDef, CalcitTypeAnnotation};
use calcit_core::program::{
  PROGRAM_CODE_DATA, lookup_codegen_type_hint, lookup_def_code, lookup_def_schema, lookup_ns_target_in_import,
};

use super::StateItem;
use super::analyzer::{ref_constructor_init_index, resolve_def_call};

pub(super) fn format_type_hint(schema: &std::sync::Arc<CalcitTypeAnnotation>) -> Option<String> {
  format_schema_annotation(schema, "", MAX_SCHEMA_DEPTH)
}

pub(super) const MAX_SCHEMA_DEPTH: usize = 4;

fn is_informative_schema(hint: &str) -> bool {
  !matches!(
    hint,
    "dynamic" | ":dynamic" | "ref" | ":ref" | "ref<:dynamic>" | "map<dynamic,dynamic>" | "map<:dynamic,:dynamic>"
  )
}

fn is_coarse_schema_hint(hint: &str) -> bool {
  matches!(
    hint,
    "dynamic" | ":dynamic" | "ref" | ":ref" | "ref<:dynamic>" | "map<dynamic,dynamic>" | "map<:dynamic,:dynamic>" | ":map"
  )
}

pub(super) fn finalize_schema_hint(raw: &str, context_ns: &str) -> String {
  if raw.starts_with('{') || raw.contains(":states") || raw.contains(":records") {
    return raw.to_string();
  }
  expand_type_ref_path(raw, context_ns, MAX_SCHEMA_DEPTH).unwrap_or_else(|| raw.to_string())
}

pub(super) fn resolve_type_ref_path(ref_path: &str, context_ns: &str) -> Option<(String, String)> {
  let (ns_part, def) = ref_path.split_once('/')?;
  if let Some(real_ns) = lookup_ns_target_in_import(context_ns, ns_part) {
    return Some((real_ns.to_string(), def.to_string()));
  }
  let program = PROGRAM_CODE_DATA.read().ok()?;
  if program.get(ns_part).is_some() {
    return Some((ns_part.to_string(), def.to_string()));
  }
  if ns_part.contains('.') {
    return Some((ns_part.to_string(), def.to_string()));
  }
  let dotted = format!("{context_ns}.{ns_part}");
  if program.get(dotted.as_str()).is_some() {
    return Some((dotted, def.to_string()));
  }
  None
}

pub(super) fn expand_type_ref_path(ref_path: &str, context_ns: &str, depth: usize) -> Option<String> {
  if depth == 0 {
    return None;
  }
  let (ns, def) = resolve_type_ref_path(ref_path, context_ns)?;
  let template = expand_from_def_template(&ns, &def, context_ns, depth);
  let annotated = expand_from_type_annotation(&ns, &def, context_ns, depth);
  match (template, annotated) {
    (Some(t), Some(a)) if is_coarse_schema_hint(&a) => Some(t),
    (Some(t), Some(a)) => Some(pick_richer_schema(Some(&a), &t)),
    (Some(t), None) => Some(t),
    (None, Some(a)) => Some(a),
    (None, None) => None,
  }
}

fn expand_from_type_annotation(ns: &str, def: &str, context_ns: &str, depth: usize) -> Option<String> {
  let schema = lookup_codegen_type_hint(ns, def).unwrap_or_else(|| lookup_def_schema(ns, def));
  format_schema_annotation(&schema, context_ns, depth)
}

fn format_schema_annotation(schema: &std::sync::Arc<CalcitTypeAnnotation>, context_ns: &str, depth: usize) -> Option<String> {
  if depth == 0 {
    return None;
  }
  match schema.as_ref() {
    CalcitTypeAnnotation::Dynamic => None,
    CalcitTypeAnnotation::Ref(inner, _) => format_schema_annotation(inner, context_ns, depth - 1),
    CalcitTypeAnnotation::TypeRef(name, _) => {
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      expand_type_ref_path(stripped, context_ns, depth - 1)
    }
    CalcitTypeAnnotation::Fn(fn_type) => Some(fn_type.return_type.to_brief_string()),
    CalcitTypeAnnotation::Map(key, value)
      if matches!(key.as_ref(), CalcitTypeAnnotation::Dynamic) && matches!(value.as_ref(), CalcitTypeAnnotation::Dynamic) =>
    {
      None
    }
    CalcitTypeAnnotation::Map(key, value) => {
      let k = format_schema_annotation(key, context_ns, depth - 1).unwrap_or_else(|| key.to_brief_string());
      let v = format_schema_annotation(value, context_ns, depth - 1).unwrap_or_else(|| value.to_brief_string());
      Some(format!("map<{k},{v}>"))
    }
    CalcitTypeAnnotation::List(inner) => format_schema_annotation(inner, context_ns, depth - 1).map(|t| format!("list<{t}>")),
    CalcitTypeAnnotation::Nullable(inner) => format_schema_annotation(inner, context_ns, depth - 1).map(|t| format!("js-nullish<{t}>")),
    CalcitTypeAnnotation::JsPromise(inner) => {
      format_schema_annotation(inner, context_ns, depth - 1).map(|t| format!("js-promise<{t}>"))
    }
    _ => {
      if let Some(st) = schema.resolve_to_struct() {
        return Some(format_struct_fields(&st, context_ns, depth));
      }
      let brief = schema.to_brief_string();
      if is_informative_schema(&brief) { Some(brief) } else { None }
    }
  }
}

fn format_struct_fields(st: &CalcitStructDef, context_ns: &str, depth: usize) -> String {
  let fields: Vec<String> = st
    .fields
    .iter()
    .zip(st.field_types.iter())
    .map(|(field, ty)| {
      let ty_str = format_schema_annotation(ty, context_ns, depth.saturating_sub(1)).unwrap_or_else(|| ty.to_brief_string());
      format!(":{field} {ty_str}")
    })
    .collect();
  if fields.is_empty() {
    format!("struct {}", st.name)
  } else {
    format!("{{ {} }}", fields.join(", "))
  }
}

fn expand_from_def_template(ns: &str, def: &str, context_ns: &str, depth: usize) -> Option<String> {
  if depth == 0 {
    return None;
  }
  let code = lookup_def_code(ns, def)?;
  let fields = find_best_struct_template(&code)?;
  Some(format_struct_template_fields(&fields, context_ns, depth - 1))
}

pub(super) fn find_best_struct_template(code: &Calcit) -> Option<Vec<(String, String)>> {
  let mut best: Option<Vec<(String, String)>> = None;
  walk_for_struct_templates(code, &mut best);
  best
}

fn walk_for_struct_templates(code: &Calcit, best: &mut Option<Vec<(String, String)>>) {
  if let Some(fields) = parse_struct_field_pairs(code)
    && fields.len() >= 2
    && best.as_ref().is_none_or(|current| current.len() < fields.len())
  {
    *best = Some(fields);
  }
  match code {
    Calcit::List(list) => {
      for item in list.iter() {
        walk_for_struct_templates(item, best);
      }
    }
    Calcit::Fn { info, .. } => {
      for expr in info.body.iter() {
        walk_for_struct_templates(expr, best);
      }
    }
    Calcit::Macro { info, .. } => {
      for expr in info.body.iter() {
        walk_for_struct_templates(expr, best);
      }
    }
    Calcit::Thunk(calcit_core::calcit::CalcitThunk::Code { code, .. }) => walk_for_struct_templates(code, best),
    Calcit::Struct(struct_value) => {
      if let Some(fields) = struct_fields_from_calcit(struct_value)
        && fields.len() >= 2
        && best.as_ref().is_none_or(|current| current.len() < fields.len())
      {
        *best = Some(fields);
      }
    }
    Calcit::Map(map) => {
      for (k, v) in map.iter() {
        walk_for_struct_templates(k, best);
        walk_for_struct_templates(v, best);
      }
    }
    _ => {}
  }
}

fn format_struct_template_fields(fields: &[(String, String)], context_ns: &str, depth: usize) -> String {
  let parts: Vec<String> = fields
    .iter()
    .map(|(key, hint)| {
      let expanded = if depth > 0 && hint.contains('/') {
        finalize_schema_hint(hint, context_ns)
      } else {
        hint.clone()
      };
      format!(":{key} {expanded}")
    })
    .collect();
  format!("{{ {} }}", parts.join(", "))
}

fn parse_struct_field_pairs(expr: &Calcit) -> Option<Vec<(String, String)>> {
  if let Calcit::Struct(struct_value) = expr {
    return struct_fields_from_calcit(struct_value);
  }
  let Calcit::List(list) = expr else {
    return None;
  };
  let start = if is_struct_literal_head(list.first()) { 1 } else { 0 };
  parse_flat_struct_pairs(list, start).or_else(|| parse_nested_struct_entries(list, start))
}

fn parse_flat_struct_pairs(list: &calcit_core::calcit::CalcitList, start: usize) -> Option<Vec<(String, String)>> {
  if start >= list.len() {
    return None;
  }
  extract_field_key(list.get(start)?)?;
  let mut fields = vec![];
  let mut idx = start;
  while idx + 1 < list.len() {
    let key = extract_field_key(list.get(idx)?)?;
    let value_hint = value_shape_hint(list.get(idx + 1)?);
    fields.push((key, value_hint));
    idx += 2;
  }
  if fields.is_empty() { None } else { Some(fields) }
}

fn parse_nested_struct_entries(list: &calcit_core::calcit::CalcitList, start: usize) -> Option<Vec<(String, String)>> {
  let mut fields = vec![];
  for idx in start..list.len() {
    let Some(entry) = list.get(idx) else { continue };
    let Calcit::List(entry_list) = entry else { continue };
    if entry_list.len() < 2 {
      continue;
    }
    let key = extract_field_key(entry_list.get(0)?)?;
    let value_hint = value_shape_hint(entry_list.get(1)?);
    fields.push((key, value_hint));
  }
  if fields.is_empty() { None } else { Some(fields) }
}

fn struct_fields_from_calcit(struct_value: &calcit_core::calcit::CalcitStructValue) -> Option<Vec<(String, String)>> {
  let fields = struct_value.fields();
  let values = struct_value.values.as_ref();
  if fields.is_empty() || fields.len() != values.len() {
    return None;
  }
  Some(
    fields
      .iter()
      .zip(values.iter())
      .map(|(field, value)| (field.to_string(), value_shape_hint(value)))
      .collect(),
  )
}

fn is_struct_literal_head(head: Option<&Calcit>) -> bool {
  match head {
    Some(Calcit::Proc(CalcitProc::NativeLooseStruct)) => true,
    Some(Calcit::Proc(CalcitProc::NativeEnum)) => true,
    Some(Calcit::Symbol { sym, .. }) => matches!(sym.as_ref(), "{}" | "?{}" | "::"),
    _ => false,
  }
}

fn extract_field_key(calcit: &Calcit) -> Option<String> {
  match calcit {
    Calcit::Tag(tag) => Some(tag.to_string()),
    Calcit::Symbol { sym, .. } if sym.starts_with(':') => Some(sym[1..].to_string()),
    Calcit::Symbol { sym, .. } => Some(sym.to_string()),
    Calcit::Str(s) => Some(s.to_string()),
    _ => None,
  }
}

fn value_shape_hint(value: &Calcit) -> String {
  match value {
    Calcit::Nil => ":nil".into(),
    Calcit::Bool(_) => ":bool".into(),
    Calcit::Number(_) => ":number".into(),
    Calcit::Str(_) => ":string".into(),
    Calcit::Tag(_) => ":tag".into(),
    Calcit::Import(import) => format!("{}/{}", import.ns, import.def),
    Calcit::Symbol { sym, .. } if sym.contains('/') => sym.to_string(),
    Calcit::Map(map) if map.is_empty() => ":map {}".into(),
    Calcit::List(list) if list.is_empty() => ":list []".into(),
    Calcit::List(list) if list.len() == 1 && matches!(list.first(), Some(Calcit::Proc(CalcitProc::List))) => ":list []".into(),
    Calcit::List(_) => parse_struct_field_pairs(value)
      .map(|fields| format_struct_template_fields(&fields, "", 1))
      .unwrap_or_else(|| ":struct".into()),
    _ => "…".into(),
  }
}

pub(super) fn lookup_atom_schema(context_ns: &str, atom_name: &str) -> Option<String> {
  if !atom_name.starts_with('*') {
    return None;
  }
  let program_code = PROGRAM_CODE_DATA.read().ok()?;
  let mut best: Option<String> = None;
  if program_code.get(context_ns).is_some_and(|file| file.defs.contains_key(atom_name))
    && let Some(hint) = schema_hint_for_atom_def(context_ns, atom_name, context_ns)
  {
    best = Some(pick_richer_schema(best.as_deref(), &hint));
  }
  for (ns, file) in program_code.iter() {
    if ns.as_ref() != context_ns
      && file.defs.contains_key(atom_name)
      && let Some(hint) = schema_hint_for_atom_def(ns, atom_name, context_ns)
    {
      best = Some(pick_richer_schema(best.as_deref(), &hint));
    }
  }
  best.filter(|hint| is_informative_schema(hint))
}

pub(super) fn pick_richer_option(current: Option<&str>, next: Option<&str>) -> Option<String> {
  match (current, next) {
    (Some(cur), Some(nxt)) => Some(pick_richer_schema(Some(cur), nxt)),
    (Some(cur), None) => Some(cur.to_string()),
    (None, Some(nxt)) => Some(nxt.to_string()),
    (None, None) => None,
  }
}

fn pick_richer_schema(current: Option<&str>, next: &str) -> String {
  match current {
    Some(cur) if cur.len() >= next.len() => cur.to_string(),
    _ => next.to_string(),
  }
}

fn schema_hint_for_atom_def(ns: &str, def: &str, context_ns: &str) -> Option<String> {
  let mut raw_candidates: Vec<String> = vec![];

  if let Some(code) = lookup_def_code(ns, def)
    && let Some(raw) = extract_defref_init_from_code(&code, context_ns)
  {
    raw_candidates.push(raw);
  }

  if let Some(schema) = lookup_codegen_type_hint(ns, def)
    && let Some(hint) = format_schema_annotation(&schema, context_ns, MAX_SCHEMA_DEPTH)
  {
    raw_candidates.push(hint);
  }
  if let Some(hint) = format_schema_annotation(&lookup_def_schema(ns, def), context_ns, MAX_SCHEMA_DEPTH) {
    raw_candidates.push(hint);
  }

  raw_candidates
    .into_iter()
    .map(|raw| finalize_schema_hint(&raw, context_ns))
    .filter(|hint| is_informative_schema(hint))
    .max_by_key(|hint| hint.len())
}

pub(super) fn enrich_atom_def_state(ns: &str, def: &str, state: &mut Vec<StateItem>) {
  let Some(schema) = lookup_atom_schema(ns, def) else {
    return;
  };
  if let Some(item) = state.iter_mut().find(|item| item.kind == "atom-def" && item.name == def) {
    item.type_hint = Some(pick_richer_schema(item.type_hint.as_deref(), &schema));
    return;
  }
  state.insert(
    0,
    StateItem {
      kind: "atom-def".into(),
      name: def.to_string(),
      type_hint: Some(schema),
    },
  );
}

pub(super) fn extract_defref_init_from_code(code: &Calcit, context_ns: &str) -> Option<String> {
  match code {
    Calcit::List(list) => {
      let head = list.first()?;
      let op = call_operator_name(head)?;
      if let Some(idx) = ref_constructor_init_index(&op) {
        return list
          .get(idx)
          .and_then(|init| summarize_init_expr(init, context_ns))
          .map(|raw| finalize_schema_hint(&raw, context_ns));
      }
      for item in list.iter() {
        if let Some(hint) = extract_defref_init_from_code(item, context_ns) {
          return Some(hint);
        }
      }
      None
    }
    Calcit::Fn { info, .. } => {
      for expr in info.body.iter() {
        if let Some(hint) = extract_defref_init_from_code(expr, context_ns) {
          return Some(hint);
        }
      }
      None
    }
    Calcit::Macro { info, .. } => {
      for expr in info.body.iter() {
        if let Some(hint) = extract_defref_init_from_code(expr, context_ns) {
          return Some(hint);
        }
      }
      None
    }
    Calcit::Thunk(calcit_core::calcit::CalcitThunk::Code { code, .. }) => extract_defref_init_from_code(code, context_ns),
    _ => None,
  }
}

fn call_operator_name(head: &Calcit) -> Option<String> {
  match head {
    Calcit::Syntax(syntax, _) => Some(syntax.to_string()),
    Calcit::Proc(proc) => Some(proc.to_string()),
    Calcit::Registered(name) => Some(name.to_string()),
    Calcit::Import(import) => Some(import.def.to_string()),
    Calcit::Symbol { sym, .. } => Some(sym.to_string()),
    _ => None,
  }
}

pub(super) fn summarize_init_expr(expr: &Calcit, current_ns: &str) -> Option<String> {
  match expr {
    Calcit::Number(n) => Some(format!(":number  init={n}")),
    Calcit::Nil => Some(":nil".into()),
    Calcit::Str(_) => Some(":string".into()),
    Calcit::Tag(tag) => Some(format!(":{tag}")),
    Calcit::Import(import) => Some(format!("{}/{}", import.ns, import.def)),
    Calcit::Symbol { sym, .. } if sym.contains('/') => Some(sym.to_string()),
    Calcit::Map(map) if map.is_empty() => Some(":map {}".into()),
    Calcit::List(list) if list.is_empty() => Some(":list []".into()),
    Calcit::List(list) => summarize_call_init(list, current_ns),
    _ => None,
  }
}

fn summarize_type_ref_expr(expr: &Calcit, current_ns: &str) -> Option<String> {
  match expr {
    Calcit::Import(import) => Some(format!("{}/{}", import.ns, import.def)),
    Calcit::Symbol { sym, .. } if sym.contains('/') => Some(sym.to_string()),
    _ => summarize_init_expr(expr, current_ns),
  }
}

fn expand_arrow_init(list: &calcit_core::calcit::CalcitList, context_ns: &str) -> Option<String> {
  let base = list.get(1)?;
  let base_hint = summarize_type_ref_expr(base, context_ns)?;
  let mut overlays: Vec<String> = vec![];
  for idx in 2..list.len() {
    if let Some(item) = list.get(idx)
      && let Some(overlay) = extract_assoc_overlay(item, context_ns)
    {
      overlays.push(overlay);
    }
  }
  let base_expanded = finalize_schema_hint(&base_hint, context_ns);
  if overlays.is_empty() {
    Some(if base_expanded == base_hint {
      base_expanded
    } else {
      format!("{base_hint} = {base_expanded}")
    })
  } else {
    let base_label = if base_expanded == base_hint {
      base_hint
    } else {
      format!("{base_hint} = {base_expanded}")
    };
    Some(format!("{base_label} {{ {} }}", overlays.join(", ")))
  }
}

fn extract_assoc_overlay(expr: &Calcit, context_ns: &str) -> Option<String> {
  let Calcit::List(list) = expr else {
    return None;
  };
  let head = call_operator_name(list.first()?)?;
  if head != "assoc" {
    return None;
  }
  let key = extract_field_key(list.get(1)?)?;
  let val = list.get(2)?;
  let val_hint = summarize_type_ref_expr(val, context_ns)?;
  let val_expanded = finalize_schema_hint(&val_hint, context_ns);
  Some(format!(":{key} {val_expanded}"))
}

fn summarize_call_init(list: &calcit_core::calcit::CalcitList, current_ns: &str) -> Option<String> {
  let head = list.first()?;

  if is_thread_first_head(head)
    && let Some(second) = list.get(1)
  {
    if is_arrow_head(second) {
      return list.get(2).and_then(|expr| summarize_init_expr(expr, current_ns));
    }
    return summarize_init_expr(second, current_ns);
  }

  if is_arrow_head(head) {
    return expand_arrow_init(list, current_ns);
  }

  if let Some((ns, def)) = resolve_def_call(head, current_ns) {
    return Some(format!("{ns}/{def}"));
  }
  if let Calcit::Symbol { sym, .. } = head {
    return Some(sym.to_string());
  }
  None
}

fn is_thread_first_head(head: &Calcit) -> bool {
  match head {
    Calcit::Symbol { sym, .. } => sym.as_ref() == "$",
    _ => false,
  }
}

fn is_arrow_head(head: &Calcit) -> bool {
  match head {
    Calcit::Symbol { sym, .. } => sym.as_ref() == "->",
    Calcit::Syntax(syntax, _) => syntax.to_string() == "->",
    Calcit::Import(import) => import.def.as_ref() == "->" || import.def.as_ref() == "$",
    _ => false,
  }
}
