//! Unified Typed Core IR (v1) for static-first Calcit backends.
//!
//! Lowers preprocessed `CompiledProgram` definitions into a deterministic,
//! explicitly typed intermediate representation where every expression carries
//! its resolved `CalcitTypeAnnotation`. Both WASM/WASI codegen and the
//! simplified static-core JS backend will progressively consume this IR, and
//! future Perceus reference-counting passes (#3234) will operate directly on it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{Calcit, CalcitImport, CalcitList, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, DYNAMIC_TYPE, MethodKind};
use crate::program;
use crate::snapshot::{WasmExportBinding, parse_wasm_export_binding};

/// A deterministic, whole-program Typed Core IR snapshot.
#[derive(Clone, Debug)]
pub struct TypedProgram {
  pub modules: BTreeMap<Arc<str>, TypedModule>,
}

/// All lowered definitions belonging to one Calcit namespace.
#[derive(Clone, Debug)]
pub struct TypedModule {
  pub namespace: Arc<str>,
  pub defs: BTreeMap<Arc<str>, TypedDef>,
}

/// Static effect flags recorded on a lowered definition.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TypedEffects {
  pub state: bool,
  pub io: bool,
  pub js_ffi: bool,
}

/// One top-level definition in Typed Core IR.
#[derive(Clone, Debug)]
pub struct TypedDef {
  pub ns: Arc<str>,
  pub name: Arc<str>,
  pub schema: Arc<CalcitTypeAnnotation>,
  pub effects: TypedEffects,
  pub kind: TypedDefKind,
}

/// Top-level definition kinds in Typed Core IR.
#[derive(Clone, Debug)]
pub enum TypedDefKind {
  Function(TypedFn),
  GlobalRef {
    init: Box<TypedExpr>,
    value_ty: Arc<CalcitTypeAnnotation>,
  },
  Const(TypedExpr),
}

/// Host boundary export/import classification for a `TypedFn`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TypedExportKind {
  Normal,
  WasmExport { interface: Option<String>, symbol: String },
  WasmImport { module: String, symbol: String },
}

/// A typed parameter or `let` binding.
#[derive(Clone, Debug)]
pub struct TypedParam {
  pub sym: Arc<str>,
  pub idx: u16,
  pub ty: Arc<CalcitTypeAnnotation>,
}

/// A lowered function or closure body.
#[derive(Clone, Debug)]
pub struct TypedFn {
  pub params: Vec<TypedParam>,
  pub rest_param: Option<TypedParam>,
  pub return_ty: Arc<CalcitTypeAnnotation>,
  pub body: Vec<TypedExpr>,
  pub export_kind: TypedExportKind,
}

/// Primitive literal values in Typed Core IR.
#[derive(Clone, Debug, PartialEq)]
pub enum TypedLiteral {
  Unit,
  Nil,
  Bool(bool),
  Number(f64),
  Str(Arc<str>),
  Tag(EdnTag),
  Buffer(Arc<[u8]>),
}

/// An explicitly typed expression node.
#[derive(Clone, Debug)]
pub struct TypedExpr {
  pub ty: Arc<CalcitTypeAnnotation>,
  pub kind: TypedExprKind,
}

/// Expression forms in Typed Core IR.
#[derive(Clone, Debug)]
pub enum TypedExprKind {
  Literal(TypedLiteral),
  Local {
    sym: Arc<str>,
    idx: u16,
  },
  GlobalRef {
    ns: Arc<str>,
    def: Arc<str>,
    def_id: Option<u32>,
  },
  Let {
    binding: TypedParam,
    init: Box<TypedExpr>,
    body: Vec<TypedExpr>,
  },
  If {
    cond: Box<TypedExpr>,
    then_branch: Box<TypedExpr>,
    else_branch: Box<TypedExpr>,
  },
  Recur(Vec<TypedExpr>),
  CallDirect {
    callee_ns: Arc<str>,
    callee_def: Arc<str>,
    args: Vec<TypedExpr>,
  },
  CallProc {
    proc: CalcitProc,
    args: Vec<TypedExpr>,
  },
  CallDynamic {
    callee: Box<TypedExpr>,
    args: Vec<TypedExpr>,
  },
  CallMethod {
    receiver: Box<TypedExpr>,
    method: Arc<str>,
    args: Vec<TypedExpr>,
  },
  Lambda(TypedFn),
  ResetRef {
    target: Box<TypedExpr>,
    value: Box<TypedExpr>,
  },
  Do(Vec<TypedExpr>),
  /// Unlowered legacy/dynamic form retained explicitly so static-core audits
  /// can report and drive opaque coverage down to zero.
  Opaque(Calcit),
}

