//! Cross-namespace semantic rename (`calcit edit rename`).
//!
//! Composes `query refs` semantic target & reference resolution with `edit apply`'s
//! in-memory staging, revision guard (`--expected-revision`), `--dry-run`, and
//! `--verify` / `--verify-tests` atomic rollback pipeline.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::sync::Arc;

use calcit_core::calcit::{Calcit, CalcitTypeAnnotation, DYNAMIC_TYPE, LocatedWarning};
use calcit_core::call_stack::CallStackList;
use calcit_core::data::cirru::code_to_calcit;
use calcit_core::snapshot::{self, CodeEntry, Snapshot, render_snapshot_content};
use calcit_core::{program, runner};
use cirru_edn::EdnTag;
use cirru_parser::Cirru;
use colored::Colorize;
use runner::preprocess::map_all_type_references;
use serde::Serialize;

use crate::cli_args::EditRenameCommand;

use super::super::common::format_path;
use super::super::fix::source_reference_paths;
use super::super::query::{
  ResolvedRefTarget, build_core_heads, enum_matches_target, infer_receiver_type, is_declaration_name_path, match_node_enum_def,
  prepare_program_for_type_query, resolve_definition_type_query, resolve_refs_target_parts, struct_matches_target,
  target_reference_symbols,
};
use super::super::snapshot_scope;
use super::super::stdout::cli_println as println;
use super::super::structured_output::{StructuredOutputFormat, format_json_value_as_edn};
use super::apply::print_human_verification;
use super::apply_verify::{
  ApplyVerificationReport, ApplyVerifyDiagnostic, ApplyVerifyOptions, prepare_snapshot_for_verify, verify_staged_snapshot,
};
use super::definition::{check_defimpl_destination, defimpl_edit_baseline, rename_definition_declaration};
use super::transaction::snapshot_content_revision;
use super::{check_ns_editable, load_snapshot};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RenameEditSite {
  pub(crate) location: String,
  pub(crate) kind: String,
  pub(crate) path: String,
  pub(crate) from: String,
  pub(crate) to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RenameReport {
  pub(crate) schema_version: u8,
  pub(crate) command: &'static str,
  pub(crate) dry_run: bool,
  pub(crate) changed: bool,
  pub(crate) target_kind: String,
  pub(crate) from: String,
  pub(crate) to: String,
  pub(crate) previous_revision: String,
  pub(crate) new_revision: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) scoped_revision: Option<String>,
  pub(crate) edits_count: usize,
  pub(crate) touched_definitions: Vec<String>,
  pub(crate) edits: Vec<RenameEditSite>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) verification: Option<ApplyVerificationReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RenameErrorPayload {
  pub(crate) schema_version: u8,
  pub(crate) command: &'static str,
  pub(crate) ok: bool,
  pub(crate) code: &'static str,
  pub(crate) rolled_back: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) dry_run: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) target: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) expected_revision: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) current_revision: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) verification: Option<ApplyVerificationReport>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(crate) diagnostics: Vec<ApplyVerifyDiagnostic>,
  pub(crate) message: String,
}

#[derive(Debug, Clone)]
pub(crate) struct RenameError {
  pub(crate) payload: Box<RenameErrorPayload>,
}

impl RenameError {
  fn with_code(code: &'static str, target: Option<String>, message: String) -> Self {
    Self {
      payload: Box::new(RenameErrorPayload {
        schema_version: 1,
        command: "edit.rename",
        ok: false,
        code,
        rolled_back: true,
        dry_run: None,
        target,
        expected_revision: None,
        current_revision: None,
        verification: None,
        diagnostics: Vec::new(),
        message,
      }),
    }
  }

  fn invalid_target(target: &str, message: String) -> Self {
    Self::with_code("E_RENAME_INVALID_TARGET", Some(target.to_owned()), message)
  }

  fn collision(target: &str, message: String) -> Self {
    Self::with_code("E_RENAME_COLLISION", Some(target.to_owned()), message)
  }

  fn revision_mismatch(expected: &str, current: &str, message: String) -> Self {
    Self {
      payload: Box::new(RenameErrorPayload {
        schema_version: 1,
        command: "edit.rename",
        ok: false,
        code: "E_REVISION_MISMATCH",
        rolled_back: true,
        dry_run: None,
        target: None,
        expected_revision: Some(expected.to_owned()),
        current_revision: Some(current.to_owned()),
        verification: None,
        diagnostics: Vec::new(),
        message,
      }),
    }
  }

  fn verify_failed(snapshot_file: &str, current_revision: String, dry_run: bool, verification: ApplyVerificationReport) -> Self {
    let message = if dry_run {
      format!(
        "Dry-run verification failed ({} error(s), {} warning(s)); no changes were written.",
        verification.error_count, verification.warning_count
      )
    } else {
      format!(
        "Verification failed ({} error(s), {} warning(s)); changes were rolled back and '{snapshot_file}' was not modified.",
        verification.error_count, verification.warning_count
      )
    };
    let diagnostics = verification.diagnostics.clone();
    Self {
      payload: Box::new(RenameErrorPayload {
        schema_version: 1,
        command: "edit.rename",
        ok: false,
        code: "E_RENAME_VERIFY_FAILED",
        rolled_back: true,
        dry_run: Some(dry_run),
        target: None,
        expected_revision: None,
        current_revision: Some(current_revision),
        verification: Some(verification),
        diagnostics,
        message,
      }),
    }
  }
}

fn resolve_new_name_arg(opts: &EditRenameCommand) -> Result<String, RenameError> {
  match (opts.to.as_deref(), opts.new_name.as_deref()) {
    (Some(to), Some(pos)) if to != pos => Err(RenameError::invalid_target(
      &opts.target,
      format!("Conflicting new names provided: positional '{pos}' vs `--to '{to}'`. Pass only `--to <new-name>`."),
    )),
    (Some(to), _) => Ok(to.trim().to_owned()),
    (None, Some(pos)) => Ok(pos.trim().to_owned()),
    (None, None) => Err(RenameError::invalid_target(
      &opts.target,
      "Missing new name. Pass `--to <new-name>` (e.g. `calcit edit rename app.main/old --to new`).".to_owned(),
    )),
  }
}

fn resolve_expected_revision<'a>(cli_expected: Option<&'a str>, cli_expect: Option<&'a str>) -> Result<Option<&'a str>, RenameError> {
  if let (Some(a), Some(b)) = (cli_expected, cli_expect)
    && a != b
  {
    return Err(RenameError::invalid_target(
      "",
      format!("Conflicting revision guards: --expected-revision '{a}' vs --expect-revision '{b}'"),
    ));
  }
  Ok(cli_expected.or(cli_expect))
}

fn validate_new_definition_name(target: &str, old_name: &str, raw_new_name: &str) -> Result<String, RenameError> {
  let name = raw_new_name.trim();
  if name.is_empty() {
    return Err(RenameError::invalid_target(
      target,
      "New definition name cannot be empty.".to_owned(),
    ));
  }
  if name.contains('/') || name.contains(char::is_whitespace) {
    return Err(RenameError::invalid_target(
      target,
      format!("Invalid new definition name '{name}': must not contain '/' or whitespace."),
    ));
  }
  if name == old_name {
    return Err(RenameError::invalid_target(
      target,
      format!("New definition name '{name}' is identical to the current name."),
    ));
  }
  Ok(name.to_owned())
}

fn validate_new_member_name(target: &str, kind_label: &str, old_name: &str, raw_new_name: &str) -> Result<String, RenameError> {
  let name = raw_new_name.trim().trim_start_matches(':');
  if name.is_empty() {
    return Err(RenameError::invalid_target(
      target,
      format!("New {kind_label} name cannot be empty."),
    ));
  }
  if name.contains('/') || name.contains(':') || name.contains(char::is_whitespace) {
    return Err(RenameError::invalid_target(
      target,
      format!("Invalid new {kind_label} name '{raw_new_name}': must not contain '/', ':', or whitespace."),
    ));
  }
  if name == old_name {
    return Err(RenameError::invalid_target(
      target,
      format!("New {kind_label} name ':{name}' is identical to the current name."),
    ));
  }
  Ok(name.to_owned())
}

