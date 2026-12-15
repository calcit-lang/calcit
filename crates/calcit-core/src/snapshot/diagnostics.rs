use super::*;

/// Error code for type syntax that `calcit edit format` rewrites into the compact quote form.
pub const LEGACY_TYPE_SYNTAX_WARNING: &str = "W_LEGACY_TYPE_SYNTAX";
/// Legacy `nil`-oriented helpers (`either`, `;nil`, `non-nil!`, `keys-non-nil`, `merge-non-nil`, `nil->option`)
/// and `nil?`/`non-nil?` checks on concrete non-nullable types.
pub const LEGACY_NIL_USAGE_ERROR: &str = "E_LEGACY_NIL_USAGE";
/// Explicit `Nil` / `:nil` type annotations forbidden in user code (0.64.0).
pub const NIL_TYPE_FORBIDDEN_ERROR: &str = "E_NIL_TYPE_FORBIDDEN";
/// Bare `nil` literals forbidden in user expressions outside `calcit.core` and explicit `:js-ffi` / `(:open :host)` boundaries (0.64.0).
pub const NIL_LITERAL_FORBIDDEN_ERROR: &str = "E_NIL_LITERAL_FORBIDDEN";
/// Runtime type/nil predicates (`nil?`, `non-nil?`, `list?`, `type-of`, ...) banned on ordinary code paths.
pub const RUNTIME_TYPE_PREDICATE_ERROR: &str = "E_RUNTIME_TYPE_PREDICATE";
/// Runtime type/nil predicates (`nil?`, `non-nil?`, `list?`, `type-of`, ...) kept only on explicit `(:open :reflect|:decode)` boundaries.
pub const RUNTIME_TYPE_PREDICATE_WARNING: &str = "W_RUNTIME_TYPE_PREDICATE";
/// Legacy dynamic styles (`impl-traits`, `%{} _`, `%::`) replaced by nominal `defstruct`/`defenum`
/// direct constructors, top-level `(:impls …)` + `defimpl`, or `(Dyn Trait)`.
pub const LEGACY_DYNAMIC_STYLE_ERROR: &str = "E_LEGACY_DYNAMIC_STYLE";
/// Calls to deprecated `calcit.core` dynamic deep-path facades (`assoc-in`, `update-in`, `get-in`, `dissoc-in`) and `pairs-map`.
pub const DEPRECATED_CORE_CALL_WARNING: &str = "W_DEPRECATED_CORE_CALL";
/// User-space variadic `& args` parameters in `defn` / `fn` outside `calcit.core`, `calcit.internal`, and `defmacro`.
pub const DEPRECATED_USER_VARIADIC_WARNING: &str = "W_DEPRECATED_USER_VARIADIC";
/// Dynamic variadic `calcit.core/apply` calls outside `calcit.core` and `calcit.internal`.
pub const DEPRECATED_DYNAMIC_APPLY_WARNING: &str = "W_DEPRECATED_DYNAMIC_APPLY";
pub const LEGACY_TYPE_SYNTAX_CODE: &str = "E_LEGACY_TYPE_SYNTAX";

/// One-line Cirru for diagnostics: nested lists in parentheses, a trailing
/// non-clause list after `$`.
pub fn render_cirru_inline(node: &Cirru) -> String {
  fn item(node: &Cirru) -> String {
    match node {
      Cirru::Leaf(s) => s.to_string(),
      Cirru::List(xs) => format!("({})", line(xs)),
    }
  }
  fn line(xs: &[Cirru]) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(xs.len());
    for (index, x) in xs.iter().enumerate() {
      match x {
        Cirru::List(ys)
          if index + 1 == xs.len()
            && index > 0
            && !ys.is_empty()
            && !matches!(&ys[0], Cirru::Leaf(head) if head.as_ref() == "->" || head.starts_with(':')) =>
        {
          parts.push(format!("$ {}", line(ys)))
        }
        _ => parts.push(item(x)),
      }
    }
    parts.join(" ")
  }
  match node {
    Cirru::Leaf(s) => s.to_string(),
    Cirru::List(xs) => line(xs),
  }
}

/// The first subtree where `before` and `after` differ, as (written, migrated).
/// `'Number` or `quote Number`: the declared type spelling 0.35.0 removes.
pub(super) fn is_quoted_type_name(node: &Cirru) -> bool {
  match node {
    Cirru::Leaf(value) => value.starts_with('\''),
    Cirru::List(items) => {
      items.len() == 2 && matches!(&items[0], Cirru::Leaf(head) if head.as_ref() == "quote") && matches!(&items[1], Cirru::Leaf(_))
    }
  }
}

pub(super) fn first_rewritten_form<'a>(before: &'a Cirru, after: &'a Cirru) -> Option<(&'a Cirru, &'a Cirru)> {
  let quote_head =
    |node: &Cirru| matches!(node, Cirru::List(xs) if matches!(xs.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "quote"));
  match (before, after) {
    // A bare compound type such as `(List Number)` became `(quote (List Number))`.
    _ if quote_head(after) && !quote_head(before) => Some((before, after)),
    // A quoted compound type such as `(quote (List Number))` lost its quote.
    (Cirru::List(xs), _) if quote_head(before) && xs.len() == 2 && xs[1] == *after => Some((before, after)),
    (Cirru::List(xs), Cirru::List(ys)) if xs.len() == ys.len() => xs.iter().zip(ys).find_map(|(x, y)| first_rewritten_form(x, y)),
    _ if before == after => None,
    _ => Some((before, after)),
  }
}

pub(super) fn legacy_type_syntax_error(owner: &str, path: &str, written: &Cirru, migrated: &Cirru) -> String {
  if *migrated == Cirru::List(vec![Cirru::leaf("quote"), written.clone()]) {
    return format!(
      "[{LEGACY_TYPE_SYNTAX_CODE}] {owner} writes the compound type `{}` without a quote; data declarations and trait methods still need `{}`, or run `calcit {path} edit format` to migrate the Snapshot.",
      render_cirru_inline(written),
      render_cirru_inline(migrated)
    );
  }
  if *written == Cirru::List(vec![Cirru::leaf("quote"), migrated.clone()]) {
    return format!(
      "[{LEGACY_TYPE_SYNTAX_CODE}] {owner} quotes the compound type `{}` where only a type fits; 0.37.0 removed this spelling (#2583). Write `{}` instead, or run `calcit {path} edit format` to migrate the Snapshot.",
      render_cirru_inline(written),
      render_cirru_inline(migrated)
    );
  }
  if is_quoted_type_name(written) {
    return format!(
      "[{LEGACY_TYPE_SYNTAX_CODE}] {owner} quotes the type name `{}` in a data declaration; 0.35.0 removed this spelling (#2516). Write `{}` instead, or run `calcit {path} edit format` to migrate the Snapshot.",
      render_cirru_inline(written),
      render_cirru_inline(migrated)
    );
  }
  format!(
    "[{LEGACY_TYPE_SYNTAX_CODE}] {owner} uses the retired `::`/`{{}}` type syntax `{}`; write `{}` instead, or run `calcit {path} edit format` to migrate the Snapshot.",
    render_cirru_inline(written),
    render_cirru_inline(migrated)
  )
}

/// Reject canonical type forms in code type positions that have a compact
/// spelling. Value references and partial hints have none and stay accepted.
pub fn check_code_type_syntax(code: &Cirru, owner: &str, path: &str) -> Result<(), String> {
  check_code_type_syntax_inner(code, owner, path, true)
}

