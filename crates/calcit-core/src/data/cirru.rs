use std::{sync::Arc, vec};

use cirru_parser::Cirru;

use crate::calcit::{Calcit, CalcitImport, CalcitList, CalcitLocal, CalcitProc, CalcitSyntax, MethodKind};

/// code is CirruNode, and this function parse code(rather than data)
/// `fn-type $ Fn …` (or the legacy `hint-fn $ Fn …` / quoted `quote $ Fn …`) is read as the schema map of its canonical `Fn`, so
/// every later reader of `fn-type` / `hint-fn` sees one shape. Schema derivation reads the
/// hint before preprocessing, so a malformed payload is reported here.
/// Drop `(; …)` comment lists the way the reader does, so a commented compact
/// signature desugars like the uncommented one.
fn strip_comments(node: &Cirru) -> Cirru {
  match node {
    Cirru::Leaf(_) => node.to_owned(),
    Cirru::List(items) => Cirru::List(
      items
        .iter()
        .filter(|item| !matches!(item, Cirru::List(xs) if xs.len() > 1 && xs[0] == Cirru::leaf(";")))
        .map(strip_comments)
        .collect(),
    ),
  }
}

fn desugar_compact_hint_fn(ys: &[Cirru]) -> Option<Result<Cirru, String>> {
  let head_name = match ys.first() {
    Some(Cirru::Leaf(head)) if crate::calcit::CalcitSyntax::is_fn_type_head(head.as_ref()) => head.as_ref(),
    _ => return None,
  };
  if !matches!(ys.len(), 2 | 3) {
    return None;
  }
  // `fn-type $ Fn …` and `fn-type Async` take only a type, so the payload is
  // written bare; legacy `hint-fn` and `quote $ Fn …` read the same.
  let payload = &match ys.last()? {
    Cirru::List(quoted) if quoted.len() == 2 && quoted[0] == Cirru::leaf("quote") => strip_comments(&quoted[1]),
    bare @ Cirru::Leaf(name) if name.as_ref() == "Async" => bare.to_owned(),
    bare @ Cirru::List(items) if matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "Fn" | "Async")) => {
      strip_comments(bare)
    }
    _ => return None,
  };
  if let Some(marker) = crate::calcit::type_expr::desugar_async_hint(payload) {
    return Some(marker.map_err(|message| format!("[E_SYNTAX] invalid compact type expression in {head_name}: {message}")));
  }
  if !matches!(payload, Cirru::List(items) if items.first() == Some(&Cirru::leaf("Fn")))
    || !crate::calcit::type_expr::is_compact_payload(payload)
  {
    return None;
  }
  match crate::calcit::type_expr::desugar_type_expr(payload) {
    Ok(Cirru::List(canonical)) if canonical.len() == 3 => Some(Ok(canonical[2].to_owned())),
    Ok(_) => None,
    Err(message) => Some(Err(format!("[E_SYNTAX] invalid compact type expression in {head_name}: {message}"))),
  }
}

/// Canonical type code for a `quote $ <compact>` node, or `None` when `node` is
/// not a compact type expression.
fn desugar_quoted_compact_type(node: &Cirru) -> Option<Result<Cirru, String>> {
  let Cirru::List(quoted) = node else { return None };
  if quoted.len() != 2 || quoted[0] != Cirru::leaf("quote") {
    return None;
  }
  let payload = strip_comments(&quoted[1]);
  if !crate::calcit::type_expr::is_compact_payload(&payload) {
    return None;
  }
  Some(
    crate::calcit::type_expr::desugar_type_expr(&payload)
      .map_err(|message| format!("[E_SYNTAX] invalid compact type expression: {message}")),
  )
}

