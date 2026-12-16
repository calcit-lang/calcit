//! Compact quote type expressions.
//!
//! `quote $ Fn Number (-> String)` is a shorter source spelling of the
//! canonical type form `:: 'Fn $ {} (:args $ [] 'Number) (:return 'String)`.
//! The compact form is only surface syntax: it is desugared into the canonical
//! Cirru form before type parsing, so storage, the checker and every backend
//! keep seeing the canonical shape.
//!
//! Grammar (see issue #2433):
//!
//! ```text
//! type    := Name | Slot | (Name type+) | fn
//! fn      := (Fn param* [& type] (-> type) clause*)
//! clause  := (:generics Var+) | (:where (Var Trait+)+) | (:async) | (:features tag+) | (:open reason)
//! ```
//!
//! Unqualified names and type variables start with an uppercase letter.
//! Qualified `ns/name` references keep any case. `*name` is a type slot.
//! Other lowercase leaves and symbol leaves are reserved for operators; `->`
//! and `&` are in use, `.`, `=` and `forall` are reserved.

use cirru_edn::{Edn, EdnMapView};
use cirru_parser::Cirru;

use crate::calcit::{CORE_NS, Calcit, CalcitImport, CalcitSyntax};

/// Operators reserved for future type-expression extensions.
const RESERVED_OPERATORS: [&str; 3] = [".", "=", "forall"];

/// Heads that mark an existing canonical or data form rather than a compact payload.
const CANONICAL_HEADS: [&str; 6] = ["::", "{}", "[]", "#{}", "quote", "%{}"];

/// Whether a quoted payload is written in the compact syntax. A compact payload
/// is a list whose head is a type name, such as `Fn`, `List` or `app/Box`.
pub(crate) fn is_compact_payload(payload: &Cirru) -> bool {
  let Cirru::List(items) = payload else {
    return false;
  };
  match items.first() {
    Some(Cirru::Leaf(head)) => !CANONICAL_HEADS.contains(&head.as_ref()) && is_type_name(head),
    _ => false,
  }
}

/// `hint-fn Async` marks a function async without stating its
/// signature; `(Async (:features …))` adds features. Returns the schema map, or
/// `None` when `payload` is not an `Async` marker.
pub(crate) fn desugar_async_hint(payload: &Cirru) -> Option<Result<Cirru, String>> {
  let clauses: &[Cirru] = match payload {
    Cirru::Leaf(name) if name.as_ref() == "Async" => &[],
    Cirru::List(items) if items.first() == Some(&Cirru::leaf("Async")) => &items[1..],
    _ => return None,
  };
  let mut map = vec![Cirru::leaf("{}"), Cirru::List(vec![Cirru::leaf(":async"), Cirru::leaf("true")])];
  let mut has_features = false;
  for clause in clauses {
    let Cirru::List(xs) = clause else {
      return Some(Err(format!(
        "`Async` clause `{}` must be written as a list such as `(:features :js-ffi)`",
        describe(clause)
      )));
    };
    if xs.first() != Some(&Cirru::leaf(":features")) {
      return Some(Err(format!(
        "unknown `Async` clause `{}`; only `(:features …)` is allowed",
        describe(clause)
      )));
    }
    if has_features {
      return Some(Err(String::from("duplicate `:features` clause in `Async`")));
    }
    has_features = true;
    if xs.len() < 2 {
      return Some(Err(String::from("`:features` needs at least one tag")));
    }
    let mut set = vec![Cirru::leaf("#{}")];
    for tag in &xs[1..] {
      match tag {
        Cirru::Leaf(name) if name.starts_with(':') && name.len() > 1 => set.push(tag.to_owned()),
        _ => return Some(Err(format!("feature `{}` must be a tag such as `:js-ffi`", describe(tag)))),
      }
    }
    map.push(Cirru::List(vec![Cirru::leaf(":features"), Cirru::List(set)]));
  }
  Some(Ok(Cirru::List(map)))
}

/// Desugar a compact payload (the item inside `quote`) into canonical Cirru.
pub(crate) fn desugar_type_expr(payload: &Cirru) -> Result<Cirru, String> {
  desugar_type(payload, &[])
}

/// Expand `(quote <compact payload>)` written in source code into the canonical
/// code form. Returns `None` when `form` is not a quoted compact payload, so
/// existing canonical forms and plain `'T` type variables keep their path.
pub fn desugar_quoted_form(form: &Calcit) -> Option<Result<Calcit, String>> {
  let Calcit::List(list) = form else {
    return None;
  };
  let is_quote_head = match list.first()? {
    Calcit::Syntax(CalcitSyntax::Quote, _) => true,
    Calcit::Symbol { sym, .. } => sym.as_ref() == "quote",
    Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == CORE_NS && &**def == "quote",
    _ => false,
  };
  if !is_quote_head || list.len() != 2 {
    return None;
  }
  desugar_payload_form(list.get(1)?)
}

/// Expand a compact type expression written without `quote`, such as
/// `(List Number)` in `assert-type xs $ List Number`. Only a list whose head
/// ends in an uppercase name is read this way, since a lowercase qualified head
/// like `app.lib/box` is spelled the same as a function call. Returns `None`
/// for any other form.
pub fn desugar_bare_form(form: &Calcit) -> Option<Result<Calcit, String>> {
  unquoted_compact_form(form)?;
  desugar_payload_form(form)
}

/// Whether `payload` is written as a bare compact type expression: a list whose
/// head ends in an uppercase name (see `desugar_bare_form`). Grammar errors
/// inside it are left to the type-expression parser, so `List number` still
/// reports `E_TYPE_EXPR_SYNTAX` instead of reading as a legacy form.
/// How many of the forms after the name of a `defstruct` / `defenum` are the
/// leading `(:generics T …)` and `(:where (T Debug) …)` clauses (#2700). They
/// hold type variables and bounds, not members, so source readers skip them.
pub(crate) fn data_definition_clause_count(after_name: &[Cirru]) -> usize {
  let is_clause = |form: Option<&Cirru>, name: &str| matches!(form, Some(Cirru::List(items)) if matches!(items.first(), Some(Cirru::Leaf(tag)) if tag.as_ref() == name));
  if !is_clause(after_name.first(), ":generics") {
    return 0;
  }
  if is_clause(after_name.get(1), ":where") { 2 } else { 1 }
}

pub(crate) fn is_bare_compact_payload(payload: &Cirru) -> bool {
  let Cirru::List(items) = payload else {
    return false;
  };
  let Some(Cirru::Leaf(head)) = items.first() else {
    return false;
  };
  let name = head.rsplit_once('/').map_or_else(|| head.as_ref(), |(_, def)| def);
  is_compact_payload(payload) && (is_uppercase_name(name) || is_assoc_type_name(head))
}

