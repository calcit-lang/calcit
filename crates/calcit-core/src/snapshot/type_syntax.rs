use super::*;

pub(super) fn canonicalize_legacy_type_leaf(node: &Cirru) -> Option<Cirru> {
  let Cirru::Leaf(value) = node else {
    return None;
  };
  let legacy_name = value.strip_prefix(':')?;
  let canonical = CalcitTypeAnnotation::canonical_type_symbol_name(legacy_name)?;
  Some(Cirru::leaf(format!("'{canonical}")))
}

pub(super) fn canonicalize_type_expression(node: &Cirru) -> (Cirru, usize) {
  // `quote $ Fn …` is already the compact source syntax; it has no legacy tags to rewrite.
  if let Cirru::List(items) = node
    && let [Cirru::Leaf(head), payload] = items.as_slice()
    && head.as_ref() == "quote"
    && crate::calcit::type_expr::is_compact_payload(payload)
  {
    return (node.clone(), 0);
  }
  // A bare compact type such as `List Number` is source syntax too (#2581,
  // #2582); reading it as an implicit `::` constructor would rewrite it into
  // the retired spelling.
  if crate::calcit::type_expr::is_bare_compact_payload(node) {
    return (node.clone(), 0);
  }
  if let Some(canonical) = canonicalize_legacy_type_leaf(node) {
    return (canonical, 1);
  }
  match node {
    Cirru::Leaf(_) => (node.clone(), 0),
    Cirru::List(items) => {
      let implicit_constructor = items.first().and_then(canonical_schema_symbol_from_cirru).is_some()
        && !matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "::");
      let mut rewritten = Vec::with_capacity(items.len());
      let mut changed = 0;
      if implicit_constructor {
        rewritten.push(Cirru::leaf("::"));
      }
      for (index, item) in items.iter().enumerate() {
        let (next, count) = canonicalize_type_expression(item);
        rewritten.push(next);
        changed += count;
        if implicit_constructor && index == 0 && canonicalize_legacy_type_leaf(item).is_none() {
          changed += 1;
        }
      }
      (Cirru::List(rewritten), changed)
    }
  }
}

pub(super) fn canonicalize_schema_map_types(node: &Cirru) -> (Cirru, usize) {
  let Cirru::List(items) = node else {
    return (node.clone(), 0);
  };
  if !matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "{}") {
    return canonicalize_type_expression(node);
  }

  let mut rewritten = Vec::with_capacity(items.len());
  let mut changed = 0;
  rewritten.push(items[0].clone());
  for pair in items.iter().skip(1) {
    let (next, count) = match pair {
      Cirru::List(pair_items)
        if matches!(pair_items.first(), Some(Cirru::Leaf(key)) if matches!(key.as_ref(), ":args" | ":return" | ":rest" | ":where"))
          && pair_items.len() >= 2 =>
      {
        let mut next_pair = pair_items.clone();
        let (value, count) = canonicalize_type_expression(&pair_items[1]);
        next_pair[1] = value;
        (Cirru::List(next_pair), count)
      }
      _ => (pair.clone(), 0),
    };
    rewritten.push(next);
    changed += count;
  }
  (Cirru::List(rewritten), changed)
}

pub(super) fn is_tag_leaf(node: Option<&Cirru>) -> bool {
  matches!(node, Some(Cirru::Leaf(leaf)) if leaf.starts_with(':'))
}

/// Canonicalize the type of a `(:field type default?)` entry, leaving the default as data.
pub(super) fn canonicalize_struct_field_type(entry: &[Cirru]) -> (Cirru, usize) {
  let mut next = entry.to_vec();
  let mut changed = 0;
  if let Some(type_form) = entry.get(1) {
    let (type_form, count) = canonicalize_type_expression(type_form);
    next[1] = type_form;
    changed += count;
  }
  (Cirru::List(next), changed)
}

pub(super) fn canonicalize_code_type_syntax(node: &Cirru) -> (Cirru, usize) {
  canonicalize_code_type_syntax_in(node, true, false)
}

/// Heads whose second argument is a decode or cast target type. `edit format`
/// migrates these, while loading only reports them as `W_LEGACY_SYNTAX`.
pub(super) const DECODER_TYPE_HEADS: [&str; 10] = [
  "decode-map-as",
  "encode-map-as",
  "try-decode-map-as",
  "parse-cirru-edn-as",
  "try-parse-cirru-edn-as",
  "format-cirru-edn-as",
  "try-parse-json-as",
  "format-json-as",
  "js-cast",
  "try-js-cast",
];

pub(super) fn is_decoder_type_head(head: Option<&str>) -> bool {
  head.is_some_and(|head| DECODER_TYPE_HEADS.contains(&head))
}

/// `decoders` turns on decoder target migration; it is switched off inside
/// `quote`, whose data is not code. `quoted` is true below a `quote` head.
pub(super) fn canonicalize_code_type_syntax_in(node: &Cirru, decoders: bool, quoted: bool) -> (Cirru, usize) {
  let Cirru::List(items) = node else {
    return (node.clone(), 0);
  };
  let head = items.first().and_then(|item| match item {
    Cirru::Leaf(value) => Some(value.as_ref()),
    _ => None,
  });
  let nested_decoders = decoders && head != Some("quote");
  let nested_quoted = quoted || head == Some("quote");
  let mut rewritten = Vec::with_capacity(items.len());
  let mut changed = 0;
  for item in items {
    let (next, count) = canonicalize_code_type_syntax_in(item, nested_decoders, nested_quoted);
    rewritten.push(next);
    changed += count;
  }

  match head {
    // A bare compact type such as `List Number` is already the source syntax.
    Some("assert-type" | "unsafe-coerce") if items.len() >= 3 && !crate::calcit::type_expr::is_bare_compact_payload(&items[2]) => {
      let (next, count) = canonicalize_type_expression(&items[2]);
      rewritten[2] = next;
      changed += count;
    }
    _ if decoders && is_decoder_type_head(head) && items.len() == 3 => {
      // A value reference such as `:: 'List Person` has no compact spelling
      // and keeps its canonical form, like in `assert-type`.
      if let Some(compact) = migrate_decoder_type_argument(&items[2]) {
        rewritten[2] = compact;
        changed += 1;
      }
    }
    Some("defstruct" | "defenum") if items.len() >= 3 => {
      for index in 2..items.len() {
        let Cirru::List(field) = &items[index] else {
          continue;
        };
        if field.len() < 2 {
          continue;
        }
        let mut next_field = field.clone();
        let map_headed = matches!(field.first(), Some(Cirru::Leaf(brace)) if brace.as_ref() == "{}");
        for type_index in 1..field.len() {
          // A struct field's third item is a literal default, not a type; this
          // also holds for fields wrapped in a `{}` form.
          let (next, count) = match (&field[type_index], head) {
            (Cirru::List(entry), Some("defstruct")) if map_headed && is_tag_leaf(entry.first()) => {
              canonicalize_struct_field_type(entry)
            }
            (_, Some("defstruct")) if !map_headed && is_tag_leaf(field.first()) => {
              if type_index > 1 {
                continue;
              }
              canonicalize_type_expression(&field[type_index])
            }
            (item, _) => canonicalize_type_expression(item),
          };
          next_field[type_index] = next;
          changed += count;
        }
        rewritten[index] = Cirru::List(next_field);
      }
    }
    // `defunion` members are bare type slots after the name; a quoted
    // `defunion` form is data and keeps its written shape.
    Some("defunion") if !quoted && items.len() >= 3 => {
      for index in 2..items.len() {
        // A bare compound member such as `(List Item)` is compact syntax and
        // stays as written (#2582).
        if crate::calcit::type_expr::is_bare_compact_payload(&items[index]) {
          continue;
        }
        // A lowercase qualified head reads as a call, so it gains the quote.
        if crate::calcit::type_expr::is_compact_payload(&items[index])
          && crate::calcit::type_expr::desugar_type_expr(&items[index]).is_ok()
        {
          rewritten[index] = Cirru::List(vec![Cirru::leaf("quote"), items[index].clone()]);
          changed += 1;
          continue;
        }
        let (next, count) = canonicalize_type_expression(&items[index]);
        rewritten[index] = next;
        changed += count;
      }
    }
    Some("deftrait") if items.len() >= 3 => {
      for index in 2..items.len() {
        let Cirru::List(entry) = &items[index] else { continue };
        let type_index = match entry.as_slice() {
          [Cirru::Leaf(bracket), _, _] if bracket.as_ref() == "[]" => 2,
          [_, _] => 1,
          _ => continue,
        };
        let (next, count) = canonicalize_type_expression(&entry[type_index]);
        if count > 0 {
          let mut next_entry = entry.clone();
          next_entry[type_index] = next;
          rewritten[index] = Cirru::List(next_entry);
          changed += count;
        }
      }
    }
    Some(op) if crate::calcit::CalcitSyntax::is_fn_type_head(op) => {
      for index in 1..items.len() {
        if is_bare_hint_fn_type(&items[index]) {
          continue;
        }
        let (next, count) = canonicalize_schema_map_types(&items[index]);
        rewritten[index] = next;
        changed += count;
      }
    }
    Some("fn" | "defn" | "defmacro" | "defcomp" | "defeffect") => {
      let args_index = if head == Some("fn") { 1 } else { 2 };
      let type_index = args_index + 1;
      // A lone form after the parameters is the body's value, not a return label.
      if items.len() > type_index + 1
        && let Some(type_form) = items.get(type_index)
        && (canonicalize_legacy_type_leaf(type_form).is_some()
          || matches!(type_form, Cirru::List(inner) if matches!(inner.first(), Some(Cirru::Leaf(marker)) if marker.as_ref() == "::")))
      {
        let (next, count) = canonicalize_type_expression(type_form);
        rewritten[type_index] = next;
        changed += count;
      }
    }
    _ => {}
  }
  (Cirru::List(rewritten), changed)
}

