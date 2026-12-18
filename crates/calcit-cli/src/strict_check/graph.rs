use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::sync::Arc;

use calcit_core::ProgramEntries;
use calcit_core::program;

use crate::call_tree::{CallTreeAnalyzer, CallTreeConfig, CallTreeNode};

use super::reachability::AllDefsScope;
use super::types::DefinitionGraph;

fn collect_graph(node: &CallTreeNode, graph: &mut DefinitionGraph) {
  let dependencies = graph.entry(node.fqn.clone()).or_default();
  for child in &node.calls {
    dependencies.insert(child.fqn.clone());
  }
  for child in &node.calls {
    collect_graph(child, graph);
  }
}

fn finish_definition(definition: &str, graph: &DefinitionGraph, visited: &mut HashSet<String>, finished: &mut Vec<String>) {
  if !visited.insert(definition.to_owned()) {
    return;
  }
  if let Some(dependencies) = graph.get(definition) {
    for dependency in dependencies {
      finish_definition(dependency, graph, visited, finished);
    }
  }
  finished.push(definition.to_owned());
}

fn collect_reverse_component(definition: &str, reverse: &DefinitionGraph, visited: &mut HashSet<String>, component: &mut Vec<String>) {
  if !visited.insert(definition.to_owned()) {
    return;
  }
  component.push(definition.to_owned());
  if let Some(dependents) = reverse.get(definition) {
    for dependent in dependents {
      collect_reverse_component(dependent, reverse, visited, component);
    }
  }
}

fn visit_component(component: usize, dependencies: &[BTreeSet<usize>], visited: &mut HashSet<usize>, ordered: &mut Vec<usize>) {
  if !visited.insert(component) {
    return;
  }
  for dependency in &dependencies[component] {
    visit_component(*dependency, dependencies, visited, ordered);
  }
  ordered.push(component);
}

pub(super) fn strongly_connected_components(graph: &DefinitionGraph) -> Vec<Vec<String>> {
  let mut nodes = BTreeSet::new();
  for (definition, dependencies) in graph {
    nodes.insert(definition.clone());
    nodes.extend(dependencies.iter().cloned());
  }

  let mut finished = Vec::new();
  let mut visited = HashSet::new();
  for definition in &nodes {
    finish_definition(definition, graph, &mut visited, &mut finished);
  }

  let mut reverse = DefinitionGraph::new();
  for definition in &nodes {
    reverse.entry(definition.clone()).or_default();
  }
  for (definition, dependencies) in graph {
    for dependency in dependencies {
      reverse.entry(dependency.clone()).or_default().insert(definition.clone());
    }
  }

  let mut components = Vec::new();
  visited.clear();
  for definition in finished.iter().rev() {
    if visited.contains(definition) {
      continue;
    }
    let mut component = Vec::new();
    collect_reverse_component(definition, &reverse, &mut visited, &mut component);
    component.sort();
    components.push(component);
  }
  components.sort_by(|a, b| a[0].cmp(&b[0]));

  let component_by_definition = components
    .iter()
    .enumerate()
    .flat_map(|(index, component)| component.iter().map(move |definition| (definition.clone(), index)))
    .collect::<BTreeMap<_, _>>();
  let mut dependencies = vec![BTreeSet::new(); components.len()];
  for (definition, definition_dependencies) in graph {
    let component = component_by_definition[definition];
    for dependency in definition_dependencies {
      let dependency_component = component_by_definition[dependency];
      if component != dependency_component {
        dependencies[component].insert(dependency_component);
      }
    }
  }

  let mut ordered = Vec::new();
  let mut visited_components = HashSet::new();
  for component in 0..components.len() {
    visit_component(component, &dependencies, &mut visited_components, &mut ordered);
  }
  ordered.into_iter().map(|index| components[index].clone()).collect()
}

/// Build the dependency graph for a specific list of roots, excluding core runtime intrinsics.
pub(super) fn build_graph_for_roots(
  roots: &[(String, String)],
  include_core: bool,
  intrinsics: Option<&HashSet<String>>,
) -> Result<(DefinitionGraph, Vec<Vec<String>>), String> {
  let mut graph = BTreeMap::new();
  // One analyzer is shared across roots: expanded nodes keep every outgoing edge in
  // `graph`, so later roots only add what is new and the final graph is root-order independent.
  let mut analyzer = CallTreeAnalyzer::new(CallTreeConfig {
    include_core,
    ..CallTreeConfig::default()
  });
  for (ns, definition) in roots {
    let result = analyzer.analyze(ns, definition)?;
    collect_graph(&result.tree, &mut graph);
  }

  if let Some(intrinsics) = intrinsics {
    graph.retain(|definition, _| !intrinsics.contains(definition));
    for dependencies in graph.values_mut() {
      dependencies.retain(|dependency| !intrinsics.contains(dependency));
    }
  }

  let components = strongly_connected_components(&graph);
  Ok((graph, components))
}

/// Collect the definition graph from the entry roots, plus every definition of the
/// project namespaces when the all-definitions scope is requested.
pub(super) fn reachable_definitions(
  entries: &ProgramEntries,
  all_defs: Option<&AllDefsScope>,
) -> Result<(DefinitionGraph, Vec<Vec<String>>), String> {
  let mut roots = vec![
    (entries.init_ns.to_string(), entries.init_def.to_string()),
    (entries.reload_ns.to_string(), entries.reload_def.to_string()),
  ];
  // When the project itself is calcit.core, its definitions must stay in the graph as edges.
  let mut include_core = false;
  if let Some(scope) = all_defs {
    include_core = scope.roots.iter().any(|(ns, _)| calcit_core::calcit::is_bundled_core_ns(ns));
    roots.extend(scope.roots.iter().cloned());
  }
  build_graph_for_roots(&roots, include_core, all_defs.map(|scope| &scope.intrinsics))
}

pub(super) fn transitive_nodes_from(start: &str, graph: &DefinitionGraph) -> BTreeSet<String> {
  let mut visited = BTreeSet::new();
  let mut queue = VecDeque::new();
  visited.insert(start.to_owned());
  queue.push_back(start.to_owned());
  while let Some(node) = queue.pop_front() {
    if let Some(deps) = graph.get(&node) {
      for dep in deps {
        if visited.insert(dep.clone()) {
          queue.push_back(dep.clone());
        }
      }
    }
  }
  visited
}

pub(super) fn record_compiled_reachability(ns: &str, def: &str, reachable: &mut HashSet<String>) {
  let mut queue = VecDeque::from([(Arc::<str>::from(ns), Arc::<str>::from(def))]);
  while let Some((cur_ns, cur_def)) = queue.pop_front() {
    let Some(compiled) = program::lookup_compiled_def(&cur_ns, &cur_def) else {
      continue;
    };
    for (dep_ns, dep_def) in program::collect_compiled_dep_names(&compiled.preprocessed_code) {
      if calcit_core::calcit::is_bundled_core_ns(&dep_ns) {
        continue;
      }
      let fqn = format!("{dep_ns}/{dep_def}");
      if reachable.insert(fqn) {
        queue.push_back((dep_ns, dep_def));
      }
    }
  }
}