/// Shared by the quoted and bare spellings: expand a compact payload list into
/// the canonical code form, keeping the source location of its first symbol.
fn desugar_payload_form(payload: &Calcit) -> Option<Result<Calcit, String>> {
  if !matches!(payload, Calcit::List(_)) {
    return None;
  }
  let cirru = crate::data::cirru::calcit_to_cirru(payload).ok()?;
  // A quoted list in a type position only means a compact expression, so a
  // misspelled head such as `list` is reported instead of parsed as a List value.
  let Cirru::List(items) = &cirru else {
    return None;
  };
  match items.first() {
    Some(Cirru::Leaf(head)) if !CANONICAL_HEADS.contains(&head.as_ref()) && !head.starts_with([':', '\'', '&']) => {}
    _ => return None,
  }
  let (ns, def, coord) = match first_symbol(payload) {
    Some(Calcit::Symbol { info, location, .. }) => (
      info.at_ns.to_string(),
      info.at_def.to_string(),
      location.as_deref().cloned().unwrap_or_default(),
    ),
    _ => (String::new(), String::new(), vec![]),
  };
  Some(desugar_type_expr(&cirru).and_then(|canonical| crate::data::cirru::code_to_calcit(&canonical, &ns, &def, coord)))
}

/// A type application written without its `quote`, such as `(List Number)`
/// in `assert-type xs (List Number)`. Code reads it as a call, so it would
/// otherwise reach the checker as an unknown form and widen to `Dynamic`.
/// Returns the compact payload text so the diagnostic can show the quoted form.
pub(crate) fn unquoted_compact_form(form: &Calcit) -> Option<String> {
  let Calcit::List(list) = form else {
    return None;
  };
  let Some(Calcit::Symbol { sym, .. }) = list.first() else {
    return None;
  };
  let name = sym.rsplit_once('/').map_or_else(|| sym.as_ref(), |(_, def)| def);
  if !is_uppercase_name(name) && !is_assoc_type_name(sym) {
    return None;
  }
  let cirru = crate::data::cirru::calcit_to_cirru(form).ok()?;
  Some(describe(&cirru))
}

/// Location of the first located node inside `form`; a quoted list carries
/// no location of its own.
pub(crate) fn first_location(form: &Calcit) -> Option<crate::calcit::NodeLocation> {
  match form {
    Calcit::List(xs) => xs.iter().find_map(|x| x.get_location().or_else(|| first_location(x))),
    _ => form.get_location(),
  }
}

fn first_symbol(form: &Calcit) -> Option<&Calcit> {
  match form {
    Calcit::Symbol { .. } => Some(form),
    Calcit::List(xs) => xs.iter().find_map(first_symbol),
    _ => None,
  }
}

fn is_qualified_name(name: &str) -> bool {
  match name.split_once('/') {
    Some((ns, def)) => !ns.is_empty() && !def.is_empty() && !def.contains('/'),
    None => false,
  }
}

fn is_uppercase_name(name: &str) -> bool {
  name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
    && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '?' | '!'))
}

fn is_assoc_type_name(name: &str) -> bool {
  let Some((base, assoc)) = name.split_once("::") else {
    return false;
  };
  !assoc.contains("::") && (is_uppercase_name(base) || is_qualified_name(base)) && is_uppercase_name(assoc)
}

fn is_type_name(name: &str) -> bool {
  is_uppercase_name(name) || is_qualified_name(name) || is_assoc_type_name(name)
}

fn quoted(name: &str) -> Cirru {
  Cirru::Leaf(format!("'{name}").into())
}

fn leaf_text(node: &Cirru) -> Option<&str> {
  match node {
    Cirru::Leaf(s) => Some(s.as_ref()),
    Cirru::List(_) => None,
  }
}

fn describe(node: &Cirru) -> String {
  match node {
    Cirru::Leaf(s) => s.to_string(),
    Cirru::List(_) => cirru_parser::format_expr_one_liner(node).unwrap_or_else(|_| format!("{node:?}")),
  }
}

fn desugar_leaf(name: &str) -> Result<Cirru, String> {
  if matches!(name, "AnyEnum" | "Enum" | ":enum" | ":tuple") {
    return Err(removed_anonymous_enum_message(name));
  }
  if name == "Never" {
    return Ok(Cirru::leaf(":never"));
  }
  // Type slots keep the `'*slot` spelling of the canonical form, which is
  // also what the Cirru EDN reader accepts inside a Snapshot schema.
  if let Some(slot) = name.strip_prefix('*')
    && !slot.is_empty()
  {
    return Ok(quoted(name));
  }
  if is_type_name(name) {
    return Ok(quoted(name));
  }
  if name.starts_with('\'') {
    return Err(format!(
      "`{name}` uses a quote prefix inside a compact type expression; write `{}` without `'`",
      name.trim_start_matches('\'')
    ));
  }
  if name.starts_with(':') {
    return Err(format!(
      "tag `{name}` is not a type in a compact type expression; use a type name that starts with an uppercase letter"
    ));
  }
  if name == "->" {
    return Err(String::from(
      "`->` is only valid as the return clause of `Fn`, written as `(-> ReturnType)`",
    ));
  }
  if name == "&" {
    return Err(String::from(
      "`&` is only valid in a `Fn` rest group, written as `(& T)` after the parameters",
    ));
  }
  if RESERVED_OPERATORS.contains(&name) {
    return Err(format!("`{name}` is reserved for a future type operator"));
  }
  Err(format!(
    "`{name}` is not a type name; unqualified type names and type variables start with an uppercase letter, qualified names use `ns/name`"
  ))
}

/// Builtin type constructors read a fixed number of type arguments; surplus or
/// missing arguments would otherwise be dropped or defaulted silently.
fn builtin_constructor_arity(head: &str) -> Option<usize> {
  match head {
    "Any" => Some(0),
    "List" | "Set" | "Option" | "JsNullish" | "Optional" | "Dyn" => Some(1),
    "Map" | "Result" => Some(2),
    _ => None,
  }
}

/// Diagnostic code for the retired `AnyEnum` / anonymous enum type (removed in 0.63.0).
pub const REMOVED_ANONYMOUS_ENUM_ERROR: &str = "E_REMOVED_ANONYMOUS_ENUM";

pub fn removed_anonymous_enum_message(spelling: &str) -> String {
  format!(
    "[{REMOVED_ANONYMOUS_ENUM_ERROR}] `{spelling}` (anonymous enum type) was removed in 0.63.0; use a concrete nominal `defenum` / `defunion` / `Option` / `Result`, a `:generics` type parameter with trait `:where` bounds, or `Dynamic` inside an explicit `(:open ...)` boundary"
  )
}

/// Diagnostic code for the retired `(:open :cache)` open-boundary reason (removed in 0.63.0).
pub const REMOVED_OPEN_CACHE_ERROR: &str = "E_REMOVED_OPEN_CACHE";

pub fn removed_open_cache_ref_message() -> String {
  format!(
    "[{REMOVED_OPEN_CACHE_ERROR}] `(:open :cache)` on `Ref` was removed in 0.63.0; on Native/Browser JS drop `(:open :cache)` and use a concrete `Ref<T>` directly, or on WASM/WASI / `--static-core` store an acyclic `RefSafe` payload"
  )
}

pub fn removed_open_cache_fn_message() -> String {
  format!(
    "[{REMOVED_OPEN_CACHE_ERROR}] `(:open :cache)` was removed in 0.63.0; migrate to closed `Any` (`any:box`/`any:downcast`), `(Dyn Trait)`, concrete nominal types, or `(:open :decode)` / `(:open :reflect)` / `(:open :host)`"
  )
}

