use calcit_core::util::string::has_ns_part;

/// JavaScript reserved words (plus strict-mode `arguments` and literals) that are valid Calcit symbols
/// but cannot be used as JS binding names in an ES module.
const JS_RESERVED_WORDS: &[&str] = &[
  "arguments",
  "await",
  "break",
  "catch",
  "class",
  "const",
  "continue",
  "debugger",
  "default",
  "delete",
  "enum",
  "export",
  "extends",
  "false",
  "finally",
  "for",
  "function",
  "implements",
  "import",
  "in",
  "instanceof",
  "interface",
  "null",
  "package",
  "private",
  "protected",
  "public",
  "return",
  "static",
  "super",
  "switch",
  "this",
  "throw",
  "true",
  "try",
  "typeof",
  "var",
  "void",
  "while",
  "with",
  "yield",
];

pub(super) fn escape_var(name: &str) -> String {
  if has_ns_part(name) {
    unreachable!("Invalid variable name `{}`, use `escape_ns_var` instead", name);
  }
  match name {
    "if" => String::from("_IF_"),
    "do" => String::from("_DO_"),
    "else" => String::from("_ELSE_"),
    "let" => String::from("_LET_"),
    "case" => String::from("_CASE_"),
    "new" => String::from("_NEW_"),
    "-" => String::from("_SUB_"),
    _ if JS_RESERVED_WORDS.contains(&name) => format!("_{}_", name.to_uppercase()),
    _ => name
      .replace('-', "_")
      .replace('.', "_DOT_")
      .replace('?', "_$q_")
      .replace('+', "_ADD_")
      .replace('^', "_CRT_")
      .replace('*', "_$s_")
      .replace('&', "_$n_")
      .replace("{}", "_$M_")
      .replace("[]", "_$L_")
      .replace('{', "_CURL_")
      .replace('}', "_CURR_")
      .replace('\'', "_SQUO_")
      .replace('[', "_SQRL_")
      .replace(']', "_SQRR_")
      .replace('!', "_$x_")
      .replace('%', "_PCT_")
      .replace('/', "_SLSH_")
      .replace('=', "_$e_")
      .replace('>', "_GT_")
      .replace('<', "_LT_")
      .replace(':', "_$o_")
      .replace(';', "_SCOL_")
      .replace('#', "_SHA_")
      .replace('\\', "_BSL_"),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn escapes_keywords_and_symbols() {
    assert_eq!(escape_var("if"), "_IF_");
    assert_eq!(escape_var("new"), "_NEW_");
    assert_eq!(escape_var("a-b?"), "a_b_$q_");
    assert_eq!(escape_var("[]"), "_$L_");
    assert_eq!(escape_var("default"), "_DEFAULT_");
    assert_eq!(escape_var("class"), "_CLASS_");
    assert_eq!(escape_var("arguments"), "_ARGUMENTS_");
    assert_eq!(escape_var("default-value"), "default_value");
  }
}
