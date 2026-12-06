mod args;
mod closed_types;
mod deps;
pub mod gen_stack;
mod helpers;
mod internal_states;
mod paths;
mod runtime;
mod source_map;
use calcit_core::calcit::NullableOrigin;
use std::fmt::Write;
mod snippets;
mod symbols;
mod tags;

use finger_vec::FingerVec;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::{LazyLock, RwLock};

use cirru_edn::EdnTag;
use md5::{Digest, Md5};

use args::{gen_args_code, gen_call_args_with_temps, gen_fixed_args_with_temps};
use calcit_core::builtins::is_proc_name;
use calcit_core::builtins::meta::{js_gensym, reset_js_gensym_index};
use calcit_core::builtins::syntax::get_raw_args_fn;
use calcit_core::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use calcit_core::calcit::{
  self, CalcitArgLabel, CalcitCallKind, CalcitFnArgs, CalcitImport, CalcitList, CalcitLocal, CalcitNumberBinaryOp, CalcitProc,
  MethodKind,
};
use calcit_core::calcit::{Calcit, CalcitSyntax, CalcitTypeAnnotation, ImportInfo};
use calcit_core::call_stack::StackKind;
use calcit_core::codegen::skip_arity_check;
use calcit_core::ffi_boundary::is_js_syntax_procs;
use calcit_core::js_ffi_source::{JsFfiSource, validate_js_source_in};
use calcit_core::program;
use calcit_core::runner::preprocess::{infer_static_type_from_expr, resolve_runtime_method_callable, resolve_static_trait_callable};
use calcit_core::util::string::{has_ns_part, matches_js_var, wrap_js_str};
use deps::{contains_symbol, sort_compiled_defs_by_deps};
use helpers::{cirru_to_js, is_js_unavailable_procs, write_file_if_changed};
use paths::{to_js_import_name, to_mjs_filename};
use runtime::{get_proc_prefix, is_cirru_string};
use symbols::{escape_cirru_str, escape_var, js_module_export_name};

pub fn escape_symbol_for_js(name: &str) -> String {
  escape_var(name)
}

pub fn unescape_symbol_from_js(name: &str) -> String {
  symbols::unescape_var(name)
}