fn check_code_type_syntax_inner(code: &Cirru, owner: &str, path: &str, reject_forbidden_nil_types: bool) -> Result<(), String> {
  if let Some(hit) = find_legacy_any_in_code(code) {
    return Err(format!(
      "[{LEGACY_TYPE_SYNTAX_CODE}] {owner} uses retired `:any` type alias `{}` in `{path}`; write `Dynamic` (or a concrete type / `:generics` type variable) instead.",
      render_cirru_inline(hit)
    ));
  }
  if reject_forbidden_nil_types
    && !owner_is_bundled_core_ns(owner)
    && let Some(hit) = find_forbidden_nil_in_code(code)
  {
    return Err(format!(
      "[{NIL_TYPE_FORBIDDEN_ERROR}] {owner} uses forbidden `Nil` / `:nil` type annotation `{}` in `{path}`; use `Option<T>` for absence, `Unit` for no return value, or `JsNullish<T>` at JS FFI boundaries.",
      render_cirru_inline(hit)
    ));
  }
  // Decode and cast targets are reported during preprocessing as an advisory.
  let (migrated, count) = migrate_code_type_syntax_in(code, false);
  if count == 0 {
    return Ok(());
  }
  match first_rewritten_form(code, &migrated) {
    Some((written, next)) => Err(legacy_type_syntax_error(owner, path, written, next)),
    None => Ok(()),
  }
}

/// Reject `quote $ <compound type>` in type-only positions (#2583). Loading a
/// Snapshot already does this through [`check_code_type_syntax`]; code that
/// skips loading, such as `eval` snippets, uses this narrower check.
pub fn check_quoted_compound_types(code: &Cirru, owner: &str, path: &str) -> Result<(), String> {
  let (bare, count) = unquote_compound_types(code);
  if count == 0 {
    return Ok(());
  }
  match first_rewritten_form(code, &bare) {
    Some((written, next)) => Err(legacy_type_syntax_error(owner, path, written, next)),
    None => Ok(()),
  }
}

/// Reject `:schema` values stored in the canonical EDN form when the compact
/// `quote $ …` form expresses the same type.
pub(super) fn check_raw_schema_syntax(files: &Edn, path: &str) -> Result<(), String> {
  let Ok(files) = files.view_map() else { return Ok(()) };
  for (file_key, file) in files.0.iter() {
    let Some(Edn::Map(defs)) = ffi_metadata_value(file, "defs") else {
      continue;
    };
    for (def_key, entry) in defs.0.iter() {
      let Some(schema) = ffi_metadata_value(entry, "schema") else {
        continue;
      };
      if matches!(schema, Edn::Nil | Edn::Quote(_)) {
        continue;
      }
      let owner = format!("{}/{} :schema", edn_key_text(file_key), edn_key_text(def_key));
      let Ok(annotation) = parse_loaded_schema_annotation(schema, &owner) else {
        continue;
      };
      if let Edn::Quote(compact) = schema_annotation_to_storage_edn(annotation.as_ref()) {
        let compact = match compact {
          Cirru::Leaf(name) => format!("quote {name}"),
          list => format!("quote $ {}", render_cirru_inline(&list)),
        };
        let written = parse_schema_cirru_from_edn(schema)
          .map(|node| render_cirru_inline(&node))
          .unwrap_or_else(|_| schema.to_string());
        return Err(format!(
          "[{LEGACY_TYPE_SYNTAX_CODE}] {owner} uses the retired EDN type syntax `{written}`; store it as `{compact}`, or run `calcit {path} edit format` to migrate the Snapshot."
        ));
      }
    }
  }
  Ok(())
}

/// Error code for the legacy `Optional<T>` type removed in 0.33.0.
pub const LEGACY_OPTIONAL_TYPE_CODE: &str = "E_LEGACY_OPTIONAL_TYPE";

pub(super) fn is_legacy_optional_leaf(value: &str) -> bool {
  matches!(value.trim_start_matches('\''), "Optional" | "calcit.core/Optional")
}

pub(super) fn is_cirru_leaf(node: Option<&Cirru>, expected: &str) -> bool {
  matches!(node, Some(Cirru::Leaf(value)) if value.as_ref() == expected)
}

/// Find a legacy `Optional<T>` inside a type form: a leaf naming `Optional`,
/// or the tag form `(:optional T)` / `(:: :optional T)`.
pub(super) fn find_legacy_optional_in_type(node: &Cirru) -> Option<&Cirru> {
  let Cirru::List(items) = node else {
    return matches!(node, Cirru::Leaf(value) if is_legacy_optional_leaf(value)).then_some(node);
  };
  let legacy_head =
    |item: Option<&Cirru>| matches!(item, Some(Cirru::Leaf(value)) if value.as_ref() == ":optional" || is_legacy_optional_leaf(value));
  if legacy_head(items.first()) || (is_cirru_leaf(items.first(), "::") && legacy_head(items.get(1))) {
    return Some(node);
  }
  // Map literals and compact `Macro` contracts carry types in the values of
  // `(:key value)` entries, so a `:optional` key is not a type.
  if is_cirru_leaf(items.first(), "{}") || is_cirru_leaf(items.first(), "Macro") {
    return items.iter().skip(1).find_map(|entry| match entry {
      Cirru::List(pair) if matches!(pair.first(), Some(Cirru::Leaf(key)) if key.starts_with(':')) => {
        pair.iter().skip(1).find_map(find_legacy_optional_in_type)
      }
      other => find_legacy_optional_in_type(other),
    });
  }
  items.iter().find_map(find_legacy_optional_in_type)
}

/// Find a retired `:any` type alias inside a type expression, skipping non-type
/// metadata slots such as `:features` capability tags and `{}` schema keys.
pub fn find_legacy_any_in_type(node: &Cirru) -> Option<&Cirru> {
  let Cirru::List(items) = node else {
    return matches!(node, Cirru::Leaf(value) if matches!(value.as_ref(), ":any" | "'any")).then_some(node);
  };
  if is_cirru_leaf(items.first(), ":features") {
    return None;
  }
  if is_cirru_leaf(items.first(), "{}") || is_cirru_leaf(items.first(), "Macro") || is_cirru_leaf(items.first(), "Fn") {
    return items.iter().skip(1).find_map(|entry| match entry {
      Cirru::List(pair) if matches!(pair.first(), Some(Cirru::Leaf(key)) if key.starts_with(':')) => {
        if is_cirru_leaf(pair.first(), ":features") {
          None
        } else {
          pair.iter().skip(1).find_map(find_legacy_any_in_type)
        }
      }
      other => find_legacy_any_in_type(other),
    });
  }
  items.iter().find_map(find_legacy_any_in_type)
}

