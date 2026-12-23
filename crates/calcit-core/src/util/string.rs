use std::sync::Arc;

pub fn is_digit(c: char) -> bool {
  c.is_ascii_digit()
}

pub fn is_letter(c: char) -> bool {
  c.is_ascii_alphabetic()
}

pub fn matches_digits(xs: &str) -> bool {
  if xs.is_empty() {
    return false;
  }
  xs.chars().all(is_digit)
}

pub fn matches_js_var(xs: &str) -> bool {
  if xs.is_empty() {
    return false;
  }
  for (idx, x) in xs.chars().enumerate() {
    if is_letter(x) || x == '_' || x == '$' || (idx > 0 && is_digit(x)) {
      // ok
    } else {
      return false;
    }
  }
  true
}

pub fn has_ns_part(x: &str) -> bool {
  match x.find('/') {
    Some(try_slash_pos) => try_slash_pos >= 1 && try_slash_pos < x.len() - 1,
    None => false,
  }
}

/// js/JSON.stringify -like API
pub fn wrap_js_str(s: &str) -> String {
  let mut c: String = String::with_capacity(s.len() + 2);
  c.push('"');
  for i in s.escape_default() {
    c.push(i);
  }
  c.push('"');
  c
}

pub fn extract_ns_def(s: &str) -> Result<(String, String), String> {
  let pieces: Vec<&str> = s.split('/').collect();
  if pieces.len() == 2 {
    Ok((pieces[0].to_owned(), pieces[1].to_owned()))
  } else {
    Err(format!("invalid ns format: {s}"))
  }
}

pub fn extract_pkg_from_ns(ns: Arc<str>) -> Option<Arc<str>> {
  let p2: Vec<&str> = ns.split('.').collect();
  if !p2.is_empty() { Some(p2[0].into()) } else { None }
}

/// strip first shebang line if detected
pub fn strip_shebang(content: &mut String) {
  if content.starts_with("#!") {
    *content = content.lines().skip(1).collect::<Vec<&str>>().join("\n")
  }
}

/// Extract the leading `#!...` shebang line (without trailing newline) if present.
pub fn extract_shebang(content: &str) -> Option<&str> {
  content
    .lines()
    .next()
    .map(|line| line.trim_end_matches('\r'))
    .filter(|line| line.starts_with("#!"))
}

/// Prepend an optional shebang line to rendered Snapshot content unless it already starts with `#!`.
pub fn with_preserved_shebang(shebang: Option<&str>, content: String) -> String {
  match shebang {
    Some(line) if !content.starts_with("#!") => format!("{line}\n{content}"),
    _ => content,
  }
}