/// `deftrait` method types and `defenum` payload types written as
/// `quote $ Fn …` are read as their canonical forms, so the macros and every
/// source-level reader of trait and enum declarations see one shape.
fn desugar_compact_definition_types(ys: &[Cirru]) -> Option<Result<Vec<Cirru>, String>> {
  let head = match ys.first() {
    Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "deftrait" | "defenum" | "defstruct" | "defunion") => head.as_ref(),
    _ => return None,
  };
  let mut rewritten = ys.to_owned();
  let mut changed = false;
  // `defstruct` fields and `defunion` members written bare, such as
  // `(:items (List Number))`, read as the quoted form the macros expect, so a
  // compound type is never evaluated as a call (#2582).
  let quote_bare = |node: &mut Cirru| -> bool {
    if crate::calcit::type_expr::is_bare_compact_payload(node) {
      *node = Cirru::List(vec![Cirru::leaf("quote"), node.to_owned()]);
      true
    } else {
      false
    }
  };
  if head == "defunion" {
    for member in rewritten.iter_mut().skip(2) {
      changed |= quote_bare(member);
    }
    return changed.then_some(Ok(rewritten));
  }
  let clauses = crate::calcit::type_expr::data_definition_clause_count(&rewritten[2.min(rewritten.len())..]);
  for entry in rewritten.iter_mut().skip(2 + clauses) {
    let Cirru::List(items) = entry else { continue };
    // Members may also be wrapped in one `{}` form: `defstruct Box $ {} (:items $ List Number)`.
    if matches!(items.first(), Some(Cirru::Leaf(brace)) if brace.as_ref() == "{}") {
      for inner in items.iter_mut().skip(1) {
        if let Cirru::List(member) = inner
          && matches!(member.first(), Some(Cirru::Leaf(tag)) if tag.starts_with([':', '.']))
        {
          match desugar_definition_member(head, member, &quote_bare) {
            Ok(member_changed) => changed |= member_changed,
            Err(message) => return Some(Err(message)),
          }
        }
      }
      continue;
    }
    match desugar_definition_member(head, items, &quote_bare) {
      Ok(member_changed) => changed |= member_changed,
      Err(message) => return Some(Err(message)),
    }
  }
  changed.then_some(Ok(rewritten))
}

/// Normalizes the type slots of one `defstruct`, `defenum` or `deftrait`
/// member entry; returns whether anything changed.
fn desugar_definition_member(head: &str, items: &mut [Cirru], quote_bare: &impl Fn(&mut Cirru) -> bool) -> Result<bool, String> {
  if head == "defstruct" {
    // `(:field type default?)`: only the type slot.
    if matches!(items.first(), Some(Cirru::Leaf(tag)) if tag.starts_with(':')) && matches!(items.len(), 2 | 3) {
      return Ok(quote_bare(&mut items[1]));
    }
    return Ok(false);
  }
  let type_indexes: Vec<usize> = match head {
    "deftrait" => match &*items {
      [Cirru::Leaf(bracket), _, _] if bracket.as_ref() == "[]" => vec![2],
      [_, _] => vec![1],
      _ => vec![],
    },
    _ if matches!(items.first(), Some(Cirru::Leaf(tag)) if tag.starts_with(':')) => (1..items.len()).collect(),
    _ => vec![],
  };
  let mut changed = false;
  for index in type_indexes {
    // A bare compound type reads the same as its quoted spelling (#2582).
    changed |= quote_bare(&mut items[index]);
    if let Some(result) = desugar_quoted_compact_type(&items[index]) {
      items[index] = result?;
      changed = true;
    }
  }
  Ok(changed)
}

#[inline]
fn is_cirru_leaf(node: &Cirru, expected: &str) -> bool {
  matches!(node, Cirru::Leaf(s) if &**s == expected)
}

pub fn code_to_calcit(xs: &Cirru, ns: &str, def: &str, mut coord: Vec<u16>) -> Result<Calcit, String> {
  let at_ns: Arc<str> = Arc::from(ns);
  let symbol_info = Arc::new(crate::calcit::CalcitSymbolInfo {
    at_ns: Arc::clone(&at_ns),
    at_def: Arc::from(def),
  });
  code_to_calcit_in(xs, &at_ns, &symbol_info, &mut coord, false)
}