thread_local! {
  static INLINE_ALL_ARGS: Cell<bool> = const { Cell::new(false) };
  /// Escaped names of `let` bindings whose initializer is being emitted. The JS `let`
  /// is already in its temporal dead zone there, so a same-name host global must be qualified.
  static PENDING_LET_BINDINGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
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

struct JsFfiExpression {
  code: String,
  original: String,
  original_start_line: usize,
  original_start_column: usize,
  source_name: String,
}

/// Member name used to read an imported definition through its namespace binding.
/// External JS modules keep their export names; Calcit modules use the encoded names they export.
fn import_member_name(import_ns: &str, def: &str) -> String {
  if is_cirru_string(import_ns) {
    js_module_export_name(def)
  } else {
    escape_var(def)
  }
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

fn read_js_ffi_expression(ns: &str, def: &str, source: &JsFfiSource) -> Result<JsFfiExpression, String> {
  let sources = JS_NAMESPACE_SOURCES.read().expect("read JavaScript namespace sources");
  let owner = sources
    .get(ns)
    .ok_or_else(|| format!("{ns}/{def}: no source module owner for JS FFI"))?;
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

struct ImportsDict {
  imports: HashSet<CalcitImport>,
  namespace_bindings: HashMap<Arc<str>, String>,
  reserved_bindings: HashSet<String>,
  module_defs: HashMap<String, Arc<str>>,
  shadowed_defs: HashSet<Arc<str>>,
  self_refs: HashSet<Arc<str>>,
}

impl ImportsDict {
  fn new() -> Self {
    ImportsDict {
      imports: HashSet::new(),
      namespace_bindings: HashMap::new(),
      reserved_bindings: HashSet::from(["$clt".to_owned(), "$procs".to_owned(), "_t_".to_owned()]),
      module_defs: HashMap::new(),
      shadowed_defs: HashSet::new(),
      self_refs: HashSet::new(),
    }
  }

  fn insert(&mut self, item: CalcitImport) {
    // println!("insert import: {:?}", item);
    self.imports.insert(item);
  }

  fn is_empty(&self) -> bool {
    self.imports.is_empty()
  }

  fn reserve_source_bindings(&mut self, code: &Calcit) {
    match code {
      Calcit::Local(local) => {
        let binding = escape_var(&local.sym);
        if let Some(def) = self.module_defs.get(&binding) {
          self.shadowed_defs.insert(def.clone());
        }
        self.reserved_bindings.insert(binding);
      }
      Calcit::Symbol { sym, .. } if !has_ns_part(sym) => {
        self.reserved_bindings.insert(escape_var(sym));
      }
      Calcit::Import(CalcitImport { info, .. }) => {
        if let ImportInfo::JsDefault { alias, .. } = info.as_ref() {
          self.reserved_bindings.insert(escape_var(alias));
        }
      }
      Calcit::List(items) => {
        for item in items.iter() {
          self.reserve_source_bindings(item);
        }
      }
      _ => {}
    }
  }

  fn namespace_binding(&mut self, ns: &str) -> String {
    if let Some(binding) = self.namespace_bindings.get(ns) {
      return binding.clone();
    }
    let mut binding = escape_ns(ns);
    while !self.reserved_bindings.insert(binding.clone()) {
      binding.push('_');
    }
    self.namespace_bindings.insert(Arc::from(ns), binding.clone());
    binding
  }

  fn same_namespace_reference(&mut self, ns: &str, def: &Arc<str>) -> String {
    if self.shadowed_defs.contains(def) {
      self.self_refs.insert(def.clone());
      format!("(0, {}.{})", self.namespace_binding(ns), escape_var(def))
    } else {
      escape_var(def)
    }
  }
}

fn escape_ns(name: &str) -> String {
  // use `$` to tell namespace from normal variables, thus able to use same token like clj
  let piece = if is_cirru_string(name) {
    name[1..].replace('@', "_AT_").replace('/', "_SLSH_").replace('.', "_DOT_") // TODO
  } else {
    name.to_owned()
  };
  format!("${}", escape_var(&piece))
}

fn external_js_property_name(type_hint: &Arc<calcit::CalcitTypeAnnotation>, name: &str) -> String {
  let trait_defs: Vec<Arc<calcit::CalcitTrait>> = match type_hint.as_ref() {
    calcit::CalcitTypeAnnotation::Trait(trait_def) => vec![trait_def.clone()],
    calcit::CalcitTypeAnnotation::TraitSet(traits) => traits.as_ref().clone(),
    calcit::CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => match inner.as_ref() {
      calcit::CalcitTypeAnnotation::Trait(trait_def) => vec![trait_def.clone()],
      calcit::CalcitTypeAnnotation::TraitSet(traits) => traits.as_ref().clone(),
      _ => vec![],
    },
    _ => vec![],
  };
  // An inherited member keeps the host name declared by the trait that owns it.
  let trait_defs: Vec<Arc<calcit::CalcitTrait>> = trait_defs
    .iter()
    .flat_map(|trait_def| trait_def.normalized_reachable_traits().unwrap_or_else(|_| vec![trait_def.clone()]))
    .collect();
  for trait_def in trait_defs.iter().rev() {
    let Some(def_ref) = trait_def.definition_ref.as_deref() else {
      continue;
    };
    let Some((ns, def)) = def_ref.rsplit_once('/') else { continue };
    let Some(ffi) = program::lookup_def_ffi(ns, def) else { continue };
    let names = match ffi {
      cirru_edn::Edn::Struct(value) => value
        .pairs
        .iter()
        .find(|(key, _)| key.ref_str() == "names")
        .map(|(_, value)| value.clone()),
      cirru_edn::Edn::Map(value) => value.get(&cirru_edn::Edn::Tag(EdnTag::new("names"))).cloned(),
      _ => None,
    };
    let Some(names) = names else { continue };
    let mapped = match names {
      cirru_edn::Edn::Map(value) => value.get(&cirru_edn::Edn::Tag(EdnTag::new(name))).cloned(),
      _ => None,
    };
    if let Some(mapped) = mapped {
      match mapped {
        cirru_edn::Edn::Str(value) | cirru_edn::Edn::Symbol(value) => return value.to_string(),
        cirru_edn::Edn::Tag(value) => return value.ref_str().to_owned(),
        _ => {}
      }
    }
  }
  default_external_js_member_name(name)
}

/// Convert the common Calcit member spelling to the JavaScript convention.
///
/// `:names` in external-object FFI metadata always takes precedence. This
/// fallback keeps ordinary `kebab-case`, predicates, and mutating method names
/// ergonomic while retaining an exact escape hatch for APIs with unusual keys.
fn default_external_js_member_name(name: &str) -> String {
  let original_name = name;
  let name = name.trim_end_matches(['?', '!']);
  let mut output = String::with_capacity(name.len());
  let mut upper_next = false;
  for ch in name.chars() {
    if ch == '-' {
      upper_next = true;
    } else if upper_next {
      output.extend(ch.to_uppercase());
      upper_next = false;
    } else {
      output.push(ch);
    }
  }
  if output.is_empty() { original_name.to_owned() } else { output }
}

// code generated from calcit.core.cirru may not be faster enough,
// possible way to use code from calcit.procs.ts
fn is_preferred_js_proc(name: &str) -> bool {
  matches!(
    name,
    "number?"
      | "tag?"
      | "map?"
      | "nil?"
      | "list?"
      | "set?"
      | "string?"
      | "fn?"
      | "bool?"
      | "ref?"
      | "struct?"
      | "enum?"
      | "starts-with?"
      | "ends-with?"
  )
}

fn is_quote_head(value: &Calcit) -> bool {
  matches!(value, Calcit::Syntax(CalcitSyntax::Quote, _))
    || matches!(value, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
    || matches!(value, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == calcit::CORE_NS && &**def == "quote")
}

fn is_runtime_placeholder_form(value: &Calcit) -> bool {
  matches!(value, Calcit::Symbol { sym, .. } if sym.as_ref() == "&runtime-implementation")
}

fn is_runtime_placeholder_quote(value: &Calcit) -> bool {
  let Calcit::List(items) = value else {
    return false;
  };
  items.len() == 2 && items.first().is_some_and(is_quote_head) && items.get(1).is_some_and(is_runtime_placeholder_form)
}

fn should_skip_core_def_codegen(def: &str, compiled_def: &program::CompiledDef) -> bool {
  if CalcitSyntax::is_valid(def) || is_proc_name(def) || is_js_syntax_procs(def) {
    return true;
  }

  compiled_def.source_code.as_ref().is_some_and(is_runtime_placeholder_quote)
}

/// Rust prints non-finite floats as `inf`/`-inf`/`NaN`, which are not JS literals.
fn number_to_js(n: f64) -> String {
  if n.is_nan() {
    String::from("NaN")
  } else if n == f64::INFINITY {
    String::from("Infinity")
  } else if n == f64::NEG_INFINITY {
    String::from("(-Infinity)")
  } else {
    n.to_string()
  }
}

fn quote_to_js(xs: &Calcit, var_prefix: &str, tags: &RefCell<HashSet<EdnTag>>) -> Result<String, String> {
  match xs {
    Calcit::Symbol { sym, .. } => {
      // Quoted symbols keep their data identity, but type forms must not lose
      // the declaration namespace when the same name exists in two modules.
      let type_ref = CalcitTypeAnnotation::extract_type_ref_name(xs)
        .filter(|name| name.as_ref() != sym.as_ref())
        .map_or_else(String::new, |name| format!(", {}", escape_cirru_str(&name)));
      Ok(format!("new {var_prefix}CalcitSymbol({}{type_ref})", escape_cirru_str(sym)))
    }
    Calcit::Str(s) => Ok(escape_cirru_str(s)),
    Calcit::Bool(b) => Ok(b.to_string()),
    Calcit::Number(n) => Ok(number_to_js(*n)),
    Calcit::Nil => Ok(String::from("null")),
    Calcit::Unit => Ok(String::from("void 0")),
    // mainly for methods, which are recognized during reading
    Calcit::Proc(p) => Ok(format!("new {var_prefix}CalcitSymbol({})", escape_cirru_str(p.as_ref()))),
    Calcit::List(ys) => {
      let mut chunk = String::from("");
      ys.traverse_result::<String>(&mut |y| {
        if !chunk.is_empty() {
          chunk.push_str(", ");
        }
        chunk.push_str(&quote_to_js(y, var_prefix, tags)?);
        Ok(())
      })?;
      Ok(format!("new {var_prefix}CalcitSliceList([{chunk}])"))
    }
    Calcit::Tag(s) => {
      let mut tags = tags.borrow_mut();
      tags.insert(s.to_owned());
      Ok(tags::tag_access(s.ref_str()))
    }
    Calcit::CirruQuote(code) => Ok(format!("new {var_prefix}CalcitCirruQuote({})", cirru_to_js(code)?)),
    Calcit::Method(name, kind) => {
      let code = match kind {
        MethodKind::Access => ".-",
        MethodKind::InvokeNative => ".!",
        MethodKind::Invoke(_) => ".",
        MethodKind::TagAccess => ".:",
        MethodKind::ExternalAccess(_) => ".:",
        MethodKind::ExternalGet(_) => "js-get:",
        MethodKind::ExternalSet(_) => "js-set:",
        MethodKind::ExternalInvoke(_) => ".",
        MethodKind::AccessOptional => ".?-",
        MethodKind::InvokeNativeOptional => ".?!",
      };
      Ok(format!("new {var_prefix}CalcitSymbol(\"{code}{}\")", name.escape_default()))
    }
    Calcit::Syntax(s, _) => Ok(format!("new {var_prefix}CalcitSymbol('{}')", s.to_string().escape_default())),
    _ => unreachable!("Unexpected data in quote for js: {}", xs),
  }
}

fn make_let_with_bind(left: &str, right: &str, body: &str, has_await: bool) -> String {
  let (await_mark, async_mark) = if has_await { ("await ", "async ") } else { ("", "") };
  let body = indent_block(body, "  ");
  format!("{await_mark}({async_mark}function __bind__({left}){{\n{body}\n}})({right})")
}

fn make_let_with_wrapper(left: &str, right: &str, body: &str, has_await: bool) -> String {
  let (await_mark, async_mark) = if has_await { ("await ", "async ") } else { ("", "") };
  let body = indent_block(&format!("let {left} = {right};\n{body}"), "  ");
  format!("{await_mark}({async_mark}function __let__(){{\n{body}\n}})()")
}

fn make_fn_wrapper(body: &str, is_async: bool) -> String {
  let body = indent_block(body, "  ");
  if is_async {
    format!("await (async function _async_fn_(){{\n{body}\n}})()")
  } else {
    format!("(function _fn_(){{\n{body}\n}})()")
  }
}

fn indent_block(body: &str, indent: &str) -> String {
  body
    .lines()
    .map(|line| {
      if line.trim().is_empty() {
        String::from("")
      } else {
        format!("{indent}{line}")
      }
    })
    .collect::<Vec<_>>()
    .join("\n")
}

/// Detects verbatim `&raw-code` segments anywhere in an expression tree. These
/// are emitted byte-for-byte, so line-based indentation must not touch them
/// (a multiline template literal would otherwise change value).
fn contains_raw_code(x: &Calcit) -> bool {
  match x {
    Calcit::RawCode(..) => true,
    Calcit::List(xs) => xs.iter().any(contains_raw_code),
    _ => false,
  }
}

fn raw_syntax_codegen_error(syntax: &CalcitSyntax) -> String {
  format!(
    "invalid JS codegen: raw syntax node `{syntax}` cannot be emitted as a standalone JS value. LLM hint: special forms must start an expression, for example `(if cond a b)`, or appear at the beginning of a line / after `$`, instead of being left as a separate argument node."
  )
}

fn is_native_map_reference(value: &Calcit) -> bool {
  match value {
    Calcit::Proc(CalcitProc::NativeMap) => true,
    Calcit::Import(CalcitImport { def, info, .. }) => def.as_ref() == "{}" && matches!(&**info, ImportInfo::Core { .. }),
    _ => false,
  }
}

fn is_plain_js_identifier(name: &str) -> bool {
  let mut chars = name.chars();
  match chars.next() {
    Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$' => {}
    _ => return false,
  }
  chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn js_module_binds_name(ns: &str, root: &str) -> bool {
  let program = program::PROGRAM_CODE_DATA.read().unwrap_or_else(|error| error.into_inner());
  let Some(file) = program.get(ns) else {
    return false;
  };
  file.defs.keys().any(|name| escape_var(name.as_ref()) == root) || file.import_map.keys().any(|name| escape_var(name.as_ref()) == root)
}

/// `js/...` denotes a host global. A generated module binding with the same name
/// (a project def or a `:refer`/`:as` import) shadows that global in the emitted
/// module, so qualify the reference with `globalThis.` whenever a collision
/// exists. This keeps `js/Element` pointed at `globalThis.Element` even when the
/// same module imports a Calcit schema named `Element`.
#[cfg(test)]
fn qualify_js_host_global(ns: &str, code: &str) -> String {
  qualify_js_host_global_in_scope(ns, code, &HashSet::new())
}

/// A lexical binding (function parameter or `let`) with the same name as a `js/...`
/// root also shadows the host global, and a `let` initializer even hits its own
/// temporal dead zone, so those collisions are qualified like module bindings.
fn qualify_js_host_global_in_scope(ns: &str, code: &str, local_defs: &HashSet<Arc<str>>) -> String {
  let root = code.split(['.', '?', '[']).next().unwrap_or(code);
  if root.is_empty() || root == "globalThis" || !is_plain_js_identifier(root) {
    return code.to_owned();
  }
  let local_collision = local_defs.iter().any(|name| escape_var(name.as_ref()) == root)
    || PENDING_LET_BINDINGS.with(|pending| pending.borrow().iter().any(|name| name == root));
  if local_collision || js_module_binds_name(ns, root) {
    format!("globalThis.{code}")
  } else {
    code.to_owned()
  }
}

fn to_js_code(
  xs: &Calcit,
  ns: &str,
  local_defs: &HashSet<Arc<str>>,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
  return_label: Option<&str>,
) -> Result<String, String> {
  // println!("to js code handle: {} {:?}", xs, xs);
  if let Calcit::List(ys) = xs {
    gen_call_code(ys, ns, local_defs, xs, file_imports, tags, return_label)
  } else {
    let ret = match xs {
      Calcit::Symbol { sym, info, .. } => {
        let passed_defs = PassedDefs {
          ns,
          local_defs,
          file_imports,
        };

        gen_symbol_code(sym, &info.at_ns, &info.at_def, xs, &passed_defs)
      }
      Calcit::Import(item @ CalcitImport { def, info, .. }) => {
        if is_native_map_reference(xs) {
          let proc_prefix = get_proc_prefix(ns);
          Ok(format!("{proc_prefix}{}()", escape_var(CalcitProc::NativeMap.as_ref())))
        } else {
          match &**info {
            ImportInfo::Core { at_ns } => {
              if &**at_ns == calcit::CORE_NS {
                // functions under core uses built $clt module entry
                Ok(escape_var(def))
              } else {
                Ok(format!("$clt.{}", escape_var(def)))
              }
            }
            ImportInfo::NsAs { .. } => {
              if item.ns.as_ref() == ns {
                Ok(file_imports.borrow_mut().same_namespace_reference(ns, def))
              } else {
                file_imports.borrow_mut().insert(item.to_owned());
                let binding = file_imports.borrow_mut().namespace_binding(&item.ns);
                Ok(format!("{binding}.{}", import_member_name(&item.ns, def)))
              }
            }
            ImportInfo::NsReferDef { .. } => {
              // Referred and qualified definitions retain namespace identity instead
              // of introducing a bare binding that can shadow module or lexical names.
              if item.ns.as_ref() == ns {
                Ok(file_imports.borrow_mut().same_namespace_reference(ns, def))
              } else {
                file_imports.borrow_mut().insert(item.to_owned());
                let binding = file_imports.borrow_mut().namespace_binding(&item.ns);
                // A named import used to call functions without a receiver.
                Ok(format!("(0, {binding}.{})", import_member_name(&item.ns, def)))
              }
            }
            ImportInfo::JsDefault { alias, .. } => {
              // println!("Js Default: {:?}", info);
              file_imports.borrow_mut().insert(item.to_owned());
              Ok(escape_var(alias))
            }
            _ => {
              // Type-directed rewrites may conservatively preserve a referred-import
              // marker even when the resolved definition lives in this module.  A
              // named self-import is invalid ESM once the same definition is exported
              // below, so keep same-namespace references local at the emitter boundary.
              if item.ns.as_ref() != ns {
                file_imports.borrow_mut().insert(item.to_owned());
                Ok(escape_var(def))
              } else {
                Ok(file_imports.borrow_mut().same_namespace_reference(ns, def))
              }
            }
          }
        }
      }
      Calcit::Local(CalcitLocal { sym, .. }) => Ok(escape_var(sym)),
      // A bare `{}` is represented as the NativeMap proc in the preprocessed
      // tree. Unlike ordinary proc values it must be evaluated here.
      Calcit::Proc(CalcitProc::NativeMap) => {
        let proc_prefix = get_proc_prefix(ns);
        Ok(format!("{proc_prefix}{}()", escape_var(CalcitProc::NativeMap.as_ref())))
      }
      Calcit::Proc(s) => {
        let proc_prefix = get_proc_prefix(ns);
        let runtime_proc = match s {
          // These internal list primitives share the public runtime
          // implementations; @calcit/procs does not export encoded
          // `&list:*` bindings for them.
          CalcitProc::NativeListAppend => CalcitProc::Append,
          CalcitProc::NativeListPrepend => CalcitProc::Prepend,
          CalcitProc::NativeListButlast => CalcitProc::Butlast,
          CalcitProc::NativeListSort => CalcitProc::Sort,
          CalcitProc::NativeListRange => CalcitProc::Range,
          CalcitProc::NativeListFoldl => CalcitProc::Foldl,
          CalcitProc::NativeListQ => CalcitProc::ListQuestion,
          _ => *s,
        };
        // println!("gen proc {} under {}", s, ns,);
        // let resolved = Some(ResolvedDef(String::from(primes::CORE_NS), s.to_owned()));
        // gen_symbol_code(s, primes::CORE_NS, &resolved, ns, xs, local_defs)
        // Internal primitives keep the existing @calcit/procs exports and host injection names.
        let runtime_name = match runtime_proc {
          CalcitProc::TurnString => "turn-string",
          CalcitProc::ReadFile => "read-file",
          CalcitProc::ReadDir => "read-dir",
          _ => runtime_proc.as_ref(),
        };
        Ok(format!("{proc_prefix}{}", escape_var(runtime_name)))
      }
      Calcit::Registered(alias) => {
        let proc_prefix = get_proc_prefix(ns);
        Ok(format!("{proc_prefix}{}", escape_var(alias)))
      }
      Calcit::Method(name, kind) => {
        let proc_prefix = get_proc_prefix(ns);
        if matches!(kind, MethodKind::Invoke(_)) {
          Ok(format!("{proc_prefix}invoke_method_closure({})", escape_cirru_str(name)))
        } else {
          Err(format!("Does not expect native method as closure: {kind}"))
        }
      }
      Calcit::Fn { info, .. } => {
        let passed_defs = PassedDefs {
          ns,
          local_defs,
          file_imports,
        };
        if let Some(def_ref) = info.def_ref.as_ref() {
          let is_local_def = passed_defs.local_defs.contains(&def_ref.def_name);
          let has_top_level_def = program::has_def_code(def_ref.def_ns.as_ref(), def_ref.def_name.as_ref());
          if def_ref.is_macro_gen || (!is_local_def && !has_top_level_def) {
            return Err(format!(
              "cannot emit JS for function literal without resolvable def: {}/{} (used_in_impl: {})",
              info.def_ns, info.name, info.usage.used_in_impl
            ));
          }
          return gen_symbol_code(
            def_ref.def_name.as_ref(),
            def_ref.def_ns.as_ref(),
            def_ref.def_name.as_ref(),
            xs,
            &passed_defs,
          );
        }
        Err(format!(
          "cannot emit JS for function literal without def reference: {}/{} (used_in_impl: {})",
          info.def_ns, info.name, info.usage.used_in_impl
        ))
      }
      Calcit::Syntax(s, ..) => Err(raw_syntax_codegen_error(s)),
      Calcit::Str(s) => Ok(escape_cirru_str(s)),
      Calcit::Bool(b) => Ok(b.to_string()),
      Calcit::Number(n) => Ok(number_to_js(*n)),
      Calcit::Nil => Ok(String::from("null")),
      Calcit::Unit => Ok(String::from("void 0")),
      Calcit::Tag(s) => {
        let mut tags = tags.borrow_mut();
        tags.insert(s.to_owned());
        Ok(tags::tag_access(s.ref_str()))
      }
      Calcit::List(_) => unreachable!("[Error] list handled in another branch"),
      Calcit::CirruQuote(code) => {
        let proc_prefix = get_proc_prefix(ns);
        Ok(format!("new {proc_prefix}CalcitCirruQuote({})", cirru_to_js(code)?))
      }
      Calcit::AnyBox(boxed) => {
        let proc_prefix = get_proc_prefix(ns);
        let key_js = serde_json::to_string(boxed.type_key.as_ref()).map_err(|e| e.to_string())?;
        let val_js = to_js_code(&boxed.value, ns, local_defs, file_imports, tags, None)?;
        Ok(format!("new {proc_prefix}CalcitAnyBox({key_js}, {val_js})"))
      }
      Calcit::RawCode(calcit::RawCodeType::Js, code) => Ok(qualify_js_host_global_in_scope(ns, code, local_defs)),
      a => Err(format!(
        "cannot emit JS for compiler-only value `{a}`; preprocessing should lower data definitions to runtime references"
      )),
    };

    match (return_label, &ret) {
      (Some(label), Ok(code)) => Ok(format!("{label}{code}")),
      (_, _) => ret,
    }
  }
}

/// A one-argument JS function that wraps its input in the lowered core `Result` variant.
fn core_result_variant_fn(
  ns: &str,
  local_defs: &HashSet<Arc<str>>,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
  variant: &str,
) -> Result<String, String> {
  let constructor = to_js_code_inline(
    &Calcit::Proc(CalcitProc::NativeNamedEnumNew),
    ns,
    local_defs,
    file_imports,
    tags,
    None,
  )?;
  let result_enum = Calcit::Import(CalcitImport {
    ns: calcit::CORE_NS.into(),
    def: "Result".into(),
    info: Arc::new(ImportInfo::Core { at_ns: Arc::from(ns) }),
    def_id: None,
  });
  let result_enum = to_js_code_inline(&result_enum, ns, local_defs, file_imports, tags, None)?;
  let tag = to_js_code_inline(&Calcit::tag(variant), ns, local_defs, file_imports, tags, None)?;
  let value = js_gensym("value");
  Ok(format!("(({value}) => {constructor}({result_enum}, {tag}, {value}))"))
}

fn to_js_code_inline(
  xs: &Calcit,
  ns: &str,
  local_defs: &HashSet<Arc<str>>,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
  return_label: Option<&str>,
) -> Result<String, String> {
  INLINE_ALL_ARGS.with(|flag| {
    let previous = flag.replace(true);
    let result = to_js_code(xs, ns, local_defs, file_imports, tags, return_label);
    flag.set(previous);
    result
  })
}

fn has_spread_arg(body: &CalcitList) -> bool {
  body.iter().any(|x| matches!(x, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
}

fn is_concrete_static_dispatch_type(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeRef(..) => ty.resolve_to_struct().is_some() || ty.resolve_to_enum().is_some(),
    CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::TypeVar(_)
    | CalcitTypeAnnotation::Trait(_)
    | CalcitTypeAnnotation::TraitSet(_)
    | CalcitTypeAnnotation::DynTrait(_)
    | CalcitTypeAnnotation::Nullable(..)
    | CalcitTypeAnnotation::AnonymousEnum
    | CalcitTypeAnnotation::Custom(_)
    | CalcitTypeAnnotation::Variadic(_)
    | CalcitTypeAnnotation::DynFn
    | CalcitTypeAnnotation::Method
    | CalcitTypeAnnotation::Macro(_)
    | CalcitTypeAnnotation::Syntax(_)
    | CalcitTypeAnnotation::Never
    | CalcitTypeAnnotation::Unit
    | CalcitTypeAnnotation::Nil
    | CalcitTypeAnnotation::Fn(_) => false,
    _ => true,
  }
}

fn is_js_emittable_direct_callable(callable: &Calcit, ns: &str, local_defs: &HashSet<Arc<str>>) -> bool {
  match callable {
    Calcit::Import(..) | Calcit::Proc(..) | Calcit::Registered(..) => true,
    Calcit::Symbol { sym, info, .. } => is_proc_name(sym) || info.at_ns.as_ref() == ns || info.at_ns.as_ref() == calcit::CORE_NS,
    Calcit::Fn { info, .. } => info.def_ref.as_ref().is_some_and(|def_ref| {
      !def_ref.is_macro_gen
        && !is_js_unavailable_procs(&def_ref.def_name)
        && ((def_ref.def_ns.as_ref() == ns && local_defs.contains(&def_ref.def_name))
          || program::has_def_code(def_ref.def_ns.as_ref(), def_ref.def_name.as_ref()))
    }),
    _ => false,
  }
}

fn emit_direct_callable_head(
  callable: &Calcit,
  ns: &str,
  local_defs: &HashSet<Arc<str>>,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
) -> Result<String, String> {
  if let Calcit::Fn { info, .. } = callable
    && let Some(def_ref) = info.def_ref.as_ref()
  {
    let import_info = if def_ref.def_ns.as_ref() == calcit::CORE_NS {
      ImportInfo::Core { at_ns: Arc::from(ns) }
    } else if def_ref.def_ns.as_ref() == ns {
      ImportInfo::SameFile {
        at_def: def_ref.def_name.clone(),
      }
    } else {
      ImportInfo::NsReferDef {
        at_ns: Arc::from(ns),
        at_def: def_ref.def_name.clone(),
      }
    };
    let import = Calcit::Import(CalcitImport {
      ns: def_ref.def_ns.clone(),
      def: def_ref.def_name.clone(),
      info: Arc::new(import_info),
      def_id: None,
    });
    return to_js_code(&import, ns, local_defs, file_imports, tags, None);
  }
  to_js_code(callable, ns, local_defs, file_imports, tags, None)
}

struct DirectCallContext<'a> {
  ns: &'a str,
  local_defs: &'a HashSet<Arc<str>>,
  file_imports: &'a RefCell<ImportsDict>,
  tags: &'a RefCell<HashSet<EdnTag>>,
  return_label: Option<&'a str>,
  inline_all: bool,
}

fn try_emit_direct_callable_js(callable: &Calcit, args: &CalcitList, ctx: &DirectCallContext<'_>) -> Result<Option<String>, String> {
  if let Some(specialized) = closed_types::try_emit_core_callable_specialized_js(
    callable,
    args,
    &closed_types::ClosedEmitCtx {
      ns: ctx.ns,
      local_defs: ctx.local_defs,
      file_imports: ctx.file_imports,
      tags: ctx.tags,
      return_label: ctx.return_label,
      inline_all: ctx.inline_all,
    },
  )? {
    return Ok(Some(specialized));
  }
  if !is_js_emittable_direct_callable(callable, ctx.ns, ctx.local_defs) {
    return Ok(None);
  }
  let callee = emit_direct_callable_head(callable, ctx.ns, ctx.local_defs, ctx.file_imports, ctx.tags)?;
  let (prelude, args_code) = gen_call_args_with_temps(
    args,
    ctx.ns,
    ctx.local_defs,
    ctx.file_imports,
    ctx.tags,
    ctx.return_label.is_some(),
    ctx.inline_all,
  )?;
  let call_code = format!("{callee}({args_code})");
  Ok(Some(wrap_call_with_prelude(
    prelude,
    call_code,
    ctx.return_label,
    detect_await(args),
  )))
}

fn gen_call_code(
  ys: &CalcitList,
  ns: &str,
  local_defs: &HashSet<Arc<str>>,
  xs: &Calcit,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
  return_label: Option<&str>,
) -> Result<String, String> {
  let return_code = return_label.unwrap_or("");
  let var_prefix = if ns == calcit::CORE_NS { "" } else { "$clt." };
  let proc_prefix = get_proc_prefix(ns);
  let inline_all = INLINE_ALL_ARGS.with(|flag| flag.get());
  if ys.is_empty() {
    eprintln!("[Warn] Unexpected empty list inside {xs}");
    return Ok(String::from("()"));
  }

  let head = ys[0].to_owned();
  let body = ys.drop_left();

  if let CalcitList::Call(_, CalcitCallKind::NumberBinary(op)) = ys
    && body.len() == 2
    && !has_spread_arg(&body)
  {
    let js_op = match op {
      CalcitNumberBinaryOp::Add => Some("+"),
      CalcitNumberBinaryOp::Subtract => Some("-"),
      CalcitNumberBinaryOp::Multiply => Some("*"),
      CalcitNumberBinaryOp::Divide => Some("/"),
      CalcitNumberBinaryOp::LessThan => Some("<"),
      CalcitNumberBinaryOp::GreaterThan => Some(">"),
      CalcitNumberBinaryOp::Remainder => None,
    };
    if let Some(js_op) = js_op {
      let args_slice = [body[0].clone(), body[1].clone()];
      let (prelude, arg_codes) =
        gen_fixed_args_with_temps(&args_slice, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
      let expr = format!("({} {js_op} {})", arg_codes[0], arg_codes[1]);
      return Ok(wrap_call_with_prelude(prelude, expr, return_label, detect_await(&body)));
    }
  }

  match &head {
    Calcit::Syntax(s, ..) => {
      match &s {
        CalcitSyntax::If => gen_if_code(&body, local_defs, xs, ns, file_imports, tags, return_label),
        CalcitSyntax::CoreLet => gen_let_code(&body, local_defs, xs, ns, file_imports, tags, return_label),

        CalcitSyntax::Quote => match body.first() {
          Some(item) => quote_to_js(item, var_prefix, tags).map(|value| format!("{return_code}{value}")),
          None => Err(format!("quote expected a node, got nothing from {body}")),
        },
        CalcitSyntax::Defref => match (body.first(), body.get(1)) {
          _ if body.len() > 2 => Err(format!("defref expected name and value, got too many: {body}")),
          (Some(Calcit::Symbol { sym, .. }), Some(v)) | (Some(Calcit::Import(CalcitImport { def: sym, .. })), Some(v)) => {
            let ref_path = wrap_js_str(&format!("{ns}/{sym}"));
            gen_stack::push_call_stack(ns, sym, StackKind::Codegen, xs.to_owned(), &[]);
            let value_code = &to_js_code(v, ns, local_defs, file_imports, tags, None)?;
            gen_stack::pop_call_stack();
            Ok(format!(
              "\n({var_prefix}peekDefatom({ref_path}) ?? {var_prefix}defatom({ref_path}, {value_code}))\n"
            ))
          }
          (_, _) => Err(format!("defref expected name and value, got: {body}")),
        },

        CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport => match (body.first(), body.get(1)) {
          (Some(Calcit::Symbol { sym, .. }), Some(Calcit::List(ys))) => {
            let func_body = body.skip(2)?;
            gen_stack::push_call_stack(ns, sym, StackKind::Codegen, xs.to_owned(), &[]);
            let passed_defs = PassedDefs {
              ns,
              local_defs,
              file_imports,
            };
            let arg_types = extract_fn_param_types(ys);
            let raw_args = get_raw_args_fn(ys)?;
            let ret = gen_js_func(
              sym,
              JsFnParams {
                args: &raw_args,
                arg_types: &arg_types,
                async_invocation: false,
              },
              &func_body.to_vec(),
              &passed_defs,
              false,
              tags,
              ns,
            );
            gen_stack::pop_call_stack();
            match ret {
              Ok(code) => Ok(format!("{return_code}{code}")),
              _ => ret,
            }
          }
          (_, _) => Err(format!("defn expected name arguments, got: {}", Calcit::from(body))),
        },
        CalcitSyntax::Try => match (body.first(), body.get(1)) {
          (Some(expr), Some(handler)) => {
            gen_stack::push_call_stack(ns, "try", StackKind::Codegen, xs.to_owned(), &[]);
            let next_return_label = return_label.unwrap_or("return ");
            let try_code = to_js_code(expr, ns, local_defs, file_imports, tags, Some(next_return_label))?;
            let err_var = js_gensym("errMsg");
            let handler = to_js_code(handler, ns, local_defs, file_imports, tags, None)?;

            gen_stack::pop_call_stack();
            let code = snippets::tmpl_try(err_var, try_code, handler, next_return_label);
            match return_label {
              Some(_) => Ok(code),
              None => Ok(snippets::tmpl_fn_wrapper(code)),
            }
          }
          (_, _) => Err(format!("try expected 2 nodes, got: {body}")),
        },
        CalcitSyntax::Eval => {
          let (prelude, args_code) =
            gen_call_args_with_temps(&body, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
          let call_code = format!("{proc_prefix}{}({args_code})", escape_var("eval"));
          Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
        }
        CalcitSyntax::Reset => {
          let (prelude, args_code) =
            gen_call_args_with_temps(&body, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
          let call_code = format!("{proc_prefix}{}({args_code})", escape_var("reset!"));
          Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
        }
        // for `&call-spread`, just translate as normal call
        CalcitSyntax::CallSpread => gen_call_code(&body, ns, local_defs, xs, file_imports, tags, return_label),
        CalcitSyntax::HintFn => Ok(format!("{return_code}void 0")),
        CalcitSyntax::AssertType => match body.first() {
          Some(value) => to_js_code(value, ns, local_defs, file_imports, tags, return_label),
          None => Err(String::from("assert-type expected a value")),
        },
        CalcitSyntax::UnsafeCoerce => match body.first() {
          Some(value) => Ok(format!(
            "{return_code}{}",
            to_js_code(value, ns, local_defs, file_imports, tags, None)?
          )),
          None => Err(String::from("unsafe-coerce expected a value")),
        },
        syn @ (CalcitSyntax::JsCast | CalcitSyntax::TryJsCast) => {
          let is_try = matches!(syn, CalcitSyntax::TryJsCast);
          let syntax_name = syn.as_ref();
          let proc_name = if is_try { "try_js_cast" } else { "js_cast" };
          let (Some(value), Some(Calcit::Trait(trait_def))) = (body.first(), body.get(1)) else {
            return Err(format!("{syntax_name} requires its resolved external-object trait"));
          };
          let mut fields = BTreeSet::new();
          let mut methods = BTreeSet::new();
          for required in trait_def.normalized_reachable_traits()? {
            let hint = Arc::new(CalcitTypeAnnotation::Trait(required.clone()));
            for (member, kind) in required.methods.iter().zip(required.member_kinds.iter()) {
              let host_name = escape_cirru_str(&external_js_property_name(&hint, member.ref_str()));
              match kind {
                calcit::CalcitTraitMemberKind::Field => {
                  fields.insert(host_name);
                }
                calcit::CalcitTraitMemberKind::Method => {
                  methods.insert(host_name);
                }
              }
            }
          }
          let value_code = to_js_code(value, ns, local_defs, file_imports, tags, None)?;
          let call = format!(
            "{}{proc_name}({value_code}, {}, [{}], [{}])",
            get_proc_prefix(ns),
            escape_cirru_str(&trait_def.origin_label()),
            fields.into_iter().collect::<Vec<_>>().join(", "),
            methods.into_iter().collect::<Vec<_>>().join(", "),
          );
          Ok(wrap_call_with_prelude(String::new(), call, return_label, detect_await(&body)))
        }
        CalcitSyntax::ParseCirruEdnAs => match (body.first(), body.get(1)) {
          (Some(text), Some(type_form)) if body.len() == 2 || body.len() == 3 => {
            let graph = match body.get(2).and_then(DataShapeGraph::from_calcit_handle) {
              Some(graph) => graph,
              None => {
                let target = calcit::CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]);
                Arc::new(DataShapeGraph::build(target.as_ref(), ns).map_err(|error| error.to_string())?)
              }
            };
            let graph_code = data_shape_graph_to_js(graph.as_ref(), ns, file_imports)?;
            let text_code = to_js_code(text, ns, local_defs, file_imports, tags, None)?;
            let call_code = format!("{}parse_cirru_edn_as({text_code}, {graph_code})", get_proc_prefix(ns));
            Ok(wrap_call_with_prelude(String::new(), call_code, return_label, detect_await(&body)))
          }
          _ => Err(format!("parse-cirru-edn-as expected a string and a type expression, got: {body}")),
        },
        CalcitSyntax::TryParseCirruEdnAs => match (body.first(), body.get(1)) {
          (Some(text), Some(type_form)) if body.len() == 2 || body.len() == 3 => {
            let graph = match body.get(2).and_then(DataShapeGraph::from_calcit_handle) {
              Some(graph) => graph,
              None => {
                let target = calcit::CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]);
                Arc::new(DataShapeGraph::build(target.as_ref(), ns).map_err(|error| error.to_string())?)
              }
            };
            let graph_code = data_shape_graph_to_js(graph.as_ref(), ns, file_imports)?;
            let text_code = to_js_code(text, ns, local_defs, file_imports, tags, None)?;
            let call_code = format!("{}parse_cirru_edn_as({text_code}, {graph_code})", get_proc_prefix(ns));
            let result_code = snippets::tmpl_result_try(
              &call_code,
              &core_result_variant_fn(ns, local_defs, file_imports, tags, "ok")?,
              &core_result_variant_fn(ns, local_defs, file_imports, tags, "err")?,
            );
            Ok(wrap_call_with_prelude(
              String::new(),
              result_code,
              return_label,
              detect_await(&body),
            ))
          }
          _ => Err(format!(
            "try-parse-cirru-edn-as expected a string and a type expression, got: {body}"
          )),
        },
        CalcitSyntax::DecodeMapAs => match (body.first(), body.get(1)) {
          (Some(value), Some(type_form)) if body.len() == 2 || body.len() == 3 => {
            let graph = match body.get(2).and_then(DataShapeGraph::from_calcit_handle) {
              Some(graph) => graph,
              None => {
                let target = calcit::CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]);
                Arc::new(DataShapeGraph::build_open(target.as_ref(), ns).map_err(|error| error.to_string())?)
              }
            };
            let graph_code = data_shape_graph_to_js(graph.as_ref(), ns, file_imports)?;
            let value_code = to_js_code(value, ns, local_defs, file_imports, tags, None)?;
            let call_code = format!("{}decode_map_as({value_code}, {graph_code})", get_proc_prefix(ns));
            Ok(wrap_call_with_prelude(String::new(), call_code, return_label, detect_await(&body)))
          }
          _ => Err(format!("decode-map-as expected a value and a type expression, got: {body}")),
        },
        CalcitSyntax::EncodeMapAs => match (body.first(), body.get(1)) {
          (Some(value), Some(type_form)) if body.len() == 2 || body.len() == 3 => {
            let graph = match body.get(2).and_then(DataShapeGraph::from_calcit_handle) {
              Some(graph) => graph,
              None => {
                let target = calcit::CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]);
                Arc::new(DataShapeGraph::build_for_encode(target.as_ref(), ns).map_err(|error| error.to_string())?)
              }
            };
            let graph_code = data_shape_graph_to_js(graph.as_ref(), ns, file_imports)?;
            let value_code = to_js_code(value, ns, local_defs, file_imports, tags, None)?;
            let call_code = format!("{}encode_map_as({value_code}, {graph_code})", get_proc_prefix(ns));
            Ok(wrap_call_with_prelude(String::new(), call_code, return_label, detect_await(&body)))
          }
          _ => Err(format!("encode-map-as expected a value and a type expression, got: {body}")),
        },
        CalcitSyntax::TryDecodeMapAs => match (body.first(), body.get(1)) {
          (Some(value), Some(type_form)) if body.len() == 2 || body.len() == 3 => {
            let graph = match body.get(2).and_then(DataShapeGraph::from_calcit_handle) {
              Some(graph) => graph,
              None => {
                let target = calcit::CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]);
                Arc::new(DataShapeGraph::build_open(target.as_ref(), ns).map_err(|error| error.to_string())?)
              }
            };
            let graph_code = data_shape_graph_to_js(graph.as_ref(), ns, file_imports)?;
            let value_code = to_js_code(value, ns, local_defs, file_imports, tags, None)?;
            let call_code = format!("{}decode_map_as({value_code}, {graph_code})", get_proc_prefix(ns));
            let result_code = snippets::tmpl_result_try(
              &call_code,
              &core_result_variant_fn(ns, local_defs, file_imports, tags, "ok")?,
              &core_result_variant_fn(ns, local_defs, file_imports, tags, "err")?,
            );
            Ok(wrap_call_with_prelude(
              String::new(),
              result_code,
              return_label,
              detect_await(&body),
            ))
          }
          _ => Err(format!("try-decode-map-as expected a value and a type expression, got: {body}")),
        },
        CalcitSyntax::AssertTraits => match body.first() {
          Some(value) => to_js_code(value, ns, local_defs, file_imports, tags, return_label),
          None => Err(String::from("assert-traits expected a value")),
        },
        CalcitSyntax::AnyBox => {
          let Some(value) = body.first() else {
            return Err(String::from("any:box expected a value argument"));
          };
          let Some(type_id) = body.get(1).and_then(calcit::CompiledAnyTypeId::from_calcit_handle) else {
            return Err(format!("any:box requires preprocessed TypeId metadata, got: {body}"));
          };
          let key_js = serde_json::to_string(type_id.type_key.as_ref()).map_err(|e| e.to_string())?;
          let value_code = to_js_code(value, ns, local_defs, file_imports, tags, None)?;
          let call_code = format!("new {}CalcitAnyBox({key_js}, {value_code})", get_proc_prefix(ns));
          Ok(wrap_call_with_prelude(String::new(), call_code, return_label, detect_await(&body)))
        }
        CalcitSyntax::AnyDowncast => match (body.first(), body.get(1)) {
          (Some(box_expr), Some(type_form)) if body.len() == 2 || body.len() == 3 => {
            let type_key = if let Some(type_id) = body.get(2).and_then(calcit::CompiledAnyTypeId::from_calcit_handle) {
              type_id.type_key.to_string()
            } else {
              let target = calcit::CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]);
              calcit::canonical_type_key(target.as_ref(), Some(ns)).map_err(|err| err.to_string())?
            };
            let key_js = serde_json::to_string(&type_key).map_err(|e| e.to_string())?;
            let box_code = to_js_code(box_expr, ns, local_defs, file_imports, tags, None)?;
            let call_code = format!("{}any_downcast({box_code}, {key_js})", get_proc_prefix(ns));
            Ok(wrap_call_with_prelude(String::new(), call_code, return_label, detect_await(&body)))
          }
          _ => Err(format!("any:downcast expected a value and a type expression, got: {body}")),
        },
        CalcitSyntax::DynBox => match (body.first(), body.get(1)) {
          (Some(value), Some(trait_form)) if body.len() == 2 => {
            let value_code = to_js_code(value, ns, local_defs, file_imports, tags, None)?;
            let trait_code = to_js_code(trait_form, ns, local_defs, file_imports, tags, None)?;
            let call = format!("{}dyn_box({value_code}, {trait_code})", get_proc_prefix(ns));
            Ok(wrap_call_with_prelude(String::new(), call, return_label, detect_await(&body)))
          }
          _ => Err(format!("dyn:box expected 2 arguments, got: {body}")),
        },
        CalcitSyntax::Match => gen_match_code(&body, local_defs, xs, ns, file_imports, tags, return_label),
        _ => {
          let (prelude, args_code) =
            gen_call_args_with_temps(&body, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
          let call_code = format!("{}({})", to_js_code(&head, ns, local_defs, file_imports, tags, None)?, args_code);
          Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
        }
      }
    }
    Calcit::Proc(CalcitProc::Raise) => {
      // not core syntax, but treat as macro for better debugging experience
      match body.first() {
        Some(m) => {
          let message: String = to_js_code(m, ns, local_defs, file_imports, tags, None)?;
          let has_await = detect_await(&body);
          let data_code = match body.get(1) {
            Some(d) => to_js_code(d, ns, local_defs, file_imports, tags, None)?,
            None => String::from("null"),
          };
          let err_var = js_gensym("err");
          let ret = format!("let {err_var} = new Error({message});\n{err_var}.data = {data_code};\nthrow {err_var};");
          // println!("inside raise: {:?} {}", return_label, xs);
          match return_label {
            Some(_) => Ok(ret),
            _ => Ok(make_fn_wrapper(&ret, has_await)),
          }
        }
        None => Err(format!("raise expected 1~2 arguments, got: {body}")),
      }
    }
    Calcit::Proc(CalcitProc::Todo) => {
      if body.len() > 1 {
        return Err(format!("todo! expects 0~1 arguments, got {}", body.len()));
      }
      let message = match body.first() {
        Some(Calcit::Str(message)) => serde_json::to_string(message.as_ref()).map_err(|error| error.to_string())?,
        Some(_) => return Err("todo! expects an optional static String message".to_owned()),
        None => String::from("\"implementation is pending\""),
      };
      let has_await = detect_await(&body);
      let ret = format!("throw new Error(`TODO: ${{{message}}}`);");
      match return_label {
        Some(_) => Ok(ret),
        _ => Ok(make_fn_wrapper(&ret, has_await)),
      }
    }
    Calcit::Proc(CalcitProc::Unreachable | CalcitProc::NativeUnreachable) => {
      // Preprocessing folds the call site into the single message argument.
      let message = match body.first() {
        Some(message) if body.len() == 1 => to_js_code(message, ns, local_defs, file_imports, tags, None)?,
        None => String::from("\"unreachable! was reached\""),
        Some(_) => return Err(format!("unreachable! expects 0~1 arguments, got {}", body.len())),
      };
      let has_await = detect_await(&body);
      let ret = format!("throw new Error({message});");
      match return_label {
        Some(_) => Ok(ret),
        _ => Ok(make_fn_wrapper(&ret, has_await)),
      }
    }
    // deftype-slot is preprocessing-only; it has no JS runtime effect.
    Calcit::Proc(CalcitProc::DeftypeSlot) => Ok(format!("{return_code}void 0")),
    Calcit::Proc(CalcitProc::WithTypeSlot) => Err("internal compiler error: with-type-slot escaped preprocessing".to_owned()),
    // &struct:nth: typed calls carry the expected field tag so stale schema
    // metadata fails loudly while the JS runtime reads by precomputed index.
    Calcit::Proc(CalcitProc::NativeStructNth) => {
      if body.len() == 3 {
        let record_code = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
        let idx_code = to_js_code(&body[1], ns, local_defs, file_imports, tags, None)?;
        let tag_code = to_js_code(&body[2], ns, local_defs, file_imports, tags, None)?;
        Ok(format!("{return_code}{record_code}.nthAt({idx_code}, {tag_code})"))
      } else if body.len() == 2 {
        let record_code = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
        let idx_code = to_js_code(&body[1], ns, local_defs, file_imports, tags, None)?;
        Ok(format!("{return_code}{record_code}.values[{idx_code}]"))
      } else {
        Err(format!("&struct:nth expected 2-3 arguments, got: {body}"))
      }
    }
    // &struct:assoc-at: direct indexed update with a stale-metadata tag check.
    Calcit::Proc(CalcitProc::NativeStructAssocAt) => {
      if body.len() == 4 {
        let record_code = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
        let idx_code = to_js_code(&body[1], ns, local_defs, file_imports, tags, None)?;
        let tag_code = to_js_code(&body[2], ns, local_defs, file_imports, tags, None)?;
        let value_code = to_js_code(&body[3], ns, local_defs, file_imports, tags, None)?;
        Ok(format!("{return_code}{record_code}.assocAt({idx_code}, {tag_code}, {value_code})"))
      } else {
        Err(format!("&struct:assoc-at expected 4 arguments, got: {body}"))
      }
    }
    // &struct:with-at: direct indexed batch update with tag checks.
    Calcit::Proc(CalcitProc::NativeStructWithAt) => {
      if !body.is_empty() && (body.len() - 1).is_multiple_of(3) {
        let record_code = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
        let triple_count = (body.len() - 1) / 3;
        let mut all_args = vec![];
        for i in 0..triple_count {
          let base = 1 + i * 3;
          let idx_code = to_js_code(&body[base], ns, local_defs, file_imports, tags, None)?;
          let tag_code = to_js_code(&body[base + 1], ns, local_defs, file_imports, tags, None)?;
          let value_code = to_js_code(&body[base + 2], ns, local_defs, file_imports, tags, None)?;
          all_args.push(idx_code);
          all_args.push(tag_code);
          all_args.push(value_code);
        }
        Ok(format!("{return_code}{record_code}.withAt({})", all_args.join(", ")))
      } else {
        Err(format!(
          "&struct:with-at expected (struct, idx, tag, val, ...) triples, got: {body}"
        ))
      }
    }
    Calcit::Proc(CalcitProc::Identical) if body.len() == 2 && !has_spread_arg(&body) => {
      let args_slice = [body[0].clone(), body[1].clone()];
      let (prelude, arg_codes) =
        gen_fixed_args_with_temps(&args_slice, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
      let expr = format!("({} === {})", arg_codes[0], arg_codes[1]);
      Ok(wrap_call_with_prelude(prelude, expr, return_label, detect_await(&body)))
    }
    Calcit::Proc(CalcitProc::Not) if body.len() == 1 && !has_spread_arg(&body) && is_guaranteed_js_bool_expr(&body[0], ns) => {
      let args_slice = [body[0].clone()];
      let (prelude, arg_codes) =
        gen_fixed_args_with_temps(&args_slice, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
      let expr = format!("(!{})", arg_codes[0]);
      Ok(wrap_call_with_prelude(prelude, expr, return_label, detect_await(&body)))
    }
    Calcit::Proc(CalcitProc::NativeTraitCall) => {
      if body.len() >= 3
        && !has_spread_arg(&body)
        && let Calcit::Tag(method_tag) = &body[1]
        && let Some(receiver_type) = infer_static_type_from_expr(&body[2])
        && is_concrete_static_dispatch_type(receiver_type.as_ref())
        && let Ok(callable) = resolve_static_trait_callable(&body[0], method_tag.ref_str(), receiver_type.as_ref(), ns)
        && let Some(emitted) = try_emit_direct_callable_js(
          &callable,
          &body.skip(2).expect("trait call receiver args"),
          &DirectCallContext {
            ns,
            local_defs,
            file_imports,
            tags,
            return_label,
            inline_all,
          },
        )?
      {
        return Ok(emitted);
      }
      let (prelude, args_code) =
        gen_call_args_with_temps(&body, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
      let callee = to_js_code(&head, ns, local_defs, file_imports, tags, None)?;
      let call_code = format!("{callee}({args_code})");
      Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
    }
    Calcit::Proc(proc) => {
      if let Some(specialized) = closed_types::try_emit_closed_proc_js(
        *proc,
        &body,
        &closed_types::ClosedEmitCtx {
          ns,
          local_defs,
          file_imports,
          tags,
          return_label,
          inline_all,
        },
      )? {
        return Ok(specialized);
      }
      let (prelude, args_code) =
        gen_call_args_with_temps(&body, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
      // `to_js_code(NativeMap)` evaluates a bare map. In call position we need
      // the constructor itself, otherwise map literals with entries become a
      // call of an already-created empty map.
      let callee = if is_native_map_reference(&head) {
        format!("{proc_prefix}{}", escape_var(CalcitProc::NativeMap.as_ref()))
      } else {
        to_js_code(&head, ns, local_defs, file_imports, tags, None)?
      };
      let call_code = format!("{callee}({args_code})");
      Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
    }
    Calcit::Symbol { sym: s, .. } | Calcit::Registered(s) => {
      match &**s {
        ";" => Ok(format!("(/* {body} */ null)")),
        "hint-fn" => Ok(format!("{return_code}void 0")),

        "echo" | "println" => {
          // not core syntax, but treat as macro for better debugging experience
          let args = ys.drop_left();
          let args_code = gen_args_code(&args, ns, local_defs, file_imports, tags)?;
          Ok(format!("{return_code}(console.log({proc_prefix}printable({args_code})), void 0)"))
        }
        "eprintln" => {
          // not core syntax, but treat as macro for better debugging experience
          let args = ys.drop_left();
          let args_code = gen_args_code(&args, ns, local_defs, file_imports, tags)?;
          Ok(format!("{return_code}(console.error({proc_prefix}printable({args_code})), void 0)"))
        }
        "exists?" => {
          // not core syntax, but treat as macro for availability
          match body.first() {
            Some(Calcit::Symbol { .. }) | Some(Calcit::RawCode(..)) => {
              let target = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?; // TODO could be simpler
              Ok(format!("{return_code}(typeof {target} !== 'undefined')"))
            }
            Some(a) => Err(format!("exists? expected a symbol, got: {a}")),
            None => Err(format!("exists? expected 1 node, got: {body}")),
          }
        }
        "new" => match body.first() {
          Some(ctor) => {
            let args = body.drop_left();
            let (prelude, args_code) =
              gen_call_args_with_temps(&args, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
            let call_code = format!("new {}({})", to_js_code(ctor, ns, local_defs, file_imports, tags, None)?, args_code);
            Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&args)))
          }
          None => Err(format!("`new` expected constructor, got nothing, {xs}")),
        },
        "js-await" => match body.first() {
          Some(body) => Ok(format!(
            "{}(await {})",
            return_code,
            to_js_code(body, ns, local_defs, file_imports, tags, None)?
          )),
          None => Err(format!("`new` expected constructor, got nothing, {xs}")),
        },
        "instance?" => match (body.first(), body.get(1)) {
          (Some(ctor), Some(v)) => Ok(format!(
            "{}({} instanceof {})",
            return_code,
            to_js_code(v, ns, local_defs, file_imports, tags, None)?,
            to_js_code(ctor, ns, local_defs, file_imports, tags, None)?
          )),
          (_, _) => Err(format!("instance? expected 2 arguments, got: {body}")),
        },
        "set!" => match (body.first(), body.get(1)) {
          (Some(target), Some(v)) => Ok(format!(
            "{} = {}",
            to_js_code(target, ns, local_defs, file_imports, tags, None)?,
            to_js_code(v, ns, local_defs, file_imports, tags, None)?
          )),
          (_, _) => Err(format!("set! expected 2 nodes, got: {body}")),
        },
        "&raw-code" => match body.first() {
          Some(Calcit::Str(s)) => Ok(format!("{}{}", return_label.unwrap_or(""), s)),
          Some(a) => Err(format!("&raw-code expected a string, got: {a}")),
          None => Err(format!("&raw-code expected 1 node, got: {body}")),
        },
        _ => {
          // TODO
          let (prelude, args_code) =
            gen_call_args_with_temps(&body, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
          let call_code = format!("{}({})", to_js_code(&head, ns, local_defs, file_imports, tags, None)?, args_code);
          Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
        }
      }
    }
    Calcit::Method(name, kind) => match kind {
      MethodKind::Access => {
        if body.len() == 1 {
          let obj = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
          if matches_js_var(name) {
            Ok(format!("{return_code}{obj}.{name}"))
          } else {
            Ok(format!("{return_code}{obj}[{}]", escape_cirru_str(name)))
          }
        } else {
          Err(format!("accessor takes only 1 argument, {xs}"))
        }
      }
      MethodKind::AccessOptional => {
        if body.len() == 1 {
          let obj = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
          if matches_js_var(name) {
            Ok(format!("{return_code}({obj}?.{name} ?? null)"))
          } else {
            Ok(format!("{return_code}({obj}?.[{}] ?? null)", escape_cirru_str(name)))
          }
        } else {
          Err(format!("optional accessor takes only 1 argument, {xs}"))
        }
      }
      MethodKind::InvokeNative => {
        if !body.is_empty() {
          let obj = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
          let (prelude, args_code) = gen_call_args_with_temps(
            &body.skip(1).expect("get args"),
            ns,
            local_defs,
            file_imports,
            tags,
            return_label.is_some(),
            inline_all,
          )?;

          let caller = if matches_js_var(name) {
            format!("{obj}.{name}")
          } else {
            format!("{obj}[{}]", escape_cirru_str(name))
          };
          let call_code = format!("{caller}({args_code})");
          Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
        } else {
          Err(format!("invoke-native expected at least 1 object, got: {xs}"))
        }
      }
      MethodKind::InvokeNativeOptional => {
        if !body.is_empty() {
          let obj = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
          let (prelude, args_code) = gen_call_args_with_temps(
            &body.skip(1).expect("get args"),
            ns,
            local_defs,
            file_imports,
            tags,
            return_label.is_some(),
            inline_all,
          )?;

          let caller = if matches_js_var(name) {
            format!("{obj}.{name}")
          } else {
            format!("{obj}[{}]", escape_cirru_str(name))
          };
          let call_code = format!("({caller}?.({args_code}) ?? null)");
          Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
        } else {
          Err(format!("invoke-native-optional expected at least 1 object, got: {xs}"))
        }
      }
      MethodKind::Invoke(type_hint) => {
        let proc_prefix = get_proc_prefix(ns);
        if !body.is_empty() {
          if !has_spread_arg(&body) {
            let receiver_type = if matches!(type_hint.as_ref(), CalcitTypeAnnotation::Dynamic) {
              infer_static_type_from_expr(&body[0])
            } else {
              Some(type_hint.clone())
            };
            if let Some(receiver_type) = receiver_type.filter(|ty| is_concrete_static_dispatch_type(ty.as_ref()))
              && let Ok(Some(callable)) = resolve_runtime_method_callable(receiver_type.as_ref(), true, name.as_ref(), ns)
              && let Some(emitted) = try_emit_direct_callable_js(
                &callable,
                &body,
                &DirectCallContext {
                  ns,
                  local_defs,
                  file_imports,
                  tags,
                  return_label,
                  inline_all,
                },
              )?
            {
              return Ok(emitted);
            }
          }
          let obj = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
          let (prelude, args_code) = gen_call_args_with_temps(
            &body.skip(1).expect("get args"),
            ns,
            local_defs,
            file_imports,
            tags,
            return_label.is_some(),
            inline_all,
          )?;

          let call_code = format!("{}invoke_method({},{},{})", proc_prefix, escape_cirru_str(name), obj, args_code);
          Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
        } else {
          Err(format!("expected at least 1 object, got: {xs}"))
        }
      }
      MethodKind::TagAccess => {
        if body.len() == 1 {
          let obj = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
          tags.borrow_mut().insert(EdnTag::from(name.as_ref()));
          let tag = tags::tag_access(name);
          Ok(format!("{return_code}{obj}.get({tag})"))
        } else {
          Err(format!("tag-accessor takes only 1 argument, {xs}"))
        }
      }
      MethodKind::ExternalAccess(type_hint) => {
        if body.len() == 1 {
          let obj = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
          let property = external_js_property_name(type_hint, name.as_ref());
          Ok(format!("{return_code}{obj}[{}]", escape_cirru_str(&property)))
        } else {
          Err(format!("external-access takes only 1 argument, {xs}"))
        }
      }
      MethodKind::ExternalGet(type_hint) => {
        if body.len() == 1 {
          let obj = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
          let property = external_js_property_name(type_hint, name.as_ref());
          Ok(format!("{return_code}{obj}[{}]", escape_cirru_str(&property)))
        } else {
          Err(format!("external-get takes only 1 argument, {xs}"))
        }
      }
      MethodKind::ExternalSet(type_hint) => {
        if body.len() == 2 {
          let obj = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
          let value = to_js_code(&body[1], ns, local_defs, file_imports, tags, None)?;
          let property = external_js_property_name(type_hint, name.as_ref());
          Ok(format!("{return_code}({obj}[{}] = {value})", escape_cirru_str(&property)))
        } else {
          Err(format!("external-set takes 2 arguments, {xs}"))
        }
      }
      MethodKind::ExternalInvoke(type_hint) => {
        if !body.is_empty() {
          let obj = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
          let (prelude, args_code) = gen_call_args_with_temps(
            &body.skip(1).expect("get args"),
            ns,
            local_defs,
            file_imports,
            tags,
            return_label.is_some(),
            inline_all,
          )?;
          let property = external_js_property_name(type_hint, name.as_ref());
          let call_code = format!("{obj}[{}]({args_code})", escape_cirru_str(&property));
          Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
        } else {
          Err(format!("external-invoke expected at least 1 object, {xs}"))
        }
      }
    },
    _ => {
      if let Calcit::Import(_) = &head
        && let Some(specialized) = closed_types::try_emit_core_callable_specialized_js(
          &head,
          &body,
          &closed_types::ClosedEmitCtx {
            ns,
            local_defs,
            file_imports,
            tags,
            return_label,
            inline_all,
          },
        )?
      {
        return Ok(specialized);
      }
      let (mut prelude, args_code) =
        gen_call_args_with_temps(&body, ns, local_defs, file_imports, tags, return_label.is_some(), inline_all)?;
      let mut callee = if is_native_map_reference(&head) {
        format!("{proc_prefix}{}", escape_var(CalcitProc::NativeMap.as_ref()))
      } else {
        to_js_code(&head, ns, local_defs, file_imports, tags, None)?
      };
      if matches!(&head, Calcit::List(_) | Calcit::Fn { .. }) {
        // A literal function in statement position must be an expression,
        // not a declaration followed by an unrelated parenthesized value.
        // Evaluate a computed callee before any hoisted argument effects.
        callee = format!("({callee})");
        if !prelude.is_empty() {
          let callable = js_gensym("callee");
          prelude = format!("let {callable} = {callee};\n{prelude}");
          callee = callable;
        }
      }
      let call_code = format!("{callee}({args_code})");
      Ok(wrap_call_with_prelude(prelude, call_code, return_label, detect_await(&body)))
    }
  }
}

fn data_shape_graph_to_js(graph: &DataShapeGraph, current_ns: &str, file_imports: &RefCell<ImportsDict>) -> Result<String, String> {
  let mut nodes = Vec::with_capacity(graph.nodes.len());
  for node in &graph.nodes {
    let code = match node {
      DataShapeNode::Dynamic => String::from("{kind:\"dynamic\"}"),
      DataShapeNode::Nil => String::from("{kind:\"nil\"}"),
      DataShapeNode::Unit => String::from("{kind:\"unit\"}"),
      DataShapeNode::Bool => String::from("{kind:\"bool\"}"),
      DataShapeNode::Number => String::from("{kind:\"number\"}"),
      DataShapeNode::Numeric(kind) => format!("{{kind:\"numeric\",target:{}}}", escape_cirru_str(kind.tag_name())),
      DataShapeNode::String => String::from("{kind:\"string\"}"),
      DataShapeNode::Symbol => String::from("{kind:\"symbol\"}"),
      DataShapeNode::Tag => String::from("{kind:\"tag\"}"),
      DataShapeNode::Buffer => String::from("{kind:\"buffer\"}"),
      DataShapeNode::CirruQuote => String::from("{kind:\"cirru-quote\"}"),
      DataShapeNode::FfiResource => String::from("{kind:\"ffi-resource\"}"),
      DataShapeNode::MapOption { nominal_path, inner, .. } => {
        let nominal = nominal_ref_to_js(nominal_path.as_ref(), current_ns, file_imports)?;
        format!("{{kind:\"map-option\",nominal:{nominal},inner:{inner}}}")
      }
      DataShapeNode::List(inner) => format!("{{kind:\"list\",inner:{inner}}}"),
      DataShapeNode::Tuple(items) => {
        let items = items.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        format!("{{kind:\"tuple\",items:[{items}]}}")
      }
      DataShapeNode::Set(inner) => format!("{{kind:\"set\",inner:{inner}}}"),
      DataShapeNode::Map { key, value } => format!("{{kind:\"map\",key:{key},value:{value}}}"),
      DataShapeNode::Ref(inner) => format!("{{kind:\"ref\",inner:{inner}}}"),
      DataShapeNode::Struct { nominal_path, fields, .. } => {
        let nominal = nominal_ref_to_js(nominal_path.as_ref(), current_ns, file_imports)?;
        let fields = fields
          .iter()
          .map(|(field, node_id)| format!("[{},{}]", escape_cirru_str(field.ref_str()), node_id))
          .collect::<Vec<_>>()
          .join(",");
        format!("{{kind:\"struct\",nominal:{nominal},fields:[{fields}]}}")
      }
      DataShapeNode::Enum {
        nominal_path, variants, ..
      } => {
        let nominal = nominal_ref_to_js(nominal_path.as_ref(), current_ns, file_imports)?;
        let variants = variants
          .iter()
          .map(|(tag, payloads)| {
            let payloads = payloads.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
            format!("{{tag:{},payload:[{payloads}]}}", escape_cirru_str(tag.ref_str()))
          })
          .collect::<Vec<_>>()
          .join(",");
        format!("{{kind:\"enum\",nominal:{nominal},variants:[{variants}]}}")
      }
      DataShapeNode::Union { name, members, .. } => {
        let members = members.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        format!("{{kind:\"union\",name:{},members:[{members}]}}", escape_cirru_str(name))
      }
    };
    nodes.push(code);
  }
  Ok(format!(
    "{{version:{},root:{},fingerprint:{},nodes:[{}]}}",
    graph.abi_version(),
    graph.root,
    escape_cirru_str(graph.fingerprint()),
    nodes.join(",")
  ))
}

/// Capture resolved data contracts, including aliases and nominal origins.
/// Closures defer nominal references until module initialization is complete.
fn struct_field_validators_to_js(ns: &str, def: &str, imports: &RefCell<ImportsDict>) -> Result<String, String> {
  let reference = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![]));
  let Some(nominal) = reference.resolve_to_struct() else {
    return enum_payload_validators_to_js(&reference, ns, imports);
  };
  let owner_ns = nominal
    .definition_ref
    .as_deref()
    .and_then(|path| path.rsplit_once('/'))
    .map_or(ns, |(ns, _)| ns);
  let mut validators = Vec::with_capacity(nominal.field_types.len());
  for field in nominal.field_types.iter() {
    validators.push(match DataShapeGraph::for_field_write(field, owner_ns) {
      Some(graph) => format!(
        "(value, requireEvidence) => {}{}validate_data_shape(value, {})",
        if graph.proves_dynamic_write() { "" } else { "!requireEvidence && " },
        get_proc_prefix(ns),
        data_shape_graph_to_js(&graph, ns, imports)?
      ),
      None => String::from("null"),
    });
  }
  Ok(if validators.iter().all(|validator| validator == "null") {
    String::new()
  } else {
    format!(", [{}]", validators.join(", "))
  })
}