fn desugar_ref(items: &[Cirru], scope: &[String]) -> Result<Cirru, String> {
  match items {
    [] => Err(String::from(
      "type application `(Ref)` has no arguments; write `Ref` without parentheses",
    )),
    [inner] => {
      if matches!(inner, Cirru::List(xs) if matches!(xs.first(), Some(Cirru::Leaf(head)) if head.as_ref() == ":open")) {
        return Err(String::from(
          "`Ref` requires an inner type argument before `(:open ...)`, e.g. `Ref Dynamic (:open :host)`",
        ));
      }
      Ok(Cirru::List(vec![Cirru::leaf("::"), quoted("Ref"), desugar_type(inner, scope)?]))
    }
    [inner, clause] => {
      let Cirru::List(clause_items) = clause else {
        return Err(format!("`Ref` clause `{}` must be `(:open <reason>)`", describe(clause)));
      };
      let Some((Cirru::Leaf(tag), body)) = clause_items.split_first() else {
        return Err(format!("`Ref` clause `{}` must be `(:open <reason>)`", describe(clause)));
      };
      if tag.as_ref() != ":open" {
        return Err(format!(
          "`Ref` only accepts an optional `(:open <reason>)` clause after its type argument, got `{tag}`"
        ));
      }
      match body {
        [Cirru::Leaf(reason)] if reason.as_ref() == ":cache" => Err(removed_open_cache_ref_message()),
        [Cirru::Leaf(reason)] if reason.starts_with(':') && crate::calcit::FnOpenReason::parse(reason).is_some() => {
          let meta = Cirru::List(vec![
            Cirru::leaf("{}"),
            Cirru::List(vec![Cirru::leaf(":open"), Cirru::Leaf(reason.to_owned())]),
          ]);
          Ok(Cirru::List(vec![
            Cirru::leaf("::"),
            quoted("Ref"),
            desugar_type(inner, scope)?,
            meta,
          ]))
        }
        _ => Err(String::from(
          "`:open` takes one reason: `(:open :reflect)`, `(:open :decode)` or `(:open :host)`; `(:open :intrinsic)` is reserved for calcit.core",
        )),
      }
    }
    _ => Err(format!(
      "`Ref` takes 1 type argument and optional `(:open <reason>)`, got {}",
      items.len()
    )),
  }
}

fn desugar_type(node: &Cirru, scope: &[String]) -> Result<Cirru, String> {
  match node {
    Cirru::Leaf(name) if scope.iter().any(|binder| binder == name.as_ref()) => Ok(quoted(name)),
    Cirru::Leaf(name) => desugar_leaf(name),
    Cirru::List(items) => {
      let Some(head) = items.first() else {
        return Err(String::from("empty list is not a type expression"));
      };
      let Some(head) = leaf_text(head) else {
        return Err(format!("type application head must be a type name, got `{}`", describe(node)));
      };
      match head {
        "Fn" => desugar_fn(&items[1..], scope, Kind::Fn),
        "Macro" => desugar_fn(&items[1..], scope, Kind::Macro),
        "Ref" => desugar_ref(&items[1..], scope),
        "AnyEnum" | "Enum" | ":enum" | ":tuple" => Err(removed_anonymous_enum_message(head)),
        _ if is_type_name(head) => {
          if items.len() == 1 {
            return Err(format!(
              "type application `({head})` has no arguments; write `{head}` without parentheses"
            ));
          }
          if let Some(expected) = builtin_constructor_arity(head)
            && items.len() - 1 != expected
          {
            return Err(format!("`{head}` takes {expected} type argument(s), got {}", items.len() - 1));
          }
          let mut out = vec![Cirru::leaf("::"), quoted(head)];
          for arg in &items[1..] {
            out.push(desugar_type(arg, scope)?);
          }
          Ok(Cirru::List(out))
        }
        _ => Err(
          desugar_leaf(head)
            .err()
            .unwrap_or_else(|| format!("`{head}` cannot head a type application")),
        ),
      }
    }
  }
}

/// `Fn` and `Macro` share one grammar: positional inputs, `& T`, one `(-> T)`
/// and tag clauses. They differ in the clauses they allow and the map they build.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
  Fn,
  Macro,
}

impl Kind {
  fn name(self) -> &'static str {
    match self {
      Kind::Fn => "Fn",
      Kind::Macro => "Macro",
    }
  }
}

#[derive(Default)]
struct FnParts {
  optional: Option<Vec<Cirru>>,
  capabilities: Option<Vec<Cirru>>,
  args: Vec<Cirru>,
  rest: Option<Cirru>,
  ret: Option<Cirru>,
  generics: Option<Vec<String>>,
  where_bounds: Option<Vec<(String, Vec<String>)>>,
  is_async: bool,
  features: Option<Vec<Cirru>>,
  open: Option<Cirru>,
  guard: Option<Cirru>,
  cases: Option<Vec<Cirru>>,
}

/// Clause heads come either from `->` or from a tag. Anything else is a parameter.
fn clause_head(node: &Cirru) -> Option<&str> {
  let Cirru::List(items) = node else {
    return None;
  };
  let head = leaf_text(items.first()?)?;
  if head == "->" || head.starts_with(':') { Some(head) } else { None }
}

fn desugar_fn(items: &[Cirru], outer_scope: &[String], kind: Kind) -> Result<Cirru, String> {
  desugar_fn_inner(items, outer_scope, kind, false)
}

