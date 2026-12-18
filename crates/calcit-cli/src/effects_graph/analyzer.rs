use std::collections::{HashMap, HashSet};

use calcit_core::builtins;
use calcit_core::calcit::{Calcit, CalcitFnArgs, CalcitLocal, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, MethodKind};
use calcit_core::program::{ImportRule, PROGRAM_CODE_DATA};
use calcit_core::runner::preprocess::tags_to_effect_kinds;
use cirru_edn::EdnTag;
use cirru_parser::Cirru;

use super::render::infer_package_root;
use super::schema::{enrich_atom_def_state, finalize_schema_hint, format_type_hint, lookup_atom_schema, summarize_init_expr};
use super::{
  EffectItem, EffectsGraphConfig, EffectsGraphDetail, EffectsGraphDisplayMeta, EffectsGraphNode, EffectsGraphResult, EffectsGraphStats,
  StateItem, TransformInfo, UNKNOWN_EFFECT_KIND, count_subgraph_nodes, format_control_summary, is_meaningful_call_target,
  prune_tree_by_ns_prefix,
};

/// Effect tags for core syntax forms without a Snapshot entry.
pub(super) const HIDDEN_CORE_SYNTAX_TAGS: &[(CalcitSyntax, &[&str])] = &[
  (CalcitSyntax::DefWasmExport, &[]),
  (CalcitSyntax::DefWasmImport, &[]),
  (CalcitSyntax::JsCast, &[]),
  (CalcitSyntax::TryJsCast, &[]),
  (CalcitSyntax::ParseCirruEdnAs, &[]),
  (CalcitSyntax::AnyBox, &[]),
  (CalcitSyntax::AnyDowncast, &[]),
  (CalcitSyntax::AssertTraits, &["control"]),
  (CalcitSyntax::DynBox, &[]),
  (CalcitSyntax::Match, &[]),
];

/// Effect declarations for core definitions, syntax forms and methods.
pub(super) struct TagIndex {
  core: HashMap<String, HashSet<EdnTag>>,
  /// Method name (without the leading `.`) to the union of effect kinds of every core
  /// implementation; `unknown` when an implementation names a definition outside core.
  pub(super) core_methods: HashMap<String, Vec<String>>,
}

impl TagIndex {
  pub(super) fn load() -> Result<Self, String> {
    let snapshot = calcit_core::load_core_snapshot()?;
    let mut core = HashMap::new();
    let mut method_impls: Vec<(String, Option<String>)> = vec![];
    if let Some(file) = snapshot.files.get("calcit.core") {
      for (def, entry) in &file.defs {
        core.insert(def.clone(), entry.tags.clone());
        collect_core_method_impls(&entry.code, def, &mut method_impls);
      }
    }
    if let Some(file) = snapshot.files.get("calcit.internal") {
      for (def, entry) in &file.defs {
        core.insert(format!("internal/{def}"), entry.tags.clone());
      }
    }
    for (syntax, tags) in HIDDEN_CORE_SYNTAX_TAGS {
      let name = syntax.to_string();
      core
        .entry(name)
        .or_insert_with(|| tags.iter().map(|tag| EdnTag::new(*tag)).collect());
    }
    for proc in CalcitProc::COMPILER_INTERNAL_PROCS {
      core.entry(proc.as_ref().to_owned()).or_default();
    }

    let mut core_methods: HashMap<String, Vec<String>> = HashMap::new();
    for (method, implementation) in method_impls {
      let kinds = match implementation.as_deref().and_then(|name| core.get(name)) {
        Some(tags) => tags_to_effect_kinds(tags),
        None => vec![UNKNOWN_EFFECT_KIND.to_string()],
      };
      let entry = core_methods.entry(method).or_default();
      entry.extend(kinds);
      entry.sort();
      entry.dedup();
    }
    Ok(TagIndex { core, core_methods })
  }

  pub(super) fn tags_for(&self, name: &str) -> Option<&HashSet<EdnTag>> {
    self.core.get(name)
  }
}

/// Collect `(method, implementation)` pairs from core impl tables:
/// `defimpl Name Trait (.method impl) ...` and `&impl::new Name (:: :method impl) ...`.
/// An inline implementation (e.g. `(:: :empty? $ defn &enum:empty?-impl ...)`) belongs to the
/// enclosing core definition `owner` and inherits its tags.
fn collect_core_method_impls(code: &Cirru, owner: &str, out: &mut Vec<(String, Option<String>)>) {
  let Cirru::List(items) = code else {
    return;
  };
  let leaf = |node: &Cirru| match node {
    Cirru::Leaf(text) => Some(text.to_string()),
    Cirru::List(_) => None,
  };
  match items.first().and_then(leaf).as_deref() {
    Some("defimpl") => {
      for pair in items.iter().skip(3) {
        if let Cirru::List(pair) = pair
          && let [key, value] = pair.as_slice()
          && let Some(method) = leaf(key).as_deref().and_then(|text| text.strip_prefix('.')).map(str::to_owned)
        {
          out.push((method, leaf(value).or_else(|| Some(owner.to_string()))));
        }
      }
    }
    Some("&impl::new") => {
      for pair in items.iter().skip(2) {
        if let Cirru::List(pair) = pair
          && let [head, key, value] = pair.as_slice()
          && leaf(head).as_deref() == Some("::")
          && let Some(method) = leaf(key).as_deref().and_then(|text| text.strip_prefix(':')).map(str::to_owned)
          && method != "&associated-types"
        {
          out.push((method, leaf(value).or_else(|| Some(owner.to_string()))));
        }
      }
    }
    _ => {}
  }
  for item in items {
    collect_core_method_impls(item, owner, out);
  }
}