/// `, null, {tag: [validator | null, ...]}` checking enum payloads deeply at
/// `%::`, like native construction; empty when no payload has a checkable type.
fn enum_payload_validators_to_js(reference: &CalcitTypeAnnotation, ns: &str, imports: &RefCell<ImportsDict>) -> Result<String, String> {
  let Some(nominal) = reference.resolve_to_enum() else {
    return Ok(String::new());
  };
  let owner_ns = nominal
    .definition_ref()
    .and_then(|path| path.rsplit_once('/'))
    .map_or(ns, |(ns, _)| ns);
  let mut variants = vec![];
  for variant in nominal.variants() {
    let mut validators = Vec::with_capacity(variant.arity());
    for payload in variant.payload_types() {
      let graph = match payload.as_ref() {
        CalcitTypeAnnotation::Dynamic => None,
        _ => DataShapeGraph::build_open(payload, owner_ns).ok(),
      };
      validators.push(match graph {
        Some(graph) => format!(
          "(value) => {}validate_data_shape(value, {})",
          get_proc_prefix(ns),
          data_shape_graph_to_js(&graph, ns, imports)?
        ),
        None => String::from("null"),
      });
    }
    if validators.iter().any(|validator| validator != "null") {
      variants.push(format!("{}: [{}]", wrap_js_str(variant.tag.ref_str()), validators.join(", ")));
    }
  }
  Ok(if variants.is_empty() {
    String::new()
  } else {
    format!(", null, {{{}}}", variants.join(", "))
  })
}