/// Leaves of a canonical type form that the compact syntax can spell. A bare
/// leaf other than a built-in type name, such as `Person` in `:: 'List Person`,
/// is a value reference,
/// which only `assert-type` keeps in the canonical form.
pub(super) fn canonical_type_form_is_spellable(node: &Cirru) -> bool {
  match node {
    Cirru::Leaf(text) => {
      matches!(text.as_ref(), "::" | "{}" | "[]" | "#{}" | "true")
        || text.starts_with(['\'', ':', '*'])
        || CalcitTypeAnnotation::canonical_type_symbol_name(text) == Some(text.as_ref())
    }
    Cirru::List(items) => items.iter().all(canonical_type_form_is_spellable),
  }
}

/// `quote $ <compact>` for a canonical `:: ...` type form when the compact
/// spelling desugars back to the same EDN.
pub(super) fn compact_type_form(node: &Cirru) -> Option<Cirru> {
  let Cirru::List(items) = node else { return None };
  if !matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "::") || items.len() < 3 {
    return None;
  }
  if !canonical_type_form_is_spellable(node) {
    return None;
  }
  let edn = schema_cirru_to_edn(node.clone());
  let compact = crate::calcit::type_expr::print_type_compact(&edn).ok()?;
  let back = crate::calcit::type_expr::desugar_type_expr(&compact).ok()?;
  (schema_cirru_to_edn(back) == edn).then(|| Cirru::List(vec![Cirru::leaf("quote"), compact]))
}

/// `quote $ Fn ...` or `quote $ Async ...` for a `hint-fn` schema map.
pub(super) fn compact_hint_fn_map(node: &Cirru) -> Option<Cirru> {
  let Cirru::List(items) = node else { return None };
  if !matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "{}") || !canonical_type_form_is_spellable(node) {
    return None;
  }
  let edn = schema_cirru_to_edn(node.clone());
  let Edn::Map(map) = &edn else { return None };
  let keys: Vec<&str> = map
    .0
    .keys()
    .filter_map(|key| match key {
      Edn::Tag(tag) => Some(tag.ref_str()),
      _ => None,
    })
    .collect();
  let compact = if keys.iter().all(|key| matches!(*key, "async" | "features")) {
    if map.0.get(&Edn::tag("async")) != Some(&Edn::Bool(true)) {
      return None;
    }
    let mut marker = vec![Cirru::leaf("Async")];
    if let Some(Edn::Set(features)) = map.0.get(&Edn::tag("features")) {
      let mut clause = vec![Cirru::leaf(":features")];
      let mut tags: Vec<_> = features.0.iter().map(|tag| Cirru::Leaf(tag.to_string().into())).collect();
      tags.sort();
      clause.extend(tags);
      marker.push(Cirru::List(clause));
    }
    if marker.len() == 1 {
      Cirru::leaf("Async")
    } else {
      Cirru::List(marker)
    }
  } else {
    crate::calcit::type_expr::print_type_compact(&Edn::enum_value("Fn", vec![edn.clone()])).ok()?
  };
  let back = match crate::calcit::type_expr::desugar_async_hint(&compact) {
    Some(result) => result.ok()?,
    None => match crate::calcit::type_expr::desugar_type_expr(&compact).ok()? {
      Cirru::List(mut parts) if parts.len() == 3 => parts.remove(2),
      _ => return None,
    },
  };
  (schema_cirru_to_edn(back) == edn).then_some(compact)
}

/// `hint-fn $ Fn …`, `hint-fn Async` or `hint-fn (Async …)`.
pub(super) fn is_bare_hint_fn_type(node: &Cirru) -> bool {
  match node {
    Cirru::Leaf(name) => name.as_ref() == "Async",
    Cirru::List(items) => matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "Fn" | "Async")),
  }
}

/// `hint-fn $ quote $ Fn …` from before `hint-fn` took a bare type.
pub(super) fn unquote_hint_fn_type(node: &Cirru) -> Option<Cirru> {
  let Cirru::List(quoted) = node else { return None };
  let [Cirru::Leaf(head), payload] = quoted.as_slice() else {
    return None;
  };
  (head.as_ref() == "quote" && is_bare_hint_fn_type(payload)).then(|| payload.to_owned())
}

/// Rewrite canonical `::` / `{}` type forms in code type positions into the
/// compact `quote $ ...` syntax. Run after `canonicalize_code_type_syntax`.
pub(super) fn compact_code_type_syntax(node: &Cirru) -> (Cirru, usize) {
  let Cirru::List(items) = node else {
    return (node.clone(), 0);
  };
  let head = items.first().and_then(|item| match item {
    Cirru::Leaf(value) => Some(value.as_ref()),
    _ => None,
  });
  // Quoted data is not code; leave it as written.
  if head == Some("quote") {
    return (node.clone(), 0);
  }
  let mut rewritten = Vec::with_capacity(items.len());
  let mut changed = 0;
  for item in items {
    let (next, count) = compact_code_type_syntax(item);
    rewritten.push(next);
    changed += count;
  }
  let single = match head {
    Some("assert-type" | "unsafe-coerce") if items.len() >= 3 => compact_type_form(&rewritten[2]).map(|compact| (2, compact)),
    // The payload is last: `fn-type schema` (or legacy `hint-fn schema` / `target schema`).
    Some(op) if crate::calcit::CalcitSyntax::is_fn_type_head(op) && matches!(items.len(), 2 | 3) => {
      let index = items.len() - 1;
      compact_hint_fn_map(&rewritten[index])
        .or_else(|| unquote_hint_fn_type(&rewritten[index]))
        .map(|compact| (index, compact))
    }
    _ => None,
  };
  if let Some((index, compact)) = single {
    rewritten[index] = compact;
    changed += 1;
  }
  match head {
    Some(kind @ ("defstruct" | "defenum" | "deftrait")) if items.len() >= 3 => {
      let clauses = crate::calcit::type_expr::data_definition_clause_count(&rewritten[2..]);
      for slot in rewritten.iter_mut().skip(2 + clauses) {
        let Cirru::List(entry) = &*slot else { continue };
        let type_indexes: Vec<usize> = match (kind, entry.as_slice()) {
          ("defstruct", [_, _] | [_, _, _]) => vec![1],
          ("deftrait", [Cirru::Leaf(bracket), _, _]) if bracket.as_ref() == "[]" => vec![2],
          ("deftrait", [_, _]) => vec![1],
          ("defenum", [Cirru::Leaf(tag), ..]) if tag.starts_with(':') => (1..entry.len()).collect(),
          _ => vec![],
        };
        let mut next_entry = entry.clone();
        for type_index in type_indexes {
          if let Some(compact) = compact_type_form(&entry[type_index]) {
            next_entry[type_index] = compact;
            changed += 1;
          }
        }
        *slot = Cirru::List(next_entry);
      }
    }
    // Every `defunion` slot after the name is a member type. A bare compound
    // member such as `(Map Tag Number)` would be evaluated as a call by the JS
    // backend, so it gets the same quoted spelling as struct fields.
    Some("defunion") if items.len() >= 3 => {
      for slot in rewritten.iter_mut().skip(2) {
        if let Some(compact) = compact_type_form(slot) {
          *slot = compact;
          changed += 1;
        }
      }
    }
    _ => {}
  }
  (Cirru::List(rewritten), changed)
}

pub(super) fn migrate_code_type_syntax(node: &Cirru) -> (Cirru, usize) {
  migrate_code_type_syntax_in(node, true)
}

pub(super) fn migrate_code_type_syntax_in(node: &Cirru, decoders: bool) -> (Cirru, usize) {
  let (canonical, legacy) = canonicalize_code_type_syntax_in(node, decoders, false);
  let (compact, count) = compact_code_type_syntax(&canonical);
  // Quoted type names in data declarations are retired since 0.35.0 (#2516).
  let (unquoted, quoted) = unquote_declaration_types(&compact);
  // Quoted compound types in type-only positions are retired since 0.37.0 (#2583).
  let (bare, compound) = unquote_compound_types(&unquoted);
  (bare, legacy + count + quoted + compound)
}

/// The compact spelling of a legacy decode or cast target type, such as
/// `quote $ List Dynamic` for `:: 'List 'Dynamic`; `None` when the form is
/// already compact or names a value reference.
pub fn migrate_decoder_type_argument(node: &Cirru) -> Option<Cirru> {
  if let Cirru::List(items) = node
    && items.first().and_then(canonical_schema_symbol_from_cirru).is_some()
    && crate::calcit::type_expr::is_bare_compact_payload(node)
  {
    return None;
  }
  let (canonical, legacy) = canonicalize_type_expression(node);
  match compact_type_form(&canonical) {
    Some(compact) => Some(compact),
    None if legacy > 0 && canonicalize_legacy_type_leaf(node).is_some() => Some(canonical),
    None => None,
  }
}

