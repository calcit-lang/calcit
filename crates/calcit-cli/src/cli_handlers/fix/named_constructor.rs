//! Named struct and enum constructor migration rules.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NominalKind {
  Enum,
  Struct,
}

impl NominalKind {
  fn definition_head(self) -> &'static str {
    match self {
      Self::Enum => "defenum",
      Self::Struct => "defstruct",
    }
  }

  fn legacy_head(self) -> &'static str {
    match self {
      Self::Enum => "%::",
      Self::Struct => "%{}",
    }
  }

  pub(super) fn rule_id(self) -> &'static str {
    match self {
      Self::Enum => NAMED_ENUM_CONSTRUCTOR_RULE,
      Self::Struct => NAMED_STRUCT_CONSTRUCTOR_RULE,
    }
  }

  fn diagnostic_code(self) -> &'static str {
    match self {
      Self::Enum => NAMED_ENUM_CONSTRUCTOR_DIAGNOSTIC,
      Self::Struct => NAMED_STRUCT_CONSTRUCTOR_DIAGNOSTIC,
    }
  }

  fn display_name(self) -> &'static str {
    match self {
      Self::Enum => "enum",
      Self::Struct => "struct",
    }
  }
}

/// Rewrite legacy prototype constructors only when the prototype resolves to a project nominal definition.
pub(super) fn plan_named_constructor_fixes(
  snapshot: &Snapshot,
  snapshot_file: &str,
  selected_definitions: &[(String, String)],
  kinds: &[NominalKind],
  compose_redundant_do: bool,
  compose_single_expression_do: bool,
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = Vec::new();
  for (namespace, definition) in selected_definitions {
    select_definition_entry_context(namespace, definition);
    let entry = snapshot_definition_entry(snapshot, namespace, definition, "Selected")?;
    suggestions.extend(plan_named_constructor_source(
      snapshot,
      snapshot_file,
      (namespace, definition),
      &entry.code,
      kinds,
      (compose_redundant_do, compose_single_expression_do),
    )?);
  }
  Ok(suggestions)
}