fn nominal_ref_to_js(
  path: Option<&(Arc<str>, Arc<str>)>,
  current_ns: &str,
  file_imports: &RefCell<ImportsDict>,
) -> Result<String, String> {
  let Some((target_ns, target_def)) = path else {
    return Err(String::from(
      "parse-cirru-edn-as cannot emit JS for a nominal type without a namespace/definition path",
    ));
  };
  if target_ns.as_ref() == current_ns {
    return Ok(file_imports.borrow_mut().same_namespace_reference(current_ns, target_def));
  }
  if target_ns.as_ref() == calcit::CORE_NS {
    return Ok(format!("{}{}", get_proc_prefix(current_ns), escape_var(target_def)));
  }

  file_imports.borrow_mut().insert(CalcitImport {
    ns: target_ns.clone(),
    def: target_def.clone(),
    info: Arc::new(ImportInfo::NsAs {
      at_ns: Arc::from(current_ns),
      at_def: Arc::from("parse-cirru-edn-as"),
      alias: target_ns.clone(),
    }),
    def_id: None,
  });
  let binding = file_imports.borrow_mut().namespace_binding(target_ns);
  Ok(format!("{binding}.{}", escape_var(target_def)))
}

/// a group of arguments related to scopes
struct PassedDefs<'a> {
  ns: &'a str,
  local_defs: &'a HashSet<Arc<str>>,
  file_imports: &'a RefCell<ImportsDict>,
}

fn gen_symbol_code(s: &str, def_ns: &str, at_def: &str, xs: &Calcit, passed_defs: &PassedDefs) -> Result<String, String> {
  // println!("gen symbol: {} {} {} {:?}", s, def_ns, ns, resolved);
  let var_prefix = if passed_defs.ns == calcit::CORE_NS { "" } else { "$clt." };
  if has_ns_part(s) {
    unreachable!("unknown feature: {s} {def_ns} {at_def} {xs}");
  }
  if is_js_syntax_procs(s) || is_proc_name(s) || CalcitSyntax::is_valid(s) {
    // return Ok(format!("{}{}", var_prefix, escape_var(s)));
    let proc_prefix = get_proc_prefix(passed_defs.ns);
    Ok(format!("{proc_prefix}{}", escape_var(s)))
  } else if passed_defs.local_defs.contains(s) {
    Ok(escape_var(s))
  } else if def_ns == calcit::CORE_NS {
    if !program::has_def_code(calcit::CORE_NS, s) {
      eprintln!(
        "[Warn] unresolved core symbol `{s}` during JS codegen in {}/{at_def}",
        passed_defs.ns
      );
    }
    Ok(format!("{var_prefix}{}", escape_var(s)))
  } else if def_ns.is_empty() {
    Err(format!("Unexpected ns at symbol, {xs}"))
  } else if def_ns != passed_defs.ns {
    // probably via macro
    // TODO dirty code collecting imports

    Ok(escape_var(s))
  } else if def_ns == passed_defs.ns {
    eprintln!("[Warn] detected unresolved variable `{s}` in {}/{at_def}", passed_defs.ns);
    Ok(escape_var(s))
  } else {
    eprintln!("[Warn] Unexpected case, code gen for `{s}` in {}/{at_def}", passed_defs.ns);
    Ok(format!("{var_prefix}{}", escape_var(s)))
  }
}

fn detect_await(xs: &CalcitList) -> bool {
  xs.iter().any(detect_await_node)
}

fn detect_await_node(x: &Calcit) -> bool {
  match x {
    Calcit::List(al) => {
      if matches!(
        al.first(),
        Some(Calcit::Syntax(
          CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport,
          _
        ))
      ) {
        // a nested function has its own scope deciding if it's async
        false
      } else {
        detect_await(al)
      }
    }
    Calcit::Symbol { sym, .. } if &**sym == "js-await" => true,
    _ => false,
  }
}

fn gen_let_code(
  body: &CalcitList,
  local_defs: &HashSet<Arc<str>>,
  xs: &Calcit,
  ns: &str,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
  base_return_label: Option<&str>,
) -> Result<String, String> {
  let mut let_def_body = body.to_owned();
  let return_label = base_return_label.unwrap_or("return ");
  let has_await = detect_await(body);

  // defined new local variable
  let mut scoped_defs = local_defs.to_owned();
  let mut defs_code = String::from("");
  let mut body_part = String::from("");

  // break unless nested &let is found
  loop {
    if let_def_body.len() <= 1 {
      return Err(format!("&let expected body, but got empty, {}", xs.lisp_str()));
    }
    let pair = let_def_body[0].to_owned();
    let content = let_def_body.drop_left();

    match &let_def_body[0] {
      Calcit::Nil => {
        for (idx, x) in content.iter().enumerate() {
          if idx == content.len() - 1 {
            body_part.push_str(&to_js_code(x, ns, &scoped_defs, file_imports, tags, Some(return_label))?);
            body_part.push('\n');
          } else {
            let line = to_js_code(x, ns, &scoped_defs, file_imports, tags, Some(""))?;
            body_part.push_str("{\n");
            body_part.push_str(&line);
            body_part.push_str(";\n}\n");
          }
        }
        break;
      }
      Calcit::List(xs) if xs.is_empty() => {
        // non content defs_code

        for (idx, x) in content.iter().enumerate() {
          if idx == content.len() - 1 {
            body_part.push_str(&to_js_code(x, ns, &scoped_defs, file_imports, tags, Some(return_label))?);
            body_part.push('\n');
          } else {
            let line = to_js_code(x, ns, &scoped_defs, file_imports, tags, Some(""))?;
            body_part.push_str("{\n");
            body_part.push_str(&line);
            body_part.push_str(";\n}\n");
          }
        }
        break;
      }
      Calcit::List(xs) if xs.len() == 2 => {
        let def_name = xs[0].to_owned();
        let def_code = xs[1].to_owned();

        match &def_name {
          Calcit::Local(CalcitLocal { sym, .. }) => {
            // TODO `let` inside expressions makes syntax error
            let left = escape_var(sym);
            PENDING_LET_BINDINGS.with(|pending| pending.borrow_mut().push(left.clone()));
            let right = to_js_code(&def_code, ns, &scoped_defs, file_imports, tags, None);
            PENDING_LET_BINDINGS.with(|pending| pending.borrow_mut().pop());
            let right = right?;
            writeln!(defs_code, "let {left} = {right};").expect("write");

            if scoped_defs.contains(sym) {
              for (idx, x) in content.iter().enumerate() {
                if idx == content.len() - 1 {
                  // normally, last item of function body returns as return value(even in recursion)
                  if local_defs.contains(sym) {
                    // however, to shallow a conflicted variable, we need to return explicitly
                    body_part.push_str(&to_js_code(x, ns, &scoped_defs, file_imports, tags, Some("return "))?);
                  } else {
                    body_part.push_str(&to_js_code(x, ns, &scoped_defs, file_imports, tags, Some(return_label))?);
                  }
                  body_part.push('\n');
                } else {
                  let line = to_js_code(x, ns, &scoped_defs, file_imports, tags, Some(""))?;
                  body_part.push_str("{\n");
                  body_part.push_str(&line);
                  body_part.push_str(";\n}\n");
                }
              }

              // first variable is using conflicted name
              let ret = if local_defs.contains(sym) {
                make_let_with_bind(&left, &right, &body_part, has_await)
              } else {
                make_let_with_wrapper(&left, &right, &body_part, has_await)
              };
              return match base_return_label {
                Some(label) => Ok(format!("{label}{ret}")),
                None => Ok(ret),
              };
            } else {
              // track variable
              scoped_defs.insert(sym.to_owned());

              if content.len() == 1 {
                match &content[0] {
                  Calcit::List(ys) if ys.len() > 2 => match (&ys[0], &ys[1]) {
                    (Calcit::Syntax(sym, _ns), Calcit::List(zs)) if *sym == CalcitSyntax::CoreLet && zs.len() == 2 => match &zs[0] {
                      Calcit::Symbol { sym: s2, .. } if !scoped_defs.contains(s2) => {
                        let_def_body = ys.drop_left();
                        continue;
                      }
                      _ => (),
                    },
                    _ => (),
                  },
                  _ => (),
                }
              }

              for (idx, x) in content.iter().enumerate() {
                if idx == content.len() - 1 {
                  body_part.push_str(&to_js_code(x, ns, &scoped_defs, file_imports, tags, Some(return_label))?);
                  body_part.push('\n');
                } else {
                  body_part.push_str(&to_js_code(x, ns, &scoped_defs, file_imports, tags, None)?);
                  body_part.push_str(";\n");
                }
              }

              break;
            }
          }
          _ => return Err(format!("Expected symbol in &let binding, got: {pair}")),
        }
      }
      Calcit::List(_xs) => return Err(format!("expected pair of length 2, got: {pair}")),
      _ => return Err(format!("expected pair of a list of length 2, got: {pair}")),
    }
  }
  if base_return_label.is_some() {
    Ok(format!("{defs_code}{body_part}"))
  } else {
    Ok(make_fn_wrapper(&format!("{defs_code}{body_part}"), has_await))
  }
}

/// Generate JS code for `match` syntax.
/// After preprocessing, `body` is: [<value>, (<pattern1> <body1>), (<pattern2> <body2>), ...]
/// Generated JS is an IIFE with if-else chain checking enum tag and arity.
fn gen_match_code(
  body: &CalcitList,
  local_defs: &HashSet<Arc<str>>,
  _xs: &Calcit,
  ns: &str,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
  base_return_label: Option<&str>,
) -> Result<String, String> {
  if body.is_empty() {
    return Err("match expected value and branches".to_owned());
  }

  if let (Some(Calcit::EnumDef(enum_def)), Some(Calcit::List(table))) = (body.get(1), body.get(2)) {
    let args = body.to_vec();
    if let Some(shape) = calcit_core::codegen::destruct_list_match_shape(&args)
      && js_destruct_list_binders_are_distinct(&shape)
    {
      return gen_destruct_list_match_code(&shape, local_defs, ns, file_imports, tags, base_return_label);
    }
    let ctx = closed_types::ClosedEmitCtx {
      ns,
      local_defs,
      file_imports,
      tags,
      return_label: base_return_label,
      inline_all: false,
    };
    return gen_indexed_match_code_with_enum(&body[0], Some(enum_def), table, &ctx);
  }

  let has_await = detect_await(body);
  let return_label = base_return_label.unwrap_or("return ");
  let proc_prefix = get_proc_prefix(ns);

  let value_code = to_js_code(&body[0], ns, local_defs, file_imports, tags, None)?;
  let val_var = js_gensym("match_v");
  let tag_var = js_gensym("match_t");

  let mut chunk = String::new();
  writeln!(chunk, "let {val_var} = {value_code};").expect("write");
  writeln!(chunk, "let {tag_var} = {proc_prefix}_$n_enum_$o_nth({val_var}, 0);").expect("write");

  let mut first = true;
  for branch_idx in 1..body.len() {
    let branch = match &body[branch_idx] {
      Calcit::List(xs) if xs.len() == 2 => xs,
      other => return Err(format!("match branch expected a pair, got: {other}")),
    };

    let pattern = &branch[0];
    let branch_body = &branch[1];

    match pattern {
      // Wildcard
      Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => {
        let body_code = to_js_code(branch_body, ns, local_defs, file_imports, tags, Some(return_label))?;
        if first {
          writeln!(chunk, "{{ {body_code} }}").expect("write");
        } else {
          writeln!(chunk, " else {{ {body_code} }}").expect("write");
        }
        first = false;
      }
      Calcit::Local(CalcitLocal { sym, .. }) if sym.as_ref() == "_" => {
        let body_code = to_js_code(branch_body, ns, local_defs, file_imports, tags, Some(return_label))?;
        if first {
          writeln!(chunk, "{{ {body_code} }}").expect("write");
        } else {
          writeln!(chunk, " else {{ {body_code} }}").expect("write");
        }
        first = false;
      }
      // Tag pattern: (:tag binding1 binding2 ...)
      Calcit::List(pat_xs) if !pat_xs.is_empty() => {
        let tag_name = match &pat_xs[0] {
          Calcit::Tag(t) => t,
          other => return Err(format!("match pattern expected tag, got: {other}")),
        };

        tags.borrow_mut().insert(tag_name.to_owned());
        let tag_code = tags::tag_access(tag_name.ref_str());
        let arity = pat_xs.len(); // includes tag, so total enum item count

        let else_mark = if first { "" } else { " else " };
        write!(
          chunk,
          "{else_mark}if ({tag_var} === {tag_code} && {proc_prefix}_$n_enum_$o_count({val_var}) === {arity}) {{"
        )
        .expect("write");

        // Generate binding code
        let mut scoped_defs = local_defs.to_owned();
        let binders = pat_xs.to_vec();
        for (i, binding) in pat_xs.iter().skip(1).enumerate() {
          if matches!(binding, Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } if sym.as_ref() == "_") {
            continue;
          }
          if binder_rebound_later(&binders[1..], i)? {
            continue;
          }
          let bind_name = match binding {
            Calcit::Local(CalcitLocal { sym, .. }) => escape_var(sym),
            Calcit::Symbol { sym, .. } => escape_var(sym),
            other => return Err(format!("match binding expected symbol, got: {other}")),
          };
          if let Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } = binding {
            scoped_defs.insert(sym.to_owned());
          }
          write!(chunk, "\nlet {bind_name} = {proc_prefix}_$n_enum_$o_nth({val_var}, {});", i + 1).expect("write");
        }

        let body_code = to_js_code(branch_body, ns, &scoped_defs, file_imports, tags, Some(return_label))?;
        writeln!(chunk, "\n{body_code} }}").expect("write");
        first = false;
      }
      other => return Err(format!("match unexpected pattern: {other}")),
    }
  }

  // Add fallthrough error if no wildcard
  if !body.iter().skip(1).any(|b| {
    matches!(b,
      Calcit::List(xs) if xs.len() == 2 && matches!(&xs[0],
        Calcit::Symbol { sym, .. } | Calcit::Local(CalcitLocal { sym, .. }) if sym.as_ref() == "_"
      )
    )
  }) {
    write!(
      chunk,
      " else {{ throw new Error(\"match: no matching branch for tag \" + {tag_var}); }}"
    )
    .expect("write");
  }

  if base_return_label.is_some() {
    Ok(chunk)
  } else {
    Ok(make_fn_wrapper(&chunk, has_await))
  }
}