/// `in_quote` marks a subtree under `quote`: it is data, so a `hint-fn` list
/// there keeps its written shape.
fn code_to_calcit_in(
  xs: &Cirru,
  ns: &Arc<str>,
  symbol_info: &Arc<crate::calcit::CalcitSymbolInfo>,
  coord: &mut Vec<u16>,
  in_quote: bool,
) -> Result<Calcit, String> {
  match xs {
    Cirru::Leaf(s) => match &**s {
      "nil" => Ok(Calcit::Nil),
      "&unit" => Ok(Calcit::Unit),
      "true" => Ok(Calcit::Bool(true)),
      "false" => Ok(Calcit::Bool(false)),
      "&E" => Ok(Calcit::Number(std::f64::consts::E)),
      "&PI" => Ok(Calcit::Number(std::f64::consts::PI)),
      "&newline" => Ok(Calcit::new_str("\n")),
      "&tab" => Ok(Calcit::new_str("\t")),
      "&calcit-version" => Ok(Calcit::new_str(env!("CARGO_PKG_VERSION"))),
      "&" => Ok(Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::clone(ns))),
      "~" => Ok(Calcit::Syntax(CalcitSyntax::MacroInterpolate, Arc::clone(ns))),
      "~@" => Ok(Calcit::Syntax(CalcitSyntax::MacroInterpolateSpread, Arc::clone(ns))),
      "assert-type" => Ok(Calcit::Syntax(CalcitSyntax::AssertType, Arc::clone(ns))),
      "defwasm-export" => Ok(Calcit::Syntax(CalcitSyntax::DefWasmExport, Arc::clone(ns))),
      "defwasm-import" => Ok(Calcit::Syntax(CalcitSyntax::DefWasmImport, Arc::clone(ns))),
      "unsafe-coerce" => Ok(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, Arc::clone(ns))),
      "js-cast" => Ok(Calcit::Syntax(CalcitSyntax::JsCast, Arc::clone(ns))),
      "try-js-cast" => Ok(Calcit::Syntax(CalcitSyntax::TryJsCast, Arc::clone(ns))),
      "try-js" => Ok(Calcit::Syntax(CalcitSyntax::TryJs, Arc::clone(ns))),
      "to-js-dict" => Ok(Calcit::Syntax(CalcitSyntax::ToJsDict, Arc::clone(ns))),
      "parse-cirru-edn-as" => Ok(Calcit::Syntax(CalcitSyntax::ParseCirruEdnAs, Arc::clone(ns))),
      "try-parse-cirru-edn-as" => Ok(Calcit::Syntax(CalcitSyntax::TryParseCirruEdnAs, Arc::clone(ns))),
      "format-cirru-edn-as" => Ok(Calcit::Syntax(CalcitSyntax::FormatCirruEdnAs, Arc::clone(ns))),
      "try-parse-json-as" => Ok(Calcit::Syntax(CalcitSyntax::TryParseJsonAs, Arc::clone(ns))),
      "format-json-as" => Ok(Calcit::Syntax(CalcitSyntax::FormatJsonAs, Arc::clone(ns))),
      "decode-map-as" => Ok(Calcit::Syntax(CalcitSyntax::DecodeMapAs, Arc::clone(ns))),
      "try-decode-map-as" => Ok(Calcit::Syntax(CalcitSyntax::TryDecodeMapAs, Arc::clone(ns))),
      "encode-map-as" => Ok(Calcit::Syntax(CalcitSyntax::EncodeMapAs, Arc::clone(ns))),
      "any:box" => Ok(Calcit::Syntax(CalcitSyntax::AnyBox, Arc::clone(ns))),
      "any:downcast" => Ok(Calcit::Syntax(CalcitSyntax::AnyDowncast, Arc::clone(ns))),
      "assert-traits" => Ok(Calcit::Syntax(CalcitSyntax::AssertTraits, Arc::clone(ns))),
      "dyn:box" => Ok(Calcit::Syntax(CalcitSyntax::DynBox, Arc::clone(ns))),
      "include-text" => Ok(Calcit::Syntax(CalcitSyntax::IncludeText, Arc::clone(ns))),
      "include-bytes" => Ok(Calcit::Syntax(CalcitSyntax::IncludeBytes, Arc::clone(ns))),
      "" => Err(String::from("Empty string is invalid")),
      // anonymous enum constructor syntax
      "::" => Ok(Calcit::Proc(CalcitProc::NativeEnum)),
      // loose struct syntax (struct without a declared name)
      "?{}" => Ok(Calcit::Proc(CalcitProc::NativeLooseStruct)),
      _ => match s.chars().next().expect("load first char") {
        ':' if s.len() > 1 && s.as_bytes()[1] != b':' => Ok(Calcit::tag(&s[1..])),
        '.' => {
          if let Some(stripped) = s.strip_prefix(".-") {
            Ok(Calcit::Method(stripped.into(), MethodKind::Access))
          } else if let Some(stripped) = s.strip_prefix(".!") {
            Ok(Calcit::Method(stripped.into(), MethodKind::InvokeNative))
          } else if let Some(stripped) = s.strip_prefix(".?-") {
            Ok(Calcit::Method(stripped.into(), MethodKind::AccessOptional))
          } else if let Some(stripped) = s.strip_prefix(".?!") {
            Ok(Calcit::Method(stripped.into(), MethodKind::InvokeNativeOptional))
          } else {
            Ok(Calcit::Method(
              Arc::from(&s[1..]),
              MethodKind::Invoke(crate::calcit::DYNAMIC_TYPE.clone()),
            ))
          }
        }
        '"' | '|' => Ok(Calcit::new_str(&s[1..])),
        '0' if s.starts_with("0x") => match u32::from_str_radix(&s[2..], 16) {
          Ok(n) => Ok(Calcit::Number(n as f64)),
          Err(e) => Err(format!("failed to parse hex: {s} => {e:?}")),
        },
        '\'' if s.len() > 1 => Ok(Calcit::from(CalcitList::from(&[
          Calcit::Syntax(CalcitSyntax::Quote, Arc::clone(ns)),
          Calcit::Symbol {
            sym: Arc::from(&s[1..]),
            info: Arc::clone(symbol_info),
            location: Some(Arc::new(coord.clone())),
          },
        ]))),
        '~' if s.starts_with("~@") && s.len() > 2 => Ok(Calcit::from(CalcitList::from(&[
          Calcit::Syntax(CalcitSyntax::MacroInterpolateSpread, Arc::clone(ns)),
          Calcit::Symbol {
            sym: Arc::from(&s[2..]),
            info: Arc::clone(symbol_info),
            location: Some(Arc::new(coord.clone())),
          },
        ]))),
        '~' if s.len() > 1 && !s.starts_with("~@") => Ok(Calcit::from(CalcitList::from(&[
          Calcit::Syntax(CalcitSyntax::MacroInterpolate, Arc::clone(ns)),
          Calcit::Symbol {
            sym: Arc::from(&s[1..]),
            info: Arc::clone(symbol_info),
            location: Some(Arc::new(coord.clone())),
          },
        ]))),
        '@' => {
          let loc = Arc::new(coord.clone());
          Ok(Calcit::from(CalcitList::from(&[
            // `deref` expands to `.deref` or `&atom:deref`
            Calcit::Symbol {
              sym: Arc::from("deref"),
              info: Arc::clone(symbol_info),
              location: Some(Arc::clone(&loc)),
            },
            Calcit::Symbol {
              sym: Arc::from(&s[1..]),
              info: Arc::clone(symbol_info),
              location: Some(loc),
            },
          ])))
        }
        // TODO future work of reader literal expanding
        _ => {
          if let Some(p) = CalcitProc::parse_source_proc(s) {
            Ok(Calcit::Proc(p))
          } else if let Ok(f) = s.parse::<f64>() {
            Ok(Calcit::Number(f))
          } else {
            Ok(Calcit::Symbol {
              sym: (**s).into(),
              info: Arc::clone(symbol_info),
              location: Some(Arc::new(coord.clone())),
            })
          }
        }
      },
    },
    Cirru::List(ys) => {
      if !in_quote && let Some(schema) = desugar_compact_hint_fn(ys) {
        let schema = schema?;
        let mut rewritten = ys.clone();
        let last = rewritten.len() - 1;
        rewritten[last] = schema;
        return code_to_calcit_in(&Cirru::List(rewritten), ns, symbol_info, coord, in_quote);
      }
      if !in_quote && let Some(rewritten) = desugar_compact_definition_types(ys) {
        return code_to_calcit_in(&Cirru::List(rewritten?), ns, symbol_info, coord, in_quote);
      }
      let child_in_quote = in_quote || ys.first().is_some_and(|head| is_cirru_leaf(head, "quote"));
      let mut zs: Vec<Calcit> = Vec::with_capacity(ys.len());
      for (idx, y) in ys.iter().enumerate() {
        if idx > 65535 {
          return Err(format!("Cirru code too large, index: {idx}"));
        }

        if let Cirru::List(ys) = y
          && ys.len() > 1
        {
          if is_cirru_leaf(&ys[0], ";") {
            continue;
          }
          if is_cirru_leaf(&ys[0], "cirru-quote") {
            // special rule for Cirru code
            if ys.len() == 2 {
              zs.push(Calcit::CirruQuote(ys[1].clone()));
              continue;
            }
            return Err(format!("expected 1 argument, got: {ys:?}"));
          }
        }
        coord.push(idx as u16); // clamp to prevent overflow, code not supposed to be larger than 65536 children

        if let Cirru::Leaf(s) = y {
          // dirty hack to support shorthand of method calling,
          // this feature is EXPERIMENTAL and might change in future
          if let Some((obj, method)) = split_leaf_to_method_call(s) {
            let loc = Some(Arc::new(coord.clone()));
            coord.pop();
            if idx == 0 {
              zs.push(method);
              zs.push(Calcit::Symbol {
                sym: Arc::from(obj),
                info: Arc::clone(symbol_info),
                location: loc,
              });
              continue;
            } else {
              // turn a.-b into (.-b a) , a shorthand
              zs.push(Calcit::from(CalcitList::from(&[
                method,
                Calcit::Symbol {
                  sym: Arc::from(obj),
                  info: Arc::clone(symbol_info),
                  location: loc,
                },
              ])));
              continue;
            }
          }
        }

        let res = code_to_calcit_in(y, ns, symbol_info, coord, child_in_quote);
        coord.pop();
        zs.push(res?);
      }
      Ok(Calcit::from(CalcitList::Vector(zs)))
    }
  }
}