/// The full `calcit edit format` rewrite of one code tree: the legacy type
/// migration that loading enforces, including the quoted type names of data
/// declarations that 0.35.0 removed (#2516) and the quoted compound types that
/// 0.37.0 removed (#2583).
pub(super) fn format_code_type_syntax(node: &Cirru) -> (Cirru, usize) {
  let (code, count) = migrate_code_type_syntax(node);
  // Positional generics of data declarations become clauses in 0.42.0 (#2700).
  let (code, clauses) = migrate_data_definition_clauses(&code);
  (code, count + clauses)
}

/// How many forms after the name of a `defstruct` / `defenum` are its
/// `(:generics …)` / `(:where …)` clauses (#2700).
pub fn data_definition_clause_count(after_name: &[Cirru]) -> usize {
  crate::calcit::type_expr::data_definition_clause_count(after_name)
}

/// Rewrite the positional generics and bounds of `defstruct` / `defenum`,
/// `([] T U)` and `({} (T Debug))`, into the `(:generics T U)` and
/// `(:where (T Debug))` clauses that `Fn` also takes (#2700). Quotes on the
/// type variables are dropped. Returns how many declarations changed.
pub fn migrate_data_definition_clauses(node: &Cirru) -> (Cirru, usize) {
  let Cirru::List(items) = node else {
    return (node.clone(), 0);
  };
  // Quoted data is not code.
  if is_cirru_leaf(items.first(), "quote") {
    return (node.clone(), 0);
  }
  let mut rewritten = Vec::with_capacity(items.len());
  let mut changed = 0;
  for item in items {
    let (next, count) = migrate_data_definition_clauses(item);
    rewritten.push(next);
    changed += count;
  }
  let is_data_definition = matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "defstruct" | "defenum"));
  if !is_data_definition || rewritten.len() < 3 {
    return (Cirru::List(rewritten), changed);
  }
  let Some(params) = positional_generic_params(&rewritten[2]) else {
    return (Cirru::List(rewritten), changed);
  };
  let mut generics = vec![Cirru::leaf(":generics")];
  generics.extend(params);
  let mut next = vec![rewritten[0].clone(), rewritten[1].clone(), Cirru::List(generics)];
  let mut rest = 3;
  if let Some(bounds) = rewritten.get(3).and_then(positional_where_bounds) {
    let mut clause = vec![Cirru::leaf(":where")];
    clause.extend(bounds);
    next.push(Cirru::List(clause));
    rest = 4;
  }
  next.extend(rewritten.into_iter().skip(rest));
  (Cirru::List(next), changed + 1)
}

/// The type variables of a positional generics list `[] T 'U` (or a plain
/// `(T U)`), without quotes.
pub(super) fn positional_generic_params(form: &Cirru) -> Option<Vec<Cirru>> {
  let Cirru::List(entry) = form else { return None };
  let skip = usize::from(is_cirru_leaf(entry.first(), "[]"));
  let params = &entry[skip..];
  let is_type_var = |param: &Cirru| matches!(param, Cirru::Leaf(name) if name.trim_start_matches('\'').chars().next().is_some_and(|c| c.is_ascii_uppercase()));
  if params.is_empty() || !params.iter().all(is_type_var) {
    return None;
  }
  Some(
    params
      .iter()
      .map(|param| match param {
        Cirru::Leaf(name) => Cirru::leaf(name.trim_start_matches('\'')),
        other => other.clone(),
      })
      .collect(),
  )
}

/// The entries of a positional bounds map `{} (T Debug) …`, with the quote
/// dropped from each type variable.
pub(super) fn positional_where_bounds(form: &Cirru) -> Option<Vec<Cirru>> {
  let Cirru::List(entry) = form else { return None };
  if !is_cirru_leaf(entry.first(), "{}") || entry.len() < 2 {
    return None;
  }
  entry
    .iter()
    .skip(1)
    .map(|bound| match bound {
      Cirru::List(pair) if pair.len() >= 2 && matches!(pair[0], Cirru::Leaf(_)) => {
        let mut pair = pair.clone();
        if let Cirru::Leaf(name) = &pair[0] {
          pair[0] = Cirru::leaf(name.trim_start_matches('\''));
        }
        Some(Cirru::List(pair))
      }
      _ => None,
    })
    .collect()
}

/// Drop the quote from a single type name in `assert-type` / `unsafe-coerce`
/// when the bare name means the same type (#2654): a built-in type such as
/// `'Number`, or, for `assert-type`, a name `bare_ok` accepts (a generic of
/// the enclosing definition, or a Struct/Enum declared in the same namespace). Other quoted
/// names, type slots `'*name` and qualified names stay as written, and quoted
/// data and `quasiquote` templates are not touched.
pub fn unquote_assertion_type_names(node: &Cirru, bare_ok: &dyn Fn(&str) -> bool) -> (Cirru, usize) {
  let bound = binding_names(node);
  unquote_assertion_type_names_in(node, bare_ok, &|name| bound.contains(name))
}

pub(super) fn unquote_assertion_type_names_in(
  node: &Cirru,
  bare_ok: &dyn Fn(&str) -> bool,
  locally_bound: &dyn Fn(&str) -> bool,
) -> (Cirru, usize) {
  let Cirru::List(items) = node else {
    return (node.clone(), 0);
  };
  let head = items.first().and_then(|item| match item {
    Cirru::Leaf(value) => Some(value.as_ref()),
    _ => None,
  });
  if matches!(head, Some("quote" | "quasiquote")) {
    return (node.clone(), 0);
  }
  let mut rewritten = Vec::with_capacity(items.len());
  let mut changed = 0;
  for item in items {
    let (next, count) = unquote_assertion_type_names_in(item, bare_ok, locally_bound);
    rewritten.push(next);
    changed += count;
  }
  if matches!(head, Some("assert-type" | "unsafe-coerce"))
    && rewritten.len() == 3
    && let Cirru::Leaf(written) = &rewritten[2]
    && let Some(name) = written.strip_prefix('\'')
    && !name.is_empty()
    && !name.starts_with(['\'', '*'])
    && !name.contains('/')
    && !locally_bound(name)
    && (CalcitTypeAnnotation::canonical_type_symbol_name(name) == Some(name)
      || CalcitTypeAnnotation::open_family_type(name).is_some()
      || (head == Some("assert-type") && bare_ok(name)))
  {
    rewritten[2] = Cirru::leaf(name);
    changed += 1;
  }
  (Cirru::List(rewritten), changed)
}

/// Names that `let`, `&let`, `let[]`, `if-let`, `when-let`, `loop`, `fn`,
/// `defn` or `defmacro` bind anywhere in a tree. A local binding can hold a Struct/Enum definition, and a bare
/// name in `assert-type` then resolves to it, so such names keep the quote.
pub(super) fn binding_names(node: &Cirru) -> HashSet<String> {
  fn add_leaves(node: &Cirru, out: &mut HashSet<String>) {
    match node {
      Cirru::Leaf(name) => {
        out.insert(name.to_string());
      }
      Cirru::List(items) => items.iter().for_each(|item| add_leaves(item, out)),
    }
  }
  fn walk(node: &Cirru, out: &mut HashSet<String>) {
    let Cirru::List(items) = node else { return };
    let head = match items.first() {
      Some(Cirru::Leaf(head)) => head.as_ref(),
      _ => "",
    };
    match head {
      "quote" => return,
      "let" | "loop" => {
        if let Some(Cirru::List(pairs)) = items.get(1) {
          for pair in pairs {
            if let Cirru::List(pair) = pair
              && let Some(name) = pair.first()
            {
              add_leaves(name, out);
            }
          }
        }
      }
      "&let" | "if-let" | "when-let" => {
        if let Some(Cirru::List(pair)) = items.get(1)
          && let Some(name) = pair.first()
        {
          add_leaves(name, out);
        }
      }
      // `let[] (a b) xs` and `let{} (a b) record` destructure into the listed names.
      "let[]" | "let{}" => {
        if let Some(names) = items.get(1) {
          add_leaves(names, out);
        }
      }
      "fn" => {
        if let Some(params) = items.get(1) {
          add_leaves(params, out);
        }
      }
      "defn" | "defmacro" => {
        if let Some(params) = items.get(2) {
          add_leaves(params, out);
        }
      }
      // `match v ((:some x) body) ...` binds the names in each branch pattern.
      "match" | "tag-match" => {
        for branch in items.iter().skip(2) {
          if let Cirru::List(branch) = branch
            && let Some(pattern @ Cirru::List(_)) = branch.first()
          {
            add_leaves(pattern, out);
          }
        }
      }
      _ => {}
    }
    items.iter().for_each(|item| walk(item, out));
  }
  let mut out = HashSet::new();
  walk(node, &mut out);
  out
}

/// Definition names of `calcit.core`. A bare name in `assert-type` that
/// matches one resolves to the core definition even when the namespace
/// declares its own, so only the quoted spelling names the local one.
pub(super) fn core_def_names() -> &'static HashSet<String> {
  static NAMES: std::sync::LazyLock<HashSet<String>> = std::sync::LazyLock::new(|| {
    crate::core_runtime_snapshot()
      .ok()
      .and_then(|core| {
        core
          .files
          .get(crate::calcit::CORE_NS)
          .map(|file| file.defs.keys().cloned().collect())
      })
      .unwrap_or_default()
  });
  &NAMES
}