/// Share nominal resolution and field completeness with source-origin checks for attached constructors.
///
/// Constructors in executable code are proven by the compiler usage trace. A quasiquote template is
/// not compiled until each expansion, so a template constructor is proven statically instead: its
/// namespace-qualified prototype resolves through the macro namespace, the same way the expanded
/// symbol resolves at every expansion site. An unqualified template prototype can be captured by a
/// local at an expansion site, so it is reported for review.
pub(super) fn plan_named_constructor_source(
  snapshot: &Snapshot,
  snapshot_file: &str,
  owner: (&str, &str),
  source: &Cirru,
  kinds: &[NominalKind],
  compose_do: (bool, bool),
) -> Result<Vec<FixSuggestion>, String> {
  let (namespace, definition) = owner;
  let (compose_redundant_do, compose_single_expression_do) = compose_do;
  let mut suggestions = Vec::new();
  let mut shadowed = HashSet::new();
  collect_potential_local_bindings(source, &mut shadowed);
  let scope = ConstructorScope {
    snapshot,
    namespace,
    shadowed: &shadowed,
    kinds,
    macro_body: list_head(source) == Some("defmacro"),
  };
  let mut paths = Vec::new();
  collect_named_constructor_paths(source, &mut Vec::new(), 0, &mut paths, &scope);
  paths.sort();
  if paths.is_empty() {
    return Ok(suggestions);
  }
  let usages = if paths.iter().any(|(_, depth)| *depth == 0) {
    let parsed = code_to_calcit(source, namespace, definition, vec![])?;
    runner::preprocess::trace_source_usages(&parsed, namespace, definition, &RefCell::new(Vec::new()), &CallStackList::default())
      .map_err(|error| error.msg)?
  } else {
    Vec::new()
  };
  let all_paths = paths;
  let targets = all_paths
    .iter()
    .filter(|(path, _)| {
      !all_paths
        .iter()
        .any(|(other, _)| other.len() < path.len() && path.starts_with(other))
    })
    .cloned()
    .collect::<Vec<_>>();
  for (target_path, target_depth) in targets {
    let original_node = navigate_to_path(source, &target_path)?;
    let Cirru::List(items) = &original_node else {
      continue;
    };
    let Some(kind) = scope.legacy_kind(items) else {
      continue;
    };
    let nested = all_paths
      .iter()
      .filter(|(path, _)| path.starts_with(&target_path))
      .collect::<Vec<_>>();
    let unqualified_template = nested.iter().any(|(path, depth)| {
      *depth == 1
        && navigate_to_path(source, path)
          .ok()
          .and_then(|node| match node {
            Cirru::List(parts) => parts.get(1).and_then(leaf_value).map(|prototype| !prototype.contains('/')),
            Cirru::Leaf(_) => None,
          })
          .unwrap_or(true)
    });
    let proven = !unqualified_template
      && nested.iter().all(|(path, depth)| {
        let Ok(Cirru::List(parts)) = navigate_to_path(source, path) else {
          return false;
        };
        let Some(kind) = scope.legacy_kind(&parts) else {
          return false;
        };
        if *depth == 1 {
          // Resolution and field completeness were checked against the macro namespace.
          return true;
        }
        let Some(prototype) = parts.get(1).and_then(leaf_value) else {
          return false;
        };
        let Some((target_ns, target_def)) = resolve_nominal_target(snapshot, namespace, prototype, kind) else {
          return false;
        };
        let mut prototype_path = path.clone();
        prototype_path.push(1);
        let matching = usages
          .iter()
          .filter(|usage| {
            usage.location.as_ref().is_some_and(|location| {
              location.ns.as_ref() == namespace
                && location.def.as_ref() == definition
                && location
                  .coord
                  .iter()
                  .map(|index| usize::from(*index))
                  .eq(prototype_path.iter().copied())
            })
          })
          .collect::<Vec<_>>();
        !matching.is_empty()
          && matching.iter().all(|usage| {
            usage.target_ns.as_ref() == target_ns
              && usage.target_def.as_ref() == target_def
              && usage
                .macro_origin
                .iter()
                .all(|origin| preserves_nominal_method_call_through_macro(origin))
          })
      });
    let replacement_node = rewrite_named_constructor_tree(
      &original_node,
      target_depth,
      &scope,
      compose_redundant_do,
      compose_single_expression_do,
    );
    let original_code = original_node
      .format_one_liner()
      .map_err(|error| format!("Failed to format constructor source at {namespace}/{definition}: {error}"))?;
    let replacement_code = replacement_node
      .format_one_liner()
      .map_err(|error| format!("Failed to format constructor replacement at {namespace}/{definition}: {error}"))?;
    let prototype = items.get(1).and_then(leaf_value).unwrap_or("<unknown>");
    let origin_kind = if target_depth == 1 {
      "macro-namespace-resolved-template-constructor"
    } else {
      "compiler-resolved-nominal-constructor"
    };
    suggestions.push(FixSuggestion {
      rule_id: kind.rule_id(),
      diagnostic_code: kind.diagnostic_code(),
      semantic_layer: "surface",
      source_file: snapshot_file.to_owned(),
      definition: format!("{namespace}/{definition}"),
      path: format!("code{}", format_path(&target_path)),
      fingerprint: node_fingerprint(&original_node),
      origin_chain: vec![serde_json::json!({"kind": origin_kind, "proven": proven})],
      original: quoted_json(&original_node),
      replacement: proven.then(|| quoted_json(&replacement_node)),
      applicability: if proven { "machine-applicable" } else { "requires-review" },
      message: if proven {
        format!(
          "Replace legacy `{}` {} construction with the directly callable `{prototype}` constructor.",
          kind.legacy_head(),
          kind.display_name()
        )
      } else if unqualified_template {
        "An unqualified prototype in a quasiquote template resolves at each expansion site, where a local may capture it; qualify the prototype with its namespace or review the macro users.".to_owned()
      } else {
        "Cannot prove the constructor prototype and executable macro origin; retain this source region for review.".to_owned()
      },
      target_path,
      operation: proven.then_some(FixOperation::ReplaceNode {
        original: original_code,
        replacement: replacement_code,
      }),
    });
  }
  Ok(suggestions)
}

/// Resolution context shared by legacy nominal constructor collection and rewriting.
pub(super) struct ConstructorScope<'a> {
  pub(super) snapshot: &'a Snapshot,
  pub(super) namespace: &'a str,
  pub(super) shadowed: &'a HashSet<String>,
  pub(super) kinds: &'a [NominalKind],
  /// A `defmacro` body runs at expansion time; only its quasiquote templates are migrated.
  pub(super) macro_body: bool,
}

impl ConstructorScope<'_> {
  fn legacy_kind(&self, items: &[Cirru]) -> Option<NominalKind> {
    legacy_constructor_kind(items, self.snapshot, self.namespace, self.shadowed, self.kinds)
  }

  /// Depth 0 is executable code and depth 1 is a quasiquote template outside any unquote.
  fn migrates_at(&self, depth: usize) -> bool {
    depth == 1 || (depth == 0 && !self.macro_body)
  }

  /// Quasiquote depth of a list's children. `None` marks quoted data, nested templates and nested
  /// macros, which stay unchanged.
  fn child_depth(&self, items: &[Cirru], depth: usize, is_root: bool) -> Option<usize> {
    match items.first().and_then(leaf_value) {
      Some("quote" | "cirru-quote" | ";") => None,
      Some("defmacro") if !(is_root && self.macro_body) => None,
      Some("quasiquote") => (depth == 0).then_some(1),
      Some("~" | "~@") => depth.checked_sub(1),
      _ => Some(depth),
    }
  }
}