/// Find a retired `:any` type alias in code type positions. Ordinary `:any` tags
/// in data literals, quoted data, struct/enum/trait member names, and `:features`
/// sets are ignored.
pub(super) fn find_legacy_any_in_code(node: &Cirru) -> Option<&Cirru> {
  let Cirru::List(items) = node else {
    return None;
  };
  let head = match items.first() {
    Some(Cirru::Leaf(value)) => Some(value.as_ref()),
    _ => None,
  };
  if matches!(head, Some("quote" | "quasiquote")) {
    return None;
  }
  let mut type_slots: Vec<&Cirru> = Vec::new();
  match head {
    Some("assert-type" | "unsafe-coerce") => {
      if let Some(slot) = items.get(2) {
        type_slots.push(slot);
      }
    }
    Some(op) if is_decoder_type_head(Some(op)) && items.len() == 3 => {
      type_slots.push(&items[2]);
    }
    Some("hint-fn") => {
      type_slots.extend(items.iter().skip(1));
    }
    Some(kind @ ("defstruct" | "defenum" | "defunion" | "deftrait")) => {
      let rest = &items[2.min(items.len())..];
      let clauses = if matches!(kind, "defstruct" | "defenum" | "defunion") {
        crate::calcit::type_expr::data_definition_clause_count(rest)
      } else {
        0
      };
      for slot in rest.iter().skip(clauses) {
        match (kind, slot) {
          ("defunion", _) => type_slots.push(slot),
          ("defstruct", Cirru::List(entry)) => {
            if is_cirru_leaf(entry.first(), "{}") {
              for wrapped in entry.iter().skip(1) {
                if let Cirru::List(pair) = wrapped
                  && matches!(pair.first(), Some(Cirru::Leaf(key)) if key.starts_with(':'))
                  && let Some(ty) = pair.get(1)
                {
                  type_slots.push(ty);
                }
              }
            } else if matches!(entry.first(), Some(Cirru::Leaf(key)) if key.starts_with(':'))
              && let Some(ty) = entry.get(1)
            {
              type_slots.push(ty);
            }
          }
          ("defenum", Cirru::List(entry)) if matches!(entry.first(), Some(Cirru::Leaf(key)) if key.starts_with(':')) => {
            type_slots.extend(entry.iter().skip(1));
          }
          ("deftrait", Cirru::List(entry)) => match entry.as_slice() {
            [Cirru::Leaf(bracket), _, ty] if bracket.as_ref() == "[]" => type_slots.push(ty),
            [Cirru::Leaf(key), ty] if key.starts_with([':', '.']) => type_slots.push(ty),
            _ => {}
          },
          _ => {}
        }
      }
    }
    Some("deftype") => {
      let body = match items.get(2) {
        Some(Cirru::List(clause)) if is_cirru_leaf(clause.first(), ":generics") => items.get(3),
        other => other,
      };
      if let Some(body) = body {
        type_slots.push(body);
      }
    }
    Some("fn" | "defn" | "defmacro" | "defcomp" | "defeffect") => {
      let args_index = if head == Some("fn") { 1 } else { 2 };
      let type_index = args_index + 1;
      if items.len() > type_index + 1 {
        match items.get(type_index) {
          Some(type_form @ Cirru::Leaf(leaf)) if leaf.starts_with(['\'', ':']) => {
            type_slots.push(type_form);
          }
          Some(type_form @ Cirru::List(inner)) if is_cirru_leaf(inner.first(), "::") => {
            type_slots.push(type_form);
          }
          _ => {}
        }
      }
    }
    _ => {}
  }

  type_slots
    .into_iter()
    .find_map(find_legacy_any_in_type)
    .or_else(|| items.iter().find_map(find_legacy_any_in_code))
}

pub(super) fn collect_raw_legacy_any_hits(files: &Edn) -> Vec<String> {
  let mut hits = vec![];
  let Ok(files) = files.view_map() else { return hits };
  for (file_key, file) in files.0.iter() {
    let Some(Edn::Map(defs)) = ffi_metadata_value(file, "defs") else {
      continue;
    };
    for (def_key, entry) in defs.0.iter() {
      let owner = format!("{}/{}", edn_key_text(file_key), edn_key_text(def_key));
      if let Edn::Quote(code) = entry {
        if let Some(form) = find_legacy_any_in_code(code) {
          hits.push(format!("{owner} `{}`", render_cirru_inline(form)));
        }
        continue;
      }
      if let Some(schema) = ffi_metadata_value(entry, "schema")
        && let Some(hit) = find_legacy_any_in_schema_edn(schema)
      {
        hits.push(format!("{owner} :schema `{hit}`"));
      }
      if let Some(Edn::Quote(code)) = ffi_metadata_value(entry, "code")
        && let Some(form) = find_legacy_any_in_code(code)
      {
        hits.push(format!("{owner} `{}`", render_cirru_inline(form)));
      }
      if let Some(Edn::List(examples)) = ffi_metadata_value(entry, "examples") {
        for example in examples.0.iter() {
          if let Edn::Quote(code) = example
            && let Some(form) = find_legacy_any_in_code(code)
          {
            hits.push(format!("{owner} example `{}`", render_cirru_inline(form)));
          }
        }
      }
      if let Some(Edn::List(tests)) = ffi_metadata_value(entry, "tests") {
        for test in tests.0.iter() {
          if let Some(Edn::Quote(code)) = ffi_metadata_value(test, "code")
            && let Some(form) = find_legacy_any_in_code(code)
          {
            hits.push(format!("{owner} test `{}`", render_cirru_inline(form)));
          }
        }
      }
    }
  }
  hits.sort();
  hits
}

pub(super) fn legacy_any_type_error(hits: &[String], path: &str) -> Result<(), String> {
  if hits.is_empty() {
    return Ok(());
  }
  const LISTED: usize = 20;
  let mut listed = hits.iter().take(LISTED).map(|hit| format!("\n  - {hit}")).collect::<String>();
  if hits.len() > LISTED {
    listed.push_str(&format!("\n  - ... and {} more", hits.len() - LISTED));
  }
  Err(format!(
    "[{LEGACY_TYPE_SYNTAX_CODE}] retired `:any` type alias is no longer supported, but `{path}` still uses it:{listed}\nWrite `Dynamic` only for genuinely open boundaries, or use a concrete type, `:generics` type variable, or trait `:where` bound. See docs/run/upgrade.md."
  ))
}

fn owner_is_bundled_core_ns(owner: &str) -> bool {
  let ns = owner.split('/').next().unwrap_or(owner);
  crate::calcit::is_bundled_core_ns(ns) || ns == "calcit.core-test-replay"
}

/// Find a forbidden `Nil` / `:nil` type annotation inside a type expression,
/// skipping non-type metadata slots such as `:features` capability tags and
/// `{}` / `Macro` / `Fn` schema map keys.
pub fn find_forbidden_nil_in_type(node: &Cirru) -> Option<&Cirru> {
  let Cirru::List(items) = node else {
    return matches!(node, Cirru::Leaf(value) if matches!(value.as_ref(), "Nil" | ":nil" | "'Nil" | "'nil" | "nil")).then_some(node);
  };
  if is_cirru_leaf(items.first(), ":features") || is_cirru_leaf(items.first(), ":open") {
    return None;
  }
  if is_cirru_leaf(items.first(), "{}") || is_cirru_leaf(items.first(), "Macro") || is_cirru_leaf(items.first(), "Fn") {
    return items.iter().skip(1).find_map(|entry| match entry {
      Cirru::List(pair) if matches!(pair.first(), Some(Cirru::Leaf(key)) if key.starts_with(':')) => {
        if is_cirru_leaf(pair.first(), ":features") || is_cirru_leaf(pair.first(), ":open") {
          None
        } else {
          pair.iter().skip(1).find_map(find_forbidden_nil_in_type)
        }
      }
      other => find_forbidden_nil_in_type(other),
    });
  }
  items.iter().find_map(find_forbidden_nil_in_type)
}