fn replace_leaf_at_path(node: &mut Cirru, path: &[usize], new_leaf: &str) -> Result<String, String> {
  if path.is_empty() {
    let Cirru::Leaf(old) = node else {
      return Err("Expected leaf node at rename target path".to_owned());
    };
    let previous = old.to_string();
    *node = Cirru::Leaf(Arc::from(new_leaf));
    return Ok(previous);
  }
  let Cirru::List(items) = node else {
    return Err(format!("Path {} does not traverse a list node", format_path(path)));
  };
  let len = items.len();
  let child = items
    .get_mut(path[0])
    .ok_or_else(|| format!("Path index {} out of range (len {len})", path[0]))?;
  replace_leaf_at_path(child, &path[1..], new_leaf)
}

fn read_leaf_at_path(node: &Cirru, path: &[usize]) -> Option<String> {
  let mut cur = node;
  for &idx in path {
    let Cirru::List(items) = cur else { return None };
    cur = items.get(idx)?;
  }
  match cur {
    Cirru::Leaf(s) => Some(s.to_string()),
    Cirru::List(_) => None,
  }
}

fn cirru_contains_any_leaf(node: &Cirru, needles: &[&str]) -> bool {
  match node {
    Cirru::Leaf(s) => needles.contains(&s.as_ref()),
    Cirru::List(items) => items.iter().any(|child| cirru_contains_any_leaf(child, needles)),
  }
}

/// Check if `ns_name` has a local definition or another `:refer` binding for `new_name`
/// that would conflict with updating `:refer (... old_name ...)` to `new_name`.
fn refer_update_would_collide(file: &snapshot::FileInSnapShot, target_ns: &str, new_name: &str) -> bool {
  if file.defs.contains_key(new_name) {
    return true;
  }
  for rule in super::extract_require_rules(&file.ns.code) {
    let Cirru::List(items) = rule else { continue };
    if items.len() == 3
      && items[1].eq_leaf(":refer")
      && !items[0].eq_leaf(target_ns)
      && let Cirru::List(referred) = &items[2]
      && referred.iter().any(|item| item.eq_leaf(new_name))
    {
      return true;
    }
  }
  false
}

/// Update `:require` `:refer` rules in `ns_code` referencing `target_ns`'s `old_name`.
/// Returns `(changed, refer_kept_as_new_name)`.
fn rewrite_ns_refer_rules(
  ns_code: &mut Cirru,
  target_ns: &str,
  old_name: &str,
  new_name: &str,
  allow_in_place_refer: bool,
) -> (bool, bool) {
  let Cirru::List(ns_items) = ns_code else {
    return (false, false);
  };
  let Some(Cirru::List(require_items)) = ns_items.get_mut(2) else {
    return (false, false);
  };
  if !require_items.first().is_some_and(|head| head.eq_leaf(":require")) {
    return (false, false);
  }

  let mut changed = false;
  let mut kept_refer = false;
  let mut next_require_items = Vec::with_capacity(require_items.len());
  next_require_items.push(require_items[0].clone());

  for rule in require_items.iter().skip(1) {
    let Cirru::List(items) = rule else {
      next_require_items.push(rule.clone());
      continue;
    };
    if items.len() != 3 || !items[0].eq_leaf(target_ns) || !items[1].eq_leaf(":refer") {
      next_require_items.push(rule.clone());
      continue;
    }
    let Cirru::List(referred) = &items[2] else {
      next_require_items.push(rule.clone());
      continue;
    };
    if !referred.iter().any(|item| item.eq_leaf(old_name)) {
      next_require_items.push(rule.clone());
      continue;
    }

    changed = true;
    if allow_in_place_refer {
      kept_refer = true;
      let mut next_referred = Vec::with_capacity(referred.len());
      let mut already_has_new = referred.iter().any(|item| item.eq_leaf(new_name));
      for item in referred {
        if item.eq_leaf(old_name) {
          if !already_has_new {
            next_referred.push(Cirru::Leaf(Arc::from(new_name)));
            already_has_new = true;
          }
        } else {
          next_referred.push(item.clone());
        }
      }
      let mut next_rule = items.clone();
      next_rule[2] = Cirru::List(next_referred);
      next_require_items.push(Cirru::List(next_rule));
    } else {
      // Remove stale `:refer` binding; usages in this namespace will be qualified as `target_ns/new_name`.
      let next_referred: Vec<Cirru> = referred.iter().filter(|item| !item.eq_leaf(old_name)).cloned().collect();
      if next_referred.iter().any(|item| !item.eq_leaf("[]")) {
        let mut next_rule = items.clone();
        next_rule[2] = Cirru::List(next_referred);
        next_require_items.push(Cirru::List(next_rule));
      }
    }
  }

  if changed {
    *require_items = next_require_items;
  }
  (changed, kept_refer)
}

fn replacement_for_definition_leaf(
  leaf: &str,
  ns_name: &str,
  target_ns: &str,
  old_name: &str,
  new_name: &str,
  refer_kept: bool,
) -> Option<String> {
  if let Some((prefix, sym)) = leaf.rsplit_once('/') {
    if sym == old_name {
      return Some(format!("{prefix}/{new_name}"));
    }
    return None;
  }
  if leaf == old_name {
    if ns_name == target_ns || refer_kept {
      return Some(new_name.to_owned());
    }
    return Some(format!("{target_ns}/{new_name}"));
  }
  None
}

fn rewrite_schema_for_definition_rename(
  schema: Arc<CalcitTypeAnnotation>,
  ns_name: &str,
  target_ns: &str,
  old_name: &str,
  new_name: &str,
  symbols: &HashSet<String>,
  refer_kept: bool,
) -> (Arc<CalcitTypeAnnotation>, usize) {
  let canonical_old = format!("{target_ns}/{old_name}");
  let canonical_new = format!("{target_ns}/{new_name}");
  let replacements = Cell::new(0usize);

  let rewrite_trait = |trait_def: Arc<calcit_core::calcit::CalcitTrait>| {
    let matches = match trait_def.definition_ref.as_deref() {
      Some(def_ref) => def_ref == canonical_old,
      None => ns_name == target_ns && trait_def.name.ref_str() == old_name,
    };
    if !matches {
      return trait_def;
    }
    let mut updated = trait_def.as_ref().clone();
    updated.name = EdnTag::new(new_name);
    if updated.definition_ref.is_some() {
      updated.definition_ref = Some(Arc::from(canonical_new.as_str()));
    }
    replacements.set(replacements.get() + 1);
    Arc::new(updated)
  };

  let rewritten = map_all_type_references(
    schema,
    &|name, args| {
      let raw = name.as_ref();
      let (had_quote, bare) = match raw.strip_prefix('\'') {
        Some(rest) if !rest.is_empty() => (true, rest),
        _ => (false, raw),
      };
      let matches = symbols.contains(bare) || bare == canonical_old || (ns_name == target_ns && bare == old_name);
      if matches && let Some(next_bare) = replacement_for_definition_leaf(bare, ns_name, target_ns, old_name, new_name, refer_kept) {
        replacements.set(replacements.get() + 1);
        let next_name = if had_quote { format!("'{next_bare}") } else { next_bare };
        return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(next_name), args));
      }
      Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), args))
    },
    &rewrite_trait,
    &rewrite_trait,
  );

  (rewritten, replacements.get())
}

#[allow(clippy::too_many_arguments)]
fn rewrite_definition_references_in_cirru(
  code: &mut Cirru,
  ns_name: &str,
  target_ns: &str,
  old_name: &str,
  new_name: &str,
  symbols: &[String],
  core_heads: &BTreeMap<String, String>,
  refer_kept: bool,
  is_self_def: bool,
) -> Result<Vec<(Vec<usize>, String, String)>, String> {
  let mut paths = Vec::new();
  for symbol in symbols {
    paths.extend(source_reference_paths(code, symbol, core_heads));
  }
  paths.sort();
  paths.dedup();

  let mut applied = Vec::new();
  for path in paths {
    if is_declaration_name_path(code, &path, is_self_def) {
      continue;
    }
    let Some(leaf) = read_leaf_at_path(code, &path) else {
      continue;
    };
    let Some(next) = replacement_for_definition_leaf(&leaf, ns_name, target_ns, old_name, new_name, refer_kept) else {
      continue;
    };
    if next != leaf {
      let prev = replace_leaf_at_path(code, &path, &next)?;
      applied.push((path, prev, next));
    }
  }
  Ok(applied)
}

struct NamespaceRenameMetadata {
  symbols: Vec<String>,
  symbol_set: HashSet<String>,
  core_heads: BTreeMap<String, String>,
  allow_in_place_refer: bool,
}