/// Names that a bare type position in this namespace resolves to its own
/// Struct or Enum declaration: names shadowing a core definition are left out.
pub(super) fn local_nominal_type_names(file: &FileInSnapShot) -> HashSet<String> {
  let core = core_def_names();
  file
    .defs
    .iter()
    .filter(|(name, _)| !core.contains(name.as_str()))
    .filter(|(_, entry)| {
      matches!(&entry.code, Cirru::List(items)
        if matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "defstruct" | "defenum")))
    })
    .map(|(name, _)| name.to_owned())
    .collect()
}

pub(super) fn schema_generic_names(schema: &CalcitTypeAnnotation) -> Vec<Arc<str>> {
  match schema {
    CalcitTypeAnnotation::Fn(signature) => signature.generics.as_ref().clone(),
    _ => vec![],
  }
}

/// The payload of `quote $ <compound type>` when it can be written bare, such
/// as `List Number`; `None` for other forms.
pub(super) fn unquote_compound_type(node: &Cirru) -> Option<Cirru> {
  let Cirru::List(items) = node else { return None };
  match items.as_slice() {
    [Cirru::Leaf(head), payload]
      if head.as_ref() == "quote"
        && crate::calcit::type_expr::is_bare_compact_payload(payload)
        && crate::calcit::type_expr::desugar_type_expr(payload).is_ok() =>
    {
      Some(payload.to_owned())
    }
    _ => None,
  }
}

/// Drop the quote from compound types in every position that only holds a
/// type (#2581, #2582): `assert-type xs $ quote $ List Number` becomes
/// `assert-type xs $ List Number`, and the same for `unsafe-coerce`, decoder
/// targets, `defstruct` field types, `defenum` payloads, `defunion` members
/// and `deftrait` method types. Loading rejects what this rewrites since
/// 0.37.0 (#2583); `calcit edit format` applies it.
pub fn unquote_compound_types(node: &Cirru) -> (Cirru, usize) {
  let Cirru::List(items) = node else {
    return (node.clone(), 0);
  };
  let head = items.first().and_then(|item| match item {
    Cirru::Leaf(value) => Some(value.as_ref()),
    _ => None,
  });
  // Quoted data is not code, and a `quasiquote` template is data that a
  // macro returns: its type positions are rewritten where it expands.
  if matches!(head, Some("quote" | "quasiquote")) {
    return (node.clone(), 0);
  }
  let mut rewritten = Vec::with_capacity(items.len());
  let mut changed = 0;
  for item in items {
    let (next, count) = unquote_compound_types(item);
    rewritten.push(next);
    changed += count;
  }
  let mut unquote = |slot: &mut Cirru| {
    if let Some(bare) = unquote_compound_type(slot) {
      *slot = bare;
      changed += 1;
    }
  };
  match head {
    Some("assert-type" | "unsafe-coerce") if rewritten.len() >= 3 => unquote(&mut rewritten[2]),
    _ if is_decoder_type_head(head) && rewritten.len() == 3 => unquote(&mut rewritten[2]),
    Some("defunion") if rewritten.len() >= 3 => rewritten.iter_mut().skip(2).for_each(unquote),
    Some(kind @ ("defstruct" | "defenum" | "deftrait")) if rewritten.len() >= 3 => {
      let mut member = |entry: &mut Vec<Cirru>| {
        let tagged = matches!(entry.first(), Some(Cirru::Leaf(key)) if key.starts_with([':', '.']));
        let range = match (kind, entry.len()) {
          ("defstruct", 2 | 3) if tagged => 1..2,
          ("defenum", len) if tagged => 1..len,
          ("deftrait", 2) if tagged => 1..2,
          ("deftrait", 3) if is_cirru_leaf(entry.first(), "[]") => 2..3,
          _ => return,
        };
        for index in range {
          unquote(&mut entry[index]);
        }
      };
      for slot in rewritten.iter_mut().skip(2) {
        let Cirru::List(entry) = slot else { continue };
        // Members may also be wrapped in one `{}` form: `defstruct Box $ {} (:items …)`.
        if is_cirru_leaf(entry.first(), "{}") {
          for inner in entry.iter_mut().skip(1) {
            if let Cirru::List(wrapped) = inner {
              member(wrapped);
            }
          }
        } else {
          member(entry);
        }
      }
    }
    _ => {}
  }
  (Cirru::List(rewritten), changed)
}

/// Drop the quote from the type names in `defstruct`, `defenum` and
/// `defunion` (#2516): `'Number` and `quote Number` become `Number`, and
/// generic parameters `[] 'T` and bounds `{} $ 'T Debug` lose their quotes.
/// Compound types such as `quote $ List Number` keep their quote, and struct
/// field defaults stay as written.
pub fn unquote_declaration_types(node: &Cirru) -> (Cirru, usize) {
  let Cirru::List(items) = node else {
    return (node.clone(), 0);
  };
  let head = items.first().and_then(|item| match item {
    Cirru::Leaf(value) => Some(value.as_ref()),
    _ => None,
  });
  // Quoted data is not code.
  if head == Some("quote") {
    return (node.clone(), 0);
  }
  let mut rewritten = Vec::with_capacity(items.len());
  let mut changed = 0;
  for item in items {
    let (next, count) = unquote_declaration_types(item);
    rewritten.push(next);
    changed += count;
  }
  match head {
    Some(kind @ ("defstruct" | "defenum")) if rewritten.len() >= 3 => {
      // `(:generics T)` / `(:where (T Debug))` hold bare names already.
      let clauses = crate::calcit::type_expr::data_definition_clause_count(&rewritten[2..]);
      for (index, slot) in rewritten.iter_mut().enumerate().skip(2 + clauses) {
        let (next, count) = unquote_member_slot(kind, slot, index == 2);
        *slot = next;
        changed += count;
      }
    }
    Some("defunion") => {
      for slot in rewritten.iter_mut().skip(2) {
        if let Some(next) = unquote_declared_type(slot) {
          *slot = next;
          changed += 1;
        }
      }
    }
    _ => {}
  }
  (Cirru::List(rewritten), changed)
}

/// One slot after the name of `defstruct` / `defenum`: a member entry, a `{}`
/// wrapper of member entries, or (first slot only) the generic parameter list.
pub(super) fn unquote_member_slot(kind: &str, slot: &Cirru, first_slot: bool) -> (Cirru, usize) {
  let Cirru::List(entry) = slot else {
    return (slot.clone(), 0);
  };
  let first = entry.first();
  if is_tag_leaf(first) {
    // `defstruct` fields hold one type followed by an optional default value;
    // every `defenum` payload is a type.
    let last = if kind == "defstruct" { 2.min(entry.len()) } else { entry.len() };
    let mut next = entry.clone();
    let mut changed = 0;
    for item in next.iter_mut().take(last).skip(1) {
      if let Some(unquoted) = unquote_declared_type(item) {
        *item = unquoted;
        changed += 1;
      }
    }
    return (Cirru::List(next), changed);
  }
  if is_cirru_leaf(first, "{}") {
    // Either a `{}` wrapper of member entries or the `{} ('T Debug)` bounds,
    // whose entries start with a type variable instead of a tag.
    let mut next = entry.clone();
    let mut changed = 0;
    for item in next.iter_mut().skip(1) {
      let Cirru::List(inner) = item else { continue };
      if is_tag_leaf(inner.first()) {
        let (unquoted, count) = unquote_member_slot(kind, item, false);
        *item = unquoted;
        changed += count;
      } else if let Some(unquoted) = inner
        .first()
        .filter(|key| matches!(key, Cirru::Leaf(_)))
        .and_then(unquote_declared_type)
      {
        let mut bound = inner.clone();
        bound[0] = unquoted;
        *item = Cirru::List(bound);
        changed += 1;
      }
    }
    return (Cirru::List(next), changed);
  }
  if first_slot {
    // Generic parameters: `[] 'T 'U`, or a plain list of quoted names.
    let skip = usize::from(is_cirru_leaf(first, "[]"));
    let params = &entry[skip..];
    if !params.is_empty() && params.iter().all(|param| matches!(param, Cirru::Leaf(_))) {
      let mut next = entry.clone();
      let mut changed = 0;
      for item in next.iter_mut().skip(skip) {
        if let Some(unquoted) = unquote_declared_type(item) {
          *item = unquoted;
          changed += 1;
        }
      }
      return (Cirru::List(next), changed);
    }
  }
  (slot.clone(), 0)
}

/// A data declaration that still quotes its type names, such as
/// `defstruct Point (:x 'Number)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyQuotedDeclarationHit {
  pub ns: String,
  pub def: String,
  /// Empty for the definition code, `example` for an example.
  pub place: String,
  /// Path of the declaration form inside the code or example.
  pub coord: Vec<u16>,
  /// How many type names the form quotes.
  pub count: usize,
  /// The form as `calcit edit format` writes it, on one line.
  pub rewritten: String,
}

impl LegacyQuotedDeclarationHit {
  pub fn message(&self) -> String {
    let place = if self.place.is_empty() {
      String::new()
    } else {
      format!(" ({})", self.place)
    };
    format!(
      "[{LEGACY_TYPE_SYNTAX_CODE}] {}/{}{place} quotes {} type name(s) in a data declaration; 0.35.0 removed this spelling (#2516). \
       Write `{}`, or run `calcit <snapshot> edit format` to migrate the Snapshot",
      self.ns, self.def, self.count, self.rewritten
    )
  }
}