/// Find a forbidden `Nil` / `:nil` type annotation in code type positions.
/// Ordinary `:nil` tags in data literals, quoted data, struct field names,
/// enum variant names, and `:features` sets are ignored.
pub(super) fn find_forbidden_nil_in_code(node: &Cirru) -> Option<&Cirru> {
  let Cirru::List(items) = node else {
    return None;
  };
  let head = match items.first() {
    Some(Cirru::Leaf(value)) => Some(value.as_ref()),
    _ => None,
  };
  if matches!(head, Some("quote" | "quasiquote")) {
    return None;
  }
  let mut type_slots: Vec<&Cirru> = Vec::new();
  match head {
    Some("assert-type" | "unsafe-coerce") => {
      if let Some(slot) = items.get(2) {
        type_slots.push(slot);
      }
    }
    Some(op) if is_decoder_type_head(Some(op)) && items.len() == 3 => {
      type_slots.push(&items[2]);
    }
    Some("hint-fn") => {
      type_slots.extend(items.iter().skip(1));
    }
    Some(kind @ ("defstruct" | "defenum" | "defunion" | "deftrait")) => {
      let rest = &items[2.min(items.len())..];
      let clauses = if matches!(kind, "defstruct" | "defenum" | "defunion") {
        crate::calcit::type_expr::data_definition_clause_count(rest)
      } else {
        0
      };
      for slot in rest.iter().skip(clauses) {
        match (kind, slot) {
          ("defunion", _) => type_slots.push(slot),
          ("defstruct", Cirru::List(entry)) => {
            if is_cirru_leaf(entry.first(), "{}") {
              for wrapped in entry.iter().skip(1) {
                if let Cirru::List(pair) = wrapped
                  && matches!(pair.first(), Some(Cirru::Leaf(key)) if key.starts_with(':'))
                  && let Some(ty) = pair.get(1)
                {
                  type_slots.push(ty);
                }
              }
            } else if matches!(entry.first(), Some(Cirru::Leaf(key)) if key.starts_with(':'))
              && let Some(ty) = entry.get(1)
            {
              type_slots.push(ty);
            }
          }
          ("defenum", Cirru::List(entry)) if matches!(entry.first(), Some(Cirru::Leaf(key)) if key.starts_with(':')) => {
            type_slots.extend(entry.iter().skip(1));
          }
          ("deftrait", Cirru::List(entry)) => match entry.as_slice() {
            [Cirru::Leaf(bracket), _, ty] if bracket.as_ref() == "[]" => type_slots.push(ty),
            [Cirru::Leaf(key), ty] if key.starts_with([':', '.']) => type_slots.push(ty),
            _ => {}
          },
          _ => {}
        }
      }
    }
    Some("deftype") => {
      let body = match items.get(2) {
        Some(Cirru::List(clause)) if is_cirru_leaf(clause.first(), ":generics") => items.get(3),
        other => other,
      };
      if let Some(body) = body {
        type_slots.push(body);
      }
    }
    Some("fn" | "defn" | "defmacro" | "defcomp" | "defeffect") => {
      let args_index = if head == Some("fn") { 1 } else { 2 };
      let type_index = args_index + 1;
      if items.len() > type_index + 1 {
        match items.get(type_index) {
          Some(type_form @ Cirru::Leaf(leaf)) if leaf.starts_with(['\'', ':']) => {
            type_slots.push(type_form);
          }
          Some(type_form @ Cirru::List(inner)) if is_cirru_leaf(inner.first(), "::") => {
            type_slots.push(type_form);
          }
          _ => {}
        }
      }
    }
    _ => {}
  }

  type_slots
    .into_iter()
    .find_map(find_forbidden_nil_in_type)
    .or_else(|| items.iter().find_map(find_forbidden_nil_in_code))
}

pub(super) fn collect_raw_forbidden_nil_type_hits(files: &Edn) -> Vec<String> {
  let mut hits = vec![];
  let Ok(files) = files.view_map() else { return hits };
  for (file_key, file) in files.0.iter() {
    let ns = edn_key_text(file_key);
    if crate::calcit::is_bundled_core_ns(&ns) || ns == "calcit.core-test-replay" {
      continue;
    }
    let Some(Edn::Map(defs)) = ffi_metadata_value(file, "defs") else {
      continue;
    };
    for (def_key, entry) in defs.0.iter() {
      let owner = format!("{ns}/{}", edn_key_text(def_key));
      if let Edn::Quote(code) = entry {
        if let Some(form) = find_forbidden_nil_in_code(code) {
          hits.push(format!("{owner} `{}`", render_cirru_inline(form)));
        }
        continue;
      }
      if let Some(schema) = ffi_metadata_value(entry, "schema")
        && let Some(hit) = find_forbidden_nil_in_schema_edn(schema)
      {
        hits.push(format!("{owner} :schema `{hit}`"));
      }
      if let Some(Edn::Quote(code)) = ffi_metadata_value(entry, "code")
        && let Some(form) = find_forbidden_nil_in_code(code)
      {
        hits.push(format!("{owner} `{}`", render_cirru_inline(form)));
      }
      if let Some(Edn::List(examples)) = ffi_metadata_value(entry, "examples") {
        for example in examples.0.iter() {
          if let Edn::Quote(code) = example
            && let Some(form) = find_forbidden_nil_in_code(code)
          {
            hits.push(format!("{owner} example `{}`", render_cirru_inline(form)));
          }
        }
      }
      if let Some(Edn::List(tests)) = ffi_metadata_value(entry, "tests") {
        for test in tests.0.iter() {
          if let Some(Edn::Quote(code)) = ffi_metadata_value(test, "code")
            && let Some(form) = find_forbidden_nil_in_code(code)
          {
            hits.push(format!("{owner} test `{}`", render_cirru_inline(form)));
          }
        }
      }
    }
  }
  hits.sort();
  hits
}

pub(super) fn forbidden_nil_type_error(hits: &[String], path: &str) -> Result<(), String> {
  if hits.is_empty() {
    return Ok(());
  }
  const LISTED: usize = 20;
  let mut listed = hits.iter().take(LISTED).map(|hit| format!("\n  - {hit}")).collect::<String>();
  if hits.len() > LISTED {
    listed.push_str(&format!("\n  - ... and {} more", hits.len() - LISTED));
  }
  Err(format!(
    "[{NIL_TYPE_FORBIDDEN_ERROR}] `Nil` / `:nil` type annotations are forbidden in user code (0.64.0), but `{path}` still uses them:{listed}\nUse `Option<T>` for absence, `Unit` for no return value, or `JsNullish<T>` at JS FFI boundaries. See docs/run/upgrade.md."
  ))
}

/// Find a legacy `Optional<T>` in code: a `'Optional` symbol literal, or any
/// legacy spelling inside a quoted form or a code type position
/// (`assert-type`, `unsafe-coerce`, `hint-fn`, struct/enum/trait slots).
pub(super) fn find_legacy_optional_in_code(node: &Cirru) -> Option<&Cirru> {
  let Cirru::List(items) = node else {
    return matches!(node, Cirru::Leaf(value) if value.starts_with('\'') && is_legacy_optional_leaf(value)).then_some(node);
  };
  let head = match items.first() {
    Some(Cirru::Leaf(value)) => Some(value.as_ref()),
    _ => None,
  };
  let type_slots: Vec<&Cirru> = match head {
    Some("quote") => items.iter().skip(1).collect(),
    Some("assert-type" | "unsafe-coerce") => items.get(2).into_iter().collect(),
    Some("hint-fn") if items.len() >= 2 => items.last().into_iter().collect(),
    Some("::") if matches!(items.get(1), Some(Cirru::Leaf(value)) if value.starts_with('\'') && is_legacy_optional_leaf(value)) => {
      vec![node]
    }
    Some(kind @ ("defstruct" | "defenum" | "deftrait")) => items
      .iter()
      .skip(2 + crate::calcit::type_expr::data_definition_clause_count(&items[2.min(items.len())..]))
      .flat_map(|slot| match slot {
        // The leading `:name` / `.method` is a member name, not a type. A
        // struct field holds one type followed by an optional default value;
        // enum payloads and trait members are all types.
        Cirru::List(entry) if matches!(entry.first(), Some(Cirru::Leaf(key)) if key.starts_with([':', '.'])) => {
          let types = entry.iter().skip(1);
          if kind == "defstruct" {
            types.take(1).collect::<Vec<_>>()
          } else {
            types.collect::<Vec<_>>()
          }
        }
        other => vec![other],
      })
      .collect(),
    _ => vec![],
  };
  type_slots
    .into_iter()
    .find_map(find_legacy_optional_in_type)
    .or_else(|| items.iter().find_map(find_legacy_optional_in_code))
}

pub(super) fn legacy_optional_hit(owner: &str, form: &Cirru) -> String {
  format!("{owner} `{}`", render_cirru_inline(form))
}