/// Method names implemented outside `calcit.core` (project and module `defimpl` / `&impl::new`).
/// A call to one of these methods may dispatch to code whose effects are not declared at the
/// call site, so it is reported as `unknown`.
fn collect_program_method_names() -> HashSet<String> {
  let mut names = HashSet::new();
  let Ok(program_code) = PROGRAM_CODE_DATA.read() else {
    return names;
  };
  for (ns, file) in program_code.iter() {
    if ns.as_ref() == "calcit.core" {
      continue;
    }
    for entry in file.defs.values() {
      collect_program_methods_in(&entry.code, &mut names);
    }
  }
  names
}

fn collect_program_methods_in(code: &Calcit, names: &mut HashSet<String>) {
  match code {
    Calcit::List(list) => {
      let head = list.first().and_then(extract_symbol_name);
      match head.as_deref() {
        Some("defimpl") => {
          for pair in list.iter().skip(3) {
            if let Calcit::List(pair) = pair
              && let Some(Calcit::Method(name, _)) = pair.first()
            {
              names.insert(name.to_string());
            }
          }
        }
        Some("&impl::new") => {
          for pair in list.iter().skip(2) {
            if let Calcit::List(pair) = pair
              && let Some(Calcit::Tag(tag)) = pair.get(1)
            {
              names.insert(tag.ref_str().to_string());
            }
          }
        }
        _ => {}
      }
      for item in list.iter() {
        collect_program_methods_in(item, names);
      }
    }
    Calcit::Fn { info, .. } => {
      for expr in info.body.iter() {
        collect_program_methods_in(expr, names);
      }
    }
    Calcit::Macro { info, .. } => {
      for expr in info.body.iter() {
        collect_program_methods_in(expr, names);
      }
    }
    _ => {}
  }
}

struct DefAnalysis {
  /// Lexical scopes entered while walking. Each `defn` / `defmacro` / `fn` pushes its parameters
  /// (`true`); each binding form pushes the names it binds (`false`), shadowing outer parameters.
  /// Calling a parameter calls a function value supplied by the caller, whose effects are `unknown`.
  scopes: Vec<HashMap<String, bool>>,
  state: Vec<StateItem>,
  effects: HashMap<String, EffectItem>,
  transform: TransformInfo,
  /// Effect kinds declared by `:tags` on project/module definitions this one calls, keyed by `ns/def`.
  declared: HashMap<String, Vec<String>>,
}

pub struct EffectsGraphAnalyzer {
  config: EffectsGraphConfig,
  tag_index: TagIndex,
  program_methods: HashSet<String>,
  visited: HashSet<String>,
  expanded: HashMap<String, bool>,
  reachable: HashSet<String>,
  max_depth: usize,
  total_effect_sites: usize,
  total_state_items: usize,
}

impl EffectsGraphAnalyzer {
  pub fn new(config: EffectsGraphConfig) -> Result<Self, String> {
    Ok(EffectsGraphAnalyzer {
      config,
      tag_index: TagIndex::load()?,
      program_methods: collect_program_method_names(),
      visited: HashSet::new(),
      expanded: HashMap::new(),
      reachable: HashSet::new(),
      max_depth: 0,
      total_effect_sites: 0,
      total_state_items: 0,
    })
  }

  pub fn analyze(&mut self, entry_ns: &str, entry_def: &str) -> Result<EffectsGraphResult, String> {
    let entry = format!("{entry_ns}/{entry_def}");
    let mut tree = self.build_node(entry_ns, entry_def, 0)?;
    if let Some(ref prefix) = self.config.ns_prefix {
      tree = prune_tree_by_ns_prefix(tree, prefix);
    }

    let subgraph_count = count_subgraph_nodes(&tree);

    let stats = EffectsGraphStats {
      reachable_count: self.reachable.len(),
      effect_sites: self.total_effect_sites,
      state_items: self.total_state_items,
      max_depth: self.max_depth,
      subgraph_count,
    };

    let package_root = infer_package_root(entry_ns, &self.config.ns_prefix);

    let display = EffectsGraphDisplayMeta {
      max_depth_limit: self.config.max_depth,
      detail: match self.config.detail {
        EffectsGraphDetail::Full => "full".into(),
        EffectsGraphDetail::Minimal => "minimal".into(),
        EffectsGraphDetail::Summary => "summary".into(),
      },
      include_core: self.config.include_core,
      ns_prefix: self.config.ns_prefix.clone(),
      package_root,
    };

    Ok(EffectsGraphResult {
      entry,
      tree,
      stats,
      display,
    })
  }