/// Find the `defstruct` / `defenum` / `defunion` forms in project definitions,
/// examples and tests that `calcit edit format` would unquote.
pub fn collect_legacy_quoted_declaration_hits(snapshot: &Snapshot, namespaces: &HashSet<String>) -> Vec<LegacyQuotedDeclarationHit> {
  fn walk(node: &Cirru, coord: &mut Vec<u16>, found: &mut Vec<(Vec<u16>, usize, String)>) {
    let Cirru::List(items) = node else { return };
    match items.first() {
      Some(Cirru::Leaf(head)) if head.as_ref() == "quote" => {}
      Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "defstruct" | "defenum" | "defunion") => {
        let (unquoted, count) = unquote_declaration_types(node);
        if count > 0 {
          found.push((coord.clone(), count, render_cirru_inline(&unquoted)));
        }
      }
      _ => {
        for (index, item) in items.iter().enumerate() {
          coord.push(index as u16);
          walk(item, coord, found);
          coord.pop();
        }
      }
    }
  }
  let mut hits = vec![];
  let mut names: Vec<&String> = namespaces
    .iter()
    .filter(|ns| ns.as_str() != crate::calcit::CORE_NS && snapshot.files.contains_key(*ns))
    .collect();
  names.sort();
  for ns in names {
    let file = &snapshot.files[ns];
    let mut defs: Vec<&String> = file.defs.keys().collect();
    defs.sort();
    for def in defs {
      let entry = &file.defs[def];
      let codes = std::iter::once((String::new(), &entry.code))
        .chain(entry.examples.iter().map(|example| ("example".to_owned(), example)))
        .chain(entry.tests.iter().map(|test| (format!("test `{}`", test.name), &test.code)));
      for (place, code) in codes {
        let mut found = vec![];
        walk(code, &mut vec![], &mut found);
        for (coord, count, rewritten) in found {
          hits.push(LegacyQuotedDeclarationHit {
            ns: ns.to_owned(),
            def: def.to_owned(),
            place: place.clone(),
            coord,
            count,
            rewritten,
          });
        }
      }
    }
  }
  hits
}

/// `'Number` → `Number`; `None` for forms that are already bare and for
/// compound types, which keep their quote for now.
pub(super) fn unquote_declared_type(node: &Cirru) -> Option<Cirru> {
  match node {
    Cirru::Leaf(value) => {
      let name = value.strip_prefix('\'')?;
      (!name.is_empty() && !name.starts_with('\'')).then(|| Cirru::leaf(name))
    }
    Cirru::List(items) => match items.as_slice() {
      [Cirru::Leaf(head), Cirru::Leaf(name)] if head.as_ref() == "quote" && !name.starts_with(['\'', ':']) => {
        Some(Cirru::Leaf(name.clone()))
      }
      _ => None,
    },
  }
}

/// Rewrite legacy `hint-fn` form heads in code, examples, and tests to `fn-type`.
/// Quoted data (`quote ...`) is left untouched. Used by `calcit edit format`.
pub fn canonicalize_snapshot_hint_fn(snapshot: &mut Snapshot) -> usize {
  let mut changed = 0;
  for file in snapshot.files.values_mut() {
    for entry in file.defs.values_mut() {
      let (code, count) = canonicalize_code_hint_fn(&entry.code);
      if count > 0 {
        entry.code = code;
        changed += count;
      }
      for example in entry.examples.iter_mut() {
        let (next, count) = canonicalize_code_hint_fn(example);
        if count > 0 {
          *example = next;
          changed += count;
        }
      }
      for test in entry.tests.iter_mut() {
        let (next, count) = canonicalize_code_hint_fn(&test.code);
        if count > 0 {
          test.code = next;
          changed += count;
        }
      }
    }
  }
  changed
}

fn canonicalize_code_hint_fn(node: &Cirru) -> (Cirru, usize) {
  let Cirru::List(items) = node else {
    return (node.clone(), 0);
  };
  let head = items.first().and_then(|item| match item {
    Cirru::Leaf(value) => Some(value.as_ref()),
    _ => None,
  });
  if head == Some("quote") {
    return (node.clone(), 0);
  }
  let mut rewritten = Vec::with_capacity(items.len());
  let mut changed = 0;
  for item in items {
    let (next, count) = canonicalize_code_hint_fn(item);
    rewritten.push(next);
    changed += count;
  }
  if head == Some(crate::calcit::LEGACY_HINT_FN_SYNTAX_NAME) && rewritten.len() >= 2 {
    rewritten[0] = Cirru::leaf(crate::calcit::FN_TYPE_SYNTAX_NAME);
    changed += 1;
  }
  (Cirru::List(rewritten), changed)
}

/// Rewrite legacy `[]` markers in `:require` import rules and `:refer` name lists.
/// Used by `calcit edit format` to migrate existing snapshots to canonical syntax lists.
pub fn canonicalize_snapshot_require_lists(snapshot: &mut Snapshot) -> usize {
  let mut changed = 0;
  for file in snapshot.files.values_mut() {
    let Cirru::List(ns_items) = &mut file.ns.code else {
      continue;
    };
    if !ns_items.first().is_some_and(|head| head.eq_leaf("ns")) {
      continue;
    }
    for clause in ns_items.iter_mut().skip(2) {
      let Cirru::List(require_items) = clause else {
        continue;
      };
      if !require_items.first().is_some_and(|head| head.eq_leaf(":require")) {
        continue;
      }
      for rule in require_items.iter_mut().skip(1) {
        let Cirru::List(rule_items) = rule else {
          continue;
        };
        if rule_items.first().is_some_and(|head| head.eq_leaf(";")) {
          continue;
        }
        let mut rule_changed = false;
        if rule_items.first().is_some_and(|head| head.eq_leaf("[]")) {
          rule_items.remove(0);
          rule_changed = true;
        }
        if rule_items.len() == 3
          && rule_items[1].eq_leaf(":refer")
          && let Cirru::List(names) = &mut rule_items[2]
        {
          let before = names.len();
          names.retain(|name| !name.eq_leaf("[]"));
          if names.len() != before {
            rule_changed = true;
          }
        }
        if rule_changed {
          changed += 1;
        }
      }
    }
  }
  changed
}

/// Rewrite legacy tag-based type syntax in code type positions. This is intentionally
/// called by `calcit edit format`, not by unrelated structural edits: old snapshots stay
/// compatible until users explicitly request canonical formatting.
pub fn canonicalize_snapshot_type_syntax(snapshot: &mut Snapshot) -> usize {
  let mut changed = 0;
  for file in snapshot.files.values_mut() {
    let (ns_code, count) = canonicalize_code_type_syntax(&file.ns.code);
    file.ns.code = ns_code;
    changed += count;
    let nominal = local_nominal_type_names(file);
    for entry in file.defs.values_mut() {
      let generics = schema_generic_names(&entry.schema);
      let bare_ok = |name: &str| nominal.contains(name) || generics.iter().any(|generic| generic.as_ref() == name);
      let format = |node: &Cirru| {
        let (code, count) = format_code_type_syntax(node);
        let (code, unquoted) = unquote_assertion_type_names(&code, &bare_ok);
        (code, count + unquoted)
      };
      let (code, count) = format(&entry.code);
      entry.code = code;
      changed += count;
      let mut rewritten_examples = Vec::with_capacity(entry.examples.len());
      for example in &entry.examples {
        let (code, count) = format(example);
        rewritten_examples.push(code);
        changed += count;
      }
      entry.examples = rewritten_examples;
      for test in entry.tests.iter_mut() {
        let (code, count) = format(&test.code);
        test.code = code;
        changed += count;
      }
    }
  }
  changed
}

/// Shorten fully qualified type names in definition schemas when the short
/// spelling resolves to the same definition (#2677), following
/// `program::resolve_type_name_in_ns`: a local definition, then a `:refer`
/// import, then `calcit.core`. `my.ns/Foo` in `my.ns` and a referred
/// `lib.ns/Foo` become `Foo`; `calcit.core/Debug` becomes `Debug` when nothing
/// local or referred is named `Debug`; `lib.ns/Foo` imported with
/// `(lib.ns :as lib)` becomes `lib/Foo`. Generic parameter names are never
/// produced, and schemas that do not round-trip compactly are left alone.
///
/// `dependency_namespaces` lists the namespaces of the project's modules. An
/// alias that is also a namespace resolves as that namespace first, so
/// `alias/Name` could name a different type; with `None` (the modules could
/// not be loaded) no name is shortened to an alias form.
pub fn shorten_snapshot_type_names(snapshot: &mut Snapshot, dependency_namespaces: Option<&HashSet<String>>) -> usize {
  let mut changed = 0;
  let loaded_namespaces: HashSet<String> = snapshot.files.keys().cloned().collect();
  let alias_is_safe = |alias: &str, prefix: &str| {
    alias == prefix || dependency_namespaces.is_some_and(|deps| !loaded_namespaces.contains(alias) && !deps.contains(alias))
  };
  for (ns, file) in snapshot.files.iter_mut() {
    if ns == crate::calcit::CORE_NS || ns.ends_with(".$meta") {
      continue;
    }
    let imports = crate::program::extract_import_map(&file.ns.code, ns).unwrap_or_default();
    let local_defs: HashSet<String> = file.defs.keys().cloned().collect();
    let names = TypeNameScope {
      ns,
      imports: &imports,
      local_defs: &local_defs,
      alias_is_safe: &alias_is_safe,
    };
    for entry in file.defs.values_mut() {
      let generics = schema_generic_names(&entry.schema);
      // Code type positions: `assert-type` and compact `hint-fn` (#2682).
      // There a bare name that calcit.core also defines resolves to core, and
      // a local binding shadows a definition, so neither is produced.
      // Bindings in examples and tests shadow names there just as they do in code.
      let mut bound = binding_names(&entry.code);
      for tree in entry.examples.iter().chain(entry.tests.iter().map(|test| &test.code)) {
        bound.extend(binding_names(tree));
      }
      let code_shorten = |leaf: &str| {
        names.shorten(leaf, &generics).filter(|short| {
          short.contains('/')
            || !(bound.contains(short.as_str())
              || (leaf.rsplit_once('/').map(|(prefix, _)| prefix) != Some(crate::calcit::CORE_NS)
                && core_def_names().contains(short.as_str())))
        })
      };
      let mut shorten_code = |node: &mut Cirru| {
        let (next, count) = shorten_code_type_names(node, &code_shorten);
        if count > 0 {
          *node = next;
          changed += count;
        }
      };
      shorten_code(&mut entry.code);
      entry.examples.iter_mut().for_each(&mut shorten_code);
      for test in entry.tests.iter_mut() {
        shorten_code(&mut test.code);
      }

      let Edn::Quote(compact) = schema_annotation_to_storage_edn(&entry.schema) else {
        continue;
      };
      let mut count = 0;
      let rewritten = map_cirru_leaves(&compact, &mut |leaf| {
        let short = names.shorten(leaf, &generics)?;
        count += 1;
        Some(short)
      });
      if count == 0 {
        continue;
      }
      if let Ok(schema) = parse_schema_annotation_for_write(&rewritten) {
        entry.schema = schema;
        changed += count;
      }
    }
  }
  changed
}