fn apply_definition_rename(
  staged: &mut Snapshot,
  snapshot_file: &str,
  target_ns: &str,
  old_name: &str,
  new_name: &str,
  edits: &mut Vec<RenameEditSite>,
) -> Result<(), RenameError> {
  // Capture baseline for `defimpl` integrity verification before mutating.
  let defimpl_baseline = defimpl_edit_baseline(snapshot_file, staged, target_ns, &staged.files[target_ns].defs[old_name].code)
    .map_err(|err| RenameError::invalid_target(&format!("{target_ns}/{old_name}"), err))?;

  let mut namespaces: Vec<String> = staged.files.keys().cloned().collect();
  namespaces.sort();

  // Compute reference spellings & core heads per namespace from the pre-rename state.
  let mut ns_metadata: BTreeMap<String, NamespaceRenameMetadata> = BTreeMap::new();
  for ns_name in &namespaces {
    let file_data = &staged.files[ns_name];
    let defines_target_name = ns_name != target_ns && file_data.defs.contains_key(old_name);
    let symbols = target_reference_symbols(ns_name, &file_data.ns.code, defines_target_name, target_ns, old_name)
      .map_err(|err| RenameError::invalid_target(&format!("{target_ns}/{old_name}"), err))?;
    let symbol_set: HashSet<String> = symbols.iter().cloned().collect();
    let core_heads =
      build_core_heads(ns_name, file_data).map_err(|err| RenameError::invalid_target(&format!("{target_ns}/{old_name}"), err))?;
    let allow_in_place_refer = ns_name != target_ns && !refer_update_would_collide(file_data, target_ns, new_name);
    ns_metadata.insert(
      ns_name.clone(),
      NamespaceRenameMetadata {
        symbols,
        symbol_set,
        core_heads,
        allow_in_place_refer,
      },
    );
  }

  // 1. Update `:require :refer` imports across namespaces.
  let mut ns_refer_kept: BTreeMap<String, bool> = BTreeMap::new();
  for ns_name in &namespaces {
    if ns_name == target_ns {
      ns_refer_kept.insert(ns_name.clone(), true);
      continue;
    }
    let allow_in_place_refer = ns_metadata[ns_name].allow_in_place_refer;
    let file_data = staged.files.get_mut(ns_name).expect("namespace exists");
    let (changed, kept_refer) = rewrite_ns_refer_rules(&mut file_data.ns.code, target_ns, old_name, new_name, allow_in_place_refer);
    ns_refer_kept.insert(ns_name.clone(), kept_refer);
    if changed {
      edits.push(RenameEditSite {
        location: format!("{ns_name} (ns.:require)"),
        kind: "refer-import".to_owned(),
        path: "ns.:require".to_owned(),
        from: old_name.to_owned(),
        to: if kept_refer {
          new_name.to_owned()
        } else {
          format!("(removed; qualified as {target_ns}/{new_name})")
        },
      });
    }
  }

  // 2. Rewrite references in code, schema, examples, and tests across all project namespaces.
  for ns_name in &namespaces {
    let NamespaceRenameMetadata {
      symbols,
      symbol_set,
      core_heads,
      ..
    } = &ns_metadata[ns_name];
    let refer_kept = ns_refer_kept[ns_name];
    let file_data = staged.files.get_mut(ns_name).expect("namespace exists");
    let mut def_names: Vec<String> = file_data.defs.keys().cloned().collect();
    def_names.sort();

    for def_name in def_names {
      let is_self_def = ns_name == target_ns && def_name == old_name;
      let location_def = if is_self_def { new_name } else { def_name.as_str() };
      let location = format!("{ns_name}/{location_def}");
      let entry = file_data.defs.get_mut(&def_name).expect("definition exists");

      // Code references
      let code_edits = rewrite_definition_references_in_cirru(
        &mut entry.code,
        ns_name,
        target_ns,
        old_name,
        new_name,
        symbols,
        core_heads,
        refer_kept,
        is_self_def,
      )
      .map_err(|err| RenameError::invalid_target(&location, err))?;
      for (path, from, to) in code_edits {
        edits.push(RenameEditSite {
          location: location.clone(),
          kind: "code".to_owned(),
          path: format_path(&path),
          from,
          to,
        });
      }

      // Schema references
      let (rewritten_schema, schema_count) =
        rewrite_schema_for_definition_rename(entry.schema.clone(), ns_name, target_ns, old_name, new_name, symbol_set, refer_kept);
      if schema_count > 0 {
        entry.schema = rewritten_schema;
        edits.push(RenameEditSite {
          location: location.clone(),
          kind: "schema".to_owned(),
          path: "schema".to_owned(),
          from: format!("{target_ns}/{old_name}"),
          to: format!("{target_ns}/{new_name}"),
        });
      }

      // Examples references
      for (idx, example) in entry.examples.iter_mut().enumerate() {
        let example_edits = rewrite_definition_references_in_cirru(
          example, ns_name, target_ns, old_name, new_name, symbols, core_heads, refer_kept, false,
        )
        .map_err(|err| RenameError::invalid_target(&location, err))?;
        for (path, from, to) in example_edits {
          edits.push(RenameEditSite {
            location: location.clone(),
            kind: "example".to_owned(),
            path: format!("examples[{idx}]{}", format_path(&path)),
            from,
            to,
          });
        }
      }

      // Attached `:tests` references
      for test in &mut entry.tests {
        let test_edits = rewrite_definition_references_in_cirru(
          &mut test.code,
          ns_name,
          target_ns,
          old_name,
          new_name,
          symbols,
          core_heads,
          refer_kept,
          false,
        )
        .map_err(|err| RenameError::invalid_target(&location, err))?;
        for (path, from, to) in test_edits {
          edits.push(RenameEditSite {
            location: format!("{location}#{}", test.name),
            kind: "test".to_owned(),
            path: format!("tests.{}{}", test.name, format_path(&path)),
            from,
            to,
          });
        }
      }
    }
  }

  // 3. Rename the definition declaration and map key in `target_ns`.
  let (renamed_code, decl_changed) = rename_definition_declaration(
    snapshot_file,
    staged,
    target_ns,
    &staged.files[target_ns].defs[old_name].code,
    old_name,
    new_name,
  )
  .map_err(|err| RenameError::invalid_target(&format!("{target_ns}/{old_name}"), err))?;

  let file_data = staged.files.get_mut(target_ns).expect("target namespace exists");
  let mut entry = file_data.defs.remove(old_name).expect("target definition exists");
  entry.code = renamed_code;
  file_data.defs.insert(new_name.to_owned(), entry);

  edits.insert(
    0,
    RenameEditSite {
      location: format!("{target_ns}/{new_name}"),
      kind: "declaration".to_owned(),
      path: if decl_changed { "@1".to_owned() } else { "definition".to_owned() },
      from: old_name.to_owned(),
      to: new_name.to_owned(),
    },
  );

  // 4. Update snapshot entry points (`init_fn` / `reload_fn`) if they reference the renamed definition.
  let old_canonical = format!("{target_ns}/{old_name}");
  let new_canonical = format!("{target_ns}/{new_name}");
  let mut entry_names: Vec<String> = staged.entries.keys().cloned().collect();
  entry_names.sort();
  for entry_name in entry_names {
    let entry_cfg = staged.entries.get_mut(&entry_name).expect("entry exists");
    if entry_cfg.init_fn == old_canonical {
      entry_cfg.init_fn.clone_from(&new_canonical);
      edits.push(RenameEditSite {
        location: format!("entries.{entry_name}"),
        kind: "entry-point".to_owned(),
        path: "init-fn".to_owned(),
        from: old_canonical.clone(),
        to: new_canonical.clone(),
      });
    }
    if entry_cfg.reload_fn == old_canonical {
      entry_cfg.reload_fn.clone_from(&new_canonical);
      edits.push(RenameEditSite {
        location: format!("entries.{entry_name}"),
        kind: "entry-point".to_owned(),
        path: "reload-fn".to_owned(),
        from: old_canonical.clone(),
        to: new_canonical.clone(),
      });
    }
  }

  if let Some(before) = defimpl_baseline {
    check_defimpl_destination(
      snapshot_file,
      &before,
      staged,
      target_ns,
      target_ns,
      &staged.files[target_ns].defs[new_name].code,
    )
    .map_err(|err| RenameError::invalid_target(&new_canonical, err))?;
  }

  Ok(())
}

