//! JS identifier mangling, reserved-word escaping, and property/string formatting.

use std::fmt::Write as _;

use calcit_core::typed_ir::TypedParam;

/// Built-in JS global identifiers referenced directly by generated code
/// (including `globalThis` itself). Prefixing colliding local bindings prevents
/// user locals from shadowing runtime helpers or `globalThis.<name>`.
pub(super) fn is_js_runtime_global(ident: &str) -> bool {
  matches!(
    ident,
    "globalThis"
      | "Object"
      | "Array"
      | "Map"
      | "Set"
      | "WeakMap"
      | "WeakSet"
      | "Math"
      | "Number"
      | "String"
      | "Boolean"
      | "Symbol"
      | "BigInt"
      | "JSON"
      | "Error"
      | "TypeError"
      | "RangeError"
      | "Promise"
      | "RegExp"
      | "Date"
      | "Uint8Array"
      | "Function"
      | "URL"
      | "NaN"
      | "Infinity"
      | "console"
      | "setTimeout"
  )
}

pub(super) fn mangle_local_sym(sym: &str) -> String {
  let out = mangle_ident(sym);
  if is_js_runtime_global(&out) { format!("$local_{out}") } else { out }
}

pub(super) fn mangle_local(param: &TypedParam) -> String {
  mangle_local_sym(&param.sym)
}

pub(super) fn mangle_qualified_ident(ns: &str, def: &str) -> String {
  format!("{}__{}", mangle_ns_prefix(ns), mangle_ident(def))
}

/// Deterministically mangle a hoisted helper function name for an inline `defimpl` lambda method.
///
/// Uses the `$impl$` separator, which `mangle_ident` can never produce for user identifiers
/// (since literal `$` is escaped to `$dlr`), preventing any collision with top-level defs or locals.
pub(super) fn mangle_impl_method_ident(impl_def: &str, method: &str) -> String {
  format!("{}$impl${}", mangle_ident(impl_def), mangle_ident(method))
}

/// Qualified variant of [`mangle_impl_method_ident`] for cross-module imports and single-bundle output.
pub(super) fn mangle_qualified_impl_method_ident(ns: &str, impl_def: &str, method: &str) -> String {
  format!("{}$impl${}", mangle_qualified_ident(ns, impl_def), mangle_ident(method))
}

/// Deterministically sanitize an enclosing owner label (e.g. `app.comp.task/comp-task`
/// or `app.ui/MyImpl#.render`) into a readable JS identifier prefix for named lambda
/// function expressions (`<prefix>$fn_<counter>`).
pub(super) fn mangle_lambda_owner(owner: &str) -> String {
  if owner.is_empty() {
    return "_".to_owned();
  }
  let mut out = String::with_capacity(owner.len() + 8);
  for (idx, ch) in owner.chars().enumerate() {
    match ch {
      'a'..='z' | 'A'..='Z' | '_' => out.push(ch),
      '0'..='9' => {
        if idx == 0 {
          out.push('_');
        }
        out.push(ch);
      }
      '-' | '.' | ':' | '#' => out.push('_'),
      '/' => out.push_str("__"),
      '!' => out.push_str("$bang"),
      '?' => out.push_str("$q"),
      '*' => out.push_str("$star"),
      '+' => out.push_str("$plus"),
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
  if out.is_empty() {
    "_".to_owned()
  } else if out.starts_with('$') {
    format!("_{out}")
  } else {
    out
  }
}

pub(super) fn mangle_ns_prefix(ns: &str) -> String {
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

pub(super) fn is_valid_js_prop_ident(name: &str) -> bool {
  let mut chars = name.chars();
  let Some(first) = chars.next() else {
    return false;
  };
  if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
    return false;
  }
  chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$') && !is_js_reserved(name)
}

pub(super) fn js_prop_key(name: &str) -> String {
  if is_valid_js_prop_ident(name) {
    name.to_owned()
  } else {
    js_string(name)
  }
}

pub(super) fn js_obj_literal_key(name: &str) -> String {
  if name == "__proto__" {
    "[\"__proto__\"]".to_owned()
  } else {
    js_prop_key(name)
  }
}

pub(super) fn format_prop_access(target_js: &str, field: &str) -> String {
  if is_valid_js_prop_ident(field) {
    format!("({target_js}).{field}")
  } else {
    format!("({target_js})[{}]", js_string(field))
  }
}

pub(super) fn js_string(s: &str) -> String {
  serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned())
}

pub(super) fn is_js_reserved(ident: &str) -> bool {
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