/// Map each child produced by [`code_to_calcit`] for a source list back to the
/// index of the source child it came from. Comments are dropped by the reader,
/// and a head leaf such as `a.b` expands into two reader children, so reader
/// indexes and Snapshot source indexes differ.
pub fn reader_child_source_indexes(ys: &[Cirru]) -> Vec<usize> {
  let mut indexes = Vec::with_capacity(ys.len());
  for (idx, y) in ys.iter().enumerate() {
    if let Cirru::List(zs) = y
      && zs.len() > 1
      && is_cirru_leaf(&zs[0], ";")
    {
      continue;
    }
    if idx == 0
      && let Cirru::Leaf(s) = y
      && split_leaf_to_method_call(s).is_some()
    {
      indexes.push(idx);
    }
    indexes.push(idx);
  }
  indexes
}

/// Convert a path into the reader form of `code` into the Snapshot source path.
/// A path that descends into structure synthesized from one source leaf stops
/// at that leaf.
pub fn reader_path_to_source_path(code: &Cirru, path: &[usize]) -> Option<Vec<usize>> {
  let mut node = code;
  let mut source_path = Vec::with_capacity(path.len());
  for reader_index in path {
    let Cirru::List(ys) = node else {
      return Some(source_path);
    };
    let source_index = *reader_child_source_indexes(ys).get(*reader_index)?;
    source_path.push(source_index);
    node = &ys[source_index];
  }
  Some(source_path)
}