/// The fused lowering binds with `let` while still reading the subject, so a
/// binder whose JS name equals the subject's (or the other binder's) would hit
/// the temporal dead zone. Compare escaped names, since distinct Calcit names
/// such as `a-b` and `a_b` can escape to the same identifier.
fn js_destruct_list_binders_are_distinct(shape: &calcit_core::codegen::DestructListMatch<'_>) -> bool {
  let Calcit::Local(CalcitLocal { sym: subject, .. }) = shape.subject else {
    return false;
  };
  let subject = escape_var(subject);
  let head = shape.head.map(|h| escape_var(h));
  let tail = shape.tail.map(|t| escape_var(t));
  head.as_ref() != Some(&subject) && tail.as_ref() != Some(&subject) && (head.is_none() || head != tail)
}

/// Lowers `match (destruct-list xs) ((:none) a) ((:some h t) b)` to the body of
/// `destruct-list` fused with the match: the same `&list:empty?`, `&list:nth`
/// and `&list:rest` calls, without allocating the `ListDestruct` value.
fn gen_destruct_list_match_code(
  shape: &calcit_core::codegen::DestructListMatch<'_>,
  local_defs: &HashSet<Arc<str>>,
  ns: &str,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
  base_return_label: Option<&str>,
) -> Result<String, String> {
  let has_await = detect_await_node(shape.none_body) || detect_await_node(shape.some_body);
  let return_label = base_return_label.unwrap_or("return ");
  let proc_prefix = get_proc_prefix(ns);
  let subject = to_js_code(shape.subject, ns, local_defs, file_imports, tags, None)?;

  let none_code = to_js_code(shape.none_body, ns, local_defs, file_imports, tags, Some(return_label))?;
  let mut chunk = String::new();
  write!(
    chunk,
    "\nif ({proc_prefix}_$n_list_$o_empty_$q_({subject})) {{ {none_code} }} else {{"
  )
  .expect("write");

  let mut scoped_defs = local_defs.to_owned();
  if let Some(head) = shape.head {
    scoped_defs.insert(head.to_owned());
    write!(chunk, "\nlet {} = {proc_prefix}_$n_list_$o_nth({subject}, 0);", escape_var(head)).expect("write");
  }
  if let Some(tail) = shape.tail {
    scoped_defs.insert(tail.to_owned());
    write!(chunk, "\nlet {} = {proc_prefix}_$n_list_$o_rest({subject});", escape_var(tail)).expect("write");
  }
  let some_code = to_js_code(shape.some_body, ns, &scoped_defs, file_imports, tags, Some(return_label))?;
  write!(chunk, "\n{some_code} }}").expect("write");

  if base_return_label.is_some() {
    Ok(chunk)
  } else {
    Ok(make_fn_wrapper(&chunk, has_await))
  }
}

/// Whether a later binder of the same match pattern takes the same JS name.
/// The later binding wins, as in native; emitting both would redeclare a `let`.
/// Reports whether the binder at `idx` is bound again by a later binder with the
/// same source name, so the earlier JS `let` can be skipped. Distinct source names
/// that escape to the same JS identifier (e.g. `a-b` and `a_b`) are rejected.
fn binder_rebound_later(binders: &[Calcit], idx: usize) -> Result<bool, String> {
  let name = |binder: &Calcit| match binder {
    Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } if sym.as_ref() != "_" => Some(sym.to_owned()),
    _ => None,
  };
  let Some(current) = binders.get(idx).and_then(name) else {
    return Ok(false);
  };
  let current_js = escape_var(&current);
  let mut rebound = false;
  for later in binders[idx + 1..].iter().filter_map(name) {
    if later == current {
      rebound = true;
    } else if escape_var(&later) == current_js {
      return Err(format!(
        "match binders `{current}` and `{later}` both compile to JavaScript identifier `{current_js}`; rename one of them"
      ));
    }
  }
  Ok(rebound)
}

#[cfg(test)]
fn gen_indexed_match_code(
  value: &Calcit,
  table: &CalcitList,
  local_defs: &HashSet<Arc<str>>,
  ns: &str,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
  base_return_label: Option<&str>,
) -> Result<String, String> {
  let ctx = closed_types::ClosedEmitCtx {
    ns,
    local_defs,
    file_imports,
    tags,
    return_label: base_return_label,
    inline_all: false,
  };
  gen_indexed_match_code_with_enum(value, None, table, &ctx)
}

fn gen_indexed_match_code_with_enum(
  value: &Calcit,
  expected_enum: Option<&calcit_core::calcit::CalcitEnumDef>,
  table: &CalcitList,
  ctx: &closed_types::ClosedEmitCtx<'_>,
) -> Result<String, String> {
  let Some(wildcard_idx) = table.len().checked_sub(1) else {
    return Err("indexed match table has invalid length".to_owned());
  };

  let has_await = detect_await_node(value) || detect_await(table);
  let return_label = "return ";
  let proc_prefix = get_proc_prefix(ctx.ns);
  let value_code = to_js_code(value, ctx.ns, ctx.local_defs, ctx.file_imports, ctx.tags, None)?;
  let val_var = js_gensym("match_v");
  let tag_var = js_gensym("match_t");
  let mut chunk = String::new();
  writeln!(chunk, "let {val_var} = {value_code};").expect("write");
  if !expected_enum.is_some_and(|enum_def| closed_types::expr_is_proven_enum_def(value, enum_def)) {
    writeln!(
      chunk,
      "if (!({val_var} instanceof {proc_prefix}CalcitEnumValue)) {{ throw new Error(\"match expected an enum value\"); }}"
    )
    .expect("write");
  }
  writeln!(chunk, "let {tag_var} = {val_var}.tag;").expect("write");
  writeln!(chunk, "switch ({tag_var}.idx) {{").expect("write");

  for branch in table.iter().take(wildcard_idx) {
    let Calcit::List(pair) = branch else {
      if matches!(branch, Calcit::Nil) {
        continue;
      }
      return Err(format!("indexed match slot expected a branch pair, got: {branch}"));
    };
    if pair.len() != 2 {
      return Err(format!("indexed match branch expected a pair, got: {branch}"));
    }
    let Calcit::List(pattern) = &pair[0] else {
      return Err(format!("indexed match pattern expected a list, got: {}", pair[0]));
    };
    let Some(Calcit::Tag(tag)) = pattern.first() else {
      return Err(format!("indexed match pattern expected a tag, got: {}", pair[0]));
    };
    ctx.tags.borrow_mut().insert(tag.to_owned());
    let tag_code = tags::tag_access(tag.ref_str());
    let payload_arity = pattern.len() - 1;
    writeln!(chunk, "case {tag_code}.idx:").expect("write");
    writeln!(chunk, "if ({val_var}.extra.length === {payload_arity}) {{").expect("write");

    let mut scoped_defs = ctx.local_defs.to_owned();
    let binders = pattern.to_vec();
    for (idx, binding) in pattern.iter().skip(1).enumerate() {
      if matches!(binding, Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } if sym.as_ref() == "_") {
        continue;
      }
      if binder_rebound_later(&binders[1..], idx)? {
        continue;
      }
      let bind_name = match binding {
        Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } => {
          scoped_defs.insert(sym.to_owned());
          escape_var(sym)
        }
        other => return Err(format!("match binding expected symbol, got: {other}")),
      };
      writeln!(chunk, "let {bind_name} = {val_var}.extra[{idx}];").expect("write");
    }
    let body_code = to_js_code(&pair[1], ctx.ns, &scoped_defs, ctx.file_imports, ctx.tags, Some(return_label))?;
    writeln!(chunk, "{body_code}").expect("write");
    // Unit-valued branches may emit a statement without an explicit return.
    // Leave the match here instead of falling through to its fallback.
    writeln!(chunk, "return;").expect("write");
    writeln!(chunk, "}}").expect("write");
  }
  writeln!(chunk, "}}").expect("write");

  match &table[wildcard_idx] {
    Calcit::Nil => {
      write!(chunk, "throw new Error(\"match: no matching branch for tag \" + {tag_var});").expect("write");
    }
    Calcit::List(pair) if pair.len() == 2 => {
      let body_code = to_js_code(&pair[1], ctx.ns, ctx.local_defs, ctx.file_imports, ctx.tags, Some(return_label))?;
      write!(chunk, "{body_code}").expect("write");
    }
    other => return Err(format!("indexed match wildcard slot expected a branch pair, got: {other}")),
  }

  let wrapped = make_fn_wrapper(&chunk, has_await);
  match ctx.return_label {
    Some(label) => Ok(format!("{label}{wrapped}")),
    None => Ok(wrapped),
  }
}

fn is_guaranteed_js_bool_expr(condition: &Calcit, current_ns: &str) -> bool {
  if matches!(condition, Calcit::Bool(_)) {
    return true;
  }
  let Calcit::List(items) = condition else {
    return false;
  };
  if closed_types::is_closed_guaranteed_js_bool_call(items, current_ns) {
    return true;
  }
  matches!(
    items.first(),
    Some(Calcit::Proc(
      CalcitProc::Not
        | CalcitProc::NativeEquals
        | CalcitProc::NativeLessThan
        | CalcitProc::NativeGreaterThan
        | CalcitProc::Identical
        | CalcitProc::NilQuestion
        | CalcitProc::BoolQuestion
        | CalcitProc::NumberQuestion
        | CalcitProc::StringQuestion
        | CalcitProc::TagQuestion
        | CalcitProc::SymbolQuestion
        | CalcitProc::ListQuestion
        | CalcitProc::MapQuestion
        | CalcitProc::SetQuestion
        | CalcitProc::EnumQuestion
        | CalcitProc::StructQuestion
        | CalcitProc::FnQuestion
        | CalcitProc::IsInteger
        | CalcitProc::IsSpreadingMark
        | CalcitProc::NativeNumberFits
        | CalcitProc::NativeListEmpty
        | CalcitProc::NativeMapEmpty
        | CalcitProc::NativeSetEmpty
        | CalcitProc::NativeStrEmpty
        | CalcitProc::NativeListContains
        | CalcitProc::NativeMapContains
        | CalcitProc::NativeStructContains
        | CalcitProc::NativeListIncludes
        | CalcitProc::NativeMapIncludes
        | CalcitProc::NativeSetIncludes
        | CalcitProc::NativeStrIncludes
        | CalcitProc::NativeStructMatches
    ))
  )
}

/// Enforce strict Calcit Bool conditions with one evaluation in JS codegen (#2881).
fn gen_condition_code(
  condition: &Calcit,
  ns: &str,
  local_defs: &HashSet<Arc<str>>,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
) -> Result<String, String> {
  let code = to_js_code(condition, ns, local_defs, file_imports, tags, None)?;
  if is_guaranteed_js_bool_expr(condition, ns) {
    Ok(code)
  } else {
    Ok(format!("{}assert_bool({code})", get_proc_prefix(ns)))
  }
}

fn gen_if_code(
  body: &CalcitList,
  local_defs: &HashSet<Arc<str>>,
  _xs: &Calcit,
  ns: &str,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
  base_return_label: Option<&str>,
) -> Result<String, String> {
  if body.len() < 2 || body.len() > 3 {
    Err(format!("if expected 2~3 nodes, got: {}", Calcit::from(body.to_owned())))
  } else {
    let mut chunk: String = String::from("");
    let mut cond_node = body[0].to_owned();
    let mut true_node = body[1].to_owned();
    let mut some_false_node = body.get(2);
    let mut need_else = false;
    let has_await = detect_await(body);

    let return_label = base_return_label.unwrap_or("return ");

    if base_return_label.is_none() && !has_await {
      let mut expr = String::from("");
      let mut depth = 0;
      loop {
        let cond_code = gen_condition_code(&cond_node, ns, local_defs, file_imports, tags)?;
        let true_code = to_js_code_inline(&true_node, ns, local_defs, file_imports, tags, None)?;
        write!(expr, "({cond_code} ? {true_code} : ").expect("write");
        depth += 1;

        if let Some(false_node) = some_false_node {
          if let Calcit::List(ys) = false_node
            && let Some(Calcit::Syntax(syn, _ns)) = ys.first()
            && syn == &CalcitSyntax::If
          {
            if ys.len() < 3 || ys.len() > 4 {
              return Err(format!("if expected 2~3 nodes, got: {}", Calcit::List(ys.to_owned())));
            }
            ys[1].clone_into(&mut cond_node);
            ys[2].clone_into(&mut true_node);
            some_false_node = ys.get(3);
            continue;
          }

          let false_code = to_js_code_inline(false_node, ns, local_defs, file_imports, tags, None)?;
          expr.push_str(&false_code);
        } else {
          expr.push_str("void 0");
        }

        for _ in 0..depth {
          expr.push(')');
        }
        break;
      }

      return Ok(expr);
    }

    loop {
      let cond_code = gen_condition_code(&cond_node, ns, local_defs, file_imports, tags)?;
      let true_code = to_js_code(&true_node, ns, local_defs, file_imports, tags, Some(return_label))?;
      let else_mark = if need_else { " else " } else { "" };

      write!(chunk, "\n{else_mark}if ({cond_code}) {{ {true_code} }}").expect("write");

      if let Some(false_node) = some_false_node {
        if let Calcit::List(ys) = false_node
          && let Some(Calcit::Syntax(syn, _ns)) = ys.first()
          && syn == &CalcitSyntax::If
        {
          if ys.len() < 3 || ys.len() > 4 {
            return Err(format!("if expected 2~3 nodes, got: {}", Calcit::List(ys.to_owned())));
          }
          ys[1].clone_into(&mut cond_node);
          ys[2].clone_into(&mut true_node);
          some_false_node = ys.get(3);
          need_else = true;
          continue;
        }

        let false_code = to_js_code(false_node, ns, local_defs, file_imports, tags, Some(return_label))?;
        write!(chunk, " else {{ {false_code} }}").expect("write");
      } else {
        write!(chunk, " else {{ {return_label} void 0; }}").expect("write");
      }
      break;
    }

    if base_return_label.is_some() {
      Ok(chunk)
    } else {
      Ok(make_fn_wrapper(&chunk, has_await))
    }
  }
}

fn wrap_call_with_prelude(prelude: String, call_code: String, return_label: Option<&str>, has_await: bool) -> String {
  if prelude.is_empty() {
    match return_label {
      Some(label) => format!("{label}{call_code}"),
      None => call_code,
    }
  } else {
    match return_label {
      Some(label) => format!("{prelude}{label}{call_code}"),
      None => make_fn_wrapper(&format!("{prelude}return {call_code};"), has_await),
    }
  }
}

fn list_to_js_code(
  xs: &FingerVec<Calcit>,
  ns: &str,
  local_defs: HashSet<Arc<str>>,
  return_label: &str,
  file_imports: &RefCell<ImportsDict>,
  tags: &RefCell<HashSet<EdnTag>>,
) -> Result<String, String> {
  // TODO default returnLabel="return "
  let mut result = String::from("");
  for (idx, x) in xs.into_iter().enumerate() {
    // result = result & "// " & $x & "\n"
    if idx == xs.len() - 1 {
      let line = to_js_code(x, ns, &local_defs, file_imports, tags, Some(return_label))?;
      result.push_str(&line);
      result.push('\n');
    } else {
      let line = to_js_code(x, ns, &local_defs, file_imports, tags, Some(""))?;
      result.push_str("{\n");
      if contains_raw_code(x) {
        result.push_str(&line);
      } else {
        result.push_str(&indent_block(&line, "  "));
      }
      result.push_str(";\n}\n");
    }
  }
  Ok(result)
}

fn uses_recur(xs: &Calcit) -> bool {
  match xs {
    Calcit::Symbol { sym: s, .. } => &**s == "recur",
    Calcit::Proc(s) => *s == CalcitProc::Recur,
    Calcit::List(ys) => match &ys.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _)) => false,
      Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "defn" | "defwasm-export" | "defwasm-import") => false,
      _ => {
        for y in &**ys {
          if uses_recur(y) {
            return true;
          }
        }
        false
      }
    },
    _ => false,
  }
}

struct JsFnParams<'a> {
  args: &'a CalcitFnArgs,
  arg_types: &'a [Arc<calcit::CalcitTypeAnnotation>],
  async_invocation: bool,
}