/// Collect legacy `Optional<T>` uses from raw `:files` before schemas are
/// parsed, so one load reports every definition instead of the first failure.
/// Spellings that 0.36.x accepted with a note and 0.37.0 removed: a `Fn` or
/// `Macro` schema writing its rest type as a bare `& T` instead of the `(& T)`
/// group, and `:type-slots` bindings written as strings or `:dynamic`, or slot
/// names written as strings. Only `edit format` still reads them, to migrate.
/// The incremental cache only reuses units this loader built with the same
/// Calcit version from unchanged sources, so a warm cache cannot skip it.
pub fn check_removed_0_37_spellings(data: &Edn, path: &str) -> Result<(), String> {
  let rest_hits = collect_fn_rest_spelling_hits(data);
  if let Some((ns, def)) = rest_hits.first() {
    return Err(format!(
      "[{LEGACY_TYPE_SYNTAX_CODE}] {} schema(s) write the rest type as a bare `& T` (first at {ns}/{def}); 0.37.0 removed this spelling. Write the group `(& T)`, such as `Fn Number (& Number) (-> Number)`, or run `calcit {path} edit format` to migrate the Snapshot (for an installed dependency, upgrade it or migrate it in its source repository).",
      rest_hits.len()
    ));
  }
  for entry_name in raw_entry_names(data) {
    if let Some(hit) = collect_type_slot_spelling_hits(data, &entry_name).first() {
      return Err(format!(
        "[{LEGACY_TYPE_SYNTAX_CODE}] entry `{entry_name}`: {hit}; 0.37.0 removed this spelling. Run `calcit {path} edit format` to migrate the Snapshot (for an installed dependency, upgrade it or migrate it in its source repository)."
      ));
    }
  }
  Ok(())
}

pub(super) fn raw_entry_names(data: &Edn) -> Vec<String> {
  let Ok(root) = data.view_map() else { return vec![] };
  let Some(entries) = root.get(&Edn::tag("entries")).or_else(|| root.get(&Edn::str("entries"))) else {
    return vec![];
  };
  let Ok(entries) = entries.view_map() else { return vec![] };
  let mut names: Vec<String> = entries
    .0
    .keys()
    .filter_map(|key| match key {
      Edn::Tag(tag) => Some(tag.ref_str().to_owned()),
      Edn::Str(text) | Edn::Symbol(text) => Some(text.to_string()),
      _ => None,
    })
    .collect();
  names.sort();
  names
}

pub(super) fn has_bare_rest_marker(node: &Cirru) -> bool {
  let Cirru::List(items) = node else { return false };
  let callable = matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "Fn" | "Macro"));
  (callable
    && items
      .iter()
      .skip(1)
      .any(|item| matches!(item, Cirru::Leaf(text) if text.as_ref() == "&")))
    || items.iter().any(has_bare_rest_marker)
}

/// Definitions whose written `:schema` uses the legacy bare `& T` rest spelling,
/// as sorted `(namespace, definition)` pairs.
pub fn collect_fn_rest_spelling_hits(data: &Edn) -> Vec<(String, String)> {
  let mut hits = vec![];
  let Ok(root) = data.view_map() else { return hits };
  let files = root.get_or_nil("files");
  let Ok(files) = files.view_map() else { return hits };
  for (file_key, file) in files.0.iter() {
    let Some(Edn::Map(defs)) = ffi_metadata_value(file, "defs") else {
      continue;
    };
    for (def_key, entry) in defs.0.iter() {
      if let Some(Edn::Quote(payload)) = ffi_metadata_value(entry, "schema")
        && has_bare_rest_marker(payload)
      {
        hits.push((edn_key_text(file_key), edn_key_text(def_key)));
      }
    }
  }
  hits.sort();
  hits
}

pub(super) fn collect_raw_legacy_optional_hits(files: &Edn) -> Vec<String> {
  let mut hits = vec![];
  let Ok(files) = files.view_map() else { return hits };
  for (file_key, file) in files.0.iter() {
    let Some(Edn::Map(defs)) = ffi_metadata_value(file, "defs") else {
      continue;
    };
    for (def_key, entry) in defs.0.iter() {
      let owner = format!("{}/{}", edn_key_text(file_key), edn_key_text(def_key));
      if let Some(schema) = ffi_metadata_value(entry, "schema") {
        let schema_cirru = match schema {
          Edn::Nil => None,
          Edn::Quote(payload) => Some(payload.to_owned()),
          other => parse_schema_cirru_from_edn(other).ok(),
        };
        if let Some(form) = schema_cirru.as_ref().and_then(find_legacy_optional_in_type) {
          hits.push(legacy_optional_hit(&format!("{owner} :schema"), form));
        }
      }
      if let Some(Edn::Quote(code)) = ffi_metadata_value(entry, "code")
        && let Some(form) = find_legacy_optional_in_code(code)
      {
        hits.push(legacy_optional_hit(&owner, form));
      }
      if let Some(Edn::List(examples)) = ffi_metadata_value(entry, "examples") {
        for example in examples.0.iter() {
          if let Edn::Quote(code) = example
            && let Some(form) = find_legacy_optional_in_code(code)
          {
            hits.push(legacy_optional_hit(&format!("{owner} example"), form));
          }
        }
      }
      if let Some(Edn::List(tests)) = ffi_metadata_value(entry, "tests") {
        for test in tests.0.iter() {
          if let Some(Edn::Quote(code)) = ffi_metadata_value(test, "code")
            && let Some(form) = find_legacy_optional_in_code(code)
          {
            hits.push(legacy_optional_hit(&format!("{owner} test"), form));
          }
        }
      }
    }
  }
  hits.sort();
  hits
}

/// Collect legacy `Optional<T>` uses from parsed definitions; schemas were
/// already rejected before parsing.
pub(super) fn collect_snapshot_legacy_optional_hits(files: &HashMap<String, FileInSnapShot>) -> Vec<String> {
  let mut hits = vec![];
  for (ns, file) in files {
    for (def, entry) in &file.defs {
      let owner = format!("{ns}/{def}");
      let codes = std::iter::once((owner.clone(), &entry.code))
        .chain(entry.examples.iter().map(|example| (format!("{owner} example"), example)))
        .chain(entry.tests.iter().map(|test| (format!("{owner} test `{}`", test.name), &test.code)));
      for (owner, code) in codes {
        if let Some(form) = find_legacy_optional_in_code(code) {
          hits.push(legacy_optional_hit(&owner, form));
        }
      }
    }
  }
  hits.sort();
  hits
}

/// Error code for a bare `Enum`, `Struct`, `Trait` or `Fn` in a type
/// position (blocking since 0.36.0, #2504). The broad family accepts any
/// member and drops its nominal identity or signature, so whatever is read
/// from the value is `Dynamic`.
pub const BROAD_TYPE_ERROR: &str = "E_BROAD_TYPE";

/// Error code for an Option turned back into nil by `.unwrap-or … nil` or
/// `match … (:none) nil` in project code (blocking since 0.36.0, #2124).
/// Real host boundaries (`JsNullish` parameters and returns, direct JS host
/// calls) stay exempt.
pub const OPTION_ERASED_ERROR: &str = "E_OPTION_ERASED_TO_NIL";

/// Error code for `nil?`, `non-nil?`, `either` or a truthiness test on an
/// Option value in project code (blocking since 0.41.0, #2653).
pub const OPTION_NIL_CHECK_ERROR: &str = "E_OPTION_NIL_CHECK";

pub const OPEN_FAMILY_WARNING: &str = "W_OPEN_FAMILY";

/// Open types written in project `:schema`s outside a reviewed `(:open …)`
/// signature. Reported as one summary line per check; `analyze weak-types`
/// lists the individual sites.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenFamilyCount {
  pub any_fn: usize,
  pub any_struct: usize,
  pub dynamic: usize,
  /// The first definition (in namespace and name order) that has one.
  pub first: Option<(String, String)>,
}

impl OpenFamilyCount {
  pub fn total(&self) -> usize {
    self.any_fn + self.any_struct + self.dynamic
  }

  pub fn message(&self) -> String {
    format!(
      "{} open type(s) in project schemas without `(:open …)`: AnyFn {}, AnyStruct {}, Dynamic {}",
      self.total(),
      self.any_fn,
      self.any_struct,
      self.dynamic
    )
  }
}