/// How a namespace resolves type names, for shortening `prefix/Name` to the
/// shortest spelling that names the same definition (#2677).
pub(super) struct TypeNameScope<'a> {
  pub(super) ns: &'a str,
  pub(super) imports: &'a HashMap<Arc<str>, Arc<crate::program::ImportRule>>,
  pub(super) local_defs: &'a HashSet<String>,
  pub(super) alias_is_safe: &'a dyn Fn(&str, &str) -> bool,
}

impl TypeNameScope<'_> {
  pub(super) fn shorten(&self, leaf: &str, generics: &[Arc<str>]) -> Option<String> {
    let (prefix, name) = leaf.rsplit_once('/')?;
    if prefix.is_empty() || !name.starts_with(|c: char| c.is_ascii_uppercase()) || generics.iter().any(|g| g.as_ref() == name) {
      return None;
    }
    let referred = self.imports.get(name).map(|rule| rule.as_ref());
    // A bare built-in name such as `Number` parses as the built-in type,
    // not as a nominal definition that shares its name.
    let bare_target = if CalcitTypeAnnotation::canonical_type_symbol_name(name).is_some() {
      None
    } else if self.local_defs.contains(name) {
      Some(self.ns)
    } else if let Some(crate::program::ImportRule::NsReferDef(target, def)) = referred {
      (def.as_ref() == name).then_some(target.as_ref())
    } else if referred.is_none() {
      Some(crate::calcit::CORE_NS)
    } else {
      None
    };
    if bare_target == Some(prefix) {
      return Some(name.to_owned());
    }
    self
      .imports
      .iter()
      .filter_map(|(alias, rule)| match rule.as_ref() {
        crate::program::ImportRule::NsAs(target) if target.as_ref() == prefix && (self.alias_is_safe)(alias.as_ref(), prefix) => {
          Some(format!("{alias}/{name}"))
        }
        _ => None,
      })
      .filter(|short| short.len() < leaf.len())
      .min_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)))
  }
}

/// Shorten type names in `assert-type value 'app.lib/Task` (the quote is
/// dropped with it) and in compact `hint-fn $ Fn …` forms. Quoted data and
/// `quasiquote` templates are not touched.
pub(super) fn shorten_code_type_names(node: &Cirru, shorten: &dyn Fn(&str) -> Option<String>) -> (Cirru, usize) {
  let Cirru::List(items) = node else {
    return (node.clone(), 0);
  };
  let head = match items.first() {
    Some(Cirru::Leaf(head)) => head.as_ref(),
    _ => "",
  };
  if matches!(head, "quote" | "quasiquote") {
    return (node.clone(), 0);
  }
  let mut changed = 0;
  let mut rewritten: Vec<Cirru> = items
    .iter()
    .map(|item| {
      let (next, count) = shorten_code_type_names(item, shorten);
      changed += count;
      next
    })
    .collect();
  let mut shorten_compact = |form: &Cirru| {
    map_cirru_leaves(form, &mut |leaf| {
      let short = shorten(leaf)?;
      changed += 1;
      Some(short)
    })
  };
  match (head, rewritten.as_slice()) {
    ("assert-type", [_, _, Cirru::Leaf(written)]) => {
      if let Some(short) = shorten(written.strip_prefix('\'').unwrap_or(written)) {
        rewritten[2] = Cirru::leaf(short);
        changed += 1;
      }
    }
    ("assert-type", [_, _, compound @ Cirru::List(_)]) => {
      rewritten[2] = shorten_compact(compound);
    }
    (head_name, [_, signature @ Cirru::List(parts)])
      if crate::calcit::CalcitSyntax::is_fn_type_head(head_name)
        && matches!(parts.first(), Some(Cirru::Leaf(fn_head)) if fn_head.as_ref() == "Fn") =>
    {
      rewritten[1] = shorten_compact(signature);
    }
    _ => {}
  }
  (Cirru::List(rewritten), changed)
}

pub(super) fn map_cirru_leaves(node: &Cirru, f: &mut dyn FnMut(&str) -> Option<String>) -> Cirru {
  match node {
    Cirru::Leaf(text) => f(text).map_or_else(|| node.clone(), |next| Cirru::Leaf(next.into())),
    Cirru::List(items) => Cirru::List(items.iter().map(|item| map_cirru_leaves(item, f)).collect()),
  }
}

/// Rewrite `Option :some x` to `Some x` and `Option :none` to `None` in
/// definition code, examples and tests: the canonical spelling `calcit edit
/// format` writes (#2652). Definitions that bind `Some`, `None` or `Option`
/// locally, quoted data and `quasiquote` templates keep the long form.
pub fn shorten_snapshot_option_constructors(snapshot: &mut Snapshot) -> usize {
  // A snapshot that carries its own `calcit.core` must define the shorthand
  // names, or the rewritten code would not resolve.
  if let Some(core) = snapshot.files.get(crate::calcit::CORE_NS)
    && !(core.defs.contains_key("Some") && core.defs.contains_key("None"))
  {
    return 0;
  }
  let mut changed = 0;
  for (ns, file) in snapshot.files.iter_mut() {
    for (def, entry) in file.defs.iter_mut() {
      // Inside a user definition named `Option`, `Some` or `None`, the name
      // refers to that definition itself, so a rewrite would change the call.
      if ns != crate::calcit::CORE_NS && matches!(def.as_str(), "Option" | "Some" | "None") {
        continue;
      }
      let mut shorten = |node: &mut Cirru| {
        let (next, count) = shorten_option_constructors(node);
        *node = next;
        changed += count;
      };
      shorten(&mut entry.code);
      entry.examples.iter_mut().for_each(&mut shorten);
      for test in entry.tests.iter_mut() {
        shorten(&mut test.code);
      }
    }
  }
  changed
}

/// See [`shorten_snapshot_option_constructors`]; one code tree.
pub fn shorten_option_constructors(node: &Cirru) -> (Cirru, usize) {
  if option_shorthand_names_bound(node) {
    return (node.clone(), 0);
  }
  shorten_option_constructors_in(node)
}

pub(super) fn shorten_option_constructors_in(node: &Cirru) -> (Cirru, usize) {
  let Cirru::List(items) = node else {
    return (node.clone(), 0);
  };
  match items.as_slice() {
    [Cirru::Leaf(head), ..] if matches!(head.as_ref(), "quote" | "quasiquote") => return (node.clone(), 0),
    [Cirru::Leaf(head), Cirru::Leaf(tag)] if head.as_ref() == "Option" && tag.as_ref() == ":none" => {
      return (Cirru::leaf("None"), 1);
    }
    _ => {}
  }
  let mut changed = 0;
  let mut rewritten: Vec<Cirru> = items
    .iter()
    .map(|item| {
      let (next, count) = shorten_option_constructors_in(item);
      changed += count;
      next
    })
    .collect();
  if let [Cirru::Leaf(head), Cirru::Leaf(tag), _payload] = rewritten.as_slice()
    && head.as_ref() == "Option"
    && tag.as_ref() == ":some"
  {
    rewritten.remove(1);
    rewritten[0] = Cirru::leaf("Some");
    changed += 1;
  }
  (Cirru::List(rewritten), changed)
}

/// Whether a local binding in this tree (see [`binding_names`]) names `Some`,
/// `None` or `Option`, which would change what the short or the long spelling
/// refers to.
pub(super) fn option_shorthand_names_bound(node: &Cirru) -> bool {
  let bound = binding_names(node);
  ["Some", "None", "Option"].iter().any(|name| bound.contains(*name))
}