fn desugar_fn_inner(items: &[Cirru], outer_scope: &[String], kind: Kind, is_case: bool) -> Result<Cirru, String> {
  let kind_name = kind.name();
  // Generics are collected first so parameters and the return type can see them.
  let mut parts = FnParts::default();
  for item in items {
    let Some(head) = clause_head(item) else { continue };
    let Cirru::List(clause) = item else { unreachable!() };
    let body = &clause[1..];
    match head {
      ":generics" => {
        if parts.generics.is_some() {
          return Err(format!("duplicate `:generics` clause in `{kind_name}`"));
        }
        if body.is_empty() {
          return Err(String::from("`:generics` needs at least one type variable"));
        }
        let mut names = vec![];
        for var in body {
          let name = match var {
            Cirru::Leaf(name) if is_uppercase_name(name) => name.to_string(),
            Cirru::List(_) => {
              return Err(format!(
                "`{}` in `:generics` is reserved for future generic options such as `:arity`; list plain type variables",
                describe(var)
              ));
            }
            _ => {
              return Err(format!(
                "type variable `{}` must be an unqualified name that starts with an uppercase letter",
                describe(var)
              ));
            }
          };
          if outer_scope.contains(&name) {
            return Err(format!("type variable `{name}` is already declared by an outer `Fn`"));
          }
          if names.contains(&name) {
            return Err(format!("type variable `{name}` is declared twice in `:generics`"));
          }
          names.push(name);
        }
        parts.generics = Some(names);
      }
      ":where" => {
        if parts.where_bounds.is_some() {
          return Err(format!("duplicate `:where` clause in `{kind_name}`"));
        }
        if body.is_empty() {
          return Err(String::from("`:where` needs at least one `(Var Trait…)` bound"));
        }
        let mut bounds = vec![];
        for bound in body {
          let Cirru::List(xs) = bound else {
            return Err(format!("`:where` bound `{}` must be written as `(Var Trait…)`", describe(bound)));
          };
          let subject = match xs.first() {
            Some(Cirru::Leaf(name)) if is_uppercase_name(name) => name.to_string(),
            _ => {
              return Err(format!(
                "`:where` bound `{}` must start with a type variable; other subjects are reserved",
                describe(bound)
              ));
            }
          };
          if xs.len() < 2 {
            return Err(format!("`:where` bound for `{subject}` lists no traits"));
          }
          let mut traits = vec![];
          for t in &xs[1..] {
            match t {
              Cirru::Leaf(name) if matches!(name.as_ref(), "AnyEnum" | "Enum" | ":enum" | ":tuple") => {
                return Err(removed_anonymous_enum_message(name));
              }
              Cirru::Leaf(name) if is_type_name(name) => traits.push(name.to_string()),
              Cirru::List(_) => {
                return Err(format!(
                  "parameterized trait bound `{}` is reserved for a future extension",
                  describe(t)
                ));
              }
              _ => return Err(format!("trait `{}` must be a trait name", describe(t))),
            }
          }
          bounds.push((subject, traits));
        }
        parts.where_bounds = Some(bounds);
      }
      ":async" if kind == Kind::Fn => {
        if parts.is_async {
          return Err(String::from("duplicate `:async` clause in `Fn`"));
        }
        if !body.is_empty() {
          return Err(String::from("`:async` takes no arguments"));
        }
        parts.is_async = true;
      }
      ":features" => {
        if parts.features.is_some() {
          return Err(format!("duplicate `:features` clause in `{kind_name}`"));
        }
        if body.is_empty() {
          return Err(String::from("`:features` needs at least one tag"));
        }
        let mut tags = vec![];
        for tag in body {
          match tag {
            Cirru::Leaf(name) if name.starts_with(':') && name.len() > 1 => tags.push(tag.to_owned()),
            _ => return Err(format!("feature `{}` must be a tag such as `:js-ffi`", describe(tag))),
          }
        }
        parts.features = Some(tags);
      }
      ":guard" if kind == Kind::Fn => {
        if parts.guard.is_some() {
          return Err(String::from("duplicate `:guard` clause in `Fn`"));
        }
        let [target] = body else {
          return Err(String::from("`:guard` takes exactly one type"));
        };
        parts.guard = Some(target.clone());
      }
      ":cases" if kind == Kind::Fn => {
        if is_case {
          return Err(String::from("nested `:cases` inside a `:cases` entry is not allowed"));
        }
        if parts.cases.is_some() {
          return Err(String::from("duplicate `:cases` clause in `Fn`"));
        }
        if body.is_empty() {
          return Err(String::from("`:cases` needs at least one `Fn` signature"));
        }
        let mut cases = Vec::with_capacity(body.len());
        for case_node in body {
          let Cirru::List(case_items) = case_node else {
            return Err(format!("`:cases` entry `{}` must be a `Fn` signature", describe(case_node)));
          };
          if case_items.first().and_then(leaf_text) != Some("Fn") {
            return Err(format!("`:cases` entry `{}` must be a `Fn` signature", describe(case_node)));
          }
          // Each case is an independent signature; its generics do not shadow the outer Fn's own generics.
          cases.push(desugar_fn_inner(&case_items[1..], outer_scope, Kind::Fn, true)?);
        }
        parts.cases = Some(cases);
      }
      ":open" if kind == Kind::Fn => {
        if parts.open.is_some() {
          return Err(String::from("duplicate `:open` clause in `Fn`"));
        }
        match body {
          [Cirru::Leaf(reason)] if reason.as_ref() == ":cache" => {
            return Err(removed_open_cache_fn_message());
          }
          [Cirru::Leaf(reason)] if crate::calcit::FnOpenReason::parse(reason).is_some() && reason.starts_with(':') => {
            parts.open = Some(body[0].to_owned());
          }
          _ => {
            return Err(String::from(
              "`:open` takes one reason: `(:open :reflect)`, `(:open :decode)` or `(:open :host)`; `(:open :intrinsic)` is reserved for calcit.core",
            ));
          }
        }
      }
      ":optional" if kind == Kind::Macro => {
        if parts.optional.is_some() {
          return Err(String::from("duplicate `:optional` clause in `Macro`"));
        }
        if body.is_empty() {
          return Err(String::from("`:optional` needs at least one input contract"));
        }
        // Resolved after generics are in scope, below.
        parts.optional = Some(body.to_vec());
      }
      ":capabilities" if kind == Kind::Macro => {
        if parts.capabilities.is_some() {
          return Err(String::from("duplicate `:capabilities` clause in `Macro`"));
        }
        let mut tags = vec![];
        for tag in body {
          match tag {
            Cirru::Leaf(name) if name.starts_with(':') && name.len() > 1 => tags.push(tag.to_owned()),
            _ => return Err(format!("capability `{}` must be a tag such as `:platform-read`", describe(tag))),
          }
        }
        parts.capabilities = Some(tags);
      }
      "->" => {}
      _ => {
        return Err(match kind {
          Kind::Fn => {
            format!(
              "unknown `Fn` clause `{head}`; expected `(-> T)`, `:generics`, `:where`, `:async`, `:features`, `:open`, `:guard` or `:cases`"
            )
          }
          Kind::Macro => format!(
            "unknown `Macro` clause `{head}`; expected `(-> T)`, `:optional`, `:capabilities`, `:generics`, `:where` or `:features`"
          ),
        });
      }
    }
  }

  let mut scope = outer_scope.to_vec();
  if let Some(names) = &parts.generics {
    scope.extend(names.iter().cloned());
  }
  if let Some(bounds) = &parts.where_bounds {
    let declared = parts.generics.as_deref().unwrap_or(&[]);
    for (subject, _) in bounds {
      if !declared.contains(subject) {
        return Err(format!(
          "`:where` constrains `{subject}`, which is not declared in this `{kind_name}`'s `:generics`"
        ));
      }
    }
  }

  let mut seen_clause = false;
  let mut idx = 0;
  while idx < items.len() {
    let item = &items[idx];
    if let Cirru::List(group) = item
      && group.first().and_then(leaf_text) == Some("&")
    {
      if seen_clause {
        return Err(format!(
          "`{kind_name}` rest group `{}` appears after a clause; write parameters and `(& T)` first, then `(-> T)` and other clauses",
          describe(item)
        ));
      }
      if parts.rest.is_some() {
        return Err(format!("`{kind_name}` has more than one rest type"));
      }
      if group.len() != 2 {
        return Err(format!(
          "rest group `{}` must hold exactly one type, such as `(& Number)`",
          describe(item)
        ));
      }
      parts.rest = Some(desugar_type(&group[1], &scope)?);
      idx += 1;
      continue;
    }
    if let Some(head) = clause_head(item) {
      seen_clause = true;
      if head == "->" {
        let Cirru::List(clause) = item else { unreachable!() };
        if parts.ret.is_some() {
          return Err(format!("`{kind_name}` has more than one `(-> T)` return clause"));
        }
        if clause.len() != 2 {
          return Err(format!("return clause `{}` must hold exactly one type", describe(item)));
        }
        parts.ret = Some(desugar_type(&clause[1], &scope)?);
      }
      idx += 1;
      continue;
    }
    if let Some(tag) = leaf_text(item).filter(|name| name.starts_with(':')) {
      return Err(format!(
        "`{kind_name}` clause `{tag}` must be written as a list, such as `({tag})` on its own line"
      ));
    }
    if seen_clause {
      return Err(format!(
        "`{kind_name}` parameter `{}` appears after a clause; write parameters first, then `(-> T)` and other clauses",
        describe(item)
      ));
    }
    if parts.rest.is_some() {
      return Err(format!("`{kind_name}` parameter `{}` appears after the rest type", describe(item)));
    }
    if leaf_text(item) == Some("&") {
      let Some(rest) = items.get(idx + 1).filter(|next| clause_head(next).is_none()) else {
        return Err(String::from("`&` must be followed by the rest type"));
      };
      parts.rest = Some(desugar_type(rest, &scope)?);
      idx += 2;
      continue;
    }
    if leaf_text(item) == Some("->") {
      return Err(String::from(
        "a bare `->` is not part of the compact syntax; write the return type as a clause `(-> T)`",
      ));
    }
    parts.args.push(desugar_type(item, &scope)?);
    idx += 1;
  }

  let Some(ret) = parts.ret else {
    return Err(match kind {
      Kind::Fn => String::from("`Fn` needs a return clause `(-> T)`; write `(-> Dynamic)` when the result is intentionally dynamic"),
      Kind::Macro => String::from("`Macro` needs an expansion clause `(-> T)`, such as `(-> (Expr Dynamic))`"),
    });
  };

  if parts.guard.is_some() && parts.args.is_empty() {
    return Err(String::from("`:guard` needs a first parameter"));
  }
  if is_case && parts.args.is_empty() {
    return Err(String::from("`:cases` entry needs at least one receiver parameter"));
  }
  let mut args = vec![Cirru::leaf("[]")];
  args.extend(parts.args);
  let mut map = vec![Cirru::leaf("{}")];
  match kind {
    Kind::Fn => {
      map.push(Cirru::List(vec![Cirru::leaf(":args"), Cirru::List(args)]));
      map.push(Cirru::List(vec![Cirru::leaf(":return"), ret]));
    }
    Kind::Macro => {
      map.push(Cirru::List(vec![Cirru::leaf(":required"), Cirru::List(args)]));
      if let Some(optional) = &parts.optional {
        let mut list = vec![Cirru::leaf("[]")];
        for item in optional {
          list.push(desugar_type(item, &scope)?);
        }
        map.push(Cirru::List(vec![Cirru::leaf(":optional"), Cirru::List(list)]));
      }
      map.push(Cirru::List(vec![Cirru::leaf(":expansion"), ret]));
      let mut set = vec![Cirru::leaf("#{}")];
      set.extend(parts.capabilities.take().unwrap_or_default());
      map.push(Cirru::List(vec![Cirru::leaf(":capabilities"), Cirru::List(set)]));
    }
  }
  if let Some(names) = parts.generics {
    let mut list = vec![Cirru::leaf("[]")];
    list.extend(names.iter().map(|name| quoted(name)));
    map.push(Cirru::List(vec![Cirru::leaf(":generics"), Cirru::List(list)]));
  }
  if let Some(bounds) = parts.where_bounds {
    let mut bound_map = vec![Cirru::leaf("{}")];
    for (subject, traits) in bounds {
      let value = if traits.len() == 1 {
        quoted(&traits[0])
      } else {
        let mut list = vec![Cirru::leaf("[]")];
        list.extend(traits.iter().map(|name| quoted(name)));
        Cirru::List(list)
      };
      bound_map.push(Cirru::List(vec![quoted(&subject), value]));
    }
    map.push(Cirru::List(vec![Cirru::leaf(":where"), Cirru::List(bound_map)]));
  }
  if let Some(rest) = parts.rest {
    map.push(Cirru::List(vec![Cirru::leaf(":rest"), rest]));
  }
  if parts.is_async {
    map.push(Cirru::List(vec![Cirru::leaf(":async"), Cirru::leaf("true")]));
  }
  if let Some(tags) = parts.features {
    let mut set = vec![Cirru::leaf("#{}")];
    set.extend(tags);
    map.push(Cirru::List(vec![Cirru::leaf(":features"), Cirru::List(set)]));
  }
  if let Some(reason) = parts.open {
    map.push(Cirru::List(vec![Cirru::leaf(":open"), reason]));
  }
  if let Some(target) = parts.guard {
    map.push(Cirru::List(vec![Cirru::leaf(":guard"), desugar_type(&target, &scope)?]));
  }
  if let Some(cases) = parts.cases {
    let mut list = vec![Cirru::leaf("[]")];
    list.extend(cases);
    map.push(Cirru::List(vec![Cirru::leaf(":cases"), Cirru::List(list)]));
  }
  Ok(Cirru::List(vec![Cirru::leaf("::"), quoted(kind_name), Cirru::List(map)]))
}