/// Audit summary produced by [`audit_static_core_ir`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TypedIrAudit {
  pub definitions: usize,
  pub expressions: usize,
  pub dynamic_expressions: Vec<String>,
  pub opaque_expressions: Vec<String>,
}

impl TypedIrAudit {
  pub fn is_clean_static_core(&self) -> bool {
    self.dynamic_expressions.is_empty() && self.opaque_expressions.is_empty()
  }
}

/// Lower a compiled program snapshot into [`TypedProgram`].
///
/// When `namespaces` is `Some`, only those namespaces are lowered; otherwise
/// all non-core namespaces in `compiled` are lowered in deterministic order.
pub fn lower_compiled_program(
  compiled: &program::CompiledProgram,
  namespaces: Option<&HashSet<String>>,
) -> Result<TypedProgram, String> {
  let mut modules = BTreeMap::new();
  for (ns, file_info) in compiled.iter() {
    if let Some(filter) = namespaces {
      if !filter.contains(ns.as_ref()) {
        continue;
      }
    } else if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
      continue;
    }
    let mut defs = BTreeMap::new();
    for (def_name, entry) in file_info.defs.iter() {
      let lowered = lower_definition(ns, def_name, entry, compiled)?;
      defs.insert(def_name.clone(), lowered);
    }
    modules.insert(
      ns.clone(),
      TypedModule {
        namespace: ns.clone(),
        defs,
      },
    );
  }
  Ok(TypedProgram { modules })
}

/// Lower a single compiled definition into [`TypedDef`].
pub fn lower_definition(
  ns: &Arc<str>,
  name: &Arc<str>,
  entry: &program::CompiledDef,
  compiled: &program::CompiledProgram,
) -> Result<TypedDef, String> {
  let schema = entry.schema.clone();
  let effects = extract_effects(&schema);
  let code = &entry.preprocessed_code;

  let kind = match code {
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _)) => {
        let export_kind = classify_export_kind(ns, name, items)?;
        let typed_fn = lower_fn_form(items, &schema, export_kind, compiled);
        TypedDefKind::Function(typed_fn)
      }
      Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => {
        let value_ty = match schema.as_ref() {
          CalcitTypeAnnotation::Ref(inner, _) => inner.clone(),
          _ => DYNAMIC_TYPE.clone(),
        };
        let mut scope = HashMap::new();
        let init = items
          .get(2)
          .map(|expr| lower_expr(expr, &mut scope, compiled))
          .unwrap_or_else(|| TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Unit),
            kind: TypedExprKind::Literal(TypedLiteral::Unit),
          });
        TypedDefKind::GlobalRef {
          init: Box::new(init),
          value_ty,
        }
      }
      _ => {
        let mut scope = HashMap::new();
        TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
      }
    },
    _ => {
      let mut scope = HashMap::new();
      TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
    }
  };

  Ok(TypedDef {
    ns: ns.clone(),
    name: name.clone(),
    schema,
    effects,
    kind,
  })
}

fn extract_effects(schema: &CalcitTypeAnnotation) -> TypedEffects {
  let Some(fn_ty) = schema.resolve_to_fn() else {
    return TypedEffects::default();
  };
  let mut effects = TypedEffects::default();
  for feature in fn_ty.features.iter() {
    match feature.ref_str() {
      "state" => effects.state = true,
      "io" => effects.io = true,
      "js-ffi" => effects.js_ffi = true,
      _ => {}
    }
  }
  effects
}

fn classify_export_kind(ns: &str, name: &str, items: &CalcitList) -> Result<TypedExportKind, String> {
  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::DefWasmExport, _)) => {
      let owner = format!("{ns}/{name}");
      let binding: WasmExportBinding = match program::lookup_def_ffi(ns, name) {
        Some(ffi) => parse_wasm_export_binding(&ffi, &owner)?.unwrap_or_default(),
        None => WasmExportBinding::default(),
      };
      Ok(TypedExportKind::WasmExport {
        interface: binding.interface,
        symbol: binding.symbol.unwrap_or_else(|| name.to_owned()),
      })
    }
    Some(Calcit::Syntax(CalcitSyntax::DefWasmImport, _)) => {
      let module = match items.get(3) {
        Some(Calcit::Str(m)) => m.to_string(),
        _ => String::new(),
      };
      let symbol = match items.get(4) {
        Some(Calcit::Str(s)) => s.to_string(),
        _ => name.to_owned(),
      };
      Ok(TypedExportKind::WasmImport { module, symbol })
    }
    _ => Ok(TypedExportKind::Normal),
  }
}