fn gen_js_func(
  name: &str,
  params: JsFnParams<'_>,
  raw_body: &[Calcit],
  passed_defs: &PassedDefs,
  exported: bool,
  tags: &RefCell<HashSet<EdnTag>>,
  at_ns: &str,
) -> Result<String, String> {
  let args = params.args;
  let arg_types = params.arg_types;
  let var_prefix = if passed_defs.ns == "calcit.core" { "" } else { "$clt." };
  let mut local_defs = passed_defs.local_defs.to_owned();
  let mut spreading_code = String::from(""); // js list and calcit-js list are different, need to convert
  let mut args_code = String::from("");
  let mut spreading = false;
  let mut args_count = 0;
  let mut recur_arg_names: Vec<String> = vec![];
  let mut fixed_arg_names: Vec<String> = vec![];
  let has_rest_param =
    matches!(args, CalcitFnArgs::MarkedArgs(labels) if labels.iter().any(|label| matches!(label, CalcitArgLabel::RestMark)));
  let trailing_option_count = if has_rest_param {
    0
  } else {
    calcit::trailing_option_arg_count(arg_types, args.param_len())
  };

  match args {
    CalcitFnArgs::MarkedArgs(args) => {
      for sym in args {
        if spreading {
          if let CalcitArgLabel::Idx(idx) = sym {
            if !args_code.is_empty() {
              args_code.push_str(", ");
            }
            let sym = CalcitLocal::read_name(*idx);
            let rest_used = raw_body.iter().any(|line| contains_symbol(line, &sym));
            let arg_name = escape_var(&sym);
            local_defs.insert(sym.into());
            args_code.push_str("...");
            args_code.push_str(&arg_name);
            // js list and calcit-js are different in spreading
            // only convert when rest arg is actually referenced in function body
            if rest_used {
              write!(spreading_code, "\n{arg_name} = {var_prefix}arrayToList({arg_name});").expect("write");
            }
            break; // no more args after spreading argument
          } else {
            return Err(format!("unexpected argument after spreading: {sym}"));
          }
        } else {
          match sym {
            CalcitArgLabel::RestMark => {
              spreading = true;
            }
            CalcitArgLabel::Idx(idx) => {
              if !args_code.is_empty() {
                args_code.push_str(", ");
              }
              let sym = CalcitLocal::read_name(*idx);
              let arg_name = escape_var(&sym);
              args_code.push_str(&arg_name);
              fixed_arg_names.push(arg_name.clone());
              recur_arg_names.push(arg_name);
              local_defs.insert(sym.into());
              args_count += 1;
            }
          }
        }
      }
    }
    CalcitFnArgs::Args(args) => {
      for idx in args {
        if !args_code.is_empty() {
          args_code.push_str(", ");
        }
        let sym = CalcitLocal::read_name(*idx);
        let arg_name = escape_var(&sym);
        args_code.push_str(&arg_name);
        fixed_arg_names.push(arg_name.clone());
        recur_arg_names.push(arg_name);
        local_defs.insert(sym.into());
        args_count += 1;
      }
    }
  }

  let check_args = if skip_arity_check() {
    "".into()
  } else if spreading {
    snippets::tmpl_args_fewer_than(name, args_count, at_ns)
  } else if trailing_option_count > 0 {
    let required = args.param_len() - trailing_option_count;
    snippets::tmpl_args_between(name, required, args.param_len(), at_ns)
  } else {
    snippets::tmpl_args_exact(name, args_count, at_ns)
  };

  let option_fill_code = if trailing_option_count == 0 {
    String::new()
  } else {
    let option_start = args.param_len() - trailing_option_count;
    // An omitted trailing Option parameter starts as the lowered `Option :none`.
    let none_expr = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeNamedEnumNew),
      Calcit::Import(CalcitImport {
        ns: calcit::CORE_NS.into(),
        def: "Option".into(),
        info: Arc::new(ImportInfo::Core { at_ns: Arc::from(at_ns) }),
        def_id: None,
      }),
      Calcit::tag("none"),
    ]);
    let none_call = to_js_code_inline(&none_expr, passed_defs.ns, &local_defs, passed_defs.file_imports, tags, None)?;
    fixed_arg_names
      .iter()
      .enumerate()
      .skip(option_start)
      .map(|(idx, arg_name)| format!("if (arguments.length >= {option_start} && arguments.length <= {idx}) {arg_name} = {none_call};"))
      .collect::<Vec<_>>()
      .join("\n")
  };
  let entry_check_code = [check_args.trim(), option_fill_code.trim()]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("\n");

  let recur_assign_code_template = if !spreading {
    let mut code = String::new();
    for (idx, arg_name) in recur_arg_names.iter().enumerate() {
      if idx > 0 {
        code.push('\n');
      }
      write!(code, "{arg_name} = {{ret_var}}.args[{idx}];").expect("write");
    }
    code
  } else {
    format!("[ {args_code} ] = {{ret_var}}.args;")
  };

  let mut body: FingerVec<Calcit> = FingerVec::new();
  let mut async_prefix = if params.async_invocation {
    String::from("async ")
  } else {
    String::new()
  };

  for line in raw_body {
    if let Calcit::List(xs) = line {
      let is_hint = match xs.first() {
        Some(Calcit::Syntax(sym, _ns)) => sym == &CalcitSyntax::HintFn,
        Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "hint-fn",
        _ => false,
      };
      if is_hint {
        // Strip only enclosing-function metadata. Zero-argument legacy Unit
        // markers and targeted local hints remain executable Unit expressions.
        if xs.len() == 2 {
          if hinted_async(xs) {
            async_prefix = String::from("async ")
          } else if !xs.iter().skip(1).any(is_schema_map_form) {
            eprintln!(
              "[Warn] hint-fn args not in recognized schema map form in {}/{name}; correct usage: `hint-fn $ {{}} (:async true)`",
              passed_defs.ns
            );
          }
          continue;
        }
      }
    }
    body = body.push_right(line.to_owned());
  }

  // `recur` builds a CalcitRecur value that only the tail-recursion loop below consumes.
  // Anywhere else it would leak as data or be dropped, so reject it with the tail-position
  // rule shared with preprocessing.
  if let Some(form) = calcit_core::runner::preprocess::non_tail_recur_forms(raw_body).first() {
    return Err(format!(
      "recur must be called directly in tail position of the function body in {}/{name}, got: {}",
      passed_defs.ns,
      form.lisp_str()
    ));
  }

  if !body.is_empty() && uses_recur(&body[body.len() - 1]) {
    let return_var = js_gensym("return_mark");
    let body = list_to_js_code(
      &body,
      passed_defs.ns,
      local_defs,
      &format!("%%{return_var}%% ="),
      passed_defs.file_imports,
      tags,
    )?;
    let fn_def = snippets::tmpl_tail_recursion(
      /* name = */ escape_var(name),
      /* args_code = */ args_code,
      /* check_args = */ entry_check_code,
      /* spreading_code = */ spreading_code,
      /* recur_assign_code_template = */ recur_assign_code_template,
      /* body = */
      body, // dirty trick
      snippets::RecurPrefixes {
        var_prefix: var_prefix.to_owned(),
        async_prefix,
        return_mark: format!("%%{return_var}%%"),
      },
    );

    let export_mark = if exported {
      format!("export let {} = ", escape_var(name))
    } else {
      String::from("")
    };
    Ok(format!("{export_mark}{fn_def}\n"))
  } else {
    let body_code = list_to_js_code(&body, passed_defs.ns, local_defs, "return ", passed_defs.file_imports, tags)?;
    // `check_args` and `spreading_code` both contribute to the prologue; keep
    // each on its own line without leaving a leading blank line.
    let mut header_parts: Vec<&str> = vec![];
    if !entry_check_code.trim().is_empty() {
      header_parts.push(entry_check_code.trim());
    }
    if !spreading_code.trim().is_empty() {
      header_parts.push(spreading_code.trim());
    }
    let header = header_parts.join("\n");
    let full_body = if header.is_empty() {
      body_code
    } else {
      format!("{header}\n{body_code}")
    };
    let body_code = if raw_body.iter().any(contains_raw_code) {
      // Raw-code segments are emitted verbatim; indenting them could change
      // multiline template literals, so keep the body unindented.
      full_body
    } else {
      // Cheap, line-based indentation only (no AST-aware pretty-printing) so
      // generated code stays readable without adding real compile cost.
      indent_block(&full_body, "  ")
    };
    let fn_definition = format!("{}function {}({}) {{\n{}\n}}", async_prefix, escape_var(name), args_code, body_code);
    let export_mark = if exported { "export " } else { "" };
    Ok(format!("{export_mark}{fn_definition}\n"))
  }
}

/// this is a very rough implementation for now
fn hinted_async(xs: &CalcitList) -> bool {
  CalcitTypeAnnotation::hint_form_marks_async(&Calcit::List(Arc::new(xs.clone())))
}

/// Returns true when a value is in the schema map form recognised by hint-fn:
/// either an already-evaluated `Calcit::Map` or a list-literal starting with
/// `{}` / `NativeMap`.  Used to distinguish valid schema annotations (which
/// should never warn) from malformed async hints.
fn is_schema_map_form(form: &Calcit) -> bool {
  match form {
    Calcit::Map(_) => true,
    Calcit::List(list) => {
      matches!(list.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "{}")
        || matches!(list.first(), Some(Calcit::Proc(CalcitProc::NativeMap)))
    }
    _ => false,
  }
}

fn extract_fn_param_types(args: &CalcitList) -> Vec<Arc<calcit::CalcitTypeAnnotation>> {
  args
    .iter()
    .filter_map(|arg| match arg {
      Calcit::Local(local) => Some(local.type_info.clone()),
      _ => None,
    })
    .collect()
}

struct PreprocessedFnParts {
  args: CalcitFnArgs,
  arg_types: Vec<Arc<calcit::CalcitTypeAnnotation>>,
  body: Vec<Calcit>,
}

fn extract_preprocessed_fn_parts(code: &Calcit) -> Result<PreprocessedFnParts, String> {
  let Calcit::List(items) = code else {
    return Err(format!("expected preprocessed defn list, got: {code}"));
  };

  match (items.first(), items.get(1), items.get(2)) {
    (
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _)),
      Some(Calcit::Symbol { .. }),
      Some(Calcit::List(args)),
    ) => {
      let raw_args = get_raw_args_fn(args)?;
      Ok(PreprocessedFnParts {
        args: raw_args,
        arg_types: extract_fn_param_types(args),
        body: items.drop_left().drop_left().drop_left().to_vec(),
      })
    }
    _ => Err(format!("expected preprocessed defn form, got: {code}")),
  }
}

fn write_cached_js_artifact(ns: &str, path: &Path, content: &str, defs: HashSet<Arc<str>>) -> Result<bool, String> {
  let wrote_new = write_file_if_changed(path, content)?;
  internal_states::write_as_ns_cache(ns, defs);
  Ok(wrote_new)
}

/// Validate both entry roots before writing modules.
fn validate_js_entries(program: &program::CompiledProgram, entries: &[&str]) -> Result<(), String> {
  for entry in entries {
    let (ns, def) = entry.split_once('/').ok_or_else(|| format!("invalid JavaScript entry: {entry}"))?;
    if program.get(ns).and_then(|file| file.get(def)).is_none() {
      return Err(format!("missing compiled JavaScript entry: {entry}"));
    }
  }
  Ok(())
}