/// Compile a synthetic wrapper for an attached example or `:tests` expression so
/// `infer_receiver_type` and `match_node_enum_def` have full preprocessed AST type evidence.
fn compile_attached_expr_for_analysis(
  ns_name: &str,
  synthetic_def: &str,
  expr: &Cirru,
  warnings: &RefCell<Vec<LocatedWarning>>,
) -> Option<(CodeEntry, Calcit)> {
  let wrapper_code = Cirru::List(vec![
    Cirru::leaf("defn"),
    Cirru::Leaf(Arc::from(synthetic_def)),
    Cirru::List(vec![]),
    expr.clone(),
  ]);
  let entry = CodeEntry::from_code(wrapper_code);
  let calcit_code = code_to_calcit(&entry.code, ns_name, synthetic_def, vec![]).ok()?;
  {
    let Ok(mut data) = program::PROGRAM_CODE_DATA.write() else {
      return None;
    };
    let file_data = data.get_mut(ns_name)?;
    file_data.defs.insert(
      Arc::from(synthetic_def),
      program::ProgramDefEntry {
        code: calcit_code,
        schema: DYNAMIC_TYPE.clone(),
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
        tags: HashSet::new(),
      },
    );
  }
  let _ = runner::preprocess::compile_source_def_for_snapshot(ns_name, synthetic_def, warnings, &CallStackList::default());
  let compiled = program::lookup_compiled_def(ns_name, synthetic_def);
  // Clean up synthetic definition from global program caches.
  program::remove_compiled_def(ns_name, synthetic_def);
  if let Ok(mut data) = program::PROGRAM_CODE_DATA.write()
    && let Some(file_data) = data.get_mut(ns_name)
  {
    file_data.defs.remove(synthetic_def);
  }
  compiled.map(|c| (entry, c.preprocessed_code))
}

#[allow(clippy::too_many_arguments)]
fn collect_struct_field_rename_patches(
  ns_name: &str,
  def_name: &str,
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
  node: &Cirru,
  path: &mut Vec<usize>,
  target_ns: &str,
  target_def: &str,
  old_field: &str,
  new_field: &str,
  struct_symbols: &HashSet<String>,
  patches: &mut Vec<(Vec<usize>, String)>,
) {
  let Cirru::List(items) = node else {
    return;
  };
  let old_tag = format!(":{old_field}");
  let new_tag = format!(":{new_field}");
  let old_dash_tag = format!(":-{old_field}");
  let new_dash_tag = format!(":-{new_field}");
  let old_postfix = format!(".{old_tag}");
  let new_postfix = format!(".{new_tag}");

  let receiver_is_target_struct = |recv_path: &[usize]| -> bool {
    infer_receiver_type(entry, processed_root, ns_name, def_name, recv_path).is_some_and(|recv_type| {
      recv_type
        .resolve_to_struct()
        .is_some_and(|sd| struct_matches_target(&sd, target_ns, target_def))
    })
  };

  if let Some(first) = items.first() {
    match first {
      // `(:old-field receiver)`
      Cirru::Leaf(head) if head.as_ref() == old_tag && items.len() == 2 => {
        let mut recv_path = path.clone();
        recv_path.push(1);
        if receiver_is_target_struct(&recv_path) {
          let mut leaf_path = path.clone();
          leaf_path.push(0);
          patches.push((leaf_path, new_tag.clone()));
        }
      }
      // `(:-old-field receiver)`
      Cirru::Leaf(head) if head.as_ref() == old_dash_tag && items.len() == 2 => {
        let mut recv_path = path.clone();
        recv_path.push(1);
        if receiver_is_target_struct(&recv_path) {
          let mut leaf_path = path.clone();
          leaf_path.push(0);
          patches.push((leaf_path, new_dash_tag));
        }
      }
      // `(&struct:get receiver :old-field)` / `(get receiver :old-field)` / `(assoc receiver :old-field val)`
      // `(&struct:assoc receiver :old-field val)` / `(update receiver :old-field f)` / `(contains-field? receiver :old-field)`
      Cirru::Leaf(head)
        if matches!(
          head.as_ref(),
          "&struct:get" | "get" | "assoc" | "&struct:assoc" | "update" | "contains-field?" | "&struct:contains?"
        ) && items.len() >= 3
          && matches!(items.get(2), Some(Cirru::Leaf(tag)) if tag.as_ref() == old_tag) =>
      {
        let mut recv_path = path.clone();
        recv_path.push(1);
        if receiver_is_target_struct(&recv_path) {
          let mut leaf_path = path.clone();
          leaf_path.push(2);
          patches.push((leaf_path, new_tag.clone()));
        }
      }
      // `(with receiver :old-field val ...)` / `(&struct:with receiver :old-field val ...)`
      Cirru::Leaf(head) if matches!(head.as_ref(), "with" | "&struct:with") && items.len() >= 4 => {
        let mut recv_path = path.clone();
        recv_path.push(1);
        if receiver_is_target_struct(&recv_path) {
          for idx in (2..items.len()).step_by(2) {
            if matches!(items.get(idx), Some(Cirru::Leaf(tag)) if tag.as_ref() == old_tag) {
              let mut leaf_path = path.clone();
              leaf_path.push(idx);
              patches.push((leaf_path, new_tag.clone()));
            }
          }
        }
      }
      // Direct struct constructor `(User :old-field v ...)`
      Cirru::Leaf(head) if struct_symbols.contains(head.as_ref()) && items.len() >= 3 => {
        if !matches!(items.get(1), Some(Cirru::Leaf(s)) if s.starts_with('.')) {
          for idx in (1..items.len()).step_by(2) {
            if matches!(items.get(idx), Some(Cirru::Leaf(tag)) if tag.as_ref() == old_tag) {
              let mut leaf_path = path.clone();
              leaf_path.push(idx);
              patches.push((leaf_path, new_tag.clone()));
            }
          }
        }
      }
      // Legacy `(%{} User (:old-field v) ...)`
      Cirru::Leaf(head)
        if head.as_ref() == "%{}"
          && items.len() >= 3
          && matches!(items.get(1), Some(Cirru::Leaf(s)) if struct_symbols.contains(s.as_ref())) =>
      {
        for (idx, pair) in items.iter().enumerate().skip(2) {
          if let Cirru::List(pair_items) = pair
            && matches!(pair_items.first(), Some(Cirru::Leaf(tag)) if tag.as_ref() == old_tag)
          {
            let mut leaf_path = path.clone();
            leaf_path.push(idx);
            leaf_path.push(0);
            patches.push((leaf_path, new_tag.clone()));
          }
        }
      }
      _ => {}
    }

    // Postfix field access `(receiver .:old-field)` or `(receiver .assoc/.with/.update :old-field ...)`
    if let Some(Cirru::Leaf(method)) = items.get(1) {
      if method.as_ref() == old_postfix && items.len() == 2 {
        let mut recv_path = path.clone();
        recv_path.push(0);
        if receiver_is_target_struct(&recv_path) {
          let mut leaf_path = path.clone();
          leaf_path.push(1);
          patches.push((leaf_path, new_postfix));
        }
      } else if matches!(method.as_ref(), ".assoc" | ".update")
        && items.len() >= 3
        && matches!(items.get(2), Some(Cirru::Leaf(tag)) if tag.as_ref() == old_tag)
      {
        let mut recv_path = path.clone();
        recv_path.push(0);
        if receiver_is_target_struct(&recv_path) {
          let mut leaf_path = path.clone();
          leaf_path.push(2);
          patches.push((leaf_path, new_tag));
        }
      } else if method.as_ref() == ".with" && items.len() >= 4 {
        let mut recv_path = path.clone();
        recv_path.push(0);
        if receiver_is_target_struct(&recv_path) {
          for idx in (2..items.len()).step_by(2) {
            if matches!(items.get(idx), Some(Cirru::Leaf(tag)) if tag.as_ref() == old_tag) {
              let mut leaf_path = path.clone();
              leaf_path.push(idx);
              patches.push((leaf_path, new_tag.clone()));
            }
          }
        }
      }
    }
  }

  for (idx, child) in items.iter().enumerate() {
    path.push(idx);
    collect_struct_field_rename_patches(
      ns_name,
      def_name,
      entry,
      processed_root,
      child,
      path,
      target_ns,
      target_def,
      old_field,
      new_field,
      struct_symbols,
      patches,
    );
    path.pop();
  }
}