/// Collect legacy constructor calls in executable code and quasiquote templates while preserving
/// quoted data and rejecting unresolved or shadowed prototypes.
pub(super) fn collect_named_constructor_paths(
  node: &Cirru,
  path: &mut Vec<usize>,
  depth: usize,
  output: &mut Vec<(Vec<usize>, usize)>,
  scope: &ConstructorScope,
) {
  let Cirru::List(items) = node else {
    return;
  };
  let Some(child_depth) = scope.child_depth(items, depth, path.is_empty()) else {
    return;
  };
  if scope.migrates_at(depth) && scope.legacy_kind(items).is_some() {
    output.push((path.clone(), depth));
  }
  for (index, child) in items.iter().enumerate() {
    path.push(index);
    collect_named_constructor_paths(child, path, child_depth, output, scope);
    path.pop();
  }
}

pub(super) fn legacy_constructor_kind(
  items: &[Cirru],
  snapshot: &Snapshot,
  namespace: &str,
  shadowed: &HashSet<String>,
  kinds: &[NominalKind],
) -> Option<NominalKind> {
  let head = items.first().and_then(leaf_value)?;
  let prototype = items.get(1).and_then(leaf_value)?;
  kinds.iter().copied().find(|kind| {
    let target = resolve_nominal_target(snapshot, namespace, prototype, *kind);
    head == kind.legacy_head()
      && !prototype.starts_with('_')
      && !prototype_is_shadowed(prototype, shadowed)
      && target.is_some()
      && (*kind != NominalKind::Struct
        || target.is_some_and(|(target_ns, target_def)| struct_fields_are_complete(snapshot, &target_ns, &target_def, items)))
      && legacy_constructor_replacement(items, *kind).is_some()
  })
}

/// Recursively compose selected constructor and redundant-body rewrites inside one guarded replacement.
/// `depth` is the quasiquote depth of `node`; template code keeps its `do` structure.
pub(super) fn rewrite_named_constructor_tree(
  node: &Cirru,
  depth: usize,
  scope: &ConstructorScope,
  compose_redundant_do: bool,
  compose_single_expression_do: bool,
) -> Cirru {
  let Cirru::List(items) = node else {
    return node.clone();
  };
  let Some(child_depth) = scope.child_depth(items, depth, false) else {
    return node.clone();
  };
  let rewritten_items = items
    .iter()
    .map(|item| rewrite_named_constructor_tree(item, child_depth, scope, compose_redundant_do, compose_single_expression_do))
    .collect::<Vec<_>>();
  let rewritten_node = match scope.legacy_kind(items) {
    Some(kind) if scope.migrates_at(depth) => {
      legacy_constructor_replacement(&rewritten_items, kind).unwrap_or(Cirru::List(rewritten_items))
    }
    _ => Cirru::List(rewritten_items),
  };
  if depth != 0 {
    return rewritten_node;
  }
  let rewritten_node = if compose_redundant_do {
    splice_redundant_do_children(rewritten_node)
  } else {
    rewritten_node
  };
  if compose_single_expression_do {
    unwrap_single_expression_do(rewritten_node)
  } else {
    rewritten_node
  }
}

/// Convert one validated legacy constructor node to direct surface syntax.
pub(super) fn legacy_constructor_replacement(items: &[Cirru], kind: NominalKind) -> Option<Cirru> {
  let prototype = items.get(1)?.clone();
  match kind {
    NominalKind::Enum => Some(Cirru::List(items.iter().skip(1).cloned().collect())),
    NominalKind::Struct => {
      let mut replacement = vec![prototype];
      for field in items.iter().skip(2) {
        let Cirru::List(pair) = field else {
          return None;
        };
        if pair.len() != 2 || !pair.first().and_then(leaf_value).is_some_and(|key| key.starts_with(':')) {
          return None;
        }
        replacement.extend(pair.iter().cloned());
      }
      Some(Cirru::List(replacement))
    }
  }
}

/// Reject bare nominal names that may resolve to a local binding instead of a definition.
pub(super) fn prototype_is_shadowed(prototype: &str, shadowed: &HashSet<String>) -> bool {
  if prototype.contains('/') {
    false
  } else {
    shadowed.contains(prototype)
  }
}

