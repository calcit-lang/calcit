pub(crate) mod source_map;
mod symbols;

use std::fmt::Write;
use std::fs;
use std::path::PathBuf;
use std::sync::{LazyLock, RwLock};

use calcit_core::js_ffi_source::JsFfiSource;
use md5::{Digest, Md5};
use symbols::escape_var;

pub fn escape_symbol_for_js(name: &str) -> String {
  escape_var(name)
}

pub(crate) fn format_calcit_defn_source_uri(ns: &str, def: &str, source_content: &str) -> String {
  let (module, version) = if let Some(owner) = JS_NAMESPACE_SOURCES.read().expect("read JavaScript namespace sources").get(ns) {
    (
      owner.module.clone(),
      if owner.version.is_empty() {
        "unversioned".to_owned()
      } else {
        owner.version.clone()
      },
    )
  } else {
    (ns.split('.').next().unwrap_or("app").to_owned(), "unversioned".to_owned())
  };
  let mut hasher = Md5::new();
  hasher.update(source_content.as_bytes());
  let hash = hex::encode(hasher.finalize());
  format!(
    "calcit://{}@{}/{}/{}/defn.cirru?hash={hash}",
    ffi_source_uri_part(&module, false),
    ffi_source_uri_part(&version, false),
    ffi_source_uri_part(ns, false),
    ffi_source_uri_part(def, false),
  )
}

static JS_NAMESPACE_SOURCES: LazyLock<RwLock<std::collections::HashMap<String, calcit_core::JsNamespaceSource>>> =
  LazyLock::new(|| RwLock::new(std::collections::HashMap::new()));

pub fn configure_js_namespace_sources(
  sources: std::collections::HashMap<String, calcit_core::JsNamespaceSource>,
) -> Result<(), String> {
  let mut module_roots: std::collections::HashMap<&str, PathBuf> = std::collections::HashMap::new();
  for source in sources.values() {
    if source.module.is_empty()
      || source.module == "."
      || source.module == ".."
      || source.module.chars().any(|character| matches!(character, '/' | '\\' | ':'))
    {
      return Err(format!("invalid Calcit module identity for JS FFI assets: `{}`", source.module));
    }
    let root = source
      .root
      .canonicalize()
      .map_err(|error| format!("cannot resolve JS FFI module root {}: {error}", source.root.display()))?;
    if let Some(previous) = module_roots.insert(&source.module, root.clone())
      && previous != root
    {
      return Err(format!(
        "Calcit module `{}` has conflicting JS FFI roots: {} and {}",
        source.module,
        previous.display(),
        root.display()
      ));
    }
  }
  *JS_NAMESPACE_SOURCES.write().expect("write JavaScript namespace sources") = sources;
  Ok(())
}

pub(crate) struct JsFfiExpression {
  pub code: String,
  pub original: String,
  pub original_start_line: usize,
  pub original_start_column: usize,
  pub source_name: String,
}

fn ffi_source_uri_part(value: &str, keep_slashes: bool) -> String {
  let mut escaped = String::new();
  for byte in value.bytes() {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') || (keep_slashes && byte == b'/') {
      escaped.push(byte as char);
    } else {
      write!(escaped, "%{byte:02X}").expect("escape source URI");
    }
  }
  escaped
}

pub(crate) fn read_js_ffi_expression_or_cwd(ns: &str, def: &str, source: &JsFfiSource) -> Result<JsFfiExpression, String> {
  if JS_NAMESPACE_SOURCES
    .read()
    .expect("read JavaScript namespace sources")
    .contains_key(ns)
  {
    return read_js_ffi_expression(ns, def, source);
  }
  let cwd = std::env::current_dir()
    .and_then(|d| d.canonicalize())
    .map_err(|error| format!("{ns}/{def}: cannot resolve workspace root for JS FFI: {error}"))?;
  let fallback = calcit_core::JsNamespaceSource {
    module: ns.split('.').next().unwrap_or("app").to_owned(),
    version: "unversioned".to_owned(),
    root: cwd,
  };
  read_js_ffi_expression_from_owner(ns, def, source, &fallback)
}

fn read_js_ffi_expression(ns: &str, def: &str, source: &JsFfiSource) -> Result<JsFfiExpression, String> {
  let sources = JS_NAMESPACE_SOURCES.read().expect("read JavaScript namespace sources");
  let owner = sources
    .get(ns)
    .ok_or_else(|| format!("{ns}/{def}: no source module owner for JS FFI"))?;
  read_js_ffi_expression_from_owner(ns, def, source, owner)
}

fn read_js_ffi_expression_from_owner(
  ns: &str,
  def: &str,
  source: &JsFfiSource,
  owner: &calcit_core::JsNamespaceSource,
) -> Result<JsFfiExpression, String> {
  let expression = match source {
    JsFfiSource::Inline(code) => code.clone(),
    JsFfiSource::File { path } => {
      let root = &owner.root;
      let canonical_root = root
        .canonicalize()
        .map_err(|error| format!("{ns}/{def}: cannot resolve module root: {error}"))?;
      let source_path = root.join(path);
      let canonical_source = source_path
        .canonicalize()
        .map_err(|error| format!("{ns}/{def}: cannot resolve JS FFI resource {}: {error}", source_path.display()))?;
      if !canonical_source.starts_with(&canonical_root) || !canonical_source.is_file() {
        return Err(format!(
          "{ns}/{def}: JS FFI resource `{path}` escapes its module root or is not a file"
        ));
      }
      fs::read_to_string(&canonical_source).map_err(|error| format!("{ns}/{def}: failed to read JS FFI resource: {error}"))?
    }
  };
  let mut hasher = Md5::new();
  hasher.update(expression.as_bytes());
  let hash = hex::encode(hasher.finalize());
  let original = expression;
  let trimmed_prefix_len = original.len() - original.trim_start().len();
  let trimmed_prefix = &original[..trimmed_prefix_len];
  let prefix_lines = source_map::js_line_slices(trimmed_prefix);
  let original_start_line = prefix_lines.len() - 1;
  let original_start_column = prefix_lines.last().expect("source prefix line").encode_utf16().count();
  let code = original.trim().trim_end_matches(';').trim();
  if code.is_empty()
    || code
      .split(|character: char| !character.is_ascii_alphanumeric() && character != '_' && character != '$')
      .any(|token| matches!(token, "import" | "export" | "require"))
  {
    return Err(format!(
      "{ns}/{def}: JS FFI source must be one expression without import/export/require declarations or calls"
    ));
  }
  let location = match source {
    JsFfiSource::Inline(_) => "inline".to_owned(),
    JsFfiSource::File { path } => format!("file/{}", ffi_source_uri_part(path, true)),
  };
  Ok(JsFfiExpression {
    code: code.to_owned(),
    original,
    original_start_line,
    original_start_column,
    source_name: format!(
      "calcit://{}@{}/{ns}/{def}/{location}?hash={hash}",
      ffi_source_uri_part(&owner.module, false),
      ffi_source_uri_part(if owner.version.is_empty() { "unversioned" } else { &owner.version }, false),
      ns = ffi_source_uri_part(ns, false),
      def = ffi_source_uri_part(def, false),
    ),
  })
}