fn rename_struct_declaration_field(
  code: &mut Cirru,
  old_field: &str,
  new_field: &str,
  location: &str,
  edits: &mut Vec<RenameEditSite>,
) -> Result<bool, RenameError> {
  let Cirru::List(items) = code else {
    return Err(RenameError::invalid_target(
      location,
      format!("Struct declaration `{location}` is not a list form."),
    ));
  };
  let old_tag = format!(":{old_field}");
  let new_tag = format!(":{new_field}");
  let mut renamed = false;

  for (idx, clause) in items.iter_mut().enumerate().skip(2) {
    let Cirru::List(clause_items) = clause else {
      continue;
    };
    let Some(Cirru::Leaf(head)) = clause_items.first() else {
      continue;
    };
    if head.as_ref() == ":defaults" {
      // Support both `(:defaults (:field val) ...)` and `(:defaults :field val ...)`
      for (sub_idx, sub) in clause_items.iter_mut().enumerate().skip(1) {
        match sub {
          Cirru::List(pair) if matches!(pair.first(), Some(Cirru::Leaf(t)) if t.as_ref() == old_tag) => {
            pair[0] = Cirru::Leaf(Arc::from(new_tag.as_str()));
            edits.push(RenameEditSite {
              location: location.to_owned(),
              kind: "declaration".to_owned(),
              path: format_path(&[idx, sub_idx, 0]),
              from: old_tag.clone(),
              to: new_tag.clone(),
            });
          }
          Cirru::Leaf(t) if t.as_ref() == old_tag => {
            *t = Arc::from(new_tag.as_str());
            edits.push(RenameEditSite {
              location: location.to_owned(),
              kind: "declaration".to_owned(),
              path: format_path(&[idx, sub_idx]),
              from: old_tag.clone(),
              to: new_tag.clone(),
            });
          }
          _ => {}
        }
      }
      continue;
    }
    if matches!(head.as_ref(), ":generics" | ":impls" | ":derive" | ":doc" | ":where") {
      continue;
    }
    if head.as_ref() == old_tag {
      clause_items[0] = Cirru::Leaf(Arc::from(new_tag.as_str()));
      renamed = true;
      edits.push(RenameEditSite {
        location: location.to_owned(),
        kind: "declaration".to_owned(),
        path: format_path(&[idx, 0]),
        from: old_tag.clone(),
        to: new_tag.clone(),
      });
    }
  }

  Ok(renamed)
}

fn apply_struct_field_rename(
  staged: &mut Snapshot,
  analysis_snapshot: &Snapshot,
  target_ns: &str,
  target_def: &str,
  old_field: &str,
  new_field: &str,
  edits: &mut Vec<RenameEditSite>,
) -> Result<(), RenameError> {
  let canonical_struct = format!("{target_ns}/{target_def}");
  let old_tag = format!(":{old_field}");
  let old_dash_tag = format!(":-{old_field}");
  let old_postfix = format!(".{old_tag}");
  let needles = [old_tag.as_str(), old_dash_tag.as_str(), old_postfix.as_str()];

  // 1. Rename field in the `defstruct` declaration itself.
  let decl_entry = staged
    .files
    .get_mut(target_ns)
    .and_then(|file| file.defs.get_mut(target_def))
    .ok_or_else(|| RenameError::invalid_target(&canonical_struct, format!("Struct `{canonical_struct}` not found.")))?;
  let decl_renamed = rename_struct_declaration_field(&mut decl_entry.code, old_field, new_field, &canonical_struct, edits)?;
  if !decl_renamed {
    return Err(RenameError::invalid_target(
      &format!("{canonical_struct}:{old_field}"),
      format!("Could not locate field `:{old_field}` in `defstruct` declaration `{canonical_struct}`."),
    ));
  }

  // 2. Scan all project definitions (and attached examples / `:tests`) using preprocessed type evidence.
  let warnings = RefCell::<Vec<LocatedWarning>>::new(vec![]);
  let mut namespaces: Vec<String> = staged.files.keys().cloned().collect();
  namespaces.sort();

  for ns_name in namespaces {
    let orig_file = &analysis_snapshot.files[&ns_name];
    let defines_target_name = ns_name != target_ns && orig_file.defs.contains_key(target_def);
    let symbols = target_reference_symbols(&ns_name, &orig_file.ns.code, defines_target_name, target_ns, target_def)
      .map_err(|err| RenameError::invalid_target(&canonical_struct, err))?;
    let symbol_set: HashSet<String> = symbols.into_iter().collect();

    let mut def_names: Vec<String> = staged.files[&ns_name].defs.keys().cloned().collect();
    def_names.sort();

    for def_name in def_names {
      let location = format!("{ns_name}/{def_name}");
      let is_target_decl = ns_name == target_ns && def_name == target_def;

      // Code body (skip the `defstruct` declaration itself)
      if !is_target_decl && cirru_contains_any_leaf(&orig_file.defs[&def_name].code, &needles) {
        let orig_entry = &orig_file.defs[&def_name];
        let _ = runner::preprocess::compile_source_def_for_snapshot(&ns_name, &def_name, &warnings, &CallStackList::default());
        let compiled = program::lookup_compiled_def(&ns_name, &def_name);
        let processed_root = compiled.as_ref().map(|c| &c.preprocessed_code);

        let mut patches = Vec::new();
        let mut path = Vec::new();
        collect_struct_field_rename_patches(
          &ns_name,
          &def_name,
          orig_entry,
          processed_root,
          &orig_entry.code,
          &mut path,
          target_ns,
          target_def,
          old_field,
          new_field,
          &symbol_set,
          &mut patches,
        );
        patches.sort();
        patches.dedup();

        let entry = staged.files.get_mut(&ns_name).unwrap().defs.get_mut(&def_name).unwrap();
        for (patch_path, next_leaf) in patches {
          let prev = replace_leaf_at_path(&mut entry.code, &patch_path, &next_leaf)
            .map_err(|err| RenameError::invalid_target(&location, err))?;
          edits.push(RenameEditSite {
            location: location.clone(),
            kind: "code".to_owned(),
            path: format_path(&patch_path),
            from: prev,
            to: next_leaf,
          });
        }
      }

      // Attached examples
      let example_count = staged.files[&ns_name].defs[&def_name].examples.len();
      for idx in 0..example_count {
        let orig_example = orig_file.defs[&def_name].examples[idx].clone();
        if !cirru_contains_any_leaf(&orig_example, &needles) {
          continue;
        }
        let synth_name = format!("&calcit:rename-example:{def_name}:{idx}");
        let compiled = compile_attached_expr_for_analysis(&ns_name, &synth_name, &orig_example, &warnings);
        let (wrapper_entry, processed_root) = match &compiled {
          Some((entry, root)) => (entry, Some(root)),
          None => (&orig_file.defs[&def_name], None),
        };
        let mut patches = Vec::new();
        let mut path = if compiled.is_some() { vec![3] } else { Vec::new() };
        collect_struct_field_rename_patches(
          &ns_name,
          &synth_name,
          wrapper_entry,
          processed_root,
          &orig_example,
          &mut path,
          target_ns,
          target_def,
          old_field,
          new_field,
          &symbol_set,
          &mut patches,
        );
        patches.sort();
        patches.dedup();

        let example_mut = &mut staged.files.get_mut(&ns_name).unwrap().defs.get_mut(&def_name).unwrap().examples[idx];
        for (raw_path, next_leaf) in patches {
          let rel_path = if compiled.is_some() {
            raw_path.strip_prefix(&[3]).unwrap_or(&raw_path)
          } else {
            raw_path.as_slice()
          };
          let prev =
            replace_leaf_at_path(example_mut, rel_path, &next_leaf).map_err(|err| RenameError::invalid_target(&location, err))?;
          edits.push(RenameEditSite {
            location: location.clone(),
            kind: "example".to_owned(),
            path: format!("examples[{idx}]{}", format_path(rel_path)),
            from: prev,
            to: next_leaf,
          });
        }
      }

      // Attached `:tests`
      let test_count = staged.files[&ns_name].defs[&def_name].tests.len();
      for idx in 0..test_count {
        let orig_test = orig_file.defs[&def_name].tests[idx].clone();
        if !cirru_contains_any_leaf(&orig_test.code, &needles) {
          continue;
        }
        let synth_name = format!("&calcit:rename-test:{def_name}:{idx}");
        let compiled = compile_attached_expr_for_analysis(&ns_name, &synth_name, &orig_test.code, &warnings);
        let (wrapper_entry, processed_root) = match &compiled {
          Some((entry, root)) => (entry, Some(root)),
          None => (&orig_file.defs[&def_name], None),
        };
        let mut patches = Vec::new();
        let mut path = if compiled.is_some() { vec![3] } else { Vec::new() };
        collect_struct_field_rename_patches(
          &ns_name,
          &synth_name,
          wrapper_entry,
          processed_root,
          &orig_test.code,
          &mut path,
          target_ns,
          target_def,
          old_field,
          new_field,
          &symbol_set,
          &mut patches,
        );
        patches.sort();
        patches.dedup();

        let test_mut = &mut staged.files.get_mut(&ns_name).unwrap().defs.get_mut(&def_name).unwrap().tests[idx];
        for (raw_path, next_leaf) in patches {
          let rel_path = if compiled.is_some() {
            raw_path.strip_prefix(&[3]).unwrap_or(&raw_path)
          } else {
            raw_path.as_slice()
          };
          let prev = replace_leaf_at_path(&mut test_mut.code, rel_path, &next_leaf)
            .map_err(|err| RenameError::invalid_target(&location, err))?;
          edits.push(RenameEditSite {
            location: format!("{location}#{}", test_mut.name),
            kind: "test".to_owned(),
            path: format!("tests.{}{}", test_mut.name, format_path(rel_path)),
            from: prev,
            to: next_leaf,
          });
        }
      }
    }
  }

  Ok(())
}