fn lower_fn_form(
  items: &CalcitList,
  schema: &CalcitTypeAnnotation,
  export_kind: TypedExportKind,
  compiled: &program::CompiledProgram,
) -> TypedFn {
  let fn_sig = schema.resolve_to_fn();
  let mut params = Vec::new();
  let mut rest_param = None;
  let mut scope: HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>> = HashMap::new();

  if let Some(Calcit::List(raw_params)) = items.get(2) {
    let mut next_is_rest = false;
    let mut arg_index = 0usize;
    for raw in raw_params.iter() {
      match raw {
        Calcit::Syntax(CalcitSyntax::ArgSpread, _) => {
          next_is_rest = true;
        }
        Calcit::Local(local) => {
          let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
            local.type_info.clone()
          } else if next_is_rest {
            fn_sig
              .as_ref()
              .and_then(|sig| sig.rest_type.clone())
              .map(|item| Arc::new(CalcitTypeAnnotation::List(item)))
              .unwrap_or_else(|| DYNAMIC_TYPE.clone())
          } else {
            fn_sig
              .as_ref()
              .and_then(|sig| sig.arg_types.get(arg_index).cloned())
              .unwrap_or_else(|| DYNAMIC_TYPE.clone())
          };
          scope.insert((local.sym.clone(), local.idx), ty.clone());
          let param = TypedParam {
            sym: local.sym.clone(),
            idx: local.idx,
            ty,
          };
          if next_is_rest {
            rest_param = Some(param);
            next_is_rest = false;
          } else {
            params.push(param);
            arg_index += 1;
          }
        }
        _ => {}
      }
    }
  }

  let body: Vec<TypedExpr> = if matches!(export_kind, TypedExportKind::WasmImport { .. }) {
    vec![]
  } else {
    items
      .iter()
      .skip(3)
      .filter(|item| !is_hint_fn_form(item))
      .map(|item| lower_expr(item, &mut scope, compiled))
      .collect()
  };

  let return_ty = fn_sig
    .as_ref()
    .map(|sig| sig.return_type.clone())
    .or_else(|| body.last().map(|expr| expr.ty.clone()))
    .unwrap_or_else(|| DYNAMIC_TYPE.clone());

  TypedFn {
    params,
    rest_param,
    return_ty,
    body,
    export_kind,
  }
}

fn is_hint_fn_form(expr: &Calcit) -> bool {
  matches!(
    expr,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
  )
}

fn lower_expr(
  expr: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  match expr {
    Calcit::Unit => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
    },
    Calcit::Nil => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Nil),
      kind: TypedExprKind::Literal(TypedLiteral::Nil),
    },
    Calcit::Bool(b) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::Literal(TypedLiteral::Bool(*b)),
    },
    Calcit::Number(n) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::Literal(TypedLiteral::Number(*n)),
    },
    Calcit::Str(s) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(s.clone())),
    },
    Calcit::Tag(t) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tag),
      kind: TypedExprKind::Literal(TypedLiteral::Tag(t.clone())),
    },
    Calcit::Buffer(b) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Buffer),
      kind: TypedExprKind::Literal(TypedLiteral::Buffer(Arc::from(&b[..]))),
    },
    Calcit::Local(local) => {
      let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
        local.type_info.clone()
      } else {
        scope
          .get(&(local.sym.clone(), local.idx))
          .cloned()
          .unwrap_or_else(|| DYNAMIC_TYPE.clone())
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::Local {
          sym: local.sym.clone(),
          idx: local.idx,
        },
      }
    }
    Calcit::Import(import) => {
      let ty = lookup_import_type(import, compiled);
      TypedExpr {
        ty,
        kind: TypedExprKind::GlobalRef {
          ns: import.ns.clone(),
          def: import.def.clone(),
          def_id: import.def_id,
        },
      }
    }
    Calcit::List(items) => lower_list_expr(items, scope, compiled),
    other => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(other.clone()),
    },
  }
}