/// Count `AnyFn` / `AnyStruct` / `Dynamic` in the written
/// `:schema` of project definitions. A `Fn` marked `(:open :reflect)`,
/// `(:open :decode)` or `(:open :host)` is skipped with everything inside it.
/// `(:open :intrinsic)` is reserved for calcit.core and gives no reason here.
pub fn collect_open_family_count(snapshot: &Snapshot, namespaces: &HashSet<String>) -> OpenFamilyCount {
  let mut count = OpenFamilyCount::default();
  let mut names: Vec<&String> = namespaces
    .iter()
    .filter(|ns| !crate::calcit::is_bundled_core_ns(ns) && snapshot.files.contains_key(*ns))
    .collect();
  names.sort();
  for ns in names {
    let file = &snapshot.files[ns];
    let mut defs: Vec<&String> = file.defs.keys().collect();
    defs.sort();
    for def in defs {
      let schema = &file.defs[def].schema;
      if schema_annotation_is_missing(schema) {
        continue;
      }
      let before = count.total();
      schema.walk_components(&mut |annotation| {
        if let CalcitTypeAnnotation::Fn(signature) = annotation
          && project_open_reason(signature).is_some()
        {
          return false;
        }
        if let CalcitTypeAnnotation::Ref(_, open_reason) = annotation
          && ref_project_open_reason(*open_reason).is_some()
        {
          return false;
        }
        match annotation.open_family_name() {
          Some("AnyFn") => count.any_fn += 1,
          Some("AnyStruct") => count.any_struct += 1,
          _ if matches!(annotation, CalcitTypeAnnotation::Dynamic) => count.dynamic += 1,
          _ => {}
        }
        true
      });
      if count.first.is_none() && count.total() > before {
        count.first = Some((ns.to_owned(), def.to_owned()));
      }
    }
  }
  count
}

/// Error code for `AnyEnum` / `AnyFn` / `AnyStruct` inside a project `Fn`
/// schema that carries no `(:open …)` reason (blocking since 0.39.0, #2635).
pub const OPEN_WITHOUT_REASON_ERROR: &str = "E_OPEN_WITHOUT_REASON";

/// One project definition whose `Fn` schema holds open families without a reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenWithoutReasonHit {
  pub ns: String,
  pub def: String,
  /// Open family names in schema order, such as `["AnyEnum", "AnyFn"]`.
  pub families: Vec<&'static str>,
  /// The schema writes `(:open :intrinsic)`, which only calcit.core may use.
  pub reserved_intrinsic: bool,
}

impl OpenWithoutReasonHit {
  pub fn message(&self) -> String {
    if self.reserved_intrinsic {
      return String::from(
        "[Error] `(:open :intrinsic)` is reserved for calcit.core functions whose types the checker decides with a built-in rule; write the concrete type, or mark the reviewed signature with `(:open :reflect)`, `(:open :decode)` or `(:open :host)`",
      );
    }
    let mut unique: Vec<&str> = vec![];
    for name in self.families.iter().copied() {
      if !unique.contains(&name) {
        unique.push(name);
      }
    }
    format!(
      "[Error] the `:schema` of this definition uses {} inside a `Fn` without an `(:open …)` reason; write the concrete type, or mark the reviewed signature with `(:open :reflect)`, `(:open :decode)` or `(:open :host)`",
      unique.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ")
    )
  }
}

/// `AnyEnum` / `AnyFn` / `AnyStruct` reached through a `Fn` schema whose
/// enclosing signatures have no `(:open …)` reason. Open families outside any
/// `Fn` (such as the value type of a `defref`) stay in the `W_OPEN_FAMILY`
/// summary. Bundled core namespaces keep their open signatures.
/// Collect open families below every `Fn` that gives no `(:open …)` reason.
/// Macro contracts are entered too, since `Expr`/definition slots may hold
/// function types.
/// The reason a project signature gives for its open types. Project code
/// cannot rely on a checker built-in rule, so `:intrinsic` counts as none.
pub(super) fn ref_project_open_reason(open_reason: crate::calcit::FnOpenReasonNote) -> Option<crate::calcit::FnOpenReason> {
  open_reason.0.filter(|reason| *reason != crate::calcit::FnOpenReason::Intrinsic)
}

pub(super) fn project_open_reason(signature: &crate::calcit::CalcitFnTypeAnnotation) -> Option<crate::calcit::FnOpenReason> {
  ref_project_open_reason(signature.open_reason)
}

/// Whether any signature or Ref annotation in the schema writes `(:open :intrinsic)`.
pub fn schema_uses_intrinsic_reason(annotation: &CalcitTypeAnnotation) -> bool {
  let mut found = false;
  annotation.walk_components(&mut |annotation| {
    if let CalcitTypeAnnotation::Fn(signature) = annotation
      && (signature.open_reason.0 == Some(crate::calcit::FnOpenReason::Intrinsic)
        || signature
          .cases
          .iter()
          .any(|case| case.open_reason.0 == Some(crate::calcit::FnOpenReason::Intrinsic)))
    {
      found = true;
    }
    if let CalcitTypeAnnotation::Ref(_, open_reason) = annotation
      && open_reason.0 == Some(crate::calcit::FnOpenReason::Intrinsic)
    {
      found = true;
    }
    if let CalcitTypeAnnotation::Macro(signature) = annotation {
      for slot in macro_contract_types(signature) {
        found |= schema_uses_intrinsic_reason(slot);
      }
      return false;
    }
    !found
  });
  found
}

pub(super) fn collect_unreasoned_open_families(annotation: &CalcitTypeAnnotation, families: &mut Vec<&'static str>) {
  annotation.walk_components(&mut |annotation| match annotation {
    CalcitTypeAnnotation::Ref(_, open_reason) if ref_project_open_reason(*open_reason).is_some() => false,
    CalcitTypeAnnotation::Fn(signature) => {
      if project_open_reason(signature).is_none() {
        // Count everything below this unreasoned signature once, skipping
        // nested signatures that give their own reason.
        annotation.walk_components(&mut |inner| match inner {
          CalcitTypeAnnotation::Fn(inner_signature) if project_open_reason(inner_signature).is_some() => false,
          CalcitTypeAnnotation::Ref(_, open_reason) if ref_project_open_reason(*open_reason).is_some() => false,
          CalcitTypeAnnotation::Macro(_) => {
            collect_unreasoned_open_families(inner, families);
            false
          }
          _ => {
            if let Some(family) = inner.open_family_name() {
              families.push(family);
            }
            true
          }
        });
      }
      false
    }
    CalcitTypeAnnotation::Macro(signature) => {
      for slot in macro_contract_types(signature) {
        collect_unreasoned_open_families(slot, families);
      }
      false
    }
    _ => true,
  });
}

pub(super) fn macro_contract_types(signature: &crate::calcit::MacroSignature) -> Vec<&CalcitTypeAnnotation> {
  use crate::calcit::{MacroExpansionType, MacroSyntaxType};
  let mut slots = vec![];
  for input in signature
    .required_inputs
    .iter()
    .chain(signature.optional_inputs.iter())
    .chain(signature.rest_input.iter())
  {
    if let MacroSyntaxType::Expr(inner) = input {
      slots.push(inner.as_ref());
    }
  }
  if let MacroExpansionType::Expr(inner) | MacroExpansionType::Definition(inner) = &signature.expansion {
    slots.push(inner.as_ref());
  }
  slots
}

pub fn collect_open_without_reason_hits(snapshot: &Snapshot, namespaces: &HashSet<String>) -> Vec<OpenWithoutReasonHit> {
  let mut hits = vec![];
  let mut names: Vec<&String> = namespaces
    .iter()
    .filter(|ns| !crate::calcit::is_bundled_core_ns(ns) && snapshot.files.contains_key(*ns))
    .collect();
  names.sort();
  for ns in names {
    let file = &snapshot.files[ns];
    let mut defs: Vec<&String> = file.defs.keys().collect();
    defs.sort();
    for def in defs {
      let schema = &file.defs[def].schema;
      if schema_annotation_is_missing(schema) {
        continue;
      }
      let mut families = vec![];
      collect_unreasoned_open_families(schema, &mut families);
      let reserved_intrinsic = schema_uses_intrinsic_reason(schema);
      if !families.is_empty() || reserved_intrinsic {
        hits.push(OpenWithoutReasonHit {
          ns: ns.to_owned(),
          def: def.to_owned(),
          families,
          reserved_intrinsic,
        });
      }
    }
  }
  hits
}