/// Load a read-only historical Snapshot (for example a Git baseline) for comparison.
///
/// Content accepted by the strict loader is returned unchanged. When the strict loader
/// rejects retired type storage (`E_LEGACY_SYNTAX` / `E_LEGACY_SYNTAX`), the
/// content is normalized in memory through the same steps `calcit edit format` uses
/// ([`load_snapshot_data_for_format`], [`canonicalize_snapshot_type_syntax`],
/// [`render_snapshot_content`]) and the rendered text is reloaded strictly, so callers
/// never receive retired syntax. Nothing is written back. History that is invalid for
/// any other reason keeps the strict error unchanged; representations that
/// `edit format` cannot migrate (such as the removed `Optional<T>`) report the strict
/// diagnostic behind a read-only normalization prefix.
/// The boolean reports whether normalization was needed.
pub fn load_historical_snapshot_data(data: &Edn, path: &str) -> Result<(Snapshot, bool), String> {
  let strict_error = match load_snapshot_data(data, path) {
    Ok(mut snapshot) => {
      // `load_snapshot_data` only validates structure/type storage, so legacy `[]`
      // `:require` lists can pass initial loading and must still be normalized through
      // the same render/reload path to keep historical snapshots consistent with `edit format`.
      if canonicalize_snapshot_require_lists(&mut snapshot) == 0 {
        return Ok((snapshot, false));
      }
      let mut rendered = render_snapshot_content(&snapshot)?;
      crate::util::string::strip_shebang(&mut rendered);
      let reparsed = cirru_edn::parse(&rendered).map_err(|error| error.to_string())?;
      let normalized = load_snapshot_data(&reparsed, path)?;
      return Ok((normalized, true));
    }
    Err(error) => error,
  };
  if !(strict_error.contains(LEGACY_TYPE_SYNTAX_CODE)
    || strict_error.contains(LEGACY_OPTIONAL_TYPE_CODE)
    || strict_error.contains(crate::program::LEGACY_REQUIRE_LIST_ERROR))
  {
    return Err(strict_error);
  }
  let unsupported = |detail: String| {
    let mut message = format!("read-only `edit format` normalization does not support this Snapshot: {strict_error}");
    // The format loader often repeats the strict diagnostic; only add a different cause.
    let repeats_strict = diagnostic_code(&strict_error).is_some_and(|code| detail.contains(code));
    if !repeats_strict {
      message.push_str("\nnormalization failed with: ");
      message.push_str(&detail);
    }
    message
  };
  let (mut snapshot, _migration) = load_snapshot_data_for_format(data, path).map_err(unsupported)?;
  canonicalize_snapshot_require_lists(&mut snapshot);
  canonicalize_snapshot_type_syntax(&mut snapshot);
  let mut rendered = render_snapshot_content(&snapshot).map_err(unsupported)?;
  crate::util::string::strip_shebang(&mut rendered);
  let reparsed = cirru_edn::parse(&rendered).map_err(|error| unsupported(error.to_string()))?;
  let normalized = load_snapshot_data(&reparsed, path).map_err(unsupported)?;
  Ok((normalized, true))
}

/// The first bracketed `[E_…]` diagnostic code in a message.
pub(super) fn diagnostic_code(message: &str) -> Option<&str> {
  let start = message.find("[E_")?;
  let end = start + message[start..].find(']')?;
  Some(&message[start..=end])
}

/// Render snapshot content for runtime snapshot files such as `calcit.cirru`
/// This is a shared utility function used by CLI edit commands
pub fn render_snapshot_content(snapshot: &Snapshot) -> Result<String, String> {
  let migrated = migrate_snapshot_code_for_write(snapshot);
  let snapshot = migrated.as_ref().unwrap_or(snapshot);
  validate_snapshot_contracts_for_write(snapshot)?;

  // Build root level Edn mapping
  let mut edn_map = EdnMapView::default();

  // Build package
  edn_map.insert_key("package", Edn::Str(snapshot.package.as_str().into()));

  // Insert about message (always enforce canonical hint)
  edn_map.insert_key("about", Edn::Str(SNAPSHOT_ABOUT_MESSAGE.into()));

  // Build entries
  let mut entries_map = EdnMapView::default();
  for (k, v) in &snapshot.entries {
    let mut entry_map = EdnMapView::default();
    if v.target.is_none_or(|target| v.mode != target.default_run_mode()) {
      entry_map.insert_key("mode", Edn::tag(v.mode.as_str()));
    }
    entry_map.insert_key("init-fn", Edn::Symbol(v.init_fn.as_str().into()));
    entry_map.insert_key("reload-fn", Edn::Symbol(v.reload_fn.as_str().into()));
    if !v.description.is_empty() {
      entry_map.insert_key("description", Edn::Str(v.description.as_str().into()));
    }
    entry_map.insert_key(
      "modules",
      Edn::from(v.modules.iter().map(|s| Edn::Str(s.as_str().into())).collect::<Vec<_>>()),
    );
    if !v.type_slots.is_empty() {
      entry_map.insert_key("type-slots", type_slots_to_edn(&v.type_slots));
    }
    if !v.feature_policy.is_empty() {
      entry_map.insert_key("feature-policy", feature_policy_to_edn(&v.feature_policy));
    }
    if let Some(target) = v.target {
      entry_map.insert_key("target", Edn::tag(target.as_str()));
    }
    entries_map.insert_key(k.as_str(), entry_map.into());
  }
  if !snapshot.targets.is_empty() {
    edn_map.insert_key(
      "targets",
      Edn::from(snapshot.targets.iter().map(|t| Edn::tag(t.as_str())).collect::<Vec<_>>()),
    );
  }
  edn_map.insert_key("entries", entries_map.into());

  if !snapshot.verification.profiles.is_empty()
    || !snapshot.verification.host_requirements.is_empty()
    || !snapshot.verification.external_gates.is_empty()
  {
    let mut profiles_map = EdnMapView::default();
    for (name, profile) in &snapshot.verification.profiles {
      let mut profile_map = EdnMapView::default();
      profile_map.insert_key(
        "entries",
        Edn::from(profile.entries.iter().map(|entry| Edn::tag(entry.as_str())).collect::<Vec<_>>()),
      );
      profile_map.insert_key(
        "checks",
        Edn::from(profile.checks.iter().map(|check| Edn::tag(check.as_str())).collect::<Vec<_>>()),
      );
      profile_map.insert_key("on-failure", Edn::tag(profile.on_failure.as_str()));
      profiles_map.insert_key(name.as_str(), profile_map.into());
    }
    let mut verification = EdnMapView::default();
    verification.insert_key("schema-version", Edn::from(snapshot.verification.schema_version));
    if !snapshot.verification.host_requirements.is_empty() {
      verification.insert_key(
        "host-requirements",
        Edn::map_from_iter(
          snapshot
            .verification
            .host_requirements
            .iter()
            .map(|(tool, requirement)| (Edn::tag(tool.as_str()), Edn::str(requirement.as_str()))),
        ),
      );
    }
    if !snapshot.verification.external_gates.is_empty() {
      verification.insert_key(
        "external-gates",
        Edn::from(
          snapshot
            .verification
            .external_gates
            .iter()
            .map(|gate| Edn::str(gate.as_str()))
            .collect::<Vec<_>>(),
        ),
      );
    }
    verification.insert_key("profiles", profiles_map.into());
    edn_map.insert_key("verification", verification.into());
  }

  // Build files
  let mut files_map = EdnMapView::default();
  for (k, v) in &snapshot.files {
    // Skip $meta namespaces as they are special and should not be serialized to file
    if k.ends_with(".$meta") {
      continue;
    }
    files_map.insert(Edn::Symbol(k.as_str().into()), Edn::from(v));
  }
  edn_map.insert_key("files", files_map.into());

  let edn_data = Edn::from(edn_map);

  // Normalize on AST directly, avoiding parse-after-format roundtrip.
  let normalized = normalize_pipe_prefixed_leaf(edn_data.cirru());
  let content = cirru_parser::format(std::slice::from_ref(&normalized), true.into())
    .map_err(|e| format!("Failed to format snapshot as Cirru: {e}"))?;

  validate_serialized_snapshot_content(&content)?;

  Ok(content)
}

/// Render one namespace's `FileEntry` value with the same serializer and Cirru
/// formatting `render_snapshot_content` uses for each `:files` entry.
pub fn render_file_entry_content(file: &FileInSnapShot) -> Result<String, String> {
  let normalized = normalize_pipe_prefixed_leaf(Edn::from(file).cirru());
  cirru_parser::format(std::slice::from_ref(&normalized), true.into()).map_err(|e| format!("Failed to format FileEntry as Cirru: {e}"))
}

pub(super) fn normalize_pipe_prefixed_leaf(node: Cirru) -> Cirru {
  match node {
    Cirru::Leaf(token) => {
      if let Some(rest) = token.strip_prefix('"') {
        Cirru::leaf(format!("|{rest}"))
      } else {
        Cirru::Leaf(token)
      }
    }
    Cirru::List(items) => Cirru::List(items.into_iter().map(normalize_pipe_prefixed_leaf).collect()),
  }
}

/// Preserve any existing `#!...` shebang line from `snapshot_path` when writing rendered content.
pub fn preserve_existing_shebang<P: AsRef<Path>>(snapshot_path: P, rendered: String) -> String {
  if rendered.starts_with("#!") {
    return rendered;
  }
  let Ok(file) = std::fs::File::open(snapshot_path.as_ref()) else {
    return rendered;
  };
  let mut reader = std::io::BufReader::new(file);
  let mut first_line = String::new();
  if std::io::BufRead::read_line(&mut reader, &mut first_line).is_ok() {
    let trimmed = first_line.trim_end_matches(['\r', '\n']);
    if trimmed.starts_with("#!") {
      return format!("{trimmed}\n{rendered}");
    }
  }
  rendered
}