fn lower_list_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let Some(head) = items.first() else {
    return TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Do(vec![]),
    };
  };

  match head {
    Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
      let saved = scope.clone();
      let mut binding = TypedParam {
        sym: Arc::from("_"),
        idx: 0,
        ty: DYNAMIC_TYPE.clone(),
      };
      let mut init = TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
      };
      if let Some(Calcit::List(pair)) = items.get(1)
        && let (Some(Calcit::Local(local)), Some(raw_init)) = (pair.first(), pair.get(1))
      {
        init = lower_expr(raw_init, scope, compiled);
        let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
          local.type_info.clone()
        } else {
          init.ty.clone()
        };
        scope.insert((local.sym.clone(), local.idx), ty.clone());
        binding = TypedParam {
          sym: local.sym.clone(),
          idx: local.idx,
          ty,
        };
      }
      let body: Vec<TypedExpr> = items.iter().skip(2).map(|item| lower_expr(item, scope, compiled)).collect();
      let ty = body
        .last()
        .map(|e| e.ty.clone())
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
      *scope = saved;
      TypedExpr {
        ty,
        kind: TypedExprKind::Let {
          binding,
          init: Box::new(init),
          body,
        },
      }
    }
    Calcit::Syntax(CalcitSyntax::If, _) => {
      let cond = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
      });
      let then_branch = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
      });
      let else_branch = items.get(3).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
      });
      let ty = if matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never) {
        else_branch.ty.clone()
      } else {
        then_branch.ty.clone()
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::If {
          cond: Box::new(cond),
          then_branch: Box::new(then_branch),
          else_branch: Box::new(else_branch),
        },
      }
    }
    Calcit::Proc(CalcitProc::Recur) => {
      let args = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Never),
        kind: TypedExprKind::Recur(args),
      }
    }
    Calcit::Syntax(CalcitSyntax::Reset, _) => {
      let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
      });
      let value = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
      });
      TypedExpr {
        ty: value.ty.clone(),
        kind: TypedExprKind::ResetRef {
          target: Box::new(target),
          value: Box::new(value),
        },
      }
    }
    Calcit::Syntax(CalcitSyntax::Defn, _) => {
      let lambda = lower_fn_form(items, &DYNAMIC_TYPE, TypedExportKind::Normal, compiled);
      let fn_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: lambda.params.iter().map(|p| p.ty.clone()).collect(),
        return_type: lambda.return_ty.clone(),
        fn_kind: crate::calcit::SchemaKind::Fn,
        rest_type: lambda.rest_param.as_ref().map(|p| p.ty.clone()),
        features: Arc::new(HashSet::new()),
      })));
      TypedExpr {
        ty: fn_ty,
        kind: TypedExprKind::Lambda(lambda),
      }
    }
    Calcit::Proc(proc) => {
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let ty = infer_proc_return_type(*proc, &args);
      TypedExpr {
        ty,
        kind: TypedExprKind::CallProc { proc: *proc, args },
      }
    }
    Calcit::Import(import) => {
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let callee_ty = lookup_import_type(import, compiled);
      let ty = callee_ty
        .resolve_to_fn()
        .map(|sig| sig.return_type.clone())
        .unwrap_or_else(|| DYNAMIC_TYPE.clone());
      TypedExpr {
        ty,
        kind: TypedExprKind::CallDirect {
          callee_ns: import.ns.clone(),
          callee_def: import.def.clone(),
          args,
        },
      }
    }
    Calcit::Method(method, MethodKind::Invoke(_)) => {
      let receiver = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
      });
      let args: Vec<TypedExpr> = items.iter().skip(2).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::CallMethod {
          receiver: Box::new(receiver),
          method: method.clone(),
          args,
        },
      }
    }
    _ => {
      let callee = lower_expr(head, scope, compiled);
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let ty = callee
        .ty
        .resolve_to_fn()
        .map(|sig| sig.return_type.clone())
        .unwrap_or_else(|| DYNAMIC_TYPE.clone());
      TypedExpr {
        ty,
        kind: TypedExprKind::CallDynamic {
          callee: Box::new(callee),
          args,
        },
      }
    }
  }
}

fn lookup_import_type(import: &CalcitImport, compiled: &program::CompiledProgram) -> Arc<CalcitTypeAnnotation> {
  if let Some(def) = compiled.get(import.ns.as_ref()).and_then(|file| file.defs.get(import.def.as_ref()))
    && !matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    return def.schema.clone();
  }
  program::lookup_def_schema(&import.ns, &import.def)
}

fn infer_proc_return_type(proc: CalcitProc, args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  use CalcitProc::*;
  match proc {
    List => {
      let elem = args
        .first()
        .map(|a| a.ty.clone())
        .filter(|first| args.iter().all(|a| a.ty == *first))
        .unwrap_or_else(|| DYNAMIC_TYPE.clone());
      Arc::new(CalcitTypeAnnotation::List(elem))
    }
    AtomDeref => match args.first().map(|a| a.ty.as_ref()) {
      Some(CalcitTypeAnnotation::Ref(inner, _)) => inner.clone(),
      _ => DYNAMIC_TYPE.clone(),
    },
    Ref => match args.first() {
      Some(inner) => Arc::new(CalcitTypeAnnotation::Ref(inner.ty.clone(), Default::default())),
      None => DYNAMIC_TYPE.clone(),
    },
    Raise | Unreachable | NativeUnreachable => Arc::new(CalcitTypeAnnotation::Never),
    _ => proc
      .get_type_signature()
      .map(|sig| sig.return_type.clone())
      .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
  }
}