/// A bare broad type written in a definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BroadTypeHit {
  pub ns: String,
  pub def: String,
  /// Empty for the definition code; otherwise `:schema`, `example` or `test \`name\``.
  pub place: String,
  /// Path of the type inside the code, example or test; empty for `:schema`.
  pub coord: Vec<u16>,
  pub family: &'static str,
  /// Set when the root `:schema` of a `defstruct`/`defenum` names a value
  /// family although the definition value is a definition.
  pub definition_kind: Option<&'static str>,
  /// Where a `:schema` type sits among function parameters and results,
  /// when it is reachable that way; call sites are matched against it.
  pub schema_slot: Option<Vec<SchemaSlotStep>>,
}

/// One step from a function schema to one of its parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SchemaSlotStep {
  Arg(usize),
  Return,
}

impl std::fmt::Display for SchemaSlotStep {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Arg(index) => write!(f, "arg {}", index + 1),
      Self::Return => write!(f, "result"),
    }
  }
}

/// Paths of the nodes reachable through function parameters and results,
/// keyed by node identity inside `root`.
pub(super) fn schema_slot_paths(root: &CalcitTypeAnnotation) -> HashMap<usize, Vec<SchemaSlotStep>> {
  fn walk(node: &CalcitTypeAnnotation, path: &mut Vec<SchemaSlotStep>, out: &mut HashMap<usize, Vec<SchemaSlotStep>>) {
    out.insert(node as *const CalcitTypeAnnotation as usize, path.clone());
    if let CalcitTypeAnnotation::Fn(signature) = node {
      for (index, arg) in signature.arg_types.iter().enumerate() {
        path.push(SchemaSlotStep::Arg(index));
        walk(arg, path, out);
        path.pop();
      }
      path.push(SchemaSlotStep::Return);
      walk(&signature.return_type, path, out);
      path.pop();
    }
  }
  let mut out = HashMap::new();
  walk(root, &mut vec![], &mut out);
  out
}

impl BroadTypeHit {
  pub fn code(&self) -> &'static str {
    BROAD_TYPE_ERROR
  }

  pub fn message(&self) -> String {
    let place = if self.place.is_empty() {
      String::new()
    } else {
      format!(" in {}", self.place)
    };
    let advice = match (self.definition_kind, self.family) {
      (Some(kind), family) => {
        return format!(
          "[Error] the `:schema` of this definition is bare `{family}`, but its value is a `{kind}`; write `{kind}` instead"
        );
      }
      (None, "Enum") => {
        "accepts any enum and drops its variants, so payloads read back as Dynamic; name the concrete enum, such as `Option Number` or `app.schema/Action`"
      }
      (None, "Struct") => {
        "accepts any struct and drops its fields, so they read back as Dynamic; name the concrete struct, such as `app.schema/User`"
      }
      _ => "drops the signature, so arguments and results are Dynamic; write it, such as `Fn Number (-> String)`",
    };
    let open = format!("Write `Any{0}` where any {1} is intended.", self.family, self.family.to_lowercase());
    format!("[Error] bare `{}`{place} {advice}. {open}", self.family)
  }
}

/// The broad family a type leaf names: `'Enum`, `Enum`, `:enum` and the
/// legacy `'tuple` / `'Record` spellings. A bare `Trait` is not one: like
/// `StructDef`, `EnumDef` and `Impl` it is the kind of a definition value
/// (a trait itself), and a concrete trait name means a value implementing
/// it, so there is nothing narrower to write (#2504).
pub(super) fn broad_type_family(leaf: &str) -> Option<&'static str> {
  let name = leaf.strip_prefix('\'').unwrap_or(leaf);
  let family = CalcitTypeAnnotation::canonical_type_symbol_name(name)?;
  if !matches!(family, "Enum" | "Struct" | "Fn") {
    return None;
  }
  // An unquoted lowercase leaf such as `fn` is an ordinary symbol.
  (leaf.starts_with(['\'', ':']) || family == name).then_some(family)
}