#[allow(clippy::too_many_arguments)]
fn collect_enum_variant_rename_patches(
  ns_name: &str,
  def_name: &str,
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
  node: &Cirru,
  path: &mut Vec<usize>,
  target_ns: &str,
  target_def: &str,
  old_variant: &str,
  new_variant: &str,
  enum_symbols: &HashSet<String>,
  patches: &mut Vec<(Vec<usize>, String)>,
) {
  let Cirru::List(items) = node else {
    return;
  };
  let old_tag = format!(":{old_variant}");
  let new_tag = format!(":{new_variant}");

  if let Some(Cirru::Leaf(head)) = items.first() {
    // 1. Direct enum constructor `(Enum :old-variant ...)`
    if enum_symbols.contains(head.as_ref())
      && items.len() >= 2
      && matches!(items.get(1), Some(Cirru::Leaf(tag)) if tag.as_ref() == old_tag)
    {
      let mut leaf_path = path.clone();
      leaf_path.push(1);
      patches.push((leaf_path, new_tag));
    }
    // 2. Legacy enum constructor `(%:: Enum :old-variant ...)`
    else if head.as_ref() == "%::"
      && items.len() >= 3
      && matches!(items.get(1), Some(Cirru::Leaf(s)) if enum_symbols.contains(s.as_ref()))
      && matches!(items.get(2), Some(Cirru::Leaf(tag)) if tag.as_ref() == old_tag)
    {
      let mut leaf_path = path.clone();
      leaf_path.push(2);
      patches.push((leaf_path, new_tag));
    }
    // 3. `match` expression on an enum value of `target_ns/target_def`
    else if head.as_ref() == "match"
      && items.len() >= 3
      && let Some(enum_def) = match_node_enum_def(entry, processed_root, ns_name, def_name, path)
      && enum_matches_target(&enum_def, target_ns, target_def)
    {
      for (branch_idx, branch) in items.iter().enumerate().skip(2) {
        if let Cirru::List(branch_items) = branch
          && let Some(Cirru::List(pattern_items)) = branch_items.first()
          && matches!(pattern_items.first(), Some(Cirru::Leaf(tag)) if tag.as_ref() == old_tag)
        {
          let mut leaf_path = path.clone();
          leaf_path.push(branch_idx);
          leaf_path.push(0);
          leaf_path.push(0);
          patches.push((leaf_path, new_tag.clone()));
        }
      }
    }
  }

  for (idx, child) in items.iter().enumerate() {
    path.push(idx);
    collect_enum_variant_rename_patches(
      ns_name,
      def_name,
      entry,
      processed_root,
      child,
      path,
      target_ns,
      target_def,
      old_variant,
      new_variant,
      enum_symbols,
      patches,
    );
    path.pop();
  }
}

fn rename_enum_declaration_variant(
  code: &mut Cirru,
  old_variant: &str,
  new_variant: &str,
  location: &str,
  edits: &mut Vec<RenameEditSite>,
) -> Result<bool, RenameError> {
  let Cirru::List(items) = code else {
    return Err(RenameError::invalid_target(
      location,
      format!("Enum declaration `{location}` is not a list form."),
    ));
  };
  let old_tag = format!(":{old_variant}");
  let new_tag = format!(":{new_variant}");
  let mut renamed = false;

  for (idx, clause) in items.iter_mut().enumerate().skip(2) {
    let Cirru::List(clause_items) = clause else {
      continue;
    };
    let Some(Cirru::Leaf(head)) = clause_items.first() else {
      continue;
    };
    if matches!(head.as_ref(), ":generics" | ":impls" | ":derive" | ":doc" | ":where") {
      continue;
    }
    if head.as_ref() == old_tag {
      clause_items[0] = Cirru::Leaf(Arc::from(new_tag.as_str()));
      renamed = true;
      edits.push(RenameEditSite {
        location: location.to_owned(),
        kind: "declaration".to_owned(),
        path: format_path(&[idx, 0]),
        from: old_tag.clone(),
        to: new_tag.clone(),
      });
    }
  }

  Ok(renamed)
}

