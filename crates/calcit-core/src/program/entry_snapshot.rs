use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CORE_NS, Calcit, CalcitImport, CalcitProc, CalcitSyntax};

use super::*;

#[derive(Debug, Clone)]
struct EntryFillTask {
  ns: Arc<str>,
  def: Arc<str>,
  source_backed: bool,
  referenced_by_compiled: bool,
  runtime_value: Option<Calcit>,
}

fn is_nominal_trait_or_impl_head(head: &Calcit) -> bool {
  match head {
    Calcit::Symbol { sym, .. } => matches!(
      sym.as_ref(),
      "defstruct"
        | "&struct-def:new"
        | "defenum"
        | "&enum-def:new"
        | "defunion"
        | "&union-def:new"
        | "deftrait"
        | "&trait:new"
        | "defimpl"
        | "&impl:new"
        | "defimpl-method"
    ),
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == CORE_NS => matches!(
      def.as_ref(),
      "defstruct"
        | "&struct-def:new"
        | "defenum"
        | "&enum-def:new"
        | "defunion"
        | "&union-def:new"
        | "deftrait"
        | "&trait:new"
        | "defimpl"
        | "&impl:new"
        | "defimpl-method"
    ),
    Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeEnumNew | CalcitProc::NativeUnionNew | CalcitProc::NativeTraitNew) => {
      true
    }
    _ => false,
  }
}

fn code_is_nominal_trait_or_impl_decl(code: &Calcit) -> bool {
  if let Calcit::Thunk(thunk) = code {
    return code_is_nominal_trait_or_impl_decl(thunk.get_code());
  }
  let Calcit::List(items) = code else {
    return false;
  };
  let Some(head) = items.first() else {
    return false;
  };
  if matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _))
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == CORE_NS && def.as_ref() == "quote")
  {
    return items.get(1).is_some_and(code_is_nominal_trait_or_impl_decl);
  }
  if matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "def")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == CORE_NS && def.as_ref() == "def")
  {
    return items.get(2).is_some_and(code_is_nominal_trait_or_impl_decl);
  }
  if matches!(
    head,
    Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)
  ) {
    return items.get(1).is_some_and(code_is_nominal_trait_or_impl_decl);
  }
  is_nominal_trait_or_impl_head(head)
}

fn collect_entry_fill_tasks(compiled: &CompiledProgram, non_core_scope: &HashSet<Arc<str>>) -> Vec<EntryFillTask> {
  let program_code = PROGRAM_CODE_DATA.read().expect("read program code");
  let program_def_ids = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
  let runtime = PROGRAM_RUNTIME_DATA_STATE.read().expect("read runtime data");
  let mut referenced_def_ids: HashSet<DefId> = HashSet::new();
  for file in compiled.values() {
    for compiled_def in file.defs.values() {
      referenced_def_ids.extend(compiled_def.deps.iter().copied());
    }
  }

  let mut tasks = vec![];

  for (ns, defs) in &program_def_ids.by_ns {
    let existing_defs = compiled.get(ns).map(|file| &file.defs);
    let source_file = program_code.get(ns.as_ref());
    let in_non_core_scope = !crate::calcit::is_bundled_core_ns(ns.as_ref()) && non_core_scope.contains(ns);

    for (def, def_id) in defs {
      if existing_defs.is_some_and(|defs| defs.contains_key(def.as_ref())) {
        continue;
      }

      let referenced_by_compiled = referenced_def_ids.contains(def_id);
      let source_entry = source_file.and_then(|data| data.defs.get(def.as_ref()));
      let source_backed = source_entry.is_some();

      if !referenced_by_compiled {
        if !in_non_core_scope {
          continue;
        }
        let keep_sibling = def.contains(":impl-") || source_entry.is_some_and(|entry| code_is_nominal_trait_or_impl_decl(&entry.code));
        if !keep_sibling {
          continue;
        }
      }

      let runtime_value = if !source_backed {
        runtime.get(def_id.0 as usize).and_then(|cell| match cell {
          RuntimeCell::Ready(value) => Some(value.to_owned()),
          _ => None,
        })
      } else {
        None
      };

      if !source_backed && (!referenced_by_compiled || runtime_value.is_none()) {
        continue;
      }

      tasks.push(EntryFillTask {
        ns: ns.to_owned(),
        def: def.to_owned(),
        source_backed,
        referenced_by_compiled,
        runtime_value,
      });
    }
  }

  tasks.sort_by(|a, b| a.ns.cmp(&b.ns).then_with(|| a.def.cmp(&b.def)));
  tasks
}

fn build_entry_fill_compiled_def(task: EntryFillTask) -> Option<CompiledDef> {
  if task.source_backed {
    return ensure_source_backed_compiled_def_for_snapshot(task.ns.as_ref(), task.def.as_ref());
  }
  if task.referenced_by_compiled
    && let Some(runtime_value) = task.runtime_value
  {
    return build_runtime_only_snapshot_fallback_compiled_def(task.ns.as_ref(), task.def.as_ref(), runtime_value);
  }
  None
}

/// Like [`clone_reachable_compiled_program_snapshot`], but avoids speculatively
/// compiling unreachable sibling functions and unreferenced `calcit.core` definitions.
///
/// Intended for entry-scoped consumers (`--check-only`, JS check-only validation,
/// Static-Core verification, and WASM codegen) that prune to the entry-reachable
/// closure anyway: it fills only definitions directly/transitively referenced by
/// already-compiled definitions plus nominal/trait/impl declarations in reachable
/// non-core namespaces.
pub fn clone_entry_compiled_program_snapshot() -> Result<CompiledProgram, String> {
  let mut compiled: CompiledProgram = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").to_owned();
  let mut scope: HashSet<Arc<str>> = HashSet::new();
  let mut pending: Vec<Arc<str>> = compiled
    .keys()
    .filter(|ns| !crate::calcit::is_bundled_core_ns(ns.as_ref()))
    .cloned()
    .collect();

  loop {
    if !pending.is_empty() {
      snapshot_ops::extend_with_import_closure(&mut scope, std::mem::take(&mut pending));
    }
    let tasks = collect_entry_fill_tasks(&compiled, &scope);
    let mut filled_any = false;
    for task in tasks {
      let ns = task.ns.clone();
      let def = task.def.clone();
      if let Some(compiled_def) = build_entry_fill_compiled_def(task) {
        let compiled_file = compiled.entry(ns).or_insert_with(|| CompiledFileData { defs: HashMap::new() });
        compiled_file.defs.insert(def, compiled_def);
        filled_any = true;
      }
    }
    for (ns, file) in PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").iter() {
      let compiled_file = compiled
        .entry(ns.clone())
        .or_insert_with(|| CompiledFileData { defs: HashMap::new() });
      for (name, definition) in &file.defs {
        if !compiled_file.defs.contains_key(name) {
          filled_any = true;
        }
        compiled_file.defs.insert(name.clone(), definition.clone());
      }
    }
    pending = compiled
      .keys()
      .filter(|ns| !crate::calcit::is_bundled_core_ns(ns.as_ref()) && !scope.contains(*ns))
      .cloned()
      .collect();
    if pending.is_empty() && !filled_any {
      break;
    }
  }
  Ok(compiled)
}