  fn build_node(&mut self, ns: &str, def: &str, depth: usize) -> Result<EffectsGraphNode, String> {
    let fqn = format!("{ns}/{def}");
    if depth > self.max_depth {
      self.max_depth = depth;
    }

    if self.visited.contains(&fqn) {
      return Ok(EffectsGraphNode {
        ns: ns.to_string(),
        def: def.to_string(),
        fqn,
        doc: None,
        source: self.source_type(ns),
        state: vec![],
        transform: TransformInfo::default(),
        effects: vec![],
        children: vec![],
        circular: true,
        seen: false,
        depth_exceeded: false,
      });
    }

    if let Some(&had_children) = self.expanded.get(&fqn) {
      return Ok(EffectsGraphNode {
        ns: ns.to_string(),
        def: def.to_string(),
        fqn,
        doc: None,
        source: self.source_type(ns),
        state: vec![],
        transform: TransformInfo::default(),
        effects: vec![],
        children: vec![],
        circular: false,
        seen: had_children,
        depth_exceeded: false,
      });
    }

    self.visited.insert(fqn.clone());
    self.reachable.insert(fqn.clone());

    let program_code = PROGRAM_CODE_DATA.read().map_err(|e| format!("Failed to read program code: {e}"))?;
    let (code, doc, schema_return) = match program_code.get(ns) {
      Some(file) => match file.defs.get(def) {
        Some(entry) => {
          let doc = if entry.doc.is_empty() { None } else { Some(entry.doc.to_string()) };
          let return_hint = format_type_hint(&entry.schema);
          (Some(entry.code.clone()), doc, return_hint)
        }
        None => (None, None, None),
      },
      None => (None, None, None),
    };

    let mut children = vec![];
    let mut analysis = DefAnalysis {
      scopes: vec![],
      state: vec![],
      effects: HashMap::new(),
      transform: TransformInfo::default(),
      declared: HashMap::new(),
    };

    let depth_exceeded = self.config.max_depth > 0 && depth >= self.config.max_depth;

    if let Some(code) = code {
      let call_refs = extract_call_targets(&code, ns);
      // Effects declared on called project/module definitions are read while the program is locked.
      for (call_ns, call_def) in &call_refs {
        if call_ns == "calcit.core" {
          continue;
        }
        if let Some(entry) = program_code.get(call_ns.as_str()).and_then(|file| file.defs.get(call_def.as_str())) {
          let kinds = tags_to_effect_kinds(&entry.tags.iter().cloned().collect());
          if !kinds.is_empty() {
            analysis.declared.insert(format!("{call_ns}/{call_def}"), kinds);
          }
        }
      }
      // Always analyze the code for state/effects/transform, even at max depth
      self.analyze_code(&code, ns, doc.as_deref(), &mut analysis);
      if def.starts_with('*') {
        enrich_atom_def_state(ns, def, &mut analysis.state);
      }
      if let Some(hint) = schema_return {
        analysis.state.push(StateItem {
          kind: "return".into(),
          name: "return".into(),
          type_hint: Some(hint),
        });
      }

      drop(program_code);

      // Only build children if not at max depth
      if !depth_exceeded {
        for (call_ns, call_def) in call_refs {
          if !self.config.include_core && self.is_core_ns(&call_ns) {
            continue;
          }
          if call_ns == ns && call_def == def {
            continue;
          }
          children.push(self.build_node(&call_ns, &call_def, depth + 1)?);
        }
      }
    } else {
      drop(program_code);
    }

    self.visited.remove(&fqn);
    self.expanded.insert(fqn.clone(), !children.is_empty());

    self.total_effect_sites += analysis.effects.values().map(|e| e.count).sum::<usize>();
    self.total_state_items += analysis.state.len();

    let effects: Vec<EffectItem> = {
      let mut items: Vec<EffectItem> = analysis.effects.into_values().collect();
      items.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.target.cmp(&b.target)));
      items
    };

    Ok(EffectsGraphNode {
      ns: ns.to_string(),
      def: def.to_string(),
      fqn,
      doc,
      source: self.source_type(ns),
      state: analysis.state,
      transform: analysis.transform,
      effects,
      children,
      circular: false,
      seen: false,
      depth_exceeded,
    })
  }

  fn analyze_code(&self, code: &Calcit, current_ns: &str, doc: Option<&str>, out: &mut DefAnalysis) {
    match code {
      Calcit::Fn { info, .. } => {
        extract_fn_params(&info.args, &info.arg_types, &mut out.state);
        for expr in info.body.iter() {
          self.walk_expr(expr, current_ns, out, 0);
        }
        if out.transform.summary.is_empty() {
          out.transform.summary = doc_or_generated_summary(doc, &out.transform.control, &out.transform.calls);
        }
      }
      Calcit::Macro { info, .. } => {
        for expr in info.body.iter() {
          self.walk_expr(expr, current_ns, out, 0);
        }
        if out.transform.summary.is_empty() {
          out.transform.summary = doc_or_generated_summary(doc, &out.transform.control, &out.transform.calls);
        }
      }
      _ => {
        self.walk_expr(code, current_ns, out, 0);
        if out.transform.summary.is_empty() {
          out.transform.summary = doc_or_generated_summary(doc, &out.transform.control, &out.transform.calls);
        }
      }
    }
  }

  fn walk_expr(&self, code: &Calcit, current_ns: &str, out: &mut DefAnalysis, depth: usize) {
    if let Calcit::List(list) = code {
      // A parameter list is not a call; its names form a new scope for the body.
      let args_index = list.first().and_then(fn_form_args_index);
      let binding = list.first().and_then(binding_form_kind);
      let mut pushed_scope = false;
      if let Some(Calcit::List(args)) = args_index.and_then(|index| list.get(index)) {
        let mut scope = HashMap::new();
        collect_bound_names(&Calcit::List(args.clone()), true, &mut scope);
        out.scopes.push(scope);
        pushed_scope = true;
      }
      // `(receiver .method args)` is a method call on `receiver`, not a call of `receiver`.
      let call_head = match (list.first(), list.get(1)) {
        (Some(first), Some(method @ Calcit::Method(..))) if !matches!(first, Calcit::Method(..)) => Some(method),
        (first, _) => first,
      };
      if let Some(head) = call_head {
        self.inspect_call_head(head, Some(list), current_ns, out);
        if depth < 3 {
          record_control_head(head, &mut out.transform.control);
        }
      }
      // Binding pairs such as `(x value)` in `let` / `loop` / `&let` are not calls either;
      // only their values are walked, and the bound names shadow outer parameters in the body.
      let bindings_index = binding.as_ref().map(|_| 1);
      // Clauses such as `(pattern body)` in `case` / `match` / `cond` are not calls; walk their parts.
      let clauses_from = list.first().and_then(clause_form_start);
      for (index, item) in list.iter().enumerate() {
        if Some(index) == args_index {
          continue;
        }
        if Some(index) == bindings_index
          && let Some(kind) = &binding
        {
          let mut scope = HashMap::new();
          match kind {
            // `let[] (a b) value`: names only, the value comes next.
            BindingForm::Destructure => {
              collect_bound_names(item, false, &mut scope);
            }
            BindingForm::Single | BindingForm::Many => {
              let pairs: Vec<&Calcit> = match (kind, item) {
                (BindingForm::Many, Calcit::List(bindings)) => bindings.iter().collect(),
                _ => vec![item],
              };
              for pair in pairs {
                if let Calcit::List(pair) = pair {
                  for value in pair.iter().skip(1) {
                    self.walk_expr(value, current_ns, out, depth + 1);
                  }
                  if let Some(name) = pair.first() {
                    collect_bound_names(name, false, &mut scope);
                  }
                }
              }
            }
          }
          out.scopes.push(scope);
          pushed_scope = true;
          continue;
        }
        if clauses_from.is_some_and(|start| index >= start)
          && let Calcit::List(clause) = item
        {
          for part in clause.iter() {
            self.walk_expr(part, current_ns, out, depth + 1);
          }
          continue;
        }
        self.walk_expr(item, current_ns, out, depth + 1);
      }
      if pushed_scope {
        out.scopes.pop();
      }
      return;
    }

    match code {
      Calcit::Fn { info, .. } => {
        for expr in info.body.iter() {
          self.walk_expr(expr, current_ns, out, depth);
        }
      }
      Calcit::Macro { info, .. } => {
        for expr in info.body.iter() {
          self.walk_expr(expr, current_ns, out, depth);
        }
      }
      Calcit::Thunk(calcit_core::calcit::CalcitThunk::Code { code, .. }) => {
        self.walk_expr(code, current_ns, out, depth);
      }
      Calcit::Enum(enum_value) => {
        for item in enum_value.extra.iter() {
          self.walk_expr(item, current_ns, out, depth);
        }
      }
      Calcit::Map(map) => {
        for (k, v) in map.iter() {
          self.walk_expr(k, current_ns, out, depth);
          self.walk_expr(v, current_ns, out, depth);
        }
      }
      Calcit::Set(set) => {
        for item in set.iter() {
          self.walk_expr(item, current_ns, out, depth);
        }
      }
      _ => {}
    }
  }

  fn inspect_call_head(&self, head: &Calcit, list: Option<&calcit_core::calcit::CalcitList>, current_ns: &str, out: &mut DefAnalysis) {
    if let Calcit::Symbol { sym, .. } = head
      && out.is_param(sym)
    {
      out.record_effect(UNKNOWN_EFFECT_KIND.to_string(), sym.to_string());
      return;
    }
    let Some(call) = resolve_call_head(head, current_ns) else {
      return;
    };

    if let CallHead::Core(name) = &call
      && is_state_operator(name)
    {
      let target = extract_state_target(list, name);
      record_state_operator(name, &target, list, current_ns, &mut out.state);
      if matches!(name.as_str(), "defref" | "ref" | "reset!" | "swap!" | "deref" | "set!") {
        return;
      }
    }

    let (mut kinds, target) = self.classify_call_head(&call);
    // `fn-type` / `hint-fn` carries type hints in general; only the enclosing function's own schema with
    // `:async true` declares async, the same contract the JavaScript lowering checks.
    if matches!(&call, CallHead::Core(name) if CalcitSyntax::is_fn_type_head(name)) && !list.is_some_and(hint_marks_async) {
      kinds.clear();
    }
    for kind in kinds {
      out.record_effect(kind, target.clone());
    }

    if let Some((call_ns, call_def)) = resolve_def_call(head, current_ns) {
      let fqn = format!("{call_ns}/{call_def}");
      if let Some(kinds) = out.declared.get(&fqn).cloned() {
        for kind in kinds {
          out.record_effect(kind, fqn.clone());
        }
      }
      if !is_meaningful_call_target(&call_ns, &call_def, self.config.include_core) {
        return;
      }
      let target = format!("{call_ns}/{call_def}");
      if !out.transform.calls.contains(&target) {
        out.transform.calls.push(target);
      }
    }
  }

  /// Effect kinds of one call site, derived only from declarations:
  /// core definition tags, registered proc descriptor tags and core impl tables.
  /// Calls into project/module definitions add nothing here unless the callee declares effect
  /// `:tags` (see `DefAnalysis::declared`); the callee body's own effects are reported on its node.
  fn classify_call_head(&self, call: &CallHead) -> (Vec<String>, String) {
    match call {
      CallHead::Core(name) => (classify_call(name, self.tag_index.tags_for(name)), name.clone()),
      CallHead::Registered(name) => (classify_call(name, None), name.clone()),
      CallHead::Def(..) => (vec![], String::new()),
      CallHead::MissingDef(ns, def) => (vec![UNKNOWN_EFFECT_KIND.to_string()], format!("{ns}/{def}")),
      CallHead::JsGlobal(name) => (vec!["interop/js".to_string()], name.clone()),
      CallHead::Method(name, kind) => (self.classify_method(name, kind), method_call_label(name, kind)),
    }
  }

  fn classify_method(&self, name: &str, kind: &MethodKind) -> Vec<String> {
    match kind {
      // Field and tag reads do not dispatch to code.
      MethodKind::Access
      | MethodKind::AccessOptional
      | MethodKind::TagAccess
      | MethodKind::ExternalAccess(_)
      | MethodKind::ExternalGet(_) => {
        vec![]
      }
      MethodKind::InvokeNative | MethodKind::InvokeNativeOptional | MethodKind::ExternalSet(_) | MethodKind::ExternalInvoke(_) => {
        vec!["interop/js".to_string()]
      }
      MethodKind::Invoke(_) => {
        if self.program_methods.contains(name) {
          return vec![UNKNOWN_EFFECT_KIND.to_string()];
        }
        match self.tag_index.core_methods.get(name) {
          Some(kinds) => kinds.clone(),
          None => vec![UNKNOWN_EFFECT_KIND.to_string()],
        }
      }
    }
  }

  fn source_type(&self, ns: &str) -> String {
    if self.is_core_ns(ns) {
      "core".into()
    } else if ns.starts_with("js/") {
      "external".into()
    } else {
      "project".into()
    }
  }

  fn is_core_ns(&self, ns: &str) -> bool {
    ns == "calcit.core" || ns.starts_with("calcit.")
  }
}