fn apply_enum_variant_rename(
  staged: &mut Snapshot,
  analysis_snapshot: &Snapshot,
  target_ns: &str,
  target_def: &str,
  old_variant: &str,
  new_variant: &str,
  edits: &mut Vec<RenameEditSite>,
) -> Result<(), RenameError> {
  let canonical_enum = format!("{target_ns}/{target_def}");
  let old_tag = format!(":{old_variant}");
  let needles = [old_tag.as_str()];

  // 1. Rename variant in the `defenum` declaration itself.
  let decl_entry = staged
    .files
    .get_mut(target_ns)
    .and_then(|file| file.defs.get_mut(target_def))
    .ok_or_else(|| RenameError::invalid_target(&canonical_enum, format!("Enum `{canonical_enum}` not found.")))?;
  let decl_renamed = rename_enum_declaration_variant(&mut decl_entry.code, old_variant, new_variant, &canonical_enum, edits)?;
  if !decl_renamed {
    return Err(RenameError::invalid_target(
      &format!("{canonical_enum}:{old_variant}"),
      format!("Could not locate variant `:{old_variant}` in `defenum` declaration `{canonical_enum}`."),
    ));
  }

  // 2. Scan all project definitions (and attached examples / `:tests`) using preprocessed type evidence.
  let warnings = RefCell::<Vec<LocatedWarning>>::new(vec![]);
  let mut namespaces: Vec<String> = staged.files.keys().cloned().collect();
  namespaces.sort();

  for ns_name in namespaces {
    let orig_file = &analysis_snapshot.files[&ns_name];
    let defines_target_name = ns_name != target_ns && orig_file.defs.contains_key(target_def);
    let symbols = target_reference_symbols(&ns_name, &orig_file.ns.code, defines_target_name, target_ns, target_def)
      .map_err(|err| RenameError::invalid_target(&canonical_enum, err))?;
    let symbol_set: HashSet<String> = symbols.into_iter().collect();

    let mut def_names: Vec<String> = staged.files[&ns_name].defs.keys().cloned().collect();
    def_names.sort();

    for def_name in def_names {
      let location = format!("{ns_name}/{def_name}");
      let is_target_decl = ns_name == target_ns && def_name == target_def;

      // Code body (skip the `defenum` declaration itself)
      if !is_target_decl && cirru_contains_any_leaf(&orig_file.defs[&def_name].code, &needles) {
        let orig_entry = &orig_file.defs[&def_name];
        let _ = runner::preprocess::compile_source_def_for_snapshot(&ns_name, &def_name, &warnings, &CallStackList::default());
        let compiled = program::lookup_compiled_def(&ns_name, &def_name);
        let processed_root = compiled.as_ref().map(|c| &c.preprocessed_code);

        let mut patches = Vec::new();
        let mut path = Vec::new();
        collect_enum_variant_rename_patches(
          &ns_name,
          &def_name,
          orig_entry,
          processed_root,
          &orig_entry.code,
          &mut path,
          target_ns,
          target_def,
          old_variant,
          new_variant,
          &symbol_set,
          &mut patches,
        );
        patches.sort();
        patches.dedup();

        let entry = staged.files.get_mut(&ns_name).unwrap().defs.get_mut(&def_name).unwrap();
        for (patch_path, next_leaf) in patches {
          let prev = replace_leaf_at_path(&mut entry.code, &patch_path, &next_leaf)
            .map_err(|err| RenameError::invalid_target(&location, err))?;
          edits.push(RenameEditSite {
            location: location.clone(),
            kind: "code".to_owned(),
            path: format_path(&patch_path),
            from: prev,
            to: next_leaf,
          });
        }
      }

      // Attached examples
      let example_count = staged.files[&ns_name].defs[&def_name].examples.len();
      for idx in 0..example_count {
        let orig_example = orig_file.defs[&def_name].examples[idx].clone();
        if !cirru_contains_any_leaf(&orig_example, &needles) {
          continue;
        }
        let synth_name = format!("&calcit:rename-example:{def_name}:{idx}");
        let compiled = compile_attached_expr_for_analysis(&ns_name, &synth_name, &orig_example, &warnings);
        let (wrapper_entry, processed_root) = match &compiled {
          Some((entry, root)) => (entry, Some(root)),
          None => (&orig_file.defs[&def_name], None),
        };
        let mut patches = Vec::new();
        let mut path = if compiled.is_some() { vec![3] } else { Vec::new() };
        collect_enum_variant_rename_patches(
          &ns_name,
          &synth_name,
          wrapper_entry,
          processed_root,
          &orig_example,
          &mut path,
          target_ns,
          target_def,
          old_variant,
          new_variant,
          &symbol_set,
          &mut patches,
        );
        patches.sort();
        patches.dedup();

        let example_mut = &mut staged.files.get_mut(&ns_name).unwrap().defs.get_mut(&def_name).unwrap().examples[idx];
        for (raw_path, next_leaf) in patches {
          let rel_path = if compiled.is_some() {
            raw_path.strip_prefix(&[3]).unwrap_or(&raw_path)
          } else {
            raw_path.as_slice()
          };
          let prev =
            replace_leaf_at_path(example_mut, rel_path, &next_leaf).map_err(|err| RenameError::invalid_target(&location, err))?;
          edits.push(RenameEditSite {
            location: location.clone(),
            kind: "example".to_owned(),
            path: format!("examples[{idx}]{}", format_path(rel_path)),
            from: prev,
            to: next_leaf,
          });
        }
      }

      // Attached `:tests`
      let test_count = staged.files[&ns_name].defs[&def_name].tests.len();
      for idx in 0..test_count {
        let orig_test = orig_file.defs[&def_name].tests[idx].clone();
        if !cirru_contains_any_leaf(&orig_test.code, &needles) {
          continue;
        }
        let synth_name = format!("&calcit:rename-test:{def_name}:{idx}");
        let compiled = compile_attached_expr_for_analysis(&ns_name, &synth_name, &orig_test.code, &warnings);
        let (wrapper_entry, processed_root) = match &compiled {
          Some((entry, root)) => (entry, Some(root)),
          None => (&orig_file.defs[&def_name], None),
        };
        let mut patches = Vec::new();
        let mut path = if compiled.is_some() { vec![3] } else { Vec::new() };
        collect_enum_variant_rename_patches(
          &ns_name,
          &synth_name,
          wrapper_entry,
          processed_root,
          &orig_test.code,
          &mut path,
          target_ns,
          target_def,
          old_variant,
          new_variant,
          &symbol_set,
          &mut patches,
        );
        patches.sort();
        patches.dedup();

        let test_mut = &mut staged.files.get_mut(&ns_name).unwrap().defs.get_mut(&def_name).unwrap().tests[idx];
        for (raw_path, next_leaf) in patches {
          let rel_path = if compiled.is_some() {
            raw_path.strip_prefix(&[3]).unwrap_or(&raw_path)
          } else {
            raw_path.as_slice()
          };
          let prev = replace_leaf_at_path(&mut test_mut.code, rel_path, &next_leaf)
            .map_err(|err| RenameError::invalid_target(&location, err))?;
          edits.push(RenameEditSite {
            location: format!("{location}#{}", test_mut.name),
            kind: "test".to_owned(),
            path: format!("tests.{}{}", test_mut.name, format_path(rel_path)),
            from: prev,
            to: next_leaf,
          });
        }
      }
    }
  }

  Ok(())
}