pub fn emit_js(init_fn: &str, reload_fn: &str, emit_path: &str) -> Result<(), String> {
  let (entry_ns, _) = init_fn
    .split_once('/')
    .ok_or_else(|| format!("invalid JavaScript entry: {init_fn}"))?;
  let code_emit_path = Path::new(emit_path);
  fs::create_dir_all(code_emit_path)
    .map_err(|e| format!("failed to prepare JavaScript output directory {}: {e}", code_emit_path.display()))?;

  let mut unchanged_ns: HashSet<Arc<str>> = HashSet::new();
  let mut written_paths: Vec<PathBuf> = Vec::new();

  let program = program::clone_reachable_compiled_program_snapshot()?;
  validate_js_entries(&program, &[init_fn, reload_fn])?;
  for (ns, file) in program.iter() {
    // println!("\nstart handling: {}\n", ns);
    // side-effects, reset tracking state

    let mut imports = ImportsDict::new();
    imports.module_defs.extend(file.keys().map(|def| (escape_var(def), def.clone())));
    // Reserve every lexical/module binding before choosing an import name, so
    // later functions cannot accidentally shadow an earlier generated binding.
    for (def, compiled) in &file.defs {
      imports.reserved_bindings.insert(escape_var(def));
      imports.reserve_source_bindings(&compiled.preprocessed_code);
      imports.reserve_source_bindings(&compiled.codegen_form);
    }
    let file_imports: RefCell<ImportsDict> = RefCell::new(imports);
    let collected_tags: RefCell<HashSet<EdnTag>> = RefCell::new(HashSet::new());

    let defs_in_current: HashSet<Arc<str>> = file.defs.keys().cloned().collect();

    if !internal_states::is_first_compilation() {
      let app_pkg_name = entry_ns.split('.').collect::<Vec<&str>>()[0];
      let pkg_name = ns.split('.').collect::<Vec<&str>>()[0]; // TODO simpler
      let has_js_ffi_source = file.keys().any(|def| {
        program::lookup_def_ffi(ns, def)
          .as_ref()
          .is_some_and(|ffi| calcit_core::js_ffi_source::parse_js_source(ffi).ok().flatten().is_some())
      });
      if app_pkg_name != pkg_name && !has_js_ffi_source {
        match internal_states::lookup_prev_ns_cache(ns) {
          Some(v) if v == defs_in_current => {
            // same as last time, skip
            continue;
          }
          _ => (),
        }
      }
    }
    // reset index each file
    reset_js_gensym_index();

    let core_lib = to_js_import_name("calcit.core", true);

    let mut defs_code = String::from(""); // code generated by functions
    let mut vals_code = String::from(""); // code generated by thunks
    let mut direct_code = String::from(""); // dirty code to run directly
    let mut tags_code = String::new();

    let mut import_code = if &**ns == "calcit.core" {
      snippets::tmpl_import_procs(wrap_js_str("@calcit/procs"))
    } else {
      format!("\nimport * as $clt from {core_lib};")
    };
    let mut ffi_line_mappings: Vec<source_map::FfiLineMapping> = vec![];

    let mut def_names: HashSet<Arc<str>> = HashSet::new(); // multiple parts of scoped defs need to be tracked

    // tracking top level scope definitions
    for def in file.keys() {
      def_names.insert(def.to_owned());
    }

    let deps_in_order = sort_compiled_defs_by_deps(file);
    // println!("deps order: {:?}", deps_in_order);

    for def in deps_in_order {
      let compiled_def = file.get(&def).expect("compiled def for codegen");
      if &**ns == calcit::CORE_NS {
        if should_skip_core_def_codegen(&def, compiled_def) {
          continue;
        }
        // some defs from core can be replaced by calcit.procs
        if is_js_unavailable_procs(&def) {
          continue;
        }
        if is_preferred_js_proc(&def) {
          writeln!(defs_code, "\nvar {} = $procs.{};", escape_var(&def), escape_var(&def)).expect("write");
          continue;
        }
      }

      match &compiled_def.kind {
        program::CompiledDefKind::Proc => {
          // A definition alias is not necessarily a runtime export with the
          // same name. Emit its actual value through the shared proc mapping.
          writeln!(
            defs_code,
            "\nexport var {} = {};",
            escape_var(&def),
            to_js_code(&compiled_def.codegen_form, ns, &def_names, &file_imports, &collected_tags, None)?
          )
          .expect("write");
        }
        program::CompiledDefKind::Fn => {
          if let Some(ffi) = program::lookup_def_ffi(ns, &def)
            && let Some(source) =
              validate_js_source_in(&ffi, &compiled_def.schema, ns).map_err(|error| format!("{ns}/{def}: {error}"))?
          {
            if let Some(expected) = calcit_core::snapshot::parse_ffi_target(&ffi).map_err(|error| format!("{ns}/{def}: {error}"))?
              && let Some(active) = program::active_entry_target()
              && expected != active
            {
              // Calls are rejected during preprocessing; unrelated host definitions
              // must not inject imports into the selected entry's JS output.
              continue;
            }
            let expression = read_js_ffi_expression(ns, &def, &source.source)?;
            let mut aliases = Vec::new();
            let mut bindings = Vec::new();
            for (index, (alias, specifier)) in source.modules.iter().enumerate() {
              let binding = format!("$ffi_{}_{}", escape_var(&def), index);
              writeln!(
                import_code,
                "\n// JS FFI module: {} alias {alias}\nimport * as {binding} from {};",
                expression.source_name,
                wrap_js_str(specifier)
              )
              .expect("write");
              aliases.push(alias.as_str());
              bindings.push(binding);
            }
            let generated_line = source_map::js_line_slices(&defs_code).len() - 1 + 3;
            ffi_line_mappings.push(source_map::FfiLineMapping {
              generated_line,
              original_line: expression.original_start_line,
              original_first_column: expression.original_start_column,
              code: expression.code.clone(),
              source_name: expression.source_name.clone(),
              source_content: expression.original.clone(),
            });
            writeln!(
              defs_code,
              "\n// JS FFI: {ns}/{def} ({})\nexport var {} = (({}) => (\n{}\n))({});",
              expression.source_name,
              escape_var(&def),
              aliases.join(", "),
              expression.code,
              bindings.join(", ")
            )
            .expect("write");
            continue;
          }
          let fn_parts = extract_preprocessed_fn_parts(&compiled_def.preprocessed_code)?;
          gen_stack::push_call_stack(ns, &def, StackKind::Codegen, compiled_def.preprocessed_code.to_owned(), &[]);
          let passed_defs = PassedDefs {
            ns,
            local_defs: &def_names,
            file_imports: &file_imports,
          };
          // Blank line between generated functions is a cheap, no-cost readability win.
          if !defs_code.is_empty() {
            defs_code.push('\n');
          }
          defs_code.push_str(&gen_js_func(
            &def,
            JsFnParams {
              args: &fn_parts.args,
              arg_types: &fn_parts.arg_types,
              async_invocation: matches!(
                program::lookup_def_schema(ns, &def).as_ref(),
                CalcitTypeAnnotation::Fn(signature) if signature.is_async_invocation()
              ),
            },
            &fn_parts.body,
            &passed_defs,
            true,
            &collected_tags,
            ns,
          )?);
          gen_stack::pop_call_stack();
        }
        program::CompiledDefKind::LazyValue => {
          // TODO need topological sorting for accuracy
          // values are called directly, put them after fns
          gen_stack::push_call_stack(ns, &def, StackKind::Codegen, compiled_def.codegen_form.to_owned(), &[]);
          writeln!(
            vals_code,
            "\nexport var {} = {}bind_struct_definition({}, {}{});",
            escape_var(&def),
            get_proc_prefix(ns),
            to_js_code(&compiled_def.codegen_form, ns, &def_names, &file_imports, &collected_tags, None)?,
            wrap_js_str(&format!("{ns}/{def}")),
            struct_field_validators_to_js(ns, &def, &file_imports)?
          )
          .expect("write");
          gen_stack::pop_call_stack()
        }
        // macro are not traced in codegen since already expanded
        program::CompiledDefKind::Macro => {}
        program::CompiledDefKind::Syntax => {
          // should he handled inside compiler
        }
        program::CompiledDefKind::Value if matches!(&compiled_def.codegen_form, Calcit::Bool(_) | Calcit::Number(_)) => {
          eprintln!(
            "[Warn] expected thunk, got macro. skipped `{ns}/{def} {}`",
            compiled_def.codegen_form
          )
        }
        program::CompiledDefKind::Value => {
          eprintln!("[Warn] expected thunk for js, skipped `{ns}/{def} {}`", compiled_def.codegen_form)
        }
      }
    }
    if &**ns == calcit::CORE_NS {
      // add at end of file to register builtin classes
      direct_code.push_str(&snippets::tmpl_classes_registering())
    }

    let mut collected_imports = file_imports.borrow_mut();
    if !collected_imports.is_empty() {
      let mut xs = collected_imports.imports.iter().cloned().collect::<Vec<_>>();
      xs.sort();
      let mut emitted_namespace_imports = HashSet::new();
      for item in &xs {
        // println!("import item: {:?}", item);
        match &*item.info {
          ImportInfo::NsAs { .. } | ImportInfo::NsReferDef { .. } => {
            // Source aliases and nominal schema references can request the same JS binding.
            if !emitted_namespace_imports.insert(&item.ns) {
              continue;
            }
            let import_target = if is_cirru_string(&item.ns) {
              wrap_js_str(&item.ns[1..])
            } else {
              to_js_import_name(&item.ns, true)
            };
            let binding = collected_imports.namespace_binding(&item.ns);
            write!(import_code, "\nimport * as {binding} from {import_target};").expect("write");
          }
          ImportInfo::JsDefault { alias, at_ns, .. } => {
            if is_cirru_string(&item.ns) {
              let import_target = wrap_js_str(&item.ns[1..]);
              write!(import_code, "\nimport {} from {import_target};", escape_var(alias)).expect("write");
            } else {
              unreachable!("only js import leads to default ns, but got: {}", at_ns)
            }
          }
          ImportInfo::Core { at_ns } => {
            if at_ns == &item.ns {
              continue;
            }
            write!(import_code, "\nimport {{ {} }} from {core_lib};", escape_var(&item.def)).expect("write");
          }
          ImportInfo::SameFile { .. } => {
            // nothing to do
          }
        }
      }
    }

    if !collected_imports.self_refs.is_empty() {
      // Getters capture module bindings outside function scopes and preserve
      // initialization order without introducing an ESM self-import.
      let mut refs = collected_imports.self_refs.iter().cloned().collect::<Vec<_>>();
      refs.sort();
      let binding = collected_imports.namespace_binding(ns);
      write!(import_code, "\nconst {binding} = {{").expect("write");
      for def in refs {
        let name = escape_var(&def);
        write!(import_code, "get {name}() {{ return {name}; }},").expect("write");
      }
      import_code.push_str("};\n");
    }

    let tag_prefix = if &**ns == "calcit.core" { "" } else { "$clt." };
    let mut tag_arr = String::from("[");
    let mut ordered_tags: Vec<EdnTag> = vec![];
    for k in collected_tags.borrow().iter() {
      ordered_tags.push(k.to_owned());
    }
    // need to maintain a stable order to reduce redundant reloads
    ordered_tags.sort();

    for s in ordered_tags {
      let name = escape_cirru_str(s.ref_str());
      write!(tag_arr, "{name},").expect("write");
    }
    tag_arr.push(']');
    tags_code.push_str(&snippets::tmpl_tags_init(&tag_arr, tag_prefix));

    let js_file_path = code_emit_path.join(to_mjs_filename(ns));
    let prefix_lines = source_map::js_line_slices(&import_code).len() - 1 + source_map::js_line_slices(&tags_code).len() - 1 + 1;
    let mut output = format!("{import_code}{tags_code}\n{defs_code}\n\n{vals_code}\n{direct_code}");
    if !ffi_line_mappings.is_empty() {
      output.push_str(&source_map::source_map_comment(
        &to_mjs_filename(ns),
        prefix_lines,
        &ffi_line_mappings,
      ));
    }
    let wrote_new = write_cached_js_artifact(ns, &js_file_path, &output, defs_in_current)?;
    if wrote_new {
      written_paths.push(js_file_path);
    } else {
      unchanged_ns.insert(ns.to_owned());
    }
  }

  for path in written_paths {
    println!("emitted: {}", path.display());
  }
  if !unchanged_ns.is_empty() {
    println!("\n... and {} files not changed.", unchanged_ns.len());
  }

  let _ = internal_states::finish_compilation();

  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::calcit::CalcitSymbolInfo;
  use std::collections::HashMap;

  #[test]
  fn module_file_expression_reads_current_source_and_rejects_module_syntax() {
    let source = tempfile::tempdir().expect("source root");
    fs::create_dir_all(source.path().join("js")).expect("JS resource directory");
    fs::write(source.path().join("js/api.js"), "(x) => x + 1;\n").expect("entry expression");
    JS_NAMESPACE_SOURCES.write().expect("namespace roots").insert(
      "ffi_asset_test.api".to_owned(),
      calcit_core::JsNamespaceSource {
        module: "ffi_asset_test".to_owned(),
        version: "0.1.0".to_owned(),
        root: source.path().to_path_buf(),
      },
    );
    let declaration = JsFfiSource::File {
      path: "js/api.js".to_owned(),
    };
    assert_eq!(
      read_js_ffi_expression("ffi_asset_test.api", "plus-one", &declaration).unwrap().code,
      "(x) => x + 1"
    );
    fs::write(source.path().join("js/api.js"), "(x) => x + 2;\n").expect("updated expression");
    assert_eq!(
      read_js_ffi_expression("ffi_asset_test.api", "plus-one", &declaration).unwrap().code,
      "(x) => x + 2"
    );
    fs::write(source.path().join("js/api.js"), "import { add } from './helper.mjs';\nadd").expect("invalid module");
    assert!(read_js_ffi_expression("ffi_asset_test.api", "plus-one", &declaration).is_err());
    fs::write(source.path().join("js/api.js"), "() => import('./helper.mjs')").expect("invalid dynamic import");
    assert!(read_js_ffi_expression("ffi_asset_test.api", "plus-one", &declaration).is_err());
    fs::write(source.path().join("js/api.js"), "() => import /* comment */ ('./helper.mjs')").expect("invalid spaced import");
    assert!(read_js_ffi_expression("ffi_asset_test.api", "plus-one", &declaration).is_err());
    #[cfg(unix)]
    {
      let outside = tempfile::NamedTempFile::new().expect("outside resource");
      std::os::unix::fs::symlink(outside.path(), source.path().join("js/escape.mjs")).expect("escaping symlink");
      let escaping = JsFfiSource::File {
        path: "js/escape.mjs".to_owned(),
      };
      assert!(read_js_ffi_expression("ffi_asset_test.api", "escape", &escaping).is_err());
    }
    JS_NAMESPACE_SOURCES.write().expect("namespace roots").remove("ffi_asset_test.api");
  }

  #[test]
  fn module_file_expression_resolves_equal_paths_with_their_owners() {
    let first = tempfile::tempdir().expect("first module root");
    let second = tempfile::tempdir().expect("second module root");
    for (root, expression) in [(first.path(), "(x) => x + 1"), (second.path(), "(x) => x + 2")] {
      fs::create_dir_all(root.join("js")).expect("JS resource directory");
      fs::write(root.join("js/api.js"), expression).expect("module-owned expression");
    }
    {
      let mut sources = JS_NAMESPACE_SOURCES.write().expect("namespace roots");
      sources.insert(
        "ffi_owner_a.api".to_owned(),
        calcit_core::JsNamespaceSource {
          module: "ffi_owner_a".to_owned(),
          version: "0.1.0".to_owned(),
          root: first.path().to_path_buf(),
        },
      );
      sources.insert(
        "ffi_owner_b.api".to_owned(),
        calcit_core::JsNamespaceSource {
          module: "ffi_owner_b".to_owned(),
          version: "0.2.0".to_owned(),
          root: second.path().to_path_buf(),
        },
      );
    }
    let declaration = JsFfiSource::File {
      path: "js/api.js".to_owned(),
    };
    let first_expression = read_js_ffi_expression("ffi_owner_a.api", "run", &declaration).expect("first expression");
    let second_expression = read_js_ffi_expression("ffi_owner_b.api", "run", &declaration).expect("second expression");
    assert_eq!(first_expression.code, "(x) => x + 1");
    assert_eq!(second_expression.code, "(x) => x + 2");
    assert!(
      first_expression
        .source_name
        .starts_with("calcit://ffi_owner_a@0.1.0/ffi_owner_a.api/run/file/js/api.js?hash=")
    );
    assert!(
      second_expression
        .source_name
        .starts_with("calcit://ffi_owner_b@0.2.0/ffi_owner_b.api/run/file/js/api.js?hash=")
    );
    let mut sources = JS_NAMESPACE_SOURCES.write().expect("namespace roots");
    sources.remove("ffi_owner_a.api");
    sources.remove("ffi_owner_b.api");
  }

  #[test]
  fn inline_expression_keeps_original_line_and_module_identity() {
    let root = tempfile::tempdir().expect("source root");
    JS_NAMESPACE_SOURCES.write().expect("namespace roots").insert(
      "inline_line_test.api".to_owned(),
      calcit_core::JsNamespaceSource {
        module: "inline_line_test".to_owned(),
        version: "0.22.0".to_owned(),
        root: root.path().to_path_buf(),
      },
    );
    let expression = read_js_ffi_expression(
      "inline_line_test.api",
      "run",
      &JsFfiSource::Inline("\r\n  (x) => {\r\n    throw Error(\"测试\");\r\n  }\r\n".to_owned()),
    )
    .expect("inline expression");
    assert_eq!(expression.original_start_line, 1);
    assert_eq!(expression.original_start_column, 2);
    assert_eq!(expression.code, "(x) => {\r\n    throw Error(\"测试\");\r\n  }");
    assert!(
      expression
        .source_name
        .starts_with("calcit://inline_line_test@0.22.0/inline_line_test.api/run/inline?hash=")
    );
    JS_NAMESPACE_SOURCES
      .write()
      .expect("namespace roots")
      .remove("inline_line_test.api");
    assert_eq!(
      ffi_source_uri_part("js dir/名字?#.js", true),
      "js%20dir/%E5%90%8D%E5%AD%97%3F%23.js"
    );
  }

  #[test]
  fn namespace_cache_waits_for_a_successful_artifact_write() {
    let root = tempfile::tempdir().expect("temporary output root");
    let path = root.path().join("missing-parent/retry.mjs");
    let ns = "calcit.test.failed-artifact-cache";
    let defs = HashSet::from([Arc::<str>::from("main!")]);
    assert!(internal_states::lookup_prev_ns_cache(ns).is_none());

    assert!(write_cached_js_artifact(ns, &path, "export default null;", defs.clone()).is_err());
    assert!(internal_states::lookup_prev_ns_cache(ns).is_none());

    fs::create_dir_all(path.parent().expect("artifact parent")).expect("create parent for retry");
    assert!(write_cached_js_artifact(ns, &path, "export default null;", defs.clone()).expect("retry writes artifact"));
    assert_eq!(internal_states::lookup_prev_ns_cache(ns), Some(defs));
  }

  fn imported_native_map() -> Calcit {
    Calcit::Import(CalcitImport {
      ns: Arc::from(calcit::CORE_NS),
      def: Arc::from("{}"),
      info: Arc::new(ImportInfo::Core {
        at_ns: Arc::from("tests.emit-js"),
      }),
      def_id: None,
    })
  }

  fn external_trait_with_names() -> Arc<calcit::CalcitTrait> {
    let ns = "tests.emit-js-external";
    let def = "HostElement";
    program::PROGRAM_CODE_DATA.write().expect("open program code").insert(
      Arc::from(ns),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs: HashMap::from([(
          Arc::from(def),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::Nil,
            schema: calcit::DYNAMIC_TYPE.clone(),
            doc: Arc::from(""),
            examples: vec![],
            ffi: Some(cirru_edn::Edn::map_from_iter([
              (cirru_edn::Edn::tag("backend"), cirru_edn::Edn::tag("js")),
              (cirru_edn::Edn::tag("kind"), cirru_edn::Edn::tag("external-object")),
              (
                cirru_edn::Edn::tag("names"),
                cirru_edn::Edn::map_from_iter([
                  (cirru_edn::Edn::tag("inner-text"), cirru_edn::Edn::str("textContent")),
                  (cirru_edn::Edn::tag("focus"), cirru_edn::Edn::str("focusNow")),
                ]),
              ),
            ])),
          },
        )]),
      },
    );
    Arc::new(calcit::CalcitTrait {
      runtime_id: None,
      definition_ref: Some(Arc::from(format!("{ns}/{def}"))),
      name: EdnTag::new(def),
      methods: Arc::new(vec![]),
      defaults: Arc::new(vec![]),
      method_types: Arc::new(vec![]),
      member_kinds: Arc::new(vec![]),
      requires: Arc::new(vec![]),
    })
  }

  fn runtime_placeholder_quote() -> Calcit {
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(calcit::CORE_NS)),
      symbol("&runtime-implementation"),
    ])))
  }

  fn compiled_def_for_codegen_test(kind: program::CompiledDefKind, source_code: Option<Calcit>) -> program::CompiledDef {
    program::CompiledDef {
      proven_guard: None,
      def_id: program::DefId(0),
      version_id: 0,
      kind,
      preprocessed_code: Calcit::Nil,
      codegen_form: Calcit::Nil,
      deps: vec![],
      type_summary: None,
      source_code,
      schema: calcit::DYNAMIC_TYPE.clone(),
      doc: Arc::from(""),
      examples: vec![],
    }
  }

  fn symbol(name: &str) -> Calcit {
    Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.emit-js"),
        at_def: Arc::from("hinted-async"),
      }),
      location: None,
    }
  }

  #[test]
  fn match_binders_skip_same_name_and_reject_escaped_collisions() {
    let same = [symbol("x"), symbol("x")];
    assert_eq!(binder_rebound_later(&same, 0), Ok(true));
    assert_eq!(binder_rebound_later(&same, 1), Ok(false));
    let distinct = [symbol("a-b"), symbol("a_b")];
    let err = binder_rebound_later(&distinct, 0).expect_err("escaped collision should be rejected");
    assert!(err.contains("`a-b`") && err.contains("`a_b`"), "{err}");
  }

  #[test]
  fn indexed_enum_match_codegen_uses_numeric_switch_dispatch() {
    let branch = |tag: &str, value: f64| Calcit::from(vec![Calcit::from(vec![Calcit::Tag(EdnTag::from(tag))]), Calcit::Number(value)]);
    let wildcard = Calcit::from(vec![symbol("_"), Calcit::Number(-1.0)]);
    let table = CalcitList::Vector(vec![branch("idle", 0.0), branch("running", 1.0), branch("done", 2.0), wildcard]);
    let local_defs = HashSet::from([Arc::from("state")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let code = gen_indexed_match_code(&symbol("state"), &table, &local_defs, "tests.emit-js", &file_imports, &tags, None)
      .expect("indexed match codegen");

    assert!(code.contains("switch ("), "{code}");
    assert!(code.contains("case _t_.idle.idx:"), "{code}");
    assert!(code.contains("case _t_.running.idx:"), "{code}");
    assert!(code.contains("case _t_.done.idx:"), "{code}");
    assert!(!code.contains(" else if "), "{code}");
  }

  #[test]
  fn indexed_enum_match_unit_branch_does_not_reach_fallback() {
    let effect = Calcit::from(vec![symbol("println"), Calcit::Number(42.0)]);
    let branch = Calcit::from(vec![Calcit::from(vec![Calcit::Tag(EdnTag::from("ok"))]), effect]);
    let table = CalcitList::Vector(vec![branch, Calcit::Nil]);
    let local_defs = HashSet::from([Arc::from("state")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let code = gen_indexed_match_code(&symbol("state"), &table, &local_defs, "tests.emit-js", &file_imports, &tags, None)
      .expect("indexed match codegen");

    let effect = code.find("console.log(").expect("Unit effect must emit in the matched branch");
    let exit = code[effect..].find("return;").expect("matched Unit branch must leave the match");
    let fallback = code[effect..].find("throw new Error").expect("unmatched fallback must remain");
    assert!(exit < fallback, "matched Unit branch must leave before fallback: {code}");
  }

  #[test]
  fn indexed_enum_match_tag_access_branch_returns_value() {
    let access = Calcit::from(vec![Calcit::Method(Arc::from("name"), MethodKind::TagAccess), symbol("state")]);
    let branch = Calcit::from(vec![Calcit::from(vec![Calcit::Tag(EdnTag::from("ok"))]), access]);
    let table = CalcitList::Vector(vec![branch, Calcit::Nil]);
    let local_defs = HashSet::from([Arc::from("state")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let code = gen_indexed_match_code(&symbol("state"), &table, &local_defs, "tests.emit-js", &file_imports, &tags, None)
      .expect("indexed match codegen");

    assert!(
      code.contains("return state.get(_t_.name)"),
      "matched tag access must return its value: {code}"
    );
  }

  #[test]
  fn enum_match_codegen_does_not_bind_repeated_wildcards() {
    let pattern = Calcit::from(vec![Calcit::Tag(EdnTag::from("states")), symbol("_"), symbol("_")]);
    let branch = Calcit::from(vec![pattern, Calcit::Number(0.0)]);
    let fallback = Calcit::from(vec![symbol("_"), Calcit::Number(-1.0)]);
    let body = CalcitList::Vector(vec![symbol("state"), branch, fallback]);
    let local_defs = HashSet::from([Arc::from("state")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let code = gen_match_code(&body, &local_defs, &Calcit::Nil, "tests.emit-js", &file_imports, &tags, None)
      .expect("match codegen should support repeated wildcards");

    assert!(!code.contains("let _ ="), "wildcards must not create JS bindings: {code}");
    assert!(code.contains("_t_.states"), "{code}");
  }

  #[test]
  fn indexed_enum_match_codegen_does_not_bind_repeated_wildcards() {
    let pattern = Calcit::from(vec![Calcit::Tag(EdnTag::from("states")), symbol("_"), symbol("_")]);
    let branch = Calcit::from(vec![pattern, Calcit::Number(0.0)]);
    let wildcard = Calcit::from(vec![symbol("_"), Calcit::Number(-1.0)]);
    let table = CalcitList::Vector(vec![branch, wildcard]);
    let local_defs = HashSet::from([Arc::from("state")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let code = gen_indexed_match_code(&symbol("state"), &table, &local_defs, "tests.emit-js", &file_imports, &tags, None)
      .expect("indexed match codegen should support repeated wildcards");

    assert!(!code.contains("let _ ="), "wildcards must not create JS bindings: {code}");
    assert!(code.contains("case _t_.states.idx:"), "{code}");
  }

  #[test]
  fn indexed_enum_match_codegen_wraps_non_return_contexts() {
    let branch = Calcit::from(vec![Calcit::from(vec![Calcit::Tag(EdnTag::from("idle"))]), Calcit::Number(0.0)]);
    let table = CalcitList::Vector(vec![branch, Calcit::Nil]);
    let local_defs = HashSet::from([Arc::from("state")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let code = gen_indexed_match_code(
      &symbol("state"),
      &table,
      &local_defs,
      "tests.emit-js",
      &file_imports,
      &tags,
      Some("result = "),
    )
    .expect("indexed match codegen");

    assert!(code.starts_with("result = (function _fn_()"), "{code}");
    assert!(code.contains("return 0"), "{code}");
  }

  #[test]
  fn indexed_enum_match_codegen_detects_await_in_matched_value() {
    let branch = Calcit::from(vec![Calcit::from(vec![Calcit::Tag(EdnTag::from("idle"))]), Calcit::Number(0.0)]);
    let table = CalcitList::Vector(vec![branch, Calcit::Nil]);
    let value = Calcit::from(vec![symbol("js-await"), symbol("state-promise")]);
    let local_defs = HashSet::from([Arc::from("state-promise")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let code = gen_indexed_match_code(&value, &table, &local_defs, "tests.emit-js", &file_imports, &tags, None)
      .expect("async indexed match codegen");

    assert!(code.starts_with("await (async function _async_fn_()"), "{code}");
    assert!(code.contains("await state_promise"), "{code}");
  }

  #[test]
  fn hinted_async_accepts_schema_map_literal() {
    let schema = Calcit::List(Arc::new(CalcitList::from(&[
      symbol("{}"),
      Calcit::List(Arc::new(CalcitList::from(&[
        Calcit::Tag(EdnTag::from("async")),
        Calcit::Bool(true),
      ]))),
    ])));
    let hint = CalcitList::from(&[Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests")), schema]);
    assert!(hinted_async(&hint));
  }

  #[test]
  fn hinted_async_ignores_false_schema_marker() {
    let schema = Calcit::List(Arc::new(CalcitList::from(&[
      symbol("{}"),
      Calcit::List(Arc::new(CalcitList::from(&[
        Calcit::Tag(EdnTag::from("async")),
        Calcit::Bool(false),
      ]))),
    ])));
    let hint = CalcitList::from(&[Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests")), schema]);
    assert!(!hinted_async(&hint));
  }

  #[test]
  fn declared_async_invocation_emits_async_function() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let passed_defs = PassedDefs {
      ns: "tests.emit-js",
      local_defs: &local_defs,
      file_imports: &file_imports,
    };
    let args = CalcitFnArgs::Args(vec![]);
    let code = gen_js_func(
      "load-text",
      JsFnParams {
        args: &args,
        arg_types: &[],
        async_invocation: true,
      },
      &[Calcit::Str(Arc::from("ready"))],
      &passed_defs,
      true,
      &tags,
      "tests.emit-js",
    )
    .expect("declared async function should compile");

    assert!(code.starts_with("export async function load_text()"), "{code}");
  }

  #[test]
  fn js_host_global_reference_qualifies_only_on_module_binding_collision() {
    let _state = program::lock_program_test_state();
    let ns = "tests.emit-js-global-shadow";
    program::PROGRAM_CODE_DATA.write().expect("open program code").insert(
      Arc::from(ns),
      program::ProgramFileData {
        import_map: HashMap::from([(
          Arc::from("Element"),
          Arc::new(program::ImportRule::NsReferDef(Arc::from("tests.schema"), Arc::from("Element"))),
        )]),
        defs: HashMap::from([(
          Arc::from("Math"),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::Nil,
            schema: calcit::DYNAMIC_TYPE.clone(),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        )]),
      },
    );

    // A same-name module binding (import or def) must not shadow the host global.
    assert_eq!(qualify_js_host_global(ns, "Element"), "globalThis.Element");
    assert_eq!(qualify_js_host_global(ns, "Element.prototype"), "globalThis.Element.prototype");
    assert_eq!(qualify_js_host_global(ns, "Element?.prototype"), "globalThis.Element?.prototype");
    assert_eq!(
      qualify_js_host_global(ns, r#"Element["prototype"]"#),
      r#"globalThis.Element["prototype"]"#
    );
    assert_eq!(qualify_js_host_global(ns, "Math.PI"), "globalThis.Math.PI");
    // Explicit `globalThis`, non-colliding globals, and JS operators stay untouched.
    assert_eq!(qualify_js_host_global(ns, "globalThis.Element"), "globalThis.Element");
    assert_eq!(qualify_js_host_global(ns, "Array.from"), "Array.from");
    assert_eq!(qualify_js_host_global(ns, "typeof"), "typeof");
  }

  #[test]
  fn js_host_global_reference_qualifies_on_lexical_binding_collision() {
    let ns = "tests.emit-js-global-local-shadow";
    let empty = HashSet::new();
    let locals: HashSet<Arc<str>> = HashSet::from([Arc::from("location")]);

    // A parameter or enclosing `let` named like the global shadows it.
    assert_eq!(qualify_js_host_global_in_scope(ns, "location", &locals), "globalThis.location");
    assert_eq!(
      qualify_js_host_global_in_scope(ns, "location.host", &locals),
      "globalThis.location.host"
    );
    assert_eq!(qualify_js_host_global_in_scope(ns, "document", &locals), "document");
    assert_eq!(qualify_js_host_global_in_scope(ns, "location", &empty), "location");

    // The initializer of a `let` sits in the binding's own temporal dead zone.
    PENDING_LET_BINDINGS.with(|pending| pending.borrow_mut().push("location".to_owned()));
    assert_eq!(qualify_js_host_global_in_scope(ns, "location", &empty), "globalThis.location");
    PENDING_LET_BINDINGS.with(|pending| pending.borrow_mut().pop());
    assert_eq!(qualify_js_host_global_in_scope(ns, "location", &empty), "location");
  }

  #[test]
  fn external_member_defaults_follow_calcit_naming_conventions() {
    assert_eq!(default_external_js_member_name("text-content"), "textContent");
    assert_eq!(default_external_js_member_name("matches?"), "matches");
    assert_eq!(default_external_js_member_name("set-item!"), "setItem");
    assert_eq!(default_external_js_member_name("!"), "!");
  }

  #[test]
  fn typed_external_field_codegen_uses_ffi_name_overrides() {
    let _state = program::lock_program_test_state();
    let type_hint = Arc::new(calcit::CalcitTypeAnnotation::Trait(external_trait_with_names()));
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let get_form = Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Method(Arc::from("inner-text"), MethodKind::ExternalGet(type_hint.clone())),
      symbol("element"),
    ])));
    let set_form = Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Method(Arc::from("inner-text"), MethodKind::ExternalSet(type_hint)),
      symbol("element"),
      Calcit::Str(Arc::from("ready")),
    ])));
    let invoke_type_hint = Arc::new(calcit::CalcitTypeAnnotation::Trait(external_trait_with_names()));
    let invoke_form = Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Method(Arc::from("focus"), MethodKind::ExternalInvoke(invoke_type_hint)),
      symbol("element"),
    ])));
    let access_type_hint = Arc::new(calcit::CalcitTypeAnnotation::Trait(external_trait_with_names()));
    let access_form = Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Method(Arc::from("inner-text"), MethodKind::ExternalAccess(access_type_hint)),
      symbol("element"),
    ])));

    assert_eq!(
      to_js_code(&get_form, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("external get should compile"),
      "element[\"textContent\"]"
    );
    assert_eq!(
      to_js_code(&set_form, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("external set should compile"),
      "(element[\"textContent\"] = \"ready\")"
    );
    assert_eq!(
      to_js_code(&invoke_form, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("external invoke should compile"),
      "element[\"focusNow\"]()"
    );
    // `ExternalAccess` must honor the tail return label, otherwise a field read
    // in tail position emits a bare expression and falls through to the
    // enclosing match/branch fallback instead of returning the value.
    assert_eq!(
      to_js_code(&access_form, "tests.emit-js", &local_defs, &file_imports, &tags, Some("return "))
        .expect("external access should compile"),
      "return element[\"textContent\"]"
    );
  }

  #[test]
  fn raw_code_body_is_kept_verbatim() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let passed_defs = PassedDefs {
      ns: "tests.emit-js",
      local_defs: &local_defs,
      file_imports: &file_imports,
    };
    let args = CalcitFnArgs::Args(vec![]);
    let raw_body = vec![Calcit::RawCode(calcit::RawCodeType::Js, Arc::from("let t = `line1\nline2`;"))];

    let code = gen_js_func(
      "demo",
      JsFnParams {
        args: &args,
        arg_types: &[],
        async_invocation: false,
      },
      &raw_body,
      &passed_defs,
      true,
      &tags,
      "tests.emit-js",
    )
    .expect("raw-code body should compile");
    // Multiline raw-code must stay byte-for-byte: the second line is not indented.
    assert!(code.contains("let t = `line1\nline2`;"), "raw-code changed:\n{code}");
    assert!(code.contains("\nline2`;"), "raw-code newline content indented:\n{code}");
  }

  #[test]
  fn nil_function_tail_is_returned_instead_of_treated_as_metadata() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let passed_defs = PassedDefs {
      ns: "tests.emit-js",
      local_defs: &local_defs,
      file_imports: &file_imports,
    };
    let args = CalcitFnArgs::Args(vec![]);
    let code = gen_js_func(
      "nil-tail",
      JsFnParams {
        args: &args,
        arg_types: &[],
        async_invocation: false,
      },
      &[Calcit::Nil],
      &passed_defs,
      false,
      &tags,
      "tests.emit-js",
    )
    .expect("nil function tail should compile");

    assert!(code.contains("return null"), "nil tail was discarded:\n{code}");
  }

  #[test]
  fn spreading_prologue_has_no_leading_blank_line() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let passed_defs = PassedDefs {
      ns: "tests.emit-js",
      local_defs: &local_defs,
      file_imports: &file_imports,
    };
    let sym: Arc<str> = Arc::from("xs");
    let idx = CalcitLocal::track_sym(&sym);
    let args = CalcitFnArgs::MarkedArgs(vec![CalcitArgLabel::RestMark, CalcitArgLabel::Idx(idx)]);
    let raw_body = vec![Calcit::Symbol {
      sym,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.emit-js"),
        at_def: Arc::from("demo"),
      }),
      location: None,
    }];

    let prev = calcit_core::codegen::skip_arity_check();
    calcit_core::codegen::set_code_gen_skip_arity_check(true);
    let code = gen_js_func(
      "demo",
      JsFnParams {
        args: &args,
        arg_types: &[],
        async_invocation: false,
      },
      &raw_body,
      &passed_defs,
      true,
      &tags,
      "tests.emit-js",
    )
    .expect("spreading body should compile");
    calcit_core::codegen::set_code_gen_skip_arity_check(prev);

    assert!(!code.contains("{\n\n"), "no leading blank line expected:\n{code}");
    assert!(
      code.contains("{\n  xs = $clt.arrayToList(xs);"),
      "spreading should be the first indented line:\n{code}"
    );
  }

  #[test]
  fn trailing_option_params_are_filled_with_none() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let passed_defs = PassedDefs {
      ns: "tests.emit-js",
      local_defs: &local_defs,
      file_imports: &file_imports,
    };
    let first = CalcitLocal::track_sym(&Arc::from("required"));
    let second = CalcitLocal::track_sym(&Arc::from("optional"));
    let args = CalcitFnArgs::Args(vec![first, second]);
    let option_number = Arc::new(calcit::CalcitTypeAnnotation::TypeRef(
      Arc::from("Option"),
      Arc::new(vec![Arc::new(calcit::CalcitTypeAnnotation::Number)]),
    ));
    let arg_types = vec![Arc::new(calcit::CalcitTypeAnnotation::Number), option_number];
    let raw_body = vec![Calcit::Local(CalcitLocal {
      idx: second,
      sym: Arc::from("optional"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.emit-js"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info: arg_types[1].clone(),
    })];

    let code = gen_js_func(
      "demo",
      JsFnParams {
        args: &args,
        arg_types: &arg_types,
        async_invocation: false,
      },
      &raw_body,
      &passed_defs,
      true,
      &tags,
      "tests.emit-js",
    )
    .expect("Option defaults should compile");
    assert!(
      code.contains("optional = $clt._PCT__$o__$o_($clt.Option, _t_.none);"),
      "omitted Option should be initialized with Option :none:\n{code}"
    );
  }

  #[test]
  fn core_codegen_skips_runtime_placeholder_defs() {
    let compiled = compiled_def_for_codegen_test(program::CompiledDefKind::LazyValue, Some(runtime_placeholder_quote()));
    assert!(should_skip_core_def_codegen("range", &compiled));
  }

  #[test]
  fn core_codegen_skips_syntax_names_even_without_runtime_placeholder_source() {
    let compiled = compiled_def_for_codegen_test(program::CompiledDefKind::LazyValue, None);
    assert!(should_skip_core_def_codegen("eval", &compiled));
  }

  #[test]
  fn raw_syntax_nodes_fail_js_codegen_with_llm_hint() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let failure = to_js_code(
      &Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.emit-js")),
      "tests.emit-js",
      &local_defs,
      &file_imports,
      &tags,
      None,
    )
    .expect_err("raw syntax should be rejected in JS codegen");

    assert!(failure.contains("raw syntax node `if`"), "unexpected error: {failure}");
    assert!(failure.contains("LLM hint"), "unexpected error: {failure}");
  }

  #[test]
  fn compiler_only_values_fail_js_codegen_without_panicking() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let struct_def = calcit::CalcitStructDef::from_fields(EdnTag::from("Op"), vec![]);

    let failure = to_js_code(
      &Calcit::StructDef(Arc::new(struct_def)),
      "tests.emit-js",
      &local_defs,
      &file_imports,
      &tags,
      None,
    )
    .expect_err("compiler-only data definitions should be rejected in JS codegen");

    assert!(failure.contains("compiler-only value"), "unexpected error: {failure}");
    assert!(failure.contains("runtime references"), "unexpected error: {failure}");
  }

  #[test]
  fn reset_syntax_call_codegen_uses_runtime_proc() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let form = Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Reset, Arc::from("tests.emit-js")),
      symbol("state"),
      Calcit::Number(1.0),
    ])));

    let code = to_js_code(&form, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("reset! should compile");

    assert_eq!(code, "$clt.reset_$x_(state, 1)");
  }

  #[test]
  fn eval_syntax_call_codegen_uses_runtime_proc() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let form = Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Eval, Arc::from("tests.emit-js")),
      symbol("code"),
    ])));

    let code = to_js_code(&form, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("eval should compile");

    assert_eq!(code, "$clt.eval(code)");
  }

  #[test]
  fn bare_empty_map_uses_the_runtime_constructor() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let code = to_js_code(
      &Calcit::Proc(CalcitProc::NativeMap),
      "tests.emit-js",
      &local_defs,
      &file_imports,
      &tags,
      None,
    )
    .expect("bare empty map should compile");

    assert_eq!(code, "$clt._$n__$M_()");

    let imported_code = to_js_code(&imported_native_map(), "tests.emit-js", &local_defs, &file_imports, &tags, None)
      .expect("import-lowered empty map should compile");

    assert_eq!(imported_code, "$clt._$n__$M_()");
  }

  #[test]
  fn internal_aliases_use_existing_runtime_exports() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    for (native, runtime_name) in [
      (CalcitProc::NativeListAppend, "append"),
      (CalcitProc::NativeListPrepend, "prepend"),
      (CalcitProc::NativeListButlast, "butlast"),
      (CalcitProc::NativeListFoldlShortcut, "_$n_list_$o_foldl_shortcut"),
      (CalcitProc::ReadFile, "read_file"),
      (CalcitProc::ReadDir, "read_dir"),
    ] {
      let proc_code = to_js_code(&Calcit::Proc(native), "tests.emit-js", &local_defs, &file_imports, &tags, None)
        .expect("internal alias should compile as a function value");
      assert_eq!(proc_code, format!("$clt.{runtime_name}"));

      let core_code = to_js_code(&Calcit::Proc(native), calcit::CORE_NS, &local_defs, &file_imports, &tags, None)
        .expect("internal proc must link directly in core too");
      assert_eq!(core_code, format!("$procs.{runtime_name}"));

      let form = Calcit::from(vec![Calcit::Proc(native), symbol("xs"), symbol("value")]);
      let call_code =
        to_js_code(&form, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("native list alias call should compile");
      assert_eq!(call_code, format!("$clt.{runtime_name}(xs, value)"));
    }
  }

  #[test]
  fn explicit_unit_codegen_is_distinct_from_nil() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let unit = to_js_code(&Calcit::Unit, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("unit should compile");
    let nil = to_js_code(&Calcit::Nil, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("nil should compile");

    assert_eq!(unit, "void 0");
    assert_eq!(nil, "null");
  }

  #[test]
  fn same_namespace_referred_defs_do_not_generate_self_imports() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let request = Calcit::Import(CalcitImport {
      ns: Arc::from("tests.emit-js"),
      def: Arc::from("Request"),
      info: Arc::new(ImportInfo::NsReferDef {
        at_ns: Arc::from("tests.consumer"),
        at_def: Arc::from("request"),
      }),
      def_id: None,
    });

    let code = to_js_code(&request, "tests.emit-js", &local_defs, &file_imports, &tags, None)
      .expect("same-namespace definition should compile as a local reference");

    assert_eq!(code, "Request");
    assert!(
      file_imports.borrow().is_empty(),
      "same-namespace reference must not create an ESM self-import"
    );
  }

  #[test]
  fn referred_external_functions_keep_unbound_call_semantics() {
    let file_imports = RefCell::new(ImportsDict::new());
    let import = Calcit::Import(CalcitImport {
      ns: Arc::from("|external-module"),
      def: Arc::from("probe"),
      info: Arc::new(ImportInfo::NsReferDef {
        at_ns: Arc::from("tests.consumer"),
        at_def: Arc::from("main"),
      }),
      def_id: None,
    });
    let code = to_js_code(
      &import,
      "tests.consumer",
      &HashSet::new(),
      &file_imports,
      &RefCell::new(HashSet::new()),
      None,
    )
    .expect("external function reference");
    assert_eq!(code, "(0, $external_module.probe)");
  }

  #[test]
  fn external_module_members_keep_js_export_names() {
    let emit = |ns: &str, def: &str, info: ImportInfo| {
      let import = Calcit::Import(CalcitImport {
        ns: Arc::from(ns),
        def: Arc::from(def),
        info: Arc::new(info),
        def_id: None,
      });
      to_js_code(
        &import,
        "tests.consumer",
        &HashSet::new(),
        &RefCell::new(ImportsDict::new()),
        &RefCell::new(HashSet::new()),
        None,
      )
      .expect("import reference")
    };
    let ns_as = || ImportInfo::NsAs {
      at_ns: Arc::from("tests.consumer"),
      at_def: Arc::from("main"),
      alias: Arc::from("M"),
    };
    let refer = || ImportInfo::NsReferDef {
      at_ns: Arc::from("tests.consumer"),
      at_def: Arc::from("main"),
    };

    // `M/default` reads the module's real default export, not an encoded `_DEFAULT_` member.
    assert_eq!(emit("|fontfaceobserver-es", "default", ns_as()), "$fontfaceobserver_es.default");
    assert_eq!(emit("|external-module", "new", ns_as()), "$external_module.new");
    assert_eq!(emit("|external-module", "default", refer()), "(0, $external_module.default)");
    // Names that are not JS identifiers keep the Calcit encoding.
    assert_eq!(emit("|external-module", "make-thing", ns_as()), "$external_module.make_thing");
    // Calcit modules export encoded names, so their members stay encoded.
    assert_eq!(emit("app.lib", "default", ns_as()), "$app_DOT_lib._DEFAULT_");
  }

  #[test]
  fn map_literal_with_entries_keeps_the_runtime_constructor_as_callee() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let form = Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Proc(CalcitProc::NativeMap),
      Calcit::Tag(EdnTag::from("value")),
      Calcit::Number(1.0),
    ])));

    let code = to_js_code(&form, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("map literal should compile");

    assert_eq!(code, "$clt._$n__$M_(_t_.value, 1)");

    let imported_form = Calcit::List(Arc::new(CalcitList::from(&[
      imported_native_map(),
      Calcit::Tag(EdnTag::from("value")),
      Calcit::Number(1.0),
    ])));
    let imported_code =
      to_js_code(&imported_form, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("import-lowered map should compile");

    assert_eq!(imported_code, "$clt._$n__$M_(_t_.value, 1)");
  }

  #[test]
  fn typed_struct_codegen_keeps_precomputed_indices() {
    let local_defs: HashSet<Arc<str>> = HashSet::new();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let nth = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeStructNth),
      symbol("person"),
      Calcit::Number(0.0),
      Calcit::Tag(EdnTag::from("name")),
    ]);
    let assoc = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeStructAssocAt),
      symbol("person"),
      Calcit::Number(0.0),
      Calcit::Tag(EdnTag::from("name")),
      Calcit::Str(Arc::from("Ada")),
    ]);
    let with = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeStructWithAt),
      symbol("person"),
      Calcit::Number(0.0),
      Calcit::Tag(EdnTag::from("name")),
      Calcit::Str(Arc::from("Ada")),
      Calcit::Number(1.0),
      Calcit::Tag(EdnTag::from("score")),
      Calcit::Number(9.0),
    ]);

    assert_eq!(
      to_js_code(&nth, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("indexed read should compile"),
      "person.nthAt(0, _t_.name)"
    );
    assert_eq!(
      to_js_code(&assoc, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("indexed assoc should compile"),
      "person.assocAt(0, _t_.name, \"Ada\")"
    );
    assert_eq!(
      to_js_code(&with, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("indexed batch update should compile"),
      "person.withAt(0, _t_.name, \"Ada\", 1, _t_.score, 9)"
    );
  }

  #[test]
  fn emits_non_finite_numbers_as_js_literals() {
    assert_eq!(number_to_js(f64::INFINITY), "Infinity");
    assert_eq!(number_to_js(f64::NEG_INFINITY), "(-Infinity)");
    assert_eq!(number_to_js(f64::NAN), "NaN");
    assert_eq!(number_to_js(-0.0), "-0");
    assert_eq!(number_to_js(1.5), "1.5");
  }

  #[test]
  fn number_binary_calls_emit_direct_js_operators_except_remainder() {
    let local_defs: HashSet<Arc<str>> = HashSet::from([Arc::from("a"), Arc::from("b")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    for (proc, kind, expected) in [
      (CalcitProc::NativeAdd, CalcitNumberBinaryOp::Add, "(a + b)"),
      (CalcitProc::NativeMinus, CalcitNumberBinaryOp::Subtract, "(a - b)"),
      (CalcitProc::NativeMultiply, CalcitNumberBinaryOp::Multiply, "(a * b)"),
      (CalcitProc::NativeDivide, CalcitNumberBinaryOp::Divide, "(a / b)"),
      (CalcitProc::NativeLessThan, CalcitNumberBinaryOp::LessThan, "(a < b)"),
      (CalcitProc::NativeGreaterThan, CalcitNumberBinaryOp::GreaterThan, "(a > b)"),
      (
        CalcitProc::NativeNumberRem,
        CalcitNumberBinaryOp::Remainder,
        "$clt._$n_number_$o_rem(a, b)",
      ),
    ] {
      let expr = Calcit::List(Arc::new(CalcitList::executable(
        vec![Calcit::Proc(proc), symbol("a"), symbol("b")],
        CalcitCallKind::NumberBinary(kind),
      )));
      let code = to_js_code(&expr, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("number binary");
      assert_eq!(code, expected);
    }
  }

  #[test]
  fn identical_and_guaranteed_bool_not_emit_direct_js_operators() {
    let local_defs: HashSet<Arc<str>> = HashSet::from([Arc::from("a"), Arc::from("b")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let identical = Calcit::from(vec![Calcit::Proc(CalcitProc::Identical), symbol("a"), symbol("b")]);
    assert_eq!(
      to_js_code(&identical, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("identical"),
      "(a === b)"
    );

    let bool_expr = Calcit::from(vec![
      Calcit::Proc(CalcitProc::Not),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NumberQuestion), symbol("a")]),
    ]);
    assert_eq!(
      to_js_code(&bool_expr, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("not bool"),
      "(!$clt.number_$q_(a))"
    );

    // Unchecked parameter keeps runtime `not` check rather than emitting `(!a)`.
    let unchecked_not = Calcit::from(vec![Calcit::Proc(CalcitProc::Not), symbol("a")]);
    assert_eq!(
      to_js_code(&unchecked_not, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("unchecked not"),
      "$clt.not(a)"
    );
  }

  #[test]
  fn static_trait_call_and_concrete_method_invoke_emit_direct_defimpl_targets() {
    let mut trait_def = calcit::CalcitTrait::new(EdnTag::from("Show"), vec![EdnTag::from("show")], vec![calcit::DYNAMIC_TYPE.clone()]);
    trait_def.definition_ref = Some(Arc::from("tests.emit-js/Show"));
    let trait_show = Arc::new(trait_def);
    let target_import = Calcit::Import(CalcitImport {
      ns: Arc::from("tests.emit-js"),
      def: Arc::from("render-point"),
      info: Arc::new(ImportInfo::SameFile {
        at_def: Arc::from("render-point"),
      }),
      def_id: None,
    });
    let show_impl = Arc::new(calcit::CalcitImpl {
      name: EdnTag::from("PointShow"),
      origin: Some(trait_show.clone()),
      fields: Arc::new(vec![EdnTag::from("show")]),
      values: Arc::new(vec![target_import]),
    });
    let mut point_def = calcit::CalcitStructDef::from_fields(EdnTag::from("Point"), vec![EdnTag::from("x")]);
    point_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]);
    point_def.impls = vec![show_impl];
    point_def.definition_ref = Some(Arc::from("tests.emit-js/Point"));
    let point_struct = Arc::new(point_def);
    let receiver_sym: Arc<str> = Arc::from("pt");
    let receiver = Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&receiver_sym),
      sym: receiver_sym,
      info: Arc::new(calcit::CalcitSymbolInfo {
        at_ns: Arc::from("tests.emit-js"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info: Arc::new(CalcitTypeAnnotation::Struct(point_struct.clone(), Arc::new(vec![]))),
    });
    let local_defs: HashSet<Arc<str>> = HashSet::from([Arc::from("pt"), Arc::from("render-point")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let trait_call = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeTraitCall),
      Calcit::Trait(trait_show),
      Calcit::Tag(EdnTag::from("show")),
      receiver.clone(),
    ]);
    let trait_code = to_js_code(&trait_call, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("static trait call");
    assert_eq!(trait_code, "render_point(pt)");

    let method_call = Calcit::from(vec![
      Calcit::Method(
        Arc::from("show"),
        MethodKind::Invoke(Arc::new(CalcitTypeAnnotation::Struct(point_struct, Arc::new(vec![])))),
      ),
      receiver,
    ]);
    let method_code = to_js_code(&method_call, "tests.emit-js", &local_defs, &file_imports, &tags, None).expect("static method invoke");
    assert_eq!(method_code, "render_point(pt)");
  }

  #[test]
  fn indexed_enum_match_uses_direct_tag_and_extra_slots() {
    let pattern = Calcit::from(vec![Calcit::Tag(EdnTag::from("some")), symbol("val")]);
    let branch = Calcit::from(vec![pattern, symbol("val")]);
    let table = CalcitList::Vector(vec![branch, Calcit::Nil]);
    let local_defs = HashSet::from([Arc::from("opt")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());

    let code = gen_indexed_match_code(&symbol("opt"), &table, &local_defs, "tests.emit-js", &file_imports, &tags, None)
      .expect("indexed enum match codegen");

    assert!(code.contains("instanceof $clt.CalcitEnumValue"), "{code}");
    assert!(code.contains(".tag;"), "{code}");
    assert!(code.contains(".extra.length === 1"), "{code}");
    assert!(code.contains(".extra[0];"), "{code}");
    assert!(!code.contains("_$n_enum_$o_nth"), "{code}");
    assert!(!code.contains("_$n_enum_$o_count"), "{code}");
  }
}