pub(super) fn collect_broad_types_in_type(node: &Cirru, coord: &mut Vec<u16>, out: &mut Vec<(Vec<u16>, &'static str)>) {
  let Cirru::List(items) = node else {
    if let Cirru::Leaf(leaf) = node
      && let Some(family) = broad_type_family(leaf)
    {
      out.push((coord.clone(), family));
    }
    return;
  };
  let visit = |index: usize, node: &Cirru, coord: &mut Vec<u16>, out: &mut Vec<(Vec<u16>, &'static str)>| {
    coord.push(index as u16);
    collect_broad_types_in_type(node, coord, out);
    coord.pop();
  };
  // `{}` schema maps keep types in entry values; `:kind :fn` names the schema kind.
  if is_cirru_leaf(items.first(), "{}") {
    for (index, entry) in items.iter().enumerate().skip(1) {
      match entry {
        Cirru::List(pair) if is_tag_leaf(pair.first()) => {
          if is_cirru_leaf(pair.first(), ":kind") {
            continue;
          }
          coord.push(index as u16);
          for (value_index, value) in pair.iter().enumerate().skip(1) {
            visit(value_index, value, coord, out);
          }
          coord.pop();
        }
        other => visit(index, other, coord, out),
      }
    }
    return;
  }
  for (index, item) in items.iter().enumerate() {
    // A head that takes arguments, such as `Fn` in `Fn Number (-> String)`
    // or `'Fn` in `:: 'Fn $ {} …`, is not bare.
    let applied = (index == 0 && items.len() > 1) || (index == 1 && is_cirru_leaf(items.first(), "::") && items.len() > 2);
    if applied && matches!(item, Cirru::Leaf(_)) {
      continue;
    }
    visit(index, item, coord, out);
  }
}

/// Type slots of one code form, as paths relative to the form.
pub(super) fn code_type_slots(items: &[Cirru]) -> Vec<Vec<u16>> {
  let head = match items.first() {
    Some(Cirru::Leaf(value)) => Some(value.as_ref()),
    _ => None,
  };
  let member_types = |first_only: bool| {
    // Types of one `:name T …` / `.method T` member; a struct field holds one
    // type followed by an optional default value.
    let member = |path: Vec<u16>, entry: &[Cirru], slots: &mut Vec<Vec<u16>>| {
      let last = if first_only { 2.min(entry.len()) } else { entry.len() };
      for type_index in 1..last {
        let mut slot = path.clone();
        slot.push(type_index as u16);
        slots.push(slot);
      }
    };
    let mut slots = vec![];
    let clauses = crate::calcit::type_expr::data_definition_clause_count(&items[2.min(items.len())..]);
    for (index, item) in items.iter().enumerate().skip(2 + clauses) {
      let Cirru::List(entry) = item else { continue };
      match entry.first() {
        // `deftrait` members may be written as `[] name type`.
        Some(Cirru::Leaf(bracket)) if bracket.as_ref() == "[]" && entry.len() == 3 => slots.push(vec![index as u16, 2]),
        Some(Cirru::Leaf(key)) if key.starts_with([':', '.']) => member(vec![index as u16], entry, &mut slots),
        // Members may also be wrapped in one `{}` form: `defstruct Mode $ {} (:kind 'Enum) …`.
        Some(Cirru::Leaf(brace)) if brace.as_ref() == "{}" => {
          for (inner_index, inner) in entry.iter().enumerate().skip(1) {
            if let Cirru::List(field) = inner
              && is_tag_leaf(field.first())
            {
              member(vec![index as u16, inner_index as u16], field, &mut slots);
            }
          }
        }
        _ => {}
      }
    }
    slots
  };
  match head {
    Some("assert-type" | "unsafe-coerce") if items.len() >= 3 => vec![vec![2]],
    _ if is_decoder_type_head(head) && items.len() == 3 => vec![vec![2]],
    Some("hint-fn") => (1..items.len()).map(|index| vec![index as u16]).collect(),
    Some("defstruct") => member_types(true),
    Some("defenum" | "deftrait") => member_types(false),
    Some("defunion") => (2..items.len()).map(|index| vec![index as u16]).collect(),
    Some("fn" | "defn" | "defmacro" | "defcomp" | "defeffect") => {
      let type_index = if head == Some("fn") { 2 } else { 3 };
      // A lone form after the parameters is the body's value, not a return label.
      match items.get(type_index) {
        Some(Cirru::Leaf(leaf)) if items.len() > type_index + 1 && leaf.starts_with(['\'', ':']) => vec![vec![type_index as u16]],
        Some(Cirru::List(inner)) if items.len() > type_index + 1 && is_cirru_leaf(inner.first(), "::") => {
          vec![vec![type_index as u16]]
        }
        _ => vec![],
      }
    }
    _ => vec![],
  }
}

pub(super) fn collect_broad_types_in_code(node: &Cirru, coord: &mut Vec<u16>, out: &mut Vec<(Vec<u16>, &'static str)>) {
  let Cirru::List(items) = node else { return };
  // Quoted data is not code.
  if is_cirru_leaf(items.first(), "quote") {
    return;
  }
  for slot in code_type_slots(items) {
    let mut target = node;
    for index in &slot {
      match target {
        Cirru::List(xs) => target = &xs[*index as usize],
        Cirru::Leaf(_) => unreachable!("type slots point into lists"),
      }
    }
    let depth = coord.len();
    coord.extend(&slot);
    collect_broad_types_in_type(target, coord, out);
    coord.truncate(depth);
  }
  for (index, item) in items.iter().enumerate() {
    coord.push(index as u16);
    collect_broad_types_in_code(item, coord, out);
    coord.pop();
  }
}

/// The value family that a definition schema's root names, if it is bare.
pub(super) fn broad_annotation_family(annotation: &CalcitTypeAnnotation) -> Option<&'static str> {
  // `AnyFn` and `AnyStruct` mark the openness as intended (#2594).
  if annotation.open_family_name().is_some() {
    return None;
  }
  match annotation {
    CalcitTypeAnnotation::DynFn => Some("Fn"),
    CalcitTypeAnnotation::Custom(value) => match value.as_ref() {
      Calcit::Tag(tag) => match tag.ref_str() {
        "struct" | "record" => Some("Struct"),
        _ => None,
      },
      _ => None,
    },
    _ => None,
  }
}

/// Bare broad types in the given namespaces: definition code, examples and
/// tests, and `:schema`.
pub fn collect_broad_type_hits(snapshot: &Snapshot, namespaces: &HashSet<String>) -> Vec<BroadTypeHit> {
  let mut hits = vec![];
  // Bundled core namespaces (core procs that work on any enum or struct) keep their broad signatures.
  let mut names: Vec<&String> = namespaces
    .iter()
    .filter(|ns| !crate::calcit::is_bundled_core_ns(ns) && snapshot.files.contains_key(*ns))
    .collect();
  names.sort();
  for ns in names {
    let file = &snapshot.files[ns];
    let mut defs: Vec<&String> = file.defs.keys().collect();
    defs.sort();
    for def in defs {
      let entry = &file.defs[def];
      let mut push = |place: String,
                      coord: Vec<u16>,
                      family: &'static str,
                      definition_kind: Option<&'static str>,
                      schema_slot: Option<Vec<SchemaSlotStep>>| {
        hits.push(BroadTypeHit {
          ns: ns.to_owned(),
          def: def.to_owned(),
          place,
          coord,
          family,
          definition_kind,
          schema_slot,
        })
      };
      let codes = std::iter::once((String::new(), &entry.code))
        .chain(entry.examples.iter().map(|example| ("example".to_owned(), example)))
        .chain(entry.tests.iter().map(|test| (format!("test `{}`", test.name), &test.code)));
      for (place, code) in codes {
        let mut found = vec![];
        collect_broad_types_in_code(code, &mut vec![], &mut found);
        for (coord, family) in found {
          push(place.clone(), coord, family, None, None);
        }
      }

      let definition_kind = match &entry.code {
        Cirru::List(items) => match items.first() {
          Some(Cirru::Leaf(head)) => match head.as_ref() {
            "defstruct" => Some("StructDef"),
            "defenum" => Some("EnumDef"),
            "deftrait" | "defexternal" => Some("Trait"),
            "defimpl" => Some("Impl"),
            _ => None,
          },
          _ => None,
        },
        _ => None,
      };
      let root = entry.schema.as_ref();
      let slots = schema_slot_paths(root);
      let found = std::cell::RefCell::new(vec![]);
      root.any_component(|annotation| {
        if let Some(family) = broad_annotation_family(annotation) {
          let slot = slots.get(&(annotation as *const CalcitTypeAnnotation as usize)).cloned();
          found.borrow_mut().push((std::ptr::eq(annotation, root), family, slot));
        }
        false
      });
      for (is_root, family, slot) in found.into_inner() {
        match (is_root, definition_kind) {
          (true, Some(kind)) => push(":schema".to_owned(), vec![], family, Some(kind), None),
          _ => push(":schema".to_owned(), vec![], family, None, slot),
        }
      }
    }
  }
  hits
}

pub(super) fn legacy_optional_type_error(hits: &[String], path: &str) -> Result<(), String> {
  if hits.is_empty() {
    return Ok(());
  }
  const LISTED: usize = 20;
  let mut listed = hits.iter().take(LISTED).map(|hit| format!("\n  - {hit}")).collect::<String>();
  if hits.len() > LISTED {
    listed.push_str(&format!("\n  - ... and {} more", hits.len() - LISTED));
  }
  Err(format!(
    "[{LEGACY_OPTIONAL_TYPE_CODE}] legacy `Optional<T>` was removed in 0.33.0, but `{path}` still uses it:{listed}\nWrite `Option<T>` for Calcit absence (wrap an existing nil with `nil->option`), `JsNullish<T>` only for JavaScript FFI values, or `Result<T, E>` for failures; choose per use, `calcit fix` does not rewrite schemas. See the 0.33.0 section of docs/run/upgrade.md."
  ))
}

pub(super) fn edn_key_text(key: &Edn) -> String {
  match key {
    Edn::Symbol(name) | Edn::Str(name) => name.to_string(),
    Edn::Tag(tag) => tag.ref_str().to_owned(),
    other => other.to_string(),
  }
}

pub(super) fn check_snapshot_code_type_syntax(
  files: &HashMap<String, FileInSnapShot>,
  path: &str,
  reject_forbidden_nil_types: bool,
) -> Result<(), String> {
  let mut names: Vec<&String> = files.keys().collect();
  names.sort();
  for ns in names {
    let file = &files[ns];
    let mut defs: Vec<&String> = file.defs.keys().collect();
    defs.sort();
    for def in defs {
      let entry = &file.defs[def];
      let owner = format!("{ns}/{def}");
      check_code_type_syntax_inner(&entry.code, &owner, path, reject_forbidden_nil_types)?;
      for example in &entry.examples {
        check_code_type_syntax_inner(example, &format!("{owner} example"), path, reject_forbidden_nil_types)?;
      }
      for test in &entry.tests {
        check_code_type_syntax_inner(
          &test.code,
          &format!("{owner} test `{}`", test.name),
          path,
          reject_forbidden_nil_types,
        )?;
      }
    }
  }
  Ok(())
}