fn extract_fn_params(
  args: &CalcitFnArgs,
  arg_types: &[std::sync::Arc<calcit_core::calcit::CalcitTypeAnnotation>],
  state: &mut Vec<StateItem>,
) {
  match args {
    CalcitFnArgs::Args(indices) => {
      for (idx, local_idx) in indices.iter().enumerate() {
        state.push(StateItem {
          kind: "param".into(),
          name: CalcitLocal::read_name(*local_idx),
          type_hint: arg_types.get(idx).map(|t| t.to_string()),
        });
      }
    }
    CalcitFnArgs::MarkedArgs(labels) => {
      let mut arg_idx = 0usize;
      for label in labels {
        if let calcit_core::calcit::CalcitArgLabel::Idx(local_idx) = label {
          state.push(StateItem {
            kind: "param".into(),
            name: label.to_string(),
            type_hint: arg_types.get(arg_idx).map(|t| t.to_string()),
          });
          arg_idx += 1;
          let _ = local_idx;
        }
      }
    }
  }
}

/// A call head resolved without guessing from its spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CallHead {
  /// `calcit.core` definition, builtin proc or syntax.
  Core(String),
  /// Proc registered by the host (platform APIs, dylib bindings).
  Registered(String),
  /// Project or module definition with loaded code; analyzed as its own call-graph node.
  Def(String, String),
  /// Qualified reference whose definition is not loaded.
  MissingDef(String, String),
  /// JavaScript global accessed through the `js/` namespace or a JS default import.
  JsGlobal(String),
  /// Method dispatch `.name`.
  Method(String, MethodKind),
}