/// Resolve a nominal prototype to its exact editable project definition, or to a `calcit.core`
/// enum that no local definition or import shadows.
pub(super) fn resolve_nominal_target(snapshot: &Snapshot, at_ns: &str, prototype: &str, kind: NominalKind) -> Option<(String, String)> {
  let target = if let Some((prefix, definition)) = prototype.rsplit_once('/') {
    let namespace = if snapshot.files.contains_key(prefix) || prefix == CORE_NS {
      prefix.to_owned()
    } else {
      let namespace =
        program::lookup_ns_target_in_import(at_ns, prefix).or_else(|| program::lookup_default_target_in_import(at_ns, prefix))?;
      namespace.to_string()
    };
    (namespace, definition.to_owned())
  } else if nominal_definition_matches(snapshot, at_ns, prototype, kind) {
    return Some((at_ns.to_owned(), prototype.to_owned()));
  } else if let Some(target) = imported_definition_target(at_ns, prototype) {
    target
  } else if core_nominal_type_is_unshadowed(snapshot, at_ns, prototype, &HashSet::new()) {
    (CORE_NS.to_owned(), prototype.to_owned())
  } else {
    return None;
  };
  if target.0 == CORE_NS && !snapshot.files.contains_key(CORE_NS) {
    return (kind == NominalKind::Enum && core_enum_names().contains(&target.1)).then_some(target);
  }
  nominal_definition_matches(snapshot, &target.0, &target.1, kind).then_some(target)
}

pub(super) const CORE_NS: &str = "calcit.core";

/// Enums that `calcit.core` declares with `defenum`, read once from the embedded core snapshot.
/// Core wraps most of them as `def Name (impl-traits (defenum Name ...) ...)`.
pub(super) fn core_enum_names() -> &'static HashSet<String> {
  static NAMES: std::sync::LazyLock<HashSet<String>> = std::sync::LazyLock::new(|| {
    calcit_core::core_snapshot()
      .ok()
      .and_then(|core| {
        core.files.get(CORE_NS).map(|file| {
          file
            .defs
            .iter()
            .filter(|(name, entry)| declares_enum(&entry.code, name))
            .map(|(name, _)| name.to_owned())
            .collect()
        })
      })
      .unwrap_or_default()
  });
  &NAMES
}

/// Whether a definition body evaluates `defenum <name>`, looking through wrapping forms but not quoted data.
pub(super) fn declares_enum(code: &Cirru, name: &str) -> bool {
  let Cirru::List(items) = code else {
    return false;
  };
  match items.first().and_then(leaf_value) {
    Some("quote" | "quasiquote" | "defmacro" | "defn" | "fn") => false,
    Some("defenum") => items.get(1).and_then(leaf_value) == Some(name),
    _ => items.iter().any(|item| declares_enum(item, name)),
  }
}

/// Resolve a referred local import name without losing a renamed target definition.
pub(super) fn imported_definition_target(at_ns: &str, local_name: &str) -> Option<(String, String)> {
  let program_data = program::PROGRAM_CODE_DATA.read().ok()?;
  let rule = program_data.get(at_ns)?.import_map.get(local_name)?;
  match rule.as_ref() {
    program::ImportRule::NsReferDef(namespace, definition) => Some((namespace.to_string(), definition.to_string())),
    program::ImportRule::NsAs(_) | program::ImportRule::NsDefault(_) => None,
  }
}

/// Check that a project definition has the expected nominal declaration kind.
pub(super) fn nominal_definition_matches(snapshot: &Snapshot, namespace: &str, definition: &str, kind: NominalKind) -> bool {
  snapshot
    .files
    .get(namespace)
    .and_then(|file| file.defs.get(definition))
    .is_some_and(|entry| list_head(&entry.code) == Some(kind.definition_head()))
}

/// Require every declared Struct field exactly once before flattening legacy field pairs.
pub(super) fn struct_fields_are_complete(snapshot: &Snapshot, namespace: &str, definition: &str, constructor: &[Cirru]) -> bool {
  let Some(Cirru::List(definition_items)) = snapshot
    .files
    .get(namespace)
    .and_then(|file| file.defs.get(definition))
    .map(|entry| &entry.code)
  else {
    return false;
  };
  let declared = definition_items
    .iter()
    .skip(2)
    .filter_map(|field| match field {
      Cirru::List(pair) if pair.len() >= 2 => pair.first().and_then(leaf_value).filter(|name| name.starts_with(':')),
      _ => None,
    })
    .collect::<HashSet<_>>();
  let mut provided = HashSet::new();
  for field in constructor.iter().skip(2) {
    let Some(name) = (match field {
      Cirru::List(pair) if pair.len() == 2 => pair.first().and_then(leaf_value).filter(|name| name.starts_with(':')),
      _ => None,
    }) else {
      return false;
    };
    if !provided.insert(name) {
      return false;
    }
  }
  provided == declared
}