/// Audit a [`TypedProgram`] for remaining `Dynamic` types and `Opaque` nodes.
pub fn audit_static_core_ir(program: &TypedProgram) -> TypedIrAudit {
  let mut audit = TypedIrAudit::default();
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      audit.definitions += 1;
      let owner = format!("{ns}/{name}");
      match &def.kind {
        TypedDefKind::Function(f) => {
          for expr in &f.body {
            visit_expr(expr, &owner, &mut audit);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          visit_expr(init, &owner, &mut audit);
        }
        TypedDefKind::Const(expr) => {
          visit_expr(expr, &owner, &mut audit);
        }
      }
    }
  }
  audit
}

fn visit_expr(expr: &TypedExpr, owner: &str, audit: &mut TypedIrAudit) {
  audit.expressions += 1;
  if matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
    audit.dynamic_expressions.push(owner.to_owned());
  }
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } => {}
    TypedExprKind::Let { init, body, .. } => {
      visit_expr(init, owner, audit);
      for item in body {
        visit_expr(item, owner, audit);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      visit_expr(cond, owner, audit);
      visit_expr(then_branch, owner, audit);
      visit_expr(else_branch, owner, audit);
    }
    TypedExprKind::Recur(args) | TypedExprKind::Do(args) => {
      for arg in args {
        visit_expr(arg, owner, audit);
      }
    }
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => {
      for arg in args {
        visit_expr(arg, owner, audit);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      visit_expr(callee, owner, audit);
      for arg in args {
        visit_expr(arg, owner, audit);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      visit_expr(receiver, owner, audit);
      for arg in args {
        visit_expr(arg, owner, audit);
      }
    }
    TypedExprKind::Lambda(f) => {
      for item in &f.body {
        visit_expr(item, owner, audit);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      visit_expr(target, owner, audit);
      visit_expr(value, owner, audit);
    }
    TypedExprKind::Opaque(_) => {
      audit.opaque_expressions.push(owner.to_owned());
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::call_stack::CallStackList;
  use crate::runner::preprocess;
  use std::cell::RefCell;

  #[test]
  fn lowers_static_core_functions_refs_and_named_wasm_exports_with_zero_dynamic_or_opaque() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        '*counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *counter 0
          :examples $ []
          :schema $ quote $ Ref Number
        'add-one $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-one (x)
            let
                next $ &+ x 1
              if (&> next 10) next (&+ next 2)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'handle-msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export handle-msg (text)
            &str:concat |ok: text
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:messaging/handler@0.1.0
              :symbol |handle
          :schema $ quote $ Fn String (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            add-one 5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (ns, file) in core.files {
      snap.files.entry(ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from(["demo.main".to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      crate::calcit::CORE_NS,
      crate::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for def in ["*counter", "add-one", "handle-msg", "main!", "reload!"] {
      preprocess::ensure_ns_def_compiled("demo.main", def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess demo.main/{def} failed: {e}"));
    }
    assert!(
      warnings.borrow().is_empty(),
      "unexpected preprocess warnings: {:?}",
      warnings.borrow()
    );

    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    let ir = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
    let audit = audit_static_core_ir(&ir);
    assert!(
      audit.is_clean_static_core(),
      "expected zero Dynamic and zero Opaque nodes in static-core IR, got: {audit:?}"
    );
    assert_eq!(audit.definitions, 5);

    let module = &ir.modules["demo.main"];
    match &module.defs["handle-msg"].kind {
      TypedDefKind::Function(f) => {
        assert_eq!(
          f.export_kind,
          TypedExportKind::WasmExport {
            interface: Some("demo:messaging/handler@0.1.0".to_owned()),
            symbol: "handle".to_owned(),
          }
        );
        assert_eq!(f.return_ty.as_ref(), &CalcitTypeAnnotation::String);
      }
      other => panic!("expected Function for handle-msg, got {other:?}"),
    }
    match &module.defs["*counter"].kind {
      TypedDefKind::GlobalRef { value_ty, .. } => {
        assert_eq!(value_ty.as_ref(), &CalcitTypeAnnotation::Number);
      }
      other => panic!("expected GlobalRef for *counter, got {other:?}"),
    }
  }
}