impl DefAnalysis {
  /// Whether `name` resolves to a parameter in the innermost scope that binds it.
  fn is_param(&self, name: &str) -> bool {
    self.scopes.iter().rev().find_map(|scope| scope.get(name).copied()).unwrap_or(false)
  }

  fn record_effect(&mut self, kind: String, target: String) {
    let key = format!("{kind}::{target}");
    self
      .effects
      .entry(key)
      .and_modify(|item| item.count += 1)
      .or_insert_with(|| EffectItem { kind, target, count: 1 });
  }
}

/// True when a one-argument `hint-fn` schema marks the enclosing function async.
/// Nested function types (such as an async callback parameter) do not count.
fn hint_marks_async(list: &calcit_core::calcit::CalcitList) -> bool {
  CalcitTypeAnnotation::hint_form_marks_async(&Calcit::List(std::sync::Arc::new(list.clone())))
}

/// Collect symbols bound by a parameter list, a binding name or a destructuring pattern.
fn collect_bound_names(form: &Calcit, is_param: bool, scope: &mut HashMap<String, bool>) {
  match form {
    Calcit::Symbol { sym, .. } if !matches!(sym.as_ref(), "&" | "?" | "[]" | "{}" | ",") => {
      scope.insert(sym.to_string(), is_param);
    }
    Calcit::Local(local) => {
      scope.insert(local.sym.to_string(), is_param);
    }
    Calcit::List(items) => {
      for item in items.iter() {
        collect_bound_names(item, is_param, scope);
      }
    }
    _ => {}
  }
}