/// Save snapshot to a runtime snapshot file such as `calcit.cirru`
/// This is a shared utility function used by CLI edit commands
pub fn save_snapshot_to_file<P: AsRef<Path>>(snapshot_path: P, snapshot: &Snapshot) -> Result<(), String> {
  let content = preserve_existing_shebang(&snapshot_path, render_snapshot_content(snapshot)?);

  crate::util::atomic_write::write_snapshot(snapshot_path, content.as_bytes())
}

/// Returns true when a `defimpl` storage key is a legacy opaque/generated identifier
/// (such as `'%A`, `'%r`, or synthetic `__defimpl_*` keys) rather than a semantic name.
pub fn is_opaque_defimpl_key(key: &str) -> bool {
  (key.starts_with('%') && !key.contains(':')) || key.starts_with("__defimpl_")
}

fn is_defimpl_symbol_leaf(value: &str) -> bool {
  !value.is_empty()
    && !value.starts_with(':')
    && !value.starts_with('|')
    && !value.starts_with('"')
    && !value.chars().any(char::is_whitespace)
}

/// Extract `(receiver_type, trait_name)` symbol text from a `defimpl <Type> <Trait> ...` form.
pub fn defimpl_type_and_trait_symbols(code: &Cirru) -> Option<(&str, &str)> {
  let Cirru::List(items) = code else {
    return None;
  };
  let Some(Cirru::Leaf(head)) = items.first() else {
    return None;
  };
  if head.as_ref() != "defimpl" && !head.ends_with("/defimpl") {
    return None;
  }
  let (Some(Cirru::Leaf(raw_type)), Some(Cirru::Leaf(raw_trait))) = (items.get(1), items.get(2)) else {
    return None;
  };
  if !is_defimpl_symbol_leaf(raw_type) || !is_defimpl_symbol_leaf(raw_trait) {
    return None;
  }
  Some((raw_type.as_ref(), raw_trait.as_ref()))
}

fn local_symbol_segment(symbol: &str) -> &str {
  symbol.rsplit_once('/').map_or(symbol, |(_, local)| local)
}

fn sanitize_defimpl_symbol_segment(symbol: &str) -> String {
  symbol.replace('/', ".")
}

fn defimpl_candidate_keys(raw_type: &str, raw_trait: &str) -> (String, String) {
  let primary = format!("{}:{}", local_symbol_segment(raw_type), local_symbol_segment(raw_trait));
  let qualified = format!(
    "{}:{}",
    sanitize_defimpl_symbol_segment(raw_type),
    sanitize_defimpl_symbol_segment(raw_trait)
  );
  (primary, qualified)
}

fn choose_available_defimpl_key(
  defs: &HashMap<String, CodeEntry>,
  current_key: Option<&str>,
  raw_type: &str,
  raw_trait: &str,
  prefer_qualified: bool,
) -> String {
  let (primary, qualified) = defimpl_candidate_keys(raw_type, raw_trait);
  let is_available = |candidate: &str| !defs.contains_key(candidate) || current_key == Some(candidate);

  if !prefer_qualified && is_available(&primary) {
    return primary;
  }
  if qualified != primary && is_available(&qualified) {
    return qualified;
  }
  if is_available(&primary) {
    return primary;
  }

  let base = if qualified != primary { qualified } else { primary };
  for index in 2usize.. {
    let candidate = format!("{base}-{index}");
    if is_available(&candidate) {
      return candidate;
    }
  }
  unreachable!("usize range exhausted while disambiguating defimpl key")
}

/// Compute a deterministic, collision-free canonical key for a `defimpl <Type> <Trait>`
/// entry within `defs`. Uses `TypeName:TraitName` when unoccupied, falling back to a
/// qualified `ns.TypeName:ns.TraitName` form or numeric suffix on collision.
pub fn canonical_defimpl_key_for_defs(
  defs: &HashMap<String, CodeEntry>,
  current_key: Option<&str>,
  raw_type: &str,
  raw_trait: &str,
) -> String {
  choose_available_defimpl_key(defs, current_key, raw_type, raw_trait, false)
}

fn cirru_contains_def_key_ref(node: &Cirru, target_ns: &str, key: &str, match_unqualified: bool) -> bool {
  match node {
    Cirru::Leaf(leaf) => {
      let text = leaf.as_ref();
      let bare = text.strip_prefix('@').unwrap_or(text);
      if match_unqualified && bare == key {
        return true;
      }
      if let Some((prefix, suffix)) = bare.rsplit_once('/')
        && suffix == key
        && (prefix == target_ns || !prefix.is_empty())
      {
        return true;
      }
      false
    }
    Cirru::List(items) => items
      .iter()
      .any(|item| cirru_contains_def_key_ref(item, target_ns, key, match_unqualified)),
  }
}

/// Returns true when any other definition, namespace import, or entry in `snapshot`
/// explicitly references `(target_ns, key)`. Canonicalizing a referenced key in place
/// would break local or imported symbol resolution, so callers should retain it.
pub fn snapshot_references_def_key(snapshot: &Snapshot, target_ns: &str, key: &str) -> bool {
  let qualified = format!("{target_ns}/{key}");
  if snapshot
    .entries
    .values()
    .any(|entry| entry.init_fn == qualified || entry.reload_fn == qualified)
  {
    return true;
  }
  for (ns_name, file) in &snapshot.files {
    // Check `:ns` forms (e.g. `:refer $ %A`) using unqualified matching as well.
    if cirru_contains_def_key_ref(&file.ns.code, target_ns, key, true) {
      return true;
    }
    let same_ns = ns_name == target_ns;
    for (def_name, entry) in &file.defs {
      if same_ns && def_name == key {
        continue;
      }
      if cirru_contains_def_key_ref(&entry.code, target_ns, key, same_ns)
        || entry
          .examples
          .iter()
          .any(|ex| cirru_contains_def_key_ref(ex, target_ns, key, same_ns))
        || entry
          .tests
          .iter()
          .any(|test| cirru_contains_def_key_ref(&test.code, target_ns, key, same_ns))
      {
        return true;
      }
    }
  }
  false
}

/// Canonicalize opaque `defimpl <Type> <Trait>` keys (such as `'%A`, `'%r`, or
/// `__defimpl_*`) in every namespace of `snapshot` into deterministic `'TypeName:TraitName`
/// keys with collision disambiguation. Keys explicitly referenced elsewhere in the snapshot
/// are retained unchanged to preserve symbol resolution. Returns `(namespace, old_key, new_key)`
/// for every renamed key.
pub fn canonicalize_snapshot_defimpl_keys(snapshot: &mut Snapshot) -> Vec<(String, String, String)> {
  struct DefimplCandidate {
    old_key: String,
    raw_type: String,
    raw_trait: String,
    primary: String,
  }

  let mut namespaces: Vec<String> = snapshot.files.keys().cloned().collect();
  namespaces.sort();

  let mut per_ns_candidates: Vec<(String, Vec<DefimplCandidate>)> = Vec::new();
  for ns in &namespaces {
    let file = &snapshot.files[ns];
    // Do not rewrite namespaces that shadow `defimpl` with a local macro.
    let shadows_defimpl = file
      .defs
      .get("defimpl")
      .is_some_and(|entry| matches!(&entry.code, Cirru::List(items) if items.first().is_some_and(|head| head.eq_leaf("defmacro"))));
    if shadows_defimpl {
      continue;
    }

    let mut candidates: Vec<DefimplCandidate> = file
      .defs
      .iter()
      .filter_map(|(key, entry)| {
        if !is_opaque_defimpl_key(key) {
          return None;
        }
        let (raw_type, raw_trait) = defimpl_type_and_trait_symbols(&entry.code)?;
        if snapshot_references_def_key(snapshot, ns, key) {
          return None;
        }
        let (primary, _) = defimpl_candidate_keys(raw_type, raw_trait);
        Some(DefimplCandidate {
          old_key: key.clone(),
          raw_type: raw_type.to_owned(),
          raw_trait: raw_trait.to_owned(),
          primary,
        })
      })
      .collect();
    if candidates.is_empty() {
      continue;
    }

    // Sort by original key for 100% deterministic assignment across HashMap runs.
    candidates.sort_by(|a, b| a.old_key.cmp(&b.old_key));
    per_ns_candidates.push((ns.clone(), candidates));
  }

  let mut renames = Vec::new();
  for (ns, candidates) in per_ns_candidates {
    let file = snapshot.files.get_mut(&ns).expect("namespace exists");
    let mut primary_counts: HashMap<String, usize> = HashMap::new();
    for candidate in &candidates {
      *primary_counts.entry(candidate.primary.clone()).or_insert(0) += 1;
    }

    for candidate in candidates {
      let prefer_qualified = primary_counts.get(&candidate.primary).copied().unwrap_or(0) > 1;
      let new_key = choose_available_defimpl_key(
        &file.defs,
        Some(&candidate.old_key),
        &candidate.raw_type,
        &candidate.raw_trait,
        prefer_qualified,
      );
      if new_key != candidate.old_key
        && let Some(entry) = file.defs.remove(&candidate.old_key)
      {
        file.defs.insert(new_key.clone(), entry);
        renames.push((ns.clone(), candidate.old_key, new_key));
      }
    }
  }

  renames
}
