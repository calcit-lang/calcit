//! Static enum folding, HTTP/realtime scoping, core intrinsic registry, and nil-spread validation.

use super::*;

pub(in crate::perceus_codegen) fn collect_direct_def_refs_in_typed_expr(expr: &TypedExpr, out: &mut HashSet<(Arc<str>, Arc<str>)>) {
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => {
      out.insert((ns.clone(), def.clone()));
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      out.insert((callee_ns.clone(), callee_def.clone()));
      for a in args {
        collect_direct_def_refs_in_typed_expr(a, out);
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_direct_def_refs_in_typed_expr(init, out);
      for e in body {
        collect_direct_def_refs_in_typed_expr(e, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_direct_def_refs_in_typed_expr(cond, out);
      collect_direct_def_refs_in_typed_expr(then_branch, out);
      collect_direct_def_refs_in_typed_expr(else_branch, out);
    }
    TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::Recur(items)
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::CallProc { args: items, .. } => {
      for it in items {
        collect_direct_def_refs_in_typed_expr(it, out);
      }
    }
    TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      collect_direct_def_refs_in_typed_expr(inner, out);
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_direct_def_refs_in_typed_expr(k, out);
        collect_direct_def_refs_in_typed_expr(v, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_direct_def_refs_in_typed_expr(v, out);
      }
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_direct_def_refs_in_typed_expr(target, out);
      for u in updates {
        collect_direct_def_refs_in_typed_expr(&u.value, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_direct_def_refs_in_typed_expr(scrutinee, out);
      for arm in arms {
        collect_direct_def_refs_in_typed_expr(&arm.body, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_direct_def_refs_in_typed_expr(target, out);
      collect_direct_def_refs_in_typed_expr(value, out);
    }
    TypedExprKind::CallDynamic { callee, args }
    | TypedExprKind::CallMethod {
      receiver: callee, args, ..
    } => {
      collect_direct_def_refs_in_typed_expr(callee, out);
      for a in args {
        collect_direct_def_refs_in_typed_expr(a, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_direct_def_refs_in_typed_expr(trait_ref, out);
      collect_direct_def_refs_in_typed_expr(receiver, out);
      for a in args {
        collect_direct_def_refs_in_typed_expr(a, out);
      }
    }
    TypedExprKind::Lambda(inner_fn) => {
      for e in &inner_fn.body {
        collect_direct_def_refs_in_typed_expr(e, out);
      }
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

pub(in crate::perceus_codegen) fn fold_static_enum_matches_in_expr(
  expr: &mut TypedExpr,
  known_unit_variants: &mut HashMap<(Arc<str>, u16), EdnTag>,
) {
  match &mut expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      fold_static_enum_matches_in_expr(init, known_unit_variants);
      let key = (binding.sym.clone(), binding.idx);
      let prev = if let TypedExprKind::EnumConstruct { variant, payloads, .. } = &init.kind
        && payloads.is_empty()
      {
        known_unit_variants.insert(key.clone(), variant.clone())
      } else {
        known_unit_variants.remove(&key)
      };
      for e in body {
        fold_static_enum_matches_in_expr(e, known_unit_variants);
      }
      match prev {
        Some(v) => {
          known_unit_variants.insert(key, v);
        }
        None => {
          known_unit_variants.remove(&key);
        }
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      fold_static_enum_matches_in_expr(scrutinee, known_unit_variants);
      let known_tag = match &scrutinee.kind {
        TypedExprKind::Local { sym, idx } => known_unit_variants.get(&(sym.clone(), *idx)).cloned(),
        TypedExprKind::EnumConstruct { variant, payloads, .. } if payloads.is_empty() => Some(variant.clone()),
        _ => None,
      };
      if let Some(tag) = known_tag
        && let Some(matched_idx) = arms.iter().position(|arm| match &arm.pattern {
          calcit_core::typed_ir::TypedMatchPattern::Variant {
            tag: arm_tag, bindings, ..
          } => *arm_tag == tag && bindings.is_empty(),
          calcit_core::typed_ir::TypedMatchPattern::Wildcard => true,
        })
      {
        let mut chosen = arms.swap_remove(matched_idx).body;
        fold_static_enum_matches_in_expr(&mut chosen, known_unit_variants);
        *expr = chosen;
        return;
      }
      for arm in arms {
        let shadowed = match &arm.pattern {
          calcit_core::typed_ir::TypedMatchPattern::Variant { bindings, .. } => bindings
            .iter()
            .map(|b| {
              let k = (b.sym.clone(), b.idx);
              let prev = known_unit_variants.remove(&k);
              (k, prev)
            })
            .collect::<Vec<_>>(),
          calcit_core::typed_ir::TypedMatchPattern::Wildcard => Vec::new(),
        };
        fold_static_enum_matches_in_expr(&mut arm.body, known_unit_variants);
        for (k, prev) in shadowed {
          match prev {
            Some(v) => {
              known_unit_variants.insert(k, v);
            }
            None => {
              known_unit_variants.remove(&k);
            }
          }
        }
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      fold_static_enum_matches_in_expr(cond, known_unit_variants);
      fold_static_enum_matches_in_expr(then_branch, known_unit_variants);
      fold_static_enum_matches_in_expr(else_branch, known_unit_variants);
    }
    TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::Recur(items) => {
      for e in items {
        fold_static_enum_matches_in_expr(e, known_unit_variants);
      }
    }
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => {
      for a in args {
        fold_static_enum_matches_in_expr(a, known_unit_variants);
      }
    }
    TypedExprKind::CallDynamic { callee, args }
    | TypedExprKind::CallMethod {
      receiver: callee, args, ..
    } => {
      fold_static_enum_matches_in_expr(callee, known_unit_variants);
      for a in args {
        fold_static_enum_matches_in_expr(a, known_unit_variants);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      fold_static_enum_matches_in_expr(trait_ref, known_unit_variants);
      fold_static_enum_matches_in_expr(receiver, known_unit_variants);
      for a in args {
        fold_static_enum_matches_in_expr(a, known_unit_variants);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        fold_static_enum_matches_in_expr(k, known_unit_variants);
        fold_static_enum_matches_in_expr(v, known_unit_variants);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        fold_static_enum_matches_in_expr(v, known_unit_variants);
      }
    }
    TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      fold_static_enum_matches_in_expr(inner, known_unit_variants);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      fold_static_enum_matches_in_expr(target, known_unit_variants);
      for u in updates {
        fold_static_enum_matches_in_expr(&mut u.value, known_unit_variants);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      fold_static_enum_matches_in_expr(target, known_unit_variants);
      fold_static_enum_matches_in_expr(value, known_unit_variants);
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        fold_static_enum_matches_in_expr(p, known_unit_variants);
      }
    }
    TypedExprKind::Lambda(inner) => {
      let mut lambda_known = HashMap::new();
      for e in &mut inner.body {
        fold_static_enum_matches_in_expr(e, &mut lambda_known);
      }
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

pub(in crate::perceus_codegen) fn fold_static_enum_matches_in_typed_program(program: &mut TypedProgram) {
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      let mut known = HashMap::new();
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          for e in &mut tf.body {
            fold_static_enum_matches_in_expr(e, &mut known);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => fold_static_enum_matches_in_expr(init, &mut known),
        TypedDefKind::Const(e) => fold_static_enum_matches_in_expr(e, &mut known),
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m) in &mut impl_def.methods {
            fold_static_enum_matches_in_expr(m, &mut known);
          }
        }
        _ => {}
      }
    }
  }
}

pub(in crate::perceus_codegen) fn prune_unreachable_http_functions(program: &mut TypedProgram, options: &PerceusWasmOptions) {
  let Some((entry_ns, entry_def)) = options.entry.as_ref() else {
    return;
  };
  let mut reached: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = Vec::new();
  let entry_key = (Arc::from(entry_ns.as_str()), Arc::from(entry_def.as_str()));
  if reached.insert(entry_key.clone()) {
    queue.push(entry_key);
  }
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if matches!(
        def.kind,
        TypedDefKind::GlobalRef { .. } | TypedDefKind::Const(_) | TypedDefKind::ImplDef(_)
      ) {
        let key = (ns.clone(), def_name.clone());
        if reached.insert(key.clone()) {
          queue.push(key);
        }
      }
    }
  }
  while let Some((cur_ns, cur_def)) = queue.pop() {
    let Some(def) = program.modules.get(&cur_ns).and_then(|m| m.defs.get(&cur_def)) else {
      continue;
    };
    let mut edges = HashSet::new();
    match &def.kind {
      TypedDefKind::Function(tf) => {
        for e in &tf.body {
          collect_direct_def_refs_in_typed_expr(e, &mut edges);
        }
      }
      TypedDefKind::GlobalRef { init, .. } => collect_direct_def_refs_in_typed_expr(init, &mut edges),
      TypedDefKind::Const(e) => collect_direct_def_refs_in_typed_expr(e, &mut edges),
      TypedDefKind::ImplDef(impl_def) => {
        for (_, m) in &impl_def.methods {
          collect_direct_def_refs_in_typed_expr(m, &mut edges);
        }
      }
      _ => {}
    }
    for edge in edges {
      if reached.insert(edge.clone()) {
        queue.push(edge);
      }
    }
  }
  for (ns, module) in &mut program.modules {
    module.defs.retain(|def_name, def| match &def.kind {
      TypedDefKind::Function(tf) if matches!(tf.export_kind, TypedExportKind::Normal) => {
        reached.contains(&(ns.clone(), def_name.clone()))
      }
      _ => true,
    });
  }
}

pub(in crate::perceus_codegen) fn scope_realtime_foreign_exports_and_imports(
  program: &TypedProgram,
  options: &PerceusWasmOptions,
) -> TypedProgram {
  let Some((entry_ns, _)) = options.entry.as_ref() else {
    return program.clone();
  };
  if !options.wasi || options.world != crate::WasiWorld::Realtime || entry_ns.is_empty() {
    return program.clone();
  }
  let is_entry_pkg = |ns: &str| -> bool {
    if let Some(owned) = options.entry_package_namespaces.as_ref() {
      owned.contains(ns)
    } else {
      crate::realtime_server::same_package(ns, entry_ns)
    }
  };
  let has_foreign = program.modules.keys().any(|ns| !is_entry_pkg(ns));
  if !has_foreign {
    return program.clone();
  }

  let mut reached: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = Vec::new();
  for (ns, module) in &program.modules {
    let in_entry_pkg = is_entry_pkg(ns);
    for (def_name, def) in &module.defs {
      // Seed entry-package definitions plus all unconditionally retained foreign
      // definitions (such as `defimpl` methods and helper functions) so any foreign
      // `defwasm-export` / `defwasm-import` they call is retained rather than pruned.
      let is_foreign_prunable = !in_entry_pkg
        && matches!(
          &def.kind,
          TypedDefKind::Function(tf)
            if matches!(
              tf.export_kind,
              TypedExportKind::WasmExport { .. } | TypedExportKind::WasmImport { .. }
            )
        );
      if !is_foreign_prunable {
        let key = (ns.clone(), def_name.clone());
        if reached.insert(key.clone()) {
          queue.push(key);
        }
      }
    }
  }
  while let Some((cur_ns, cur_def)) = queue.pop() {
    let Some(def) = program.modules.get(&cur_ns).and_then(|m| m.defs.get(&cur_def)) else {
      continue;
    };
    let mut edges = HashSet::new();
    match &def.kind {
      TypedDefKind::Function(tf) => {
        for e in &tf.body {
          collect_direct_def_refs_in_typed_expr(e, &mut edges);
        }
      }
      TypedDefKind::GlobalRef { init, .. } => collect_direct_def_refs_in_typed_expr(init, &mut edges),
      TypedDefKind::Const(e) => collect_direct_def_refs_in_typed_expr(e, &mut edges),
      TypedDefKind::ImplDef(impl_def) => {
        for (_, m_expr) in &impl_def.methods {
          collect_direct_def_refs_in_typed_expr(m_expr, &mut edges);
        }
      }
      TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
    }
    for next in edges {
      if reached.insert(next.clone()) {
        queue.push(next);
      }
    }
  }

  let mut out = program.clone();
  for (ns, module) in &mut out.modules {
    if is_entry_pkg(ns) {
      continue;
    }
    module.defs.retain(|def_name, def| {
      if let TypedDefKind::Function(tf) = &def.kind
        && matches!(
          tf.export_kind,
          TypedExportKind::WasmExport { .. } | TypedExportKind::WasmImport { .. }
        )
      {
        return reached.contains(&(ns.clone(), def_name.clone()));
      }
      true
    });
    for def in module.defs.values_mut() {
      if let TypedDefKind::Function(tf) = &mut def.kind
        && matches!(tf.export_kind, TypedExportKind::WasmExport { .. })
      {
        tf.export_kind = TypedExportKind::Normal;
      }
    }
  }
  out
}

/// Single source of truth for `calcit.core` direct calls lowered inline by `emit_core_call`.
/// Both `is_perceus_core_intrinsic` and `emit_core_call` dispatch through this enum so they
/// cannot silently drift out of sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::perceus_codegen) enum CoreCallIntrinsic {
  BufferToUtf8,
  Le,
  Ge,
  NotEq,
  NonNil,
  Add,
  Mul,
  Sub,
  Div,
  Lt,
  Gt,
  Eq,
  Inc,
  Dec,
  Negate,
  Abs,
  Min,
  Max,
  ListQuote,
  Sin,
  Cos,
  Round,
  Floor,
  Ceil,
  Sqrt,
  Rem,
  AssertEq,
  ContainsField,
  TryStructAssoc,
  Count,
  Empty,
  Append,
  Prepend,
  Nth,
  Get,
  Assoc,
  Dissoc,
  Contains,
  Includes,
  Include,
  Exclude,
  Map,
  AndThen,
  Every,
  Any,
  Filter,
  Reduce,
  FnCall,
  First,
  Last,
  Rest,
  Reverse,
  Slice,
  Subs,
  Replace,
  Trim,
  Blank,
  StartsWith,
  EndsWith,
  StripPrefix,
  StripSuffix,
  Concat,
  Union,
  Difference,
  Intersection,
  Merge,
  Str,
  StrSpaced,
  InternalStrSpaced,
  ToString,
  Pow,
  IsInteger,
  StdioLine,
  RefNew,
  Deref,
  Reset,
  Swap,
  IsRef,
  OptionOkOr,
  OptionOrResultMethod,
  CollectionEmpty,
  StrEmpty,
  NumberEmpty,
  CollectionMax,
  CollectionMin,
  StrFindIndex,
  CharFromCode,
  GetCharCode,
  Mapcat,
  Identity,
  SliceList,
  SliceString,
  Compare,
  Hash,
  Range,
  Repeat,
  Sort,
  SortBy,
  Butlast,
  Find,
  FindIndex,
  MapIndexed,
  Each,
  DestructList,
  DestructSet,
  DestructMap,
  DestructStr,
  ParseFloat,
  Keys,
  FilterMapKv,
  ToPairs,
  JoinString,
  Split,
  SplitLines,
  TupleConstruct,
  TupleNth,
  Update,
  BufferToUtf8Alias,
  StrToUtf8Bytes,
  StrUtf8ByteCount,
  DecodeMapAs,
  TryParseCirruEdnAs,
  NumberConvert,
  AssertNumeric,
  ApplyProc,
}

impl CoreCallIntrinsic {
  pub(in crate::perceus_codegen) fn from_name(name: &str) -> Option<Self> {
    match name {
      "buffer:to-utf8" => Some(Self::BufferToUtf8),
      "&<=" | "<=" => Some(Self::Le),
      "&>=" | ">=" => Some(Self::Ge),
      "&!=" | "!=" | "not=" | "/=" => Some(Self::NotEq),
      "non-nil?" => Some(Self::NonNil),
      "+" => Some(Self::Add),
      "*" => Some(Self::Mul),
      "-" => Some(Self::Sub),
      "/" => Some(Self::Div),
      "<" => Some(Self::Lt),
      ">" => Some(Self::Gt),
      "=" => Some(Self::Eq),
      "inc" => Some(Self::Inc),
      "dec" => Some(Self::Dec),
      "negate" => Some(Self::Negate),
      "abs" => Some(Self::Abs),
      "min" => Some(Self::Min),
      "max" => Some(Self::Max),
      "'" => Some(Self::ListQuote),
      "sin" => Some(Self::Sin),
      "cos" => Some(Self::Cos),
      "round" => Some(Self::Round),
      "floor" => Some(Self::Floor),
      "ceil" => Some(Self::Ceil),
      "sqrt" => Some(Self::Sqrt),
      "rem" => Some(Self::Rem),
      "assert=" => Some(Self::AssertEq),
      "contains-field?" | "internal/&core-contains-field-struct-impl" => Some(Self::ContainsField),
      "try-struct-assoc" => Some(Self::TryStructAssoc),
      "count"
      | "len"
      | "internal/&core-len-list-impl"
      | "internal/&core-len-map-impl"
      | "internal/&core-len-set-impl"
      | "internal/&core-len-string-impl"
      | "internal/&core-countable-list-impl"
      | "internal/&core-countable-map-impl"
      | "internal/&core-countable-set-impl"
      | "internal/&core-countable-string-impl"
      | "internal/&core-countable-struct-impl" => Some(Self::Count),
      "empty?" => Some(Self::Empty),
      "append" => Some(Self::Append),
      "prepend" => Some(Self::Prepend),
      "nth" => Some(Self::Nth),
      "get" => Some(Self::Get),
      "assoc" => Some(Self::Assoc),
      "dissoc" => Some(Self::Dissoc),
      "contains?" | "contains-index?" => Some(Self::Contains),
      "includes?" => Some(Self::Includes),
      "include" => Some(Self::Include),
      "exclude" => Some(Self::Exclude),
      "map" | "&list:map" => Some(Self::Map),
      "and-then" => Some(Self::AndThen),
      "every?" => Some(Self::Every),
      "any?" => Some(Self::Any),
      "filter" | "&list:filter" => Some(Self::Filter),
      "reduce" | "foldl" => Some(Self::Reduce),
      "&fn:call" => Some(Self::FnCall),
      "first" => Some(Self::First),
      "last" => Some(Self::Last),
      "rest" => Some(Self::Rest),
      "reverse" => Some(Self::Reverse),
      "slice" => Some(Self::Slice),
      "subs" => Some(Self::Subs),
      "replace" => Some(Self::Replace),
      "trim" => Some(Self::Trim),
      "blank?" => Some(Self::Blank),
      "starts-with?" => Some(Self::StartsWith),
      "ends-with?" => Some(Self::EndsWith),
      "strip-prefix" => Some(Self::StripPrefix),
      "strip-suffix" => Some(Self::StripSuffix),
      "concat" => Some(Self::Concat),
      "union" => Some(Self::Union),
      "difference" => Some(Self::Difference),
      "intersection" => Some(Self::Intersection),
      "merge" => Some(Self::Merge),
      "str" => Some(Self::Str),
      "str-spaced" => Some(Self::StrSpaced),
      "&str-spaced" => Some(Self::InternalStrSpaced),
      "to-string" => Some(Self::ToString),
      "pow" => Some(Self::Pow),
      "integer?" => Some(Self::IsInteger),
      "println" | "echo" | "eprintln" => Some(Self::StdioLine),
      "ref" => Some(Self::RefNew),
      "deref" => Some(Self::Deref),
      "reset!" => Some(Self::Reset),
      "swap!" => Some(Self::Swap),
      "ref?" => Some(Self::IsRef),
      "option:ok-or" => Some(Self::OptionOkOr),
      "option:some?" | "option:none?" | "option:unwrap" | "option:unwrap-or" | "option:map" | "option:and-then" | "option:or-else"
      | "option:filter" | "result:ok?" | "result:err?" | "result:unwrap" | "result:unwrap-or" | "result:map" | "result:and-then"
      | "result:map-err" | "result:or-else" => Some(Self::OptionOrResultMethod),
      "&list:empty" | "&set:empty" | "&map:empty" => Some(Self::CollectionEmpty),
      "&str:empty" => Some(Self::StrEmpty),
      "&number:empty" => Some(Self::NumberEmpty),
      "&list:max" | "&set:max" => Some(Self::CollectionMax),
      "&list:min" | "&set:min" => Some(Self::CollectionMin),
      "str-find-index" => Some(Self::StrFindIndex),
      "char-from-code" => Some(Self::CharFromCode),
      "get-char-code" => Some(Self::GetCharCode),
      "mapcat" | "flat-map" => Some(Self::Mapcat),
      "identity" => Some(Self::Identity),
      "internal/&slice-list" => Some(Self::SliceList),
      "internal/&slice-string" => Some(Self::SliceString),
      "compare" | "&compare" => Some(Self::Compare),
      "hash" | "&hash" => Some(Self::Hash),
      "range" => Some(Self::Range),
      "repeat" => Some(Self::Repeat),
      "sort" => Some(Self::Sort),
      "sort-by" | "&list:sort-by" => Some(Self::SortBy),
      "butlast" => Some(Self::Butlast),
      "find" => Some(Self::Find),
      "find-index" => Some(Self::FindIndex),
      "map-indexed" => Some(Self::MapIndexed),
      "each" => Some(Self::Each),
      "destruct-list" => Some(Self::DestructList),
      "destruct-set" => Some(Self::DestructSet),
      "destruct-map" => Some(Self::DestructMap),
      "destruct-str" => Some(Self::DestructStr),
      "parse-float" => Some(Self::ParseFloat),
      "keys" => Some(Self::Keys),
      "filter-map-kv" => Some(Self::FilterMapKv),
      "to-pairs" => Some(Self::ToPairs),
      "join-string" => Some(Self::JoinString),
      "split" => Some(Self::Split),
      "split-lines" => Some(Self::SplitLines),
      "&tuple" => Some(Self::TupleConstruct),
      "&tuple:nth" => Some(Self::TupleNth),
      "update" => Some(Self::Update),
      "buffer->utf8" => Some(Self::BufferToUtf8Alias),
      "str:to-utf8-bytes" | "&buffer:from-utf8" => Some(Self::StrToUtf8Bytes),
      "str:utf8-byte-count" => Some(Self::StrUtf8ByteCount),
      "decode-map-as" => Some(Self::DecodeMapAs),
      "try-parse-cirru-edn-as" => Some(Self::TryParseCirruEdnAs),
      "number->int8" | "number->int16" | "number->int32" | "number->int64" | "number->uint8" | "number->uint16" | "number->uint32"
      | "number->uint64" | "number->float32" | "number->float64" => Some(Self::NumberConvert),
      "&assert-numeric" => Some(Self::AssertNumeric),
      "&apply-proc" => Some(Self::ApplyProc),
      _ => None,
    }
  }
}

pub(in crate::perceus_codegen) fn is_perceus_core_intrinsic(name: &str) -> bool {
  // Pre-pass / CallDirect-dispatch intrinsics handled outside `emit_core_call`:
  // - `&call-spread`: rewritten in `rewrite_variadic_calls_in_expr`
  matches!(name, "&call-spread")
    || CoreCallIntrinsic::from_name(name).is_some()
    || crate::perceus_codecs::is_codec_core_intrinsic(name)
    || crate::perceus_component::is_wasi_core_intrinsic(name)
}

pub(in crate::perceus_codegen) fn pull_reachable_core_defs_for_perceus(out: &mut TypedProgram) {
  let Ok(compiled) = calcit_core::program::clone_reachable_compiled_program_snapshot() else {
    return;
  };
  let Some(core_file) = compiled.get("calcit.core") else {
    return;
  };
  let core_ns: Arc<str> = Arc::from("calcit.core");

  let mut refs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for module in out.modules.values() {
    for def in module.defs.values() {
      match &def.kind {
        TypedDefKind::Function(tf) => {
          for e in &tf.body {
            collect_direct_def_refs_in_typed_expr(e, &mut refs);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          collect_direct_def_refs_in_typed_expr(init, &mut refs);
        }
        TypedDefKind::Const(init) => {
          collect_direct_def_refs_in_typed_expr(init, &mut refs);
        }
        TypedDefKind::ImplDef(imp) => {
          for (_, m_expr) in &imp.methods {
            collect_direct_def_refs_in_typed_expr(m_expr, &mut refs);
          }
        }
        _ => {}
      }
    }
  }

  let mut worklist: Vec<Arc<str>> = refs
    .into_iter()
    .filter(|(ns, def)| ns.as_ref() == "calcit.core" && !is_perceus_core_intrinsic(def.as_ref()))
    .map(|(_, def)| def)
    .collect();
  worklist.sort();
  worklist.dedup();

  let mut visited: HashSet<Arc<str>> = out
    .modules
    .get("calcit.core")
    .map(|m| m.defs.keys().cloned().collect())
    .unwrap_or_default();
  let mut pulled: BTreeMap<Arc<str>, TypedDef> = BTreeMap::new();

  while let Some(def_name) = worklist.pop() {
    if !visited.insert(def_name.clone()) {
      continue;
    }
    let Some(entry) = core_file.defs.get(def_name.as_ref()) else {
      continue;
    };
    let Ok(lowered) = calcit_core::typed_ir::lower_definition(&core_ns, &def_name, entry, &compiled) else {
      continue;
    };
    let TypedDefKind::Function(ref tf) = lowered.kind else {
      continue;
    };
    let mut sub_refs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
    for e in &tf.body {
      collect_direct_def_refs_in_typed_expr(e, &mut sub_refs);
    }
    for (ns, sub_def) in sub_refs {
      if ns.as_ref() == "calcit.core" && !is_perceus_core_intrinsic(sub_def.as_ref()) && !visited.contains(&sub_def) {
        worklist.push(sub_def);
      }
    }
    pulled.insert(def_name, lowered);
  }

  if !pulled.is_empty() {
    let core_mod = out
      .modules
      .entry(core_ns.clone())
      .or_insert_with(|| calcit_core::typed_ir::TypedModule {
        namespace: core_ns,
        defs: BTreeMap::new(),
      });
    for (name, def) in pulled {
      core_mod.defs.entry(name).or_insert(def);
    }
  }
}

pub(in crate::perceus_codegen) fn expr_contains_nil_predicate(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NilQuestion,
      ..
    } => true,
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      (callee_ns.as_ref() == "calcit.core" && matches!(callee_def.as_ref(), "nil?" | "non-nil?"))
        || args.iter().any(expr_contains_nil_predicate)
    }
    TypedExprKind::Local { .. }
    | TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => false,
    TypedExprKind::Let { init, body, .. } => expr_contains_nil_predicate(init) || body.iter().any(expr_contains_nil_predicate),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_contains_nil_predicate(cond) || expr_contains_nil_predicate(then_branch) || expr_contains_nil_predicate(else_branch),
    TypedExprKind::Do(items)
    | TypedExprKind::Recur(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::CallProc { args: items, .. } => items.iter().any(expr_contains_nil_predicate),
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_contains_nil_predicate(k) || expr_contains_nil_predicate(v)),
    TypedExprKind::TupleNth { tuple, .. }
    | TypedExprKind::StructFieldGet { target: tuple, .. }
    | TypedExprKind::DynBox { value: tuple, .. }
    | TypedExprKind::AnyBox { value: tuple, .. }
    | TypedExprKind::AnyDowncast { boxed: tuple, .. } => expr_contains_nil_predicate(tuple),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains_nil_predicate(v)),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_contains_nil_predicate(target) || updates.iter().any(|u| expr_contains_nil_predicate(&u.value))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_contains_nil_predicate(scrutinee) || arms.iter().any(|arm| expr_contains_nil_predicate(&arm.body))
    }
    TypedExprKind::ResetRef { target, value } => expr_contains_nil_predicate(target) || expr_contains_nil_predicate(value),
    TypedExprKind::Lambda(lfn) => lfn.body.iter().any(expr_contains_nil_predicate),
    TypedExprKind::CallDynamic { callee, args } => expr_contains_nil_predicate(callee) || args.iter().any(expr_contains_nil_predicate),
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_contains_nil_predicate(receiver) || args.iter().any(expr_contains_nil_predicate)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_contains_nil_predicate(trait_ref) || expr_contains_nil_predicate(receiver) || args.iter().any(expr_contains_nil_predicate)
    }
  }
}

pub(in crate::perceus_codegen) fn check_no_poly_nil_spread_in_expr(
  expr: &TypedExpr,
  caller: &str,
  poly_nil_defs: &HashSet<(Arc<str>, Arc<str>)>,
) -> Result<(), PerceusCodegenError> {
  match &expr.kind {
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == "calcit.core"
        && callee_def.as_ref() == "&call-spread"
        && let Some(first) = args.first()
        && let TypedExprKind::GlobalRef {
          ns: target_ns,
          def: target_def,
          ..
        } = &first.kind
        && poly_nil_defs.contains(&(target_ns.clone(), target_def.clone()))
      {
        return Err(PerceusCodegenError::new(
          caller.to_owned(),
          format!(
            "E_WASM_NIL_TYPE_EVIDENCE: `{target_ns}/{target_def}` cannot be called through a spread call before its generic argument type is known"
          ),
        ));
      }
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      check_no_poly_nil_spread_in_expr(init, caller, poly_nil_defs)?;
      for e in body {
        check_no_poly_nil_spread_in_expr(e, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      check_no_poly_nil_spread_in_expr(cond, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(then_branch, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(else_branch, caller, poly_nil_defs)?;
    }
    TypedExprKind::Do(items)
    | TypedExprKind::Recur(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::CallProc { args: items, .. } => {
      for it in items {
        check_no_poly_nil_spread_in_expr(it, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        check_no_poly_nil_spread_in_expr(k, caller, poly_nil_defs)?;
        check_no_poly_nil_spread_in_expr(v, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::TupleNth { tuple, .. }
    | TypedExprKind::StructFieldGet { target: tuple, .. }
    | TypedExprKind::DynBox { value: tuple, .. }
    | TypedExprKind::AnyBox { value: tuple, .. }
    | TypedExprKind::AnyDowncast { boxed: tuple, .. } => {
      check_no_poly_nil_spread_in_expr(tuple, caller, poly_nil_defs)?;
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        check_no_poly_nil_spread_in_expr(v, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      check_no_poly_nil_spread_in_expr(target, caller, poly_nil_defs)?;
      for u in updates {
        check_no_poly_nil_spread_in_expr(&u.value, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      check_no_poly_nil_spread_in_expr(scrutinee, caller, poly_nil_defs)?;
      for arm in arms {
        check_no_poly_nil_spread_in_expr(&arm.body, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      check_no_poly_nil_spread_in_expr(target, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(value, caller, poly_nil_defs)?;
    }
    TypedExprKind::Lambda(lfn) => {
      for e in &lfn.body {
        check_no_poly_nil_spread_in_expr(e, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      check_no_poly_nil_spread_in_expr(callee, caller, poly_nil_defs)?;
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      check_no_poly_nil_spread_in_expr(receiver, caller, poly_nil_defs)?;
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      check_no_poly_nil_spread_in_expr(trait_ref, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(receiver, caller, poly_nil_defs)?;
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::Local { .. }
    | TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
  Ok(())
}

pub(in crate::perceus_codegen) fn validate_no_polymorphic_nil_spread_calls(program: &TypedProgram) -> Result<(), PerceusCodegenError> {
  let mut poly_nil_defs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::Function(tf) = &def.kind
        && is_polymorphic_template_def(def, tf)
        && tf.body.iter().any(expr_contains_nil_predicate)
      {
        poly_nil_defs.insert((ns.clone(), def_name.clone()));
      }
    }
  }
  if poly_nil_defs.is_empty() {
    return Ok(());
  }
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      let caller = format!("{ns}/{def_name}");
      match &def.kind {
        TypedDefKind::Function(tf) => {
          for e in &tf.body {
            check_no_poly_nil_spread_in_expr(e, &caller, &poly_nil_defs)?;
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          check_no_poly_nil_spread_in_expr(init, &caller, &poly_nil_defs)?;
        }
        TypedDefKind::Const(init) => {
          check_no_poly_nil_spread_in_expr(init, &caller, &poly_nil_defs)?;
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &impl_def.methods {
            check_no_poly_nil_spread_in_expr(m_expr, &caller, &poly_nil_defs)?;
          }
        }
        _ => {}
      }
    }
  }
  Ok(())
}