fn head_symbol_or_syntax(head: &Calcit) -> Option<String> {
  match head {
    Calcit::Symbol { sym, .. } => Some(sym.to_string()),
    Calcit::Syntax(syntax, _) => Some(syntax.to_string()),
    _ => None,
  }
}

/// Index of the first clause in `case value clauses...`, `match value clauses...` and
/// `cond clauses...` forms.
fn clause_form_start(head: &Calcit) -> Option<usize> {
  match head_symbol_or_syntax(head)?.as_str() {
    "case" | "match" | "tag-match" | "struct-match" => Some(2),
    "cond" => Some(1),
    _ => None,
  }
}

enum BindingForm {
  /// `&let (name value) ...`, `if-let (name value) ...`, `when-let (name value) ...`,
  /// `&doseq (name xs) ...`, `doseq (name xs) ...`
  Single,
  /// `let[] (a b) value ...`
  Destructure,
  /// `let ((name value) ...) ...`, `loop ((name value) ...) ...`
  Many,
}

fn binding_form_kind(head: &Calcit) -> Option<BindingForm> {
  match head_symbol_or_syntax(head)?.as_str() {
    "&let" | "if-let" | "when-let" | "&doseq" | "doseq" => Some(BindingForm::Single),
    "let[]" | "let{}" => Some(BindingForm::Destructure),
    "let" | "loop" => Some(BindingForm::Many),
    _ => None,
  }
}

/// Index of the parameter list in `defn name (args) ...`, `defmacro name (args) ...` and
/// `fn (args) ...` forms.
fn fn_form_args_index(head: &Calcit) -> Option<usize> {
  match head_symbol_or_syntax(head)?.as_str() {
    "defn" | "defmacro" => Some(2),
    "fn" => Some(1),
    _ => None,
  }
}

/// Display a method call with the same prefix the source uses (`.name`, `.!name`, `.?!name`).
fn method_call_label(name: &str, kind: &MethodKind) -> String {
  let prefix = match kind {
    MethodKind::InvokeNative => ".!",
    MethodKind::InvokeNativeOptional => ".?!",
    MethodKind::Access => ".-",
    MethodKind::AccessOptional => ".?-",
    MethodKind::TagAccess => ".:",
    _ => ".",
  };
  format!("{prefix}{name}")
}

fn def_call_head(ns: &str, def: &str) -> CallHead {
  if ns == "calcit.core" {
    return CallHead::Core(def.to_string());
  }
  // JS module imports keep their string namespace, e.g. `(|os :as os)`.
  if let Some(module) = ns.strip_prefix('|').or_else(|| ns.strip_prefix('"')) {
    return CallHead::JsGlobal(format!("{module}/{def}"));
  }
  let loaded = PROGRAM_CODE_DATA
    .read()
    .is_ok_and(|program_code| program_code.get(ns).is_some_and(|file| file.defs.contains_key(def)));
  if loaded {
    CallHead::Def(ns.to_string(), def.to_string())
  } else {
    CallHead::MissingDef(ns.to_string(), def.to_string())
  }
}

/// Resolve a call head to what it refers to. Bare symbols that resolve to nothing are local
/// bindings or parameters (calls through function values), which are not classified.
fn resolve_call_head(head: &Calcit, current_ns: &str) -> Option<CallHead> {
  match head {
    Calcit::Proc(proc) => Some(CallHead::Core(proc.to_string())),
    Calcit::Syntax(syntax, _) => Some(CallHead::Core(syntax.to_string())),
    Calcit::Registered(name) => Some(CallHead::Registered(name.to_string())),
    Calcit::Import(import) => Some(def_call_head(&import.ns, &import.def)),
    Calcit::Method(name, kind) => Some(CallHead::Method(name.to_string(), kind.clone())),
    Calcit::Fn { info, .. } => info
      .def_ref
      .as_ref()
      .map(|def_ref| def_call_head(&def_ref.def_ns, &def_ref.def_name)),
    Calcit::Symbol { sym, .. } => resolve_symbol_head(sym, current_ns),
    _ => None,
  }
}