/// Convert a Snapshot source path into the path of the first reader node that
/// originates from it. Comments have no reader node and return `None`.
pub fn source_path_to_reader_path(code: &Cirru, path: &[usize]) -> Option<Vec<usize>> {
  let mut node = code;
  let mut reader_path = Vec::with_capacity(path.len());
  for source_index in path {
    let Cirru::List(ys) = node else { return None };
    let reader_index = reader_child_source_indexes(ys).iter().position(|index| index == source_index)?;
    reader_path.push(reader_index);
    node = &ys[*source_index];
  }
  Some(reader_path)
}

/// split `a.b` into `.b` and `a`, `a.-b` into `.-b` and `a`, `a.!b` into `.!b` and `a`, etc.
/// some characters available for variables are okey here, for example `-`, `!`, `?`, `*``, etc.
fn split_leaf_to_method_call(s: &str) -> Option<(&str, Calcit)> {
  if s.len() < 3 || !s.as_bytes()[1..].contains(&b'.') {
    return None;
  }
  for (prefix, kind) in [
    (".:", Some(MethodKind::TagAccess)),
    (".-", Some(MethodKind::Access)),
    (".!", Some(MethodKind::InvokeNative)),
    (".", None),
  ] {
    if let Some((obj, method)) = s.split_once(prefix)
      && is_valid_symbol(obj)
      && is_valid_symbol(method)
    {
      let method_kind = kind.unwrap_or_else(|| MethodKind::Invoke(crate::calcit::DYNAMIC_TYPE.clone()));
      return Some((obj, Calcit::Method(method.into(), method_kind)));
    }
  }

  None
}

fn is_valid_symbol(s: &str) -> bool {
  // empty space is not valid symbol
  if s.is_empty() {
    return false;
  }
  // symbol should not start with a digit
  if s.chars().next().unwrap().is_ascii_digit() {
    return false;
  }
  // every character should be valid, a-z, A-Z, 0-9, -, _, ?, !, *, etc.
  for c in s.chars() {
    if !(c.is_alphanumeric() || matches!(c, '-' | '_' | '?' | '!' | '*')) {
      return false;
    }
  }
  true
}

/// transform Cirru to Calcit data directly
pub fn cirru_to_calcit(xs: &Cirru) -> Calcit {
  match xs {
    Cirru::Leaf(s) => Calcit::Str((**s).into()),
    Cirru::List(ys) => {
      let mut zs: Vec<Calcit> = vec![];
      for y in ys {
        zs.push(cirru_to_calcit(y));
      }
      Calcit::from(CalcitList::Vector(zs))
    }
  }
}