/// Print canonical type EDN in the compact syntax, the inverse of
/// `desugar_type_expr`. Shapes without a compact spelling return `Err`.
pub(crate) fn print_type_compact(edn: &Edn) -> Result<Cirru, String> {
  print_type_in_scope(edn, false)
}

fn print_type_in_scope(edn: &Edn, never_is_bound: bool) -> Result<Cirru, String> {
  match edn {
    Edn::Tag(tag) if tag.ref_str() == "never" => {
      if never_is_bound {
        Err(String::from(
          "no compact spelling for the bottom type while a generic named `Never` is in scope",
        ))
      } else {
        Ok(Cirru::leaf("Never"))
      }
    }
    Edn::Symbol(name) => {
      let leaf = Cirru::Leaf(name.clone());
      desugar_type_expr(&leaf)?;
      Ok(leaf)
    }
    Edn::Enum(view) if view.type_name.is_none() && view.variant.as_ref() == "Fn" => match view.extra.as_slice() {
      [Edn::Map(map)] => print_fn(map, never_is_bound),
      _ => Err(format!("unexpected Fn payload {edn}")),
    },
    Edn::Enum(view) if view.type_name.is_none() && view.variant.as_ref() == "Macro" => match view.extra.as_slice() {
      [Edn::Map(map)] => print_macro(map, never_is_bound),
      _ => Err(format!("unexpected Macro payload {edn}")),
    },
    Edn::Enum(view) if view.type_name.is_none() && view.variant.as_ref() == "Ref" => match view.extra.as_slice() {
      [inner] => Ok(Cirru::List(vec![Cirru::leaf("Ref"), print_type_in_scope(inner, never_is_bound)?])),
      [inner, Edn::Map(meta)] if meta.0.len() == 1 => match meta.tag_get("open") {
        Some(Edn::Tag(reason)) if crate::calcit::FnOpenReason::parse(reason.ref_str()).is_some() => Ok(Cirru::List(vec![
          Cirru::leaf("Ref"),
          print_type_in_scope(inner, never_is_bound)?,
          Cirru::List(vec![Cirru::leaf(":open"), Cirru::leaf(format!(":{}", reason.ref_str()))]),
        ])),
        _ => Err(format!("unexpected Ref metadata {edn}")),
      },
      _ => Err(format!("unexpected Ref payload {edn}")),
    },
    Edn::Enum(view) if view.type_name.is_none() => {
      let mut out = vec![Cirru::Leaf(view.variant.clone())];
      for arg in &view.extra {
        out.push(print_type_in_scope(arg, never_is_bound)?);
      }
      Ok(Cirru::List(out))
    }
    Edn::List(xs) if matches!(xs.0.first(), Some(Edn::Symbol(head)) if head.as_ref() == "::") => {
      let mut out = vec![];
      for item in xs.0.iter().skip(1) {
        out.push(print_type_in_scope(item, never_is_bound)?);
      }
      Ok(Cirru::List(out))
    }
    _ => Err(format!("no compact spelling for {edn}")),
  }
}