fn resolve_symbol_head(sym: &str, current_ns: &str) -> Option<CallHead> {
  let program_code = PROGRAM_CODE_DATA.read().ok()?;
  if let Some(file) = program_code.get(current_ns) {
    if file.defs.contains_key(sym) {
      drop(program_code);
      return Some(def_call_head(current_ns, sym));
    }
    if let Some(rule) = file.import_map.get(sym) {
      let rule = rule.clone();
      drop(program_code);
      return match &*rule {
        ImportRule::NsReferDef(ns, def) => Some(def_call_head(ns, def)),
        ImportRule::NsDefault(ns) => Some(CallHead::JsGlobal(format!("{}/default", ns.trim_start_matches(['|', '"'])))),
        ImportRule::NsAs(_) => None,
      };
    }
  }
  if program_code.get("calcit.core").is_some_and(|core| core.defs.contains_key(sym)) {
    return Some(CallHead::Core(sym.to_string()));
  }
  if let Ok(syntax) = sym.parse::<CalcitSyntax>() {
    return Some(CallHead::Core(syntax.to_string()));
  }
  if CalcitProc::parse_source_proc(sym).is_some() {
    return Some(CallHead::Core(sym.to_string()));
  }
  if builtins::is_registered_proc(sym) {
    return Some(CallHead::Registered(sym.to_string()));
  }
  if sym.starts_with("js/") {
    return Some(CallHead::JsGlobal(sym.to_string()));
  }
  let (alias, def) = sym.split_once('/')?;
  if alias.is_empty() || def.is_empty() {
    return None;
  }
  let target_ns = match program_code.get(current_ns).and_then(|file| file.import_map.get(alias)) {
    Some(rule) => match &**rule {
      ImportRule::NsAs(ns) => ns.to_string(),
      ImportRule::NsDefault(ns) => return Some(CallHead::JsGlobal(format!("{}/{def}", ns.trim_start_matches(['|', '"'])))),
      ImportRule::NsReferDef(..) => return None,
    },
    None => alias.to_string(),
  };
  drop(program_code);
  Some(def_call_head(&target_ns, def))
}

pub(super) fn resolve_def_call(head: &Calcit, current_ns: &str) -> Option<(String, String)> {
  if !matches!(head, Calcit::Import(_) | Calcit::Symbol { .. } | Calcit::Fn { .. }) {
    return None;
  }
  match resolve_call_head(head, current_ns)? {
    CallHead::Def(ns, def) | CallHead::MissingDef(ns, def) => Some((ns, def)),
    CallHead::Core(name) => {
      let program_code = PROGRAM_CODE_DATA.read().ok()?;
      let is_core_def = program_code
        .get("calcit.core")
        .is_some_and(|core| core.defs.contains_key(name.as_str()));
      is_core_def.then(|| ("calcit.core".to_string(), name))
    }
    _ => None,
  }
}

fn extract_call_targets(code: &Calcit, current_ns: &str) -> Vec<(String, String)> {
  let mut calls = vec![];
  extract_call_targets_recursive(code, current_ns, &mut calls);
  let mut seen = HashSet::new();
  calls.retain(|item| seen.insert(item.clone()));
  calls
}

fn extract_call_targets_recursive(code: &Calcit, current_ns: &str, calls: &mut Vec<(String, String)>) {
  if let Some(pair) = resolve_def_call_from_expr(code, current_ns) {
    calls.push(pair);
  }
  match code {
    Calcit::List(list) => {
      let _ = list.traverse_result::<String>(&mut |item| {
        extract_call_targets_recursive(item, current_ns, calls);
        Ok(())
      });
    }
    Calcit::Fn { info, .. } => {
      for expr in info.body.iter() {
        extract_call_targets_recursive(expr, current_ns, calls);
      }
    }
    Calcit::Macro { info, .. } => {
      for expr in info.body.iter() {
        extract_call_targets_recursive(expr, current_ns, calls);
      }
    }
    Calcit::Thunk(calcit_core::calcit::CalcitThunk::Code { code, .. }) => {
      extract_call_targets_recursive(code, current_ns, calls);
    }
    Calcit::Enum(enum_value) => {
      for item in enum_value.extra.iter() {
        extract_call_targets_recursive(item, current_ns, calls);
      }
    }
    Calcit::Map(map) => {
      for (k, v) in map.iter() {
        extract_call_targets_recursive(k, current_ns, calls);
        extract_call_targets_recursive(v, current_ns, calls);
      }
    }
    Calcit::Set(set) => {
      for item in set.iter() {
        extract_call_targets_recursive(item, current_ns, calls);
      }
    }
    _ => {}
  }
}