/// for generate Cirru via calcit data manually
pub fn calcit_data_to_cirru(xs: &Calcit) -> Result<Cirru, String> {
  match xs {
    Calcit::CirruQuote(code) => Ok(code.to_owned()),
    Calcit::Nil => Ok(Cirru::leaf("nil")),
    Calcit::Unit => Ok(Cirru::leaf("&unit")),
    Calcit::Bool(b) => Ok(Cirru::Leaf(b.to_string().into())),
    Calcit::Number(n) => Ok(Cirru::Leaf(n.to_string().into())),
    Calcit::Str(s) => Ok(Cirru::Leaf((**s).into())),
    Calcit::List(ys) => {
      let mut zs: Vec<Cirru> = Vec::with_capacity(ys.len());
      ys.traverse_result(&mut |y| match calcit_data_to_cirru(y) {
        Ok(v) => {
          zs.push(v);
          Ok(())
        }
        Err(e) => Err(e),
      })?;
      Ok(Cirru::List(zs))
    }
    a => Err(format!("unknown data for cirru: {a}")),
  }
}

/// converting data for display in Cirru syntax
pub fn calcit_to_cirru(x: &Calcit) -> Result<Cirru, String> {
  use Calcit::*;
  match x {
    Nil => Ok(Cirru::leaf("nil")),
    Unit => Ok(Cirru::leaf("&unit")),
    Bool(true) => Ok(Cirru::leaf("true")),
    Bool(false) => Ok(Cirru::leaf("false")),
    Number(n) => Ok(Cirru::Leaf(n.to_string().into())),
    Str(s) => Ok(Cirru::leaf(format!("|{s}"))),
    Symbol { sym, .. } => Ok(Cirru::Leaf(sym.to_owned())),
    Local(CalcitLocal { sym, .. }) => Ok(Cirru::Leaf(sym.to_owned())),
    Import(CalcitImport { ns, def, .. }) => Ok(Cirru::Leaf((format!("{ns}/{def}")).into())),
    Registered(s) => Ok(Cirru::Leaf(s.as_ref().into())),
    Tag(s) => Ok(Cirru::leaf(format!(":{s}"))),
    List(xs) => {
      let mut ys: Vec<Cirru> = Vec::with_capacity(xs.len());
      xs.traverse_result::<String>(&mut |x| {
        ys.push(calcit_to_cirru(x)?);
        Ok(())
      })?;
      Ok(Cirru::List(ys))
    }
    Proc(s) => Ok(Cirru::Leaf(s.as_ref().into())),
    Fn { .. } => Ok(Cirru::Leaf(format!("(fn {x})").into())), // TODO more details
    Syntax(s, _ns) => Ok(Cirru::Leaf(s.as_ref().into())),
    CirruQuote(code) => Ok(code.to_owned()),
    Method(name, kind) => {
      use MethodKind::*;
      match kind {
        Access => Ok(Cirru::leaf(format!(".-{name}"))),
        InvokeNative => Ok(Cirru::leaf(format!(".!{name}"))),
        Invoke(_) => Ok(Cirru::leaf(format!(".{name}"))),
        TagAccess => Ok(Cirru::leaf(format!(".:{name}"))),
        ExternalAccess(_) => Ok(Cirru::leaf(format!(".:{name}"))),
        ExternalGet(_) => Ok(Cirru::leaf(format!("js-get:{name}"))),
        ExternalSet(_) => Ok(Cirru::leaf(format!("js-set:{name}"))),
        ExternalInvoke(_) => Ok(Cirru::leaf(format!(".{name}"))),
        AccessOptional => Ok(Cirru::leaf(format!(".?-{name}"))),
        InvokeNativeOptional => Ok(Cirru::leaf(format!(".?!{name}"))),
      }
    }
    _ => Err(format!("unknown data to convert to Cirru: {x}")),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_assert_type_list() {
    let expr = Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("x"), Cirru::leaf(":fn")]);

    let calcit = code_to_calcit(&expr, "tests.ns", "demo", vec![]).expect("parse assert-type");
    let list_arc = match calcit {
      Calcit::List(xs) => xs,
      other => panic!("expected list, got {other}"),
    };
    assert_eq!(list_arc.len(), 3);
    let items = list_arc.to_vec();
    assert!(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::AssertType, _))));
    assert!(matches!(items.get(1), Some(Calcit::Symbol { .. })));
    assert!(matches!(items.get(2), Some(Calcit::Tag(_))));
  }

  #[test]
  fn wrapped_bare_definition_members_read_as_quoted() {
    let parse = |source: &str| {
      let tree = cirru_parser::parse(source).expect("parse cirru").remove(0);
      calcit_to_cirru(&code_to_calcit(&tree, "tests.ns", "demo", vec![]).expect("read definition")).expect("render definition")
    };
    let cases = [
      (
        "defstruct Box $ {} (:items $ List Number) (:size Number)",
        "defstruct Box $ {} (:items $ quote $ List Number) (:size Number)",
      ),
      (
        "defenum Shape $ {} (:some $ List Number) (:none)",
        "defenum Shape $ {} (:some $ quote $ List Number) (:none)",
      ),
      (
        "deftrait Show $ {} (.show $ Fn T (-> String) (:generics T))",
        "deftrait Show $ {} (.show $ quote $ Fn T (-> String) (:generics T))",
      ),
    ];
    for (bare, quoted) in cases {
      assert_eq!(parse(bare), parse(quoted), "{bare}");
    }
  }

  #[test]
  fn parses_explicit_unit_literal() {
    let parsed = code_to_calcit(&Cirru::leaf("&unit"), "tests.ns", "demo", vec![]).expect("parse unit");
    assert!(matches!(parsed, Calcit::Unit));
    assert_eq!(calcit_to_cirru(&parsed).expect("render unit"), Cirru::leaf("&unit"));
  }

  #[test]
  fn parses_hex_number_literal() {
    let upper = code_to_calcit(&Cirru::leaf("0x10"), "tests.ns", "demo", vec![]).expect("parse upper hex literal");
    assert!(matches!(upper, Calcit::Number(n) if n == 16.0));
    let lower = code_to_calcit(&Cirru::leaf("0xf"), "tests.ns", "demo", vec![]).expect("parse lower hex literal");
    assert!(matches!(lower, Calcit::Number(n) if n == 15.0));
  }

  #[test]
  fn parses_strict_edn_decode_as_syntax() {
    let expr = Cirru::List(vec![Cirru::leaf("parse-cirru-edn-as"), Cirru::leaf("|do 1"), Cirru::leaf("Number")]);

    let calcit = code_to_calcit(&expr, "tests.ns", "demo", vec![]).expect("parse strict EDN decoder");
    let Calcit::List(items) = calcit else {
      panic!("expected list");
    };
    assert!(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::ParseCirruEdnAs, _))));
  }

  #[test]
  fn parses_safe_strict_edn_decode_as_syntax() {
    let expr = Cirru::List(vec![
      Cirru::leaf("try-parse-cirru-edn-as"),
      Cirru::leaf("|do 1"),
      Cirru::leaf("Number"),
    ]);

    let calcit = code_to_calcit(&expr, "tests.ns", "demo", vec![]).expect("parse safe strict EDN decoder");
    let Calcit::List(items) = calcit else {
      panic!("expected list");
    };
    assert!(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::TryParseCirruEdnAs, _))));
  }

  #[test]
  fn parses_runtime_map_decode_as_syntax() {
    let expr = Cirru::List(vec![Cirru::leaf("decode-map-as"), Cirru::leaf("value"), Cirru::leaf("Response")]);

    let calcit = code_to_calcit(&expr, "tests.ns", "demo", vec![]).expect("parse runtime map decoder");
    let Calcit::List(items) = calcit else {
      panic!("expected list");
    };
    assert!(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::DecodeMapAs, _))));
  }

  #[test]
  fn parses_safe_runtime_map_decode_as_syntax() {
    let expr = Cirru::List(vec![
      Cirru::leaf("try-decode-map-as"),
      Cirru::leaf("value"),
      Cirru::leaf("Response"),
    ]);

    let calcit = code_to_calcit(&expr, "tests.ns", "demo", vec![]).expect("parse safe runtime map decoder");
    let Calcit::List(items) = calcit else {
      panic!("expected list");
    };
    assert!(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::TryDecodeMapAs, _))));
  }

  #[test]
  fn parses_assert_traits_list() {
    let expr = Cirru::List(vec![Cirru::leaf("assert-traits"), Cirru::leaf("x"), Cirru::leaf("Show")]);

    let calcit = code_to_calcit(&expr, "tests.ns", "demo", vec![]).expect("parse assert-traits");
    let list_arc = match calcit {
      Calcit::List(xs) => xs,
      other => panic!("expected list, got {other}"),
    };
    assert_eq!(list_arc.len(), 3);
    let items = list_arc.to_vec();
    assert!(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::AssertTraits, _))));
    assert!(matches!(items.get(1), Some(Calcit::Symbol { .. })));
    assert!(matches!(items.get(2), Some(Calcit::Symbol { .. })));
  }

  #[test]
  fn reader_and_source_paths_skip_comments_and_head_method_sugar() {
    let code = cirru_parser::parse("defn demo () (; note) (let ((x 1)) (; nested) (x.inc) (f x))")
      .expect("parse")
      .remove(0);
    let reader = code_to_calcit(&code, "app.main", "demo", vec![]).expect("convert");
    let Calcit::List(items) = &reader else { panic!("expected list") };
    assert_eq!(items.len(), 4, "the comment has no reader node");

    assert_eq!(reader_path_to_source_path(&code, &[3]), Some(vec![4]));
    assert_eq!(reader_path_to_source_path(&code, &[3, 3]), Some(vec![4, 4]));
    assert_eq!(reader_path_to_source_path(&code, &[3, 3, 1]), Some(vec![4, 4, 1]));
    // `x.inc` at the head becomes two reader children that both point at the leaf.
    assert_eq!(reader_path_to_source_path(&code, &[3, 2, 0]), Some(vec![4, 3, 0]));
    assert_eq!(reader_path_to_source_path(&code, &[3, 2, 1]), Some(vec![4, 3, 0]));

    assert_eq!(source_path_to_reader_path(&code, &[4]), Some(vec![3]));
    assert_eq!(source_path_to_reader_path(&code, &[4, 4]), Some(vec![3, 3]));
    assert_eq!(source_path_to_reader_path(&code, &[3]), None, "comments have no reader node");
  }

  #[test]
  fn compact_fn_type_reads_as_schema_map_and_leaves_retired_hint_fn_as_symbol() {
    let parse = |text: &str| cirru_parser::parse(text).expect("parse cirru").remove(0);
    let compact = code_to_calcit(&parse("fn-type $ Fn Number (-> String) (:async)"), "app", "f", vec![]).expect("compact fn-type");
    let canonical = code_to_calcit(
      &parse("fn-type $ {} (:args $ [] 'Number) (:return 'String) (:async true)"),
      "app",
      "f",
      vec![],
    )
    .expect("canonical fn-type");
    assert_eq!(compact.to_string(), canonical.to_string());
    let quoted =
      code_to_calcit(&parse("fn-type $ quote $ Fn Number (-> String) (:async)"), "app", "f", vec![]).expect("quoted fn-type");
    assert_eq!(quoted.to_string(), canonical.to_string());

    let commented = code_to_calcit(&parse("fn-type $ Fn Number (; note) (-> String) (:async)"), "app", "f", vec![])
      .expect("commented compact fn-type");
    assert_eq!(commented.to_string(), canonical.to_string());

    // Quoted data keeps its written shape, even when it is not a valid signature.
    let data = code_to_calcit(&parse("quote $ fn-type $ Fn Number (:bogus)"), "app", "f", vec![]).expect("quoted fn-type data");
    assert!(data.to_string().contains("Fn"), "{data}");
    let legacy_data = code_to_calcit(&parse("quote $ hint-fn $ Fn Number (:bogus)"), "app", "f", vec![]).expect("quoted hint-fn data");
    assert!(legacy_data.to_string().contains("hint-fn"), "{legacy_data}");

    let marker = code_to_calcit(&parse("fn-type Async"), "app", "f", vec![]).expect("async marker");
    let marker_map = code_to_calcit(&parse("fn-type $ {} (:async true)"), "app", "f", vec![]).expect("async map");
    assert_eq!(marker.to_string(), marker_map.to_string());
    let ffi = code_to_calcit(&parse("fn-type $ Async (:features :js-ffi)"), "app", "f", vec![]).expect("async ffi marker");
    let ffi_map =
      code_to_calcit(&parse("fn-type $ {} (:async true) (:features $ #{} :js-ffi)"), "app", "f", vec![]).expect("async ffi map");
    assert_eq!(ffi.to_string(), ffi_map.to_string());

    let error = code_to_calcit(&parse("fn-type $ Fn Number (:bogus)"), "app", "f", vec![]).expect_err("malformed fn-type");
    assert!(error.contains("E_SYNTAX"), "{error}");

    // Retired `hint-fn` is no longer desugared as a syntax form; it remains a plain symbol list
    // so preprocessing rejects it with `E_REMOVED_SYNTAX`.
    let retired =
      code_to_calcit(&parse("hint-fn $ Fn Number (-> String)"), "app", "f", vec![]).expect("retired hint-fn parses as list");
    assert!(retired.to_string().contains("hint-fn"), "{retired}");
  }
}