/// Run a semantic rename atomically in memory against `snapshot_file`.
pub(crate) fn run_semantic_rename(opts: &EditRenameCommand, snapshot_file: &str) -> Result<RenameReport, RenameError> {
  let raw_new_name = resolve_new_name_arg(opts)?;
  let expected_revision = resolve_expected_revision(opts.expected_revision.as_deref(), opts.expect_revision.as_deref())?;

  let original_content = fs::read_to_string(snapshot_file).map_err(|err| {
    RenameError::with_code(
      "E_APPLY_IO_ERROR",
      Some(opts.target.clone()),
      format!("Failed to read snapshot '{snapshot_file}': {err}"),
    )
  })?;
  let previous_revision = snapshot_content_revision(&original_content);
  let original_snapshot =
    load_snapshot(snapshot_file).map_err(|err| RenameError::with_code("E_APPLY_LOAD_ERROR", Some(opts.target.clone()), err))?;
  let original_units = snapshot_scope::snapshot_units(&original_snapshot)
    .map_err(|err| RenameError::with_code("E_APPLY_LOAD_ERROR", Some(opts.target.clone()), err))?;

  let guarded_units: Option<BTreeSet<String>> = match expected_revision {
    Some(expected) if snapshot_scope::is_scoped_revision(expected) => {
      let units = snapshot_scope::check_scoped_revision(expected, &original_units)
        .map_err(|err| RenameError::revision_mismatch(expected, &previous_revision, err))?;
      Some(units)
    }
    Some(expected) if expected != previous_revision => {
      return Err(RenameError::revision_mismatch(
        expected,
        &previous_revision,
        format!(
          "Snapshot revision mismatch: expected '{expected}', current revision is '{previous_revision}'. Re-run dry-run and retry. No changes were written."
        ),
      ));
    }
    _ => None,
  };

  // Build full analysis snapshot (with modules + core attached) and initialize compiler state
  // so `query refs` target resolution and receiver type inference work identically.
  let analysis_snapshot = prepare_snapshot_for_verify(&original_snapshot, snapshot_file)
    .map_err(|err| RenameError::with_code("E_APPLY_LOAD_ERROR", Some(opts.target.clone()), err))?;
  prepare_program_for_type_query(&analysis_snapshot)
    .map_err(|err| RenameError::with_code("E_APPLY_LOAD_ERROR", Some(opts.target.clone()), err))?;

  let resolved_target = resolve_refs_target_parts(
    &analysis_snapshot,
    &opts.target,
    opts.field.as_deref(),
    opts.variant.as_deref(),
    None,
  )
  .map_err(|err| RenameError::invalid_target(&opts.target, err))?;

  // Ensure the target namespace belongs to this editable project snapshot.
  let target_ns = resolved_target.ns().to_owned();
  if !original_snapshot.files.contains_key(&target_ns) {
    return Err(RenameError::invalid_target(
      &opts.target,
      format!("Namespace '{target_ns}' is not part of this editable project snapshot."),
    ));
  }
  check_ns_editable(&original_snapshot, &target_ns).map_err(|err| RenameError::invalid_target(&opts.target, err))?;

  let mut staged = original_snapshot;
  let mut edits: Vec<RenameEditSite> = Vec::new();

  let (target_kind, from_label, to_label) = match resolved_target {
    ResolvedRefTarget::Definition { ns, def, target_kind } => {
      let new_name = validate_new_definition_name(&opts.target, &def, &raw_new_name)?;
      if staged.files[&ns].defs.contains_key(&new_name) {
        return Err(RenameError::collision(
          &format!("{ns}/{def}"),
          format!("Name collision: definition '{new_name}' already exists in namespace '{ns}'. Choose a different `--to` name."),
        ));
      }
      apply_definition_rename(&mut staged, snapshot_file, &ns, &def, &new_name, &mut edits)?;
      (target_kind.to_owned(), format!("{ns}/{def}"), format!("{ns}/{new_name}"))
    }
    ResolvedRefTarget::StructField { ns, def, field } => {
      let new_field = validate_new_member_name(&opts.target, "field", &field, &raw_new_name)?;
      let resolved_type = resolve_definition_type_query(&analysis_snapshot, &ns, &def)
        .map_err(|err| RenameError::invalid_target(&opts.target, err))?
        .0;
      let struct_def = resolved_type
        .resolve_to_struct()
        .ok_or_else(|| RenameError::invalid_target(&opts.target, format!("Definition `{ns}/{def}` is not a `defstruct`.")))?;
      if struct_def.fields.iter().any(|f| f.ref_str() == new_field) {
        return Err(RenameError::collision(
          &format!("{ns}/{def}:{field}"),
          format!("Name collision: struct `{ns}/{def}` already has a field `:{new_field}`."),
        ));
      }
      apply_struct_field_rename(&mut staged, &analysis_snapshot, &ns, &def, &field, &new_field, &mut edits)?;
      (
        "struct-field".to_owned(),
        format!("{ns}/{def}:{field}"),
        format!("{ns}/{def}:{new_field}"),
      )
    }
    ResolvedRefTarget::EnumVariant { ns, def, variant } => {
      let new_variant = validate_new_member_name(&opts.target, "variant", &variant, &raw_new_name)?;
      let resolved_type = resolve_definition_type_query(&analysis_snapshot, &ns, &def)
        .map_err(|err| RenameError::invalid_target(&opts.target, err))?
        .0;
      let enum_def = resolved_type
        .resolve_to_enum()
        .ok_or_else(|| RenameError::invalid_target(&opts.target, format!("Definition `{ns}/{def}` is not a `defenum`.")))?;
      if enum_def.variants().iter().any(|v| v.tag.ref_str() == new_variant) {
        return Err(RenameError::collision(
          &format!("{ns}/{def}:{variant}"),
          format!("Name collision: enum `{ns}/{def}` already has a variant `:{new_variant}`."),
        ));
      }
      apply_enum_variant_rename(&mut staged, &analysis_snapshot, &ns, &def, &variant, &new_variant, &mut edits)?;
      (
        "enum-variant".to_owned(),
        format!("{ns}/{def}:{variant}"),
        format!("{ns}/{def}:{new_variant}"),
      )
    }
    ResolvedRefTarget::TraitMethod { ns, def, method } => {
      return Err(RenameError::invalid_target(
        &format!("{ns}/{def}:.{method}"),
        format!("Renaming trait method `{ns}/{def}:.{method}` is not yet supported by `calcit edit rename`."),
      ));
    }
  };

  let staged_units = snapshot_scope::snapshot_units(&staged)
    .map_err(|err| RenameError::with_code("E_APPLY_RENDER_ERROR", Some(from_label.clone()), err))?;
  let touched = snapshot_scope::changed_units(&original_units, &staged_units);
  if let Some(guarded) = &guarded_units {
    let unguarded = touched.iter().filter(|unit| !guarded.contains(*unit)).cloned().collect::<Vec<_>>();
    if !unguarded.is_empty() {
      return Err(RenameError::with_code(
        "E_SCOPED_REVISION_CONFLICT",
        Some(from_label),
        format!(
          "Definition conflict: `edit rename` also changes {}, which the scoped revision does not cover. Re-run `--dry-run` and review the new plan. No changes were written.",
          unguarded.join(", ")
        ),
      ));
    }
  }
  let scoped_revision = Some(snapshot_scope::scoped_revision(&original_units, &touched));
  let touched_definitions: Vec<String> = touched.iter().filter_map(|u| u.strip_prefix("def:").map(str::to_owned)).collect();

  let shebang = calcit_core::util::string::extract_shebang(&original_content);
  let rendered_content = calcit_core::util::string::with_preserved_shebang(
    shebang,
    render_snapshot_content(&staged).map_err(|err| RenameError::with_code("E_APPLY_RENDER_ERROR", Some(from_label.clone()), err))?,
  );
  let new_revision = snapshot_content_revision(&rendered_content);
  let changed = original_content != rendered_content;

  let verify_options = ApplyVerifyOptions {
    verify: opts.verify,
    verify_tests: opts.verify_tests,
  };
  let verification = if verify_options.enabled() {
    let report = verify_staged_snapshot(&staged, snapshot_file, &touched, verify_options)
      .map_err(|err| RenameError::with_code("E_RENAME_VERIFY_FAILED", Some(from_label.clone()), err))?;
    if !report.passed() {
      return Err(RenameError::verify_failed(snapshot_file, previous_revision, opts.dry_run, report));
    }
    Some(report)
  } else {
    None
  };

  if !opts.dry_run && changed {
    let current_content = fs::read_to_string(snapshot_file).map_err(|err| {
      RenameError::with_code(
        "E_APPLY_IO_ERROR",
        Some(from_label.clone()),
        format!("Failed to re-read snapshot '{snapshot_file}': {err}"),
      )
    })?;
    let current_revision = snapshot_content_revision(&current_content);
    if current_revision != previous_revision {
      return Err(RenameError::revision_mismatch(
        &previous_revision,
        &current_revision,
        format!(
          "Snapshot changed while `edit rename` was running: started at '{previous_revision}', now '{current_revision}'. No changes were written."
        ),
      ));
    }
    calcit_core::util::atomic_write::write_snapshot(snapshot_file, rendered_content.as_bytes())
      .map_err(|err| RenameError::with_code("E_APPLY_IO_ERROR", Some(from_label.clone()), err))?;
  }

  Ok(RenameReport {
    schema_version: 1,
    command: "edit.rename",
    dry_run: opts.dry_run,
    changed,
    target_kind,
    from: from_label,
    to: to_label,
    previous_revision,
    new_revision,
    scoped_revision,
    edits_count: edits.len(),
    touched_definitions,
    edits,
    verification,
  })
}

fn emit_structured_error(output_format: StructuredOutputFormat, error: &RenameError) {
  match output_format {
    StructuredOutputFormat::Json => {
      if let Ok(json) = serde_json::to_string(&error.payload) {
        println!("{json}");
      }
    }
    StructuredOutputFormat::Edn => {
      if let Ok(value) = serde_json::to_value(&error.payload)
        && let Ok(edn) = format_json_value_as_edn(&value)
      {
        println!("{edn}");
      }
    }
    StructuredOutputFormat::Human => {
      if let Some(verification) = &error.payload.verification {
        println!("# Edit rename (rolled back)\n");
        print_human_verification(verification);
      }
    }
  }
}

pub(super) fn handle_rename(opts: &EditRenameCommand, snapshot_file: &str) -> Result<(), String> {
  let output_format = StructuredOutputFormat::parse(&opts.format, "edit rename")?;
  let _structured_guard = super::super::common::StructuredMutationOutputGuard::new(output_format != StructuredOutputFormat::Human);
  let _program_output_guard = crate::ProgramOutputGuard::new(output_format != StructuredOutputFormat::Human, false);

  let report = match run_semantic_rename(opts, snapshot_file) {
    Ok(report) => report,
    Err(error) => {
      emit_structured_error(output_format, &error);
      return Err(format!("[{}] {}", error.payload.code, error.payload.message));
    }
  };

  match output_format {
    StructuredOutputFormat::Json => {
      println!(
        "{}",
        serde_json::to_string(&report).map_err(|err| format!("Failed to serialize edit rename result: {err}"))?
      );
    }
    StructuredOutputFormat::Edn => {
      let value = serde_json::to_value(&report).map_err(|err| format!("Failed to encode edit rename result: {err}"))?;
      println!("{}", format_json_value_as_edn(&value)?);
    }
    StructuredOutputFormat::Human => {
      println!(
        "{} Renamed `{}` -> `{}` (`{}`)",
        "✓".green(),
        report.from.cyan(),
        report.to.cyan(),
        report.target_kind
      );
      println!("- mode: `{}`", if report.dry_run { "dry-run" } else { "apply" });
      println!("- previous revision: `{}`", report.previous_revision);
      println!("- new revision: `{}`", report.new_revision);
      if let Some(scoped) = &report.scoped_revision {
        println!("- scoped revision: `{scoped}`");
      }
      println!(
        "- edits: `{}` across {} definition(s)",
        report.edits_count,
        report.touched_definitions.len()
      );
      if let Some(verification) = &report.verification {
        print_human_verification(verification);
      }
      for edit in &report.edits {
        println!(
          "  {} [{}] `{}` ({}): `{}` -> `{}`",
          "•".green(),
          edit.kind,
          edit.location.cyan(),
          edit.path,
          edit.from,
          edit.to
        );
      }
    }
  }

  Ok(())
}