fn print_macro(map: &EdnMapView, never_is_bound: bool) -> Result<Cirru, String> {
  let get = |key: &str| map.0.get(&Edn::tag(key));
  let never_is_bound = never_is_bound || has_never_binder(get("generics"));
  let print = |ty| print_type_in_scope(ty, never_is_bound);
  let mut out = vec![Cirru::leaf("Macro")];
  if let Some(Edn::List(args)) = get("required") {
    for arg in &args.0 {
      out.push(print(arg)?);
    }
  }
  if let Some(rest) = get("rest") {
    out.push(Cirru::List(vec![Cirru::leaf("&"), print(rest)?]));
  }
  let expansion = get("expansion").ok_or_else(|| String::from("macro without expansion"))?;
  out.push(Cirru::List(vec![Cirru::leaf("->"), print(expansion)?]));
  if let Some(Edn::List(optional)) = get("optional") {
    let mut clause = vec![Cirru::leaf(":optional")];
    for item in &optional.0 {
      clause.push(print(item)?);
    }
    out.push(Cirru::List(clause));
  }
  if let Some(Edn::Set(caps)) = get("capabilities")
    && !caps.0.is_empty()
  {
    let mut clause = vec![Cirru::leaf(":capabilities")];
    let mut tags: Vec<_> = caps.0.iter().map(|tag| Cirru::Leaf(tag.to_string().into())).collect();
    tags.sort();
    clause.extend(tags);
    out.push(Cirru::List(clause));
  }
  print_shared_clauses(&get, &mut out)?;
  Ok(Cirru::List(out))
}

fn print_fn(map: &EdnMapView, outer_never_is_bound: bool) -> Result<Cirru, String> {
  let get = |key: &str| map.0.get(&Edn::tag(key));
  let never_is_bound = outer_never_is_bound || has_never_binder(get("generics"));
  let print = |ty| print_type_in_scope(ty, never_is_bound);
  if get("kind").is_some() {
    return Err(String::from("macro schema"));
  }
  let mut out = vec![Cirru::leaf("Fn")];
  if let Some(Edn::List(args)) = get("args") {
    for arg in &args.0 {
      out.push(print(arg)?);
    }
  }
  if let Some(rest) = get("rest") {
    out.push(Cirru::List(vec![Cirru::leaf("&"), print(rest)?]));
  }
  let ret = get("return").map(print).transpose()?.unwrap_or_else(|| Cirru::leaf("Dynamic"));
  out.push(Cirru::List(vec![Cirru::leaf("->"), ret]));
  print_shared_clauses(&get, &mut out)?;
  if matches!(get("async"), Some(Edn::Bool(true))) {
    out.push(Cirru::List(vec![Cirru::leaf(":async")]));
  }
  if let Some(Edn::Tag(reason)) = get("open") {
    out.push(Cirru::List(vec![
      Cirru::leaf(":open"),
      Cirru::Leaf(format!(":{}", reason.ref_str()).into()),
    ]));
  }
  if let Some(target) = get("guard") {
    out.push(Cirru::List(vec![Cirru::leaf(":guard"), print(target)?]));
  }
  if let Some(Edn::List(cases)) = get("cases")
    && !cases.0.is_empty()
  {
    let mut clause = vec![Cirru::leaf(":cases")];
    for case in &cases.0 {
      clause.push(print_type_in_scope(case, outer_never_is_bound)?);
    }
    out.push(Cirru::List(clause));
  }
  Ok(Cirru::List(out))
}

fn has_never_binder(generics: Option<&Edn>) -> bool {
  matches!(generics, Some(Edn::List(names)) if names.0.iter().any(|name| matches!(name, Edn::Symbol(symbol) if symbol.as_ref() == "Never")))
}