fn resolve_def_call_from_expr(code: &Calcit, current_ns: &str) -> Option<(String, String)> {
  match code {
    Calcit::Import(import) => Some((import.ns.to_string(), import.def.to_string())),
    Calcit::List(list) => list.first().and_then(|head| resolve_def_call(head, current_ns)),
    _ => None,
  }
}

fn is_state_operator(name: &str) -> bool {
  matches!(name, "defref" | "reset!" | "swap!" | "ref" | "deref" | "set!")
}

pub(super) fn record_state_operator(
  op_name: &str,
  target: &str,
  list: Option<&calcit_core::calcit::CalcitList>,
  current_ns: &str,
  state: &mut Vec<StateItem>,
) {
  let kind = match op_name {
    "defref" | "ref" => "atom-def",
    "reset!" | "swap!" => "atom-write",
    "deref" => "atom-read",
    "set!" => "local-write",
    _ => "state",
  };
  let type_hint = if kind == "atom-def" {
    list
      .and_then(|items| ref_constructor_init_index(op_name).and_then(|idx| items.get(idx)))
      .and_then(|init| summarize_init_expr(init, current_ns))
      .map(|raw| finalize_schema_hint(&raw, current_ns))
      .or_else(|| lookup_atom_schema(current_ns, target))
  } else if kind == "watch" && target.starts_with('*') {
    lookup_atom_schema(current_ns, target)
  } else {
    None
  };
  state.push(StateItem {
    kind: kind.into(),
    name: target.into(),
    type_hint,
  });
}

/// Extract the atom name from a state-operator call like `(swap! *store ...)`.
pub(super) fn extract_state_target(list: Option<&calcit_core::calcit::CalcitList>, op_name: &str) -> String {
  let Some(list) = list else {
    return op_name.to_string();
  };
  match op_name {
    "swap!" | "reset!" | "deref" | "set!" => list.get(1).and_then(extract_symbol_name).unwrap_or_else(|| op_name.to_string()),
    "defref" => list.get(1).and_then(extract_symbol_name).unwrap_or_else(|| "?".to_string()),
    // A local `(ref init)` has no name of its own; index 1 is the initializer.
    "ref" => "?".to_string(),
    _ => op_name.to_string(),
  }
}

/// Position of the initial value in a Ref constructor call:
/// `(defref name init)` takes it at index 2,
/// local `(ref init)` at index 1.
pub(super) fn ref_constructor_init_index(op_name: &str) -> Option<usize> {
  match op_name {
    "defref" => Some(2),
    "ref" => Some(1),
    _ => None,
  }
}

fn extract_symbol_name(calcit: &Calcit) -> Option<String> {
  match calcit {
    Calcit::Symbol { sym, .. } => Some(sym.to_string()),
    Calcit::Str(s) => Some(s.to_string()),
    _ => None,
  }
}

fn record_control_head(head: &Calcit, control: &mut Vec<String>) {
  let label = match head {
    Calcit::Syntax(CalcitSyntax::If, _) => Some("if"),
    Calcit::Syntax(CalcitSyntax::CoreLet, _) => Some("let"),
    Calcit::Syntax(CalcitSyntax::Match, _) => Some("match"),
    Calcit::Syntax(CalcitSyntax::Try, _) => Some("try"),
    Calcit::Syntax(CalcitSyntax::TryJs, _) => Some("try-js"),
    Calcit::Proc(CalcitProc::Foldl) => Some("foldl"),
    Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "fold" | "foldl" | "map" | "filter") => Some(sym.as_ref()),
    _ => None,
  };
  if let Some(name) = label {
    control.push(name.to_string());
  }
}

/// Effect kinds for a core or host-registered call target, taken only from declared tags.
///
/// Registered host procs use their descriptor tags; a descriptor that declares no tags at all is
/// reported as `unknown`. Core definitions use their Snapshot `:tags` (or the hidden proc table);
/// a core definition without effect tags is effect-free by contract.
pub fn classify_call(name: &str, tags: Option<&HashSet<EdnTag>>) -> Vec<String> {
  if let Some(tag_set) = tags {
    return tags_to_effect_kinds(tag_set);
  }
  if let Some(descriptor) = builtins::registered_proc_descriptor(name) {
    if descriptor.tags.is_empty() {
      return vec![UNKNOWN_EFFECT_KIND.to_string()];
    }
    return tags_to_effect_kinds(&descriptor.tags);
  }
  vec![UNKNOWN_EFFECT_KIND.to_string()]
}

fn doc_or_generated_summary(doc: Option<&str>, control: &[String], calls: &[String]) -> String {
  if let Some(text) = doc {
    let trimmed = text.lines().next().unwrap_or(text).trim();
    if !trimmed.is_empty() {
      return trimmed.to_string();
    }
  }
  let mut parts = vec![];
  if !control.is_empty() {
    parts.push(format_control_summary(control));
  }
  if !calls.is_empty() {
    parts.push(format!("calls: {}", calls.len()));
  }
  if parts.is_empty() { "transform".into() } else { parts.join("; ") }
}