fn print_shared_clauses<'a>(get: &dyn Fn(&str) -> Option<&'a Edn>, out: &mut Vec<Cirru>) -> Result<(), String> {
  if let Some(Edn::List(generics)) = get("generics") {
    let mut clause = vec![Cirru::leaf(":generics")];
    clause.extend(generics.0.iter().map(|g| match g {
      Edn::Symbol(name) => Cirru::Leaf(name.clone()),
      other => Cirru::Leaf(other.to_string().into()),
    }));
    out.push(Cirru::List(clause));
  }
  if let Some(Edn::Map(bounds)) = get("where") {
    let mut clause = vec![Cirru::leaf(":where")];
    let mut pairs: Vec<_> = bounds.0.iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(b.0));
    for (subject, traits) in pairs {
      let Edn::Symbol(subject) = subject else {
        return Err(String::from("where subject"));
      };
      let mut bound = vec![Cirru::Leaf(subject.clone())];
      match traits {
        Edn::Symbol(name) => bound.push(Cirru::Leaf(name.clone())),
        Edn::List(names) => {
          for name in &names.0 {
            let Edn::Symbol(name) = name else {
              return Err(String::from("where trait"));
            };
            bound.push(Cirru::Leaf(name.clone()));
          }
        }
        _ => return Err(String::from("where traits")),
      }
      clause.push(Cirru::List(bound));
    }
    out.push(Cirru::List(clause));
  }
  if let Some(Edn::Set(features)) = get("features") {
    let mut clause = vec![Cirru::leaf(":features")];
    let mut tags: Vec<_> = features.0.iter().map(|tag| Cirru::Leaf(tag.to_string().into())).collect();
    tags.sort();
    clause.extend(tags);
    out.push(Cirru::List(clause));
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn parse_one(code: &str) -> Cirru {
    let mut nodes = cirru_parser::parse(code).expect("parse cirru");
    assert_eq!(nodes.len(), 1, "expected one expression in {code}");
    nodes.remove(0)
  }

  /// `code` is the payload as written after `quote $`, using Cirru indentation.
  fn desugar_text(code: &str) -> Result<String, String> {
    fn lisp(node: &Cirru) -> String {
      match node {
        Cirru::Leaf(s) => s.to_string(),
        Cirru::List(xs) => format!("({})", xs.iter().map(lisp).collect::<Vec<_>>().join(" ")),
      }
    }
    Ok(lisp(&desugar_type_expr(&parse_one(code))?))
  }

  #[test]
  fn desugars_applications_and_names() {
    assert_eq!(desugar_text("List Number").unwrap(), "(:: 'List 'Number)");
    assert_eq!(
      desugar_text("Map String (List app.schema/Item)").unwrap(),
      "(:: 'Map 'String (:: 'List 'app.schema/Item))"
    );
    assert_eq!(desugar_text("Option *item").unwrap(), "(:: 'Option '*item)");
    assert_eq!(desugar_text("Option Never").unwrap(), "(:: 'Option :never)");
    assert_eq!(
      desugar_text("Fn Never (-> Never) (:generics Never)").unwrap(),
      "(:: 'Fn ({} (:args ([] 'Never)) (:return 'Never) (:generics ([] 'Never))))"
    );
    assert_eq!(
      desugar_text("recollect.schema/change-op Number").unwrap(),
      "(:: 'recollect.schema/change-op 'Number)"
    );
  }

  #[test]
  fn desugars_fn_with_clauses() {
    let code = "Fn C\n  Fn T $ -> U\n  -> Dynamic\n  :generics C T U\n  :where $ C Mappable";
    assert_eq!(
      desugar_text(code).unwrap(),
      "(:: 'Fn ({} (:args ([] 'C (:: 'Fn ({} (:args ([] 'T)) (:return 'U))))) (:return 'Dynamic) (:generics ([] 'C 'T 'U)) (:where ({} ('C 'Mappable)))))"
    );
    assert_eq!(
      desugar_text("Fn Number (& Number) (-> Number)").unwrap(),
      "(:: 'Fn ({} (:args ([] 'Number)) (:return 'Number) (:rest 'Number)))"
    );
    // The legacy bare `& T` spelling still reads the same; `edit format` prints `(& T)`.
    assert_eq!(
      desugar_text("Fn Number & Number (-> Number)").unwrap(),
      desugar_text("Fn Number (& Number) (-> Number)").unwrap()
    );
    let code = "Fn String\n  -> $ Result String String\n  :async\n  :features :js-ffi\n  :where (T Sliceable Countable)\n  :generics T";
    assert_eq!(
      desugar_text(code).unwrap(),
      "(:: 'Fn ({} (:args ([] 'String)) (:return (:: 'Result 'String 'String)) (:generics ([] 'T)) (:where ({} ('T ([] 'Sliceable 'Countable)))) (:async true) (:features (#{} :js-ffi))))"
    );
  }

  #[test]
  fn desugars_macro_contracts() {
    assert_eq!(
      desugar_text("Macro (Expr Dynamic) & SyntaxList (-> (Expr Struct))").unwrap(),
      "(:: 'Macro ({} (:required ([] (:: 'Expr 'Dynamic))) (:expansion (:: 'Expr 'Struct)) (:capabilities (#{})) (:rest 'SyntaxList)))"
    );
    let code = "Macro (Expr T)\n  -> $ Expr T\n  :capabilities :platform-read\n  :optional (Expr Dynamic)\n  :generics T";
    assert_eq!(
      desugar_text(code).unwrap(),
      "(:: 'Macro ({} (:required ([] (:: 'Expr 'T))) (:optional ([] (:: 'Expr 'Dynamic))) (:expansion (:: 'Expr 'T)) (:capabilities (#{} :platform-read)) (:generics ([] 'T))))"
    );
  }

  #[test]
  fn rejects_invalid_shapes() {
    let cases = [
      ("Fn Number", "needs a return clause"),
      ("Fn Number -> Number", "bare `->`"),
      ("Fn (-> Number) Number", "after a clause"),
      ("Fn Number (-> Number) (-> String)", "more than one"),
      ("Fn & Number String (-> Unit)", "after the rest type"),
      ("Fn (& Number) String (-> Unit)", "after the rest type"),
      ("Fn (& Number) (& String) (-> Unit)", "more than one rest type"),
      ("Fn (& Number String) (-> Unit)", "exactly one type"),
      ("Fn (-> Unit) (& Number)", "after a clause"),
      ("Fn (-> Number) :async", "must be written as a list"),
      ("Fn (-> Number) (:effects :fs)", "unknown `Fn` clause `:effects`"),
      ("Fn T (-> T) (:generics t)", "uppercase"),
      ("Fn T (-> T) (:generics (F :arity 1))", "reserved"),
      ("Fn T (-> T) (:generics T) (:where (T (Into String)))", "parameterized trait"),
      ("Fn T (-> T) (:where (T Eq))", "not declared"),
      ("Fn (Fn T (-> T) (:generics T)) (-> Unit) (:generics T)", "outer `Fn`"),
      ("List number", "not a type name"),
      ("List 'Number", "quote prefix"),
      ("List :number", "tag `:number`"),
      ("List (. C Item)", "reserved"),
      ("List (Number)", "has no arguments"),
      ("Macro Syntax", "expansion clause"),
      ("Macro Syntax (-> Unit) (:async)", "unknown `Macro` clause `:async`"),
      ("Fn Syntax (-> Unit) (:capabilities :fs)", "unknown `Fn` clause `:capabilities`"),
      ("Macro (-> Unit) (:capabilities fs)", "must be a tag"),
    ];
    for (code, expected) in cases {
      let err = desugar_text(code).expect_err(code);
      assert!(err.contains(expected), "{code}: expected `{expected}` in `{err}`");
    }
  }

  #[test]
  fn detects_only_compact_payloads() {
    assert!(is_compact_payload(&parse_one("Fn Number (-> Number)")));
    assert!(is_compact_payload(&parse_one("app.schema/Box Number")));
    assert!(!is_compact_payload(&parse_one(":: 'List 'Number")));
    assert!(!is_compact_payload(&parse_one("{} (:args $ [])")));
    assert!(!is_compact_payload(&Cirru::leaf("Number")));
    assert!(!is_compact_payload(&parse_one("f x")));
  }

  #[test]
  fn rest_group_is_the_printed_spelling() {
    for (legacy, grouped) in [
      ("Fn Number & Number (-> Number)", "Fn Number (& Number) (-> Number)"),
      (
        "Macro (Expr Dynamic) & SyntaxList (-> (Expr Dynamic))",
        "Macro (Expr Dynamic) (& SyntaxList) (-> (Expr Dynamic))",
      ),
    ] {
      let edn = crate::snapshot::schema_cirru_to_edn(desugar_type_expr(&parse_one(legacy)).expect("desugar"));
      assert_eq!(print_type_compact(&edn).expect("print"), parse_one(grouped), "{legacy}");
    }
  }

  #[test]
  fn open_reason_round_trips_through_compact_syntax() {
    let compact = parse_one("Fn AnyStruct (-> String) (:open :reflect)");
    let desugared = desugar_type_expr(&compact).expect("desugar");
    let edn = crate::snapshot::schema_cirru_to_edn(desugared);
    let Edn::Enum(_) = &edn else {
      panic!("expected a Fn enum value: {edn}")
    };
    assert_eq!(print_type_compact(&edn).expect("print"), compact);
    assert!(desugar_type_expr(&parse_one("Fn AnyStruct (-> String) (:open :other)")).is_err());
    assert!(desugar_type_expr(&parse_one("Fn AnyStruct (-> String) (:open :reflect) (:open :host)")).is_err());
  }

  #[test]
  fn retired_any_enum_and_bare_enum_report_removed_error() {
    for src in [
      "AnyEnum",
      "Enum",
      "Fn AnyEnum (-> String) (:open :reflect)",
      "Fn T (-> T) (:generics T) (:where (T AnyEnum))",
    ] {
      let err = desugar_type_expr(&parse_one(src)).expect_err(&format!("{src} should be rejected"));
      assert!(err.contains(REMOVED_ANONYMOUS_ENUM_ERROR), "{src}: {err}");
    }
  }

  #[test]
  fn cases_clause_round_trips_and_validates() {
    let _guard = crate::program::lock_program_test_state();
    let source = "Fn Dynamic Dynamic\n  -> $ Option Dynamic\n  :open :intrinsic\n  :cases\n    Fn (Map K V) K (-> (Option V)) (:generics K V)\n    Fn (List T) Number (-> (Option T)) (:generics T)\n    Fn String Number (-> (Option String))";
    let compact = parse_one(source);
    let desugared = desugar_type_expr(&compact).expect("desugar :cases");
    let edn = crate::snapshot::schema_cirru_to_edn(desugared);
    assert_eq!(print_type_compact(&edn).expect("print :cases"), compact);
    let parsed = crate::snapshot::parse_schema_annotation_for_write(&compact).expect("parse :cases schema");
    assert_eq!(parsed.to_type_edn(), edn);
    let crate::calcit::CalcitTypeAnnotation::Fn(sig) = parsed.as_ref() else {
      panic!("expected Fn annotation");
    };
    assert_eq!(sig.cases.len(), 3);
    assert_eq!(
      sig.cases[0].generics.as_slice(),
      &[std::sync::Arc::from("K"), std::sync::Arc::from("V")]
    );
    assert_eq!(sig.cases[1].generics.as_slice(), &[std::sync::Arc::from("T")]);
    assert!(sig.cases[2].generics.is_empty());

    // Outer generics do not collide with case-local generics of the same name.
    let outer_generic =
      parse_one("Fn C (Fn T (-> U)) (-> Dynamic) (:generics C T U) (:cases (Fn (List T) (Fn T (-> U)) (-> (List U)) (:generics T U)))");
    let desugared_outer = desugar_type_expr(&outer_generic).expect("outer and case generics may share names");
    let edn_outer = crate::snapshot::schema_cirru_to_edn(desugared_outer);
    assert_eq!(print_type_compact(&edn_outer).expect("print outer generic"), outer_generic);

    // Invalid :cases forms are rejected.
    for (bad, expected) in [
      ("Fn Dynamic (-> Dynamic) (:cases)", "at least one"),
      ("Fn Dynamic (-> Dynamic) (:cases Number)", "must be a `Fn`"),
      ("Fn Dynamic (-> Dynamic) (:cases (Fn (-> Unit)))", "receiver parameter"),
      (
        "Fn Dynamic (-> Dynamic) (:cases (Fn Number (-> Number) (:cases (Fn Number (-> Number)))))",
        "nested `:cases`",
      ),
      (
        "Fn Dynamic (-> Dynamic) (:cases (Fn Number (-> Number))) (:cases (Fn String (-> String)))",
        "duplicate `:cases`",
      ),
    ] {
      let err = desugar_text(bad).expect_err(bad);
      assert!(err.contains(expected), "{bad}: expected `{expected}` in `{err}`");
    }
  }

  #[test]
  fn compact_printer_preserves_bottom_and_bound_never() {
    let edn = crate::snapshot::schema_cirru_to_edn;
    for source in [
      ":: 'Fn $ {} (:args $ [] :never) (:return 'Never) (:generics $ [] 'Never)",
      ":: 'Fn $ {} (:args $ [] (:: 'Fn $ {} (:args $ [] :never) (:return 'Unit))) (:return 'Never) (:generics $ [] 'Never)",
      ":: 'Macro $ {} (:required $ [] :never) (:expansion 'Never) (:generics $ [] 'Never)",
    ] {
      let error = print_type_compact(&edn(parse_one(source))).expect_err("the bottom type would become a generic variable");
      assert!(error.contains("generic named `Never`"), "{error}");
    }
    for source in ["Fn Never (-> Unit)", "Fn Never (-> Never) (:generics Never)"] {
      let original = parse_one(source);
      let canonical = edn(desugar_type_expr(&original).expect("desugar"));
      assert_eq!(print_type_compact(&canonical).expect("unambiguous type"), original);
    }
  }

  #[test]
  fn core_schemas_round_trip_through_compact_syntax() {
    // Nominal schema parsing reads program registries that other tests replace.
    let _guard = crate::program::lock_program_test_state();
    let core = crate::load_core_snapshot().expect("embedded core");
    let mut checked = 0;
    let mut skipped = vec![];
    let mut failures = vec![];
    for file in core.files.values() {
      for (def, entry) in &file.defs {
        if matches!(entry.schema.as_ref(), crate::calcit::CalcitTypeAnnotation::Dynamic) {
          continue;
        }
        let edn = entry.schema.to_type_edn();
        let compact = match print_type_compact(&edn) {
          Ok(compact) => compact,
          Err(reason) => {
            skipped.push(format!("{def}: {reason}"));
            continue;
          }
        };
        checked += 1;
        match crate::snapshot::parse_schema_annotation_for_write(&compact) {
          Ok(parsed) if parsed.to_type_edn() == edn => {}
          Ok(parsed) => failures.push(format!(
            "{def}: {} reparsed as {} (expected {edn})",
            cirru_parser::format_expr_one_liner(&compact).unwrap_or_default(),
            parsed.to_type_edn()
          )),
          Err(e) => failures.push(format!(
            "{def}: {} failed: {e}",
            cirru_parser::format_expr_one_liner(&compact).unwrap_or_default()
          )),
        }
      }
    }
    eprintln!("compact round trip: {checked} checked, {} skipped", skipped.len());
    assert!(checked > 500, "expected most core schemas to be checked, got {checked}");
    assert!(
      failures.is_empty(),
      "{} round-trip failures:\n{}",
      failures.len(),
      failures.join("\n")
    );
    // Only non-type leaves may lack a compact spelling.
    for reason in &skipped {
      assert!(reason.contains("no compact spelling"), "unexpected skip {reason}");
    }
  }

  #[test]
  fn dyn_trait_type_forms_round_trip() {
    let _guard = crate::program::lock_program_test_state();
    assert_eq!(desugar_text("Dyn Show").unwrap(), "(:: 'Dyn 'Show)");
    assert_eq!(desugar_text("List (Dyn Show)").unwrap(), "(:: 'List (:: 'Dyn 'Show))");
    assert_eq!(
      desugar_text("Map Tag (Dyn app.plugin/AlertPlugin)").unwrap(),
      "(:: 'Map 'Tag (:: 'Dyn 'app.plugin/AlertPlugin))"
    );
    let parsed =
      crate::snapshot::parse_schema_annotation_for_write(&parse_one("List (Dyn Show)")).expect("should parse compact Dyn schema");
    let edn = parsed.to_type_edn();
    assert_eq!(edn.to_string(), "(:: 'List (:: 'Dyn 'Show))");
    let compact = print_type_compact(&edn).expect("should emit compact Dyn form");
    let reparsed = crate::snapshot::parse_schema_annotation_for_write(&compact).expect("should reparse compact form");
    assert_eq!(reparsed.to_type_edn(), edn);
  }
}
