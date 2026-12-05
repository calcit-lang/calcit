use super::component::{component_type_owns_memory, push_checked_alignment, push_checked_memory_region_const, push_lift_element};
use super::*;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum ComponentAbiType {
  Unit,
  Bool,
  Char,
  Buffer,
  List(Box<ComponentAbiType>),
  Tuple(Vec<ComponentAbiType>),
  Number,
  Numeric(CalcitNumericRefinement),
  Option(Box<ComponentAbiType>),
  Result(Box<ComponentAbiType>, Box<ComponentAbiType>),
  String,
  Struct(ComponentStructType),
  Enum(ComponentEnumType),
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ComponentStructType {
  pub(super) id: String,
  pub(super) tag: String,
  /// Fields in WIT source declaration order (for Canonical ABI flat shape and memory offsets).
  pub(super) fields: Vec<ComponentStructField>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ComponentStructField {
  pub(super) name: String,
  pub(super) value_type: ComponentAbiType,
  /// Slot index in Calcit's internal alphabetical `CalcitStructDef.fields`.
  pub(super) internal_index: usize,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ComponentEnumType {
  pub(super) id: String,
  /// Variants in WIT source declaration order (discriminant `0..K-1`).
  pub(super) variants: Vec<ComponentEnumVariant>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ComponentEnumVariant {
  pub(super) tag: String,
  pub(super) payload: Vec<ComponentAbiType>,
  /// Index in Calcit's internal alphabetical `CalcitEnumDef.variants()`.
  pub(super) internal_index: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ComponentExportAdapter {
  pub(super) definition: String,
  pub(super) interface: Option<String>,
  pub(super) symbol: String,
  pub(super) target_index: u32,
  pub(super) invocation: ComponentAbiInvocation,
  pub(super) stackless_tail_import: Option<String>,
  pub(super) stream_consumer: Option<ComponentStreamConsumer>,
  pub(super) task_return_index: Option<u32>,
  pub(super) parameters: Vec<ComponentAbiType>,
  pub(super) result: ComponentAbiType,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ComponentStreamConsumer {
  pub(super) parameter_index: usize,
  pub(super) max_total_bytes: u32,
  pub(super) max_chunk_bytes: u32,
  pub(super) handler_definition: String,
  pub(super) handler_index: u32,
  pub(super) total_limit_variant: u32,
  pub(super) stream_read_index: u32,
  pub(super) stream_cancel_read_index: u32,
  pub(super) stream_drop_readable_index: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ComponentImportAdapter {
  pub(super) definition: String,
  pub(super) module: String,
  pub(super) symbol: String,
  pub(super) raw_index: u32,
  pub(super) source_arity: u32,
  pub(super) invocation: ComponentAbiInvocation,
  pub(super) parameters: Vec<ComponentAbiType>,
  pub(super) result: ComponentAbiType,
}

pub(super) struct ComponentExportRuntime<'a> {
  pub(super) codecs: ComponentValueCodecs<'a>,
  pub(super) cabi_free_index: u32,
  pub(super) drop_indices: &'a BTreeMap<ComponentAbiType, u32>,
  pub(super) turn_enter_index: u32,
  pub(super) turn_exit_index: u32,
  pub(super) rewind_to_mark_index: u32,
  pub(super) comp_globals: ComponentMemoryGlobals,
  pub(super) active_turns_global: u32,
  pub(super) pers_needs_compact_global: Option<u32>,
}

pub(super) fn build_native_host_import_wrapper(
  params: &[ValType],
  results: &[ValType],
  raw_import_idx: u32,
  host_call_depth_global: u32,
) -> CompiledFn {
  let saved_depth = params.len() as u32;
  let mut instructions = vec![
    Instruction::GlobalGet(host_call_depth_global),
    Instruction::LocalTee(saved_depth),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::GlobalSet(host_call_depth_global),
  ];
  for idx in 0..params.len() {
    instructions.push(Instruction::LocalGet(idx as u32));
  }
  instructions.extend([
    Instruction::Call(raw_import_idx),
    Instruction::LocalGet(saved_depth),
    Instruction::GlobalSet(host_call_depth_global),
  ]);
  CompiledFn {
    export_name: None,
    params: params.to_vec(),
    results: results.to_vec(),
    locals: vec![ValType::I32],
    instructions,
  }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ComponentAsyncCanonicalImports {
  pub(super) waitable_set_new: u32,
  pub(super) waitable_set_wait: u32,
  pub(super) waitable_set_drop: u32,
  pub(super) waitable_join: u32,
  pub(super) subtask_drop: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ComponentStacklessCanonicalImports {
  pub(super) context_get: u32,
  pub(super) context_set: u32,
  pub(super) subtask_cancel: u32,
  pub(super) task_cancel: u32,
}

pub(super) fn register_component_stream_canonical_imports(
  host_imports: &mut Vec<HostImport>,
  module: &str,
  symbol: &str,
  consumer: &mut ComponentStreamConsumer,
) {
  let mut register = |name: String, params: Vec<ValType>, results: Vec<ValType>| {
    let index = host_imports.len() as u32;
    host_imports.push(HostImport {
      module: module.into(),
      name,
      params,
      results,
    });
    index
  };
  let suffix = format!("{}]{symbol}", consumer.parameter_index);
  consumer.stream_read_index = register(
    format!("[async-lower][stream-read-{suffix}"),
    vec![ValType::I32, ValType::I32, ValType::I32],
    vec![ValType::I32],
  );
  consumer.stream_cancel_read_index = register(
    format!("[async-lower][stream-cancel-read-{suffix}"),
    vec![ValType::I32],
    vec![ValType::I32],
  );
  consumer.stream_drop_readable_index = register(format!("[stream-drop-readable-{suffix}"), vec![ValType::I32], vec![]);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ComponentAbiInvocation {
  Sync,
  Async,
}

pub(super) const COMPONENT_ASYNC_ROOT_IMPORT_MODULE: &str = "$root";
pub(super) const COMPONENT_ASYNC_EXPORT_IMPORT_MODULE: &str = "[export]$root";
pub(super) const COMPONENT_ASYNC_MAX_FLAT_PARAMETERS: usize = 4;

pub(super) fn register_component_async_canonical_imports(host_imports: &mut Vec<HostImport>) -> ComponentAsyncCanonicalImports {
  let mut register = |name: &str, params: Vec<ValType>, results: Vec<ValType>| {
    let index = host_imports.len() as u32;
    host_imports.push(HostImport {
      module: COMPONENT_ASYNC_ROOT_IMPORT_MODULE.into(),
      name: name.into(),
      params,
      results,
    });
    index
  };
  ComponentAsyncCanonicalImports {
    waitable_set_new: register("[waitable-set-new]", vec![], vec![ValType::I32]),
    waitable_set_wait: register("[waitable-set-wait]", vec![ValType::I32, ValType::I32], vec![ValType::I32]),
    waitable_set_drop: register("[waitable-set-drop]", vec![ValType::I32], vec![]),
    waitable_join: register("[waitable-join]", vec![ValType::I32, ValType::I32], vec![]),
    subtask_drop: register("[subtask-drop]", vec![ValType::I32], vec![]),
  }
}

pub(super) fn register_component_stackless_canonical_imports(host_imports: &mut Vec<HostImport>) -> ComponentStacklessCanonicalImports {
  let mut register = |module: &str, name: &str, params: Vec<ValType>, results: Vec<ValType>| {
    let index = host_imports.len() as u32;
    host_imports.push(HostImport {
      module: module.into(),
      name: name.into(),
      params,
      results,
    });
    index
  };
  ComponentStacklessCanonicalImports {
    context_get: register(COMPONENT_ASYNC_ROOT_IMPORT_MODULE, "[context-get-0]", vec![], vec![ValType::I32]),
    context_set: register(COMPONENT_ASYNC_ROOT_IMPORT_MODULE, "[context-set-0]", vec![ValType::I32], vec![]),
    subtask_cancel: register(
      COMPONENT_ASYNC_ROOT_IMPORT_MODULE,
      "[async-lower][subtask-cancel]",
      vec![ValType::I32],
      vec![ValType::I32],
    ),
    task_cancel: register(COMPONENT_ASYNC_EXPORT_IMPORT_MODULE, "[task-cancel]", vec![], vec![]),
  }
}

pub(super) fn component_async_import_symbol(symbol: &str) -> String {
  format!("[async-lower]{symbol}")
}

pub(super) fn component_export_base_symbol(adapter: &ComponentExportAdapter) -> String {
  if let Some(interface) = &adapter.interface {
    format!("{interface}#{}", adapter.symbol)
  } else {
    adapter.symbol.clone()
  }
}

pub(super) fn component_export_task_return_module(adapter: &ComponentExportAdapter) -> String {
  if let Some(interface) = &adapter.interface {
    format!("[export]{interface}")
  } else {
    COMPONENT_ASYNC_EXPORT_IMPORT_MODULE.to_owned()
  }
}

pub(super) fn component_async_export_symbol(adapter: &ComponentExportAdapter) -> String {
  let base = component_export_base_symbol(adapter);
  if adapter.stackless_tail_import.is_some() || adapter.stream_consumer.is_some() {
    format!("[async-lift]{base}")
  } else {
    format!("[async-lift-stackful]{base}")
  }
}

pub(super) fn component_async_callback_symbol(adapter: &ComponentExportAdapter) -> String {
  format!("[callback][async-lift]{}", component_export_base_symbol(adapter))
}

pub(super) fn component_post_return_symbol(adapter: &ComponentExportAdapter) -> String {
  format!("cabi_post_{}", component_export_emitted_symbol(adapter))
}

pub(super) fn component_export_needs_post_return(adapter: &ComponentExportAdapter) -> bool {
  if adapter.invocation == ComponentAbiInvocation::Async || matches!(adapter.result, ComponentAbiType::Unit) {
    return false;
  }
  match &adapter.result {
    ComponentAbiType::Buffer | ComponentAbiType::String | ComponentAbiType::List(_) => true,
    ComponentAbiType::Tuple(_)
    | ComponentAbiType::Option(_)
    | ComponentAbiType::Result(_, _)
    | ComponentAbiType::Struct(_)
    | ComponentAbiType::Enum(_) => component_flat_types(&adapter.result).len() > 1,
    ComponentAbiType::Unit
    | ComponentAbiType::Bool
    | ComponentAbiType::Char
    | ComponentAbiType::Number
    | ComponentAbiType::Numeric(_) => false,
  }
}

pub(super) fn component_import_emitted_symbol(adapter: &ComponentImportAdapter) -> String {
  if adapter.invocation == ComponentAbiInvocation::Async {
    component_async_import_symbol(&adapter.symbol)
  } else {
    adapter.symbol.clone()
  }
}

pub(super) fn component_export_emitted_symbol(adapter: &ComponentExportAdapter) -> String {
  if adapter.invocation == ComponentAbiInvocation::Async {
    component_async_export_symbol(adapter)
  } else {
    component_export_base_symbol(adapter)
  }
}

pub(super) fn component_task_return_symbol(symbol: &str) -> String {
  format!("[task-return]{symbol}")
}

#[cfg(test)]
pub(super) fn component_abi_type(annotation: &CalcitTypeAnnotation, definition: &str, path: &str) -> Result<ComponentAbiType, String> {
  component_abi_type_inner(annotation, definition, path, &mut Vec::new(), None)
}

pub(super) fn component_abi_type_inner(
  annotation: &CalcitTypeAnnotation,
  definition: &str,
  path: &str,
  nominal_stack: &mut Vec<String>,
  program_data: Option<&program::CompiledProgram>,
) -> Result<ComponentAbiType, String> {
  match annotation {
    CalcitTypeAnnotation::Unit => Ok(ComponentAbiType::Unit),
    CalcitTypeAnnotation::Bool => Ok(ComponentAbiType::Bool),
    CalcitTypeAnnotation::Buffer => Ok(ComponentAbiType::Buffer),
    CalcitTypeAnnotation::List(item) => Ok(ComponentAbiType::List(Box::new(component_abi_type_inner(
      item,
      definition,
      &format!("{path}.item"),
      nominal_stack,
      program_data,
    )?))),
    CalcitTypeAnnotation::Tuple(items) => {
      if items.is_empty() {
        return Err(format!(
          "E_COMPONENT_ABI_EMPTY_TUPLE: `{definition}` at `{path}` cannot use an empty Tuple; WIT tuples require at least one element"
        ));
      }
      let converted = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
          let element = component_abi_type_inner(item, definition, &format!("{path}.items[{index}]"), nominal_stack, program_data)?;
          if matches!(element, ComponentAbiType::Unit) {
            return Err(format!(
              "E_COMPONENT_ABI_UNIT_TUPLE_ELEMENT: `{definition}` at `{path}.items[{index}]` cannot use Unit as a Tuple element"
            ));
          }
          Ok(element)
        })
        .collect::<Result<Vec<_>, _>>()?;
      Ok(ComponentAbiType::Tuple(converted))
    }
    CalcitTypeAnnotation::Number => Ok(ComponentAbiType::Number),
    CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Char) => Ok(ComponentAbiType::Char),
    CalcitTypeAnnotation::Numeric(kind) => Ok(ComponentAbiType::Numeric(*kind)),
    CalcitTypeAnnotation::String => Ok(ComponentAbiType::String),
    CalcitTypeAnnotation::TypeRef(name, arguments) => {
      let name = name.trim_start_matches('\'').trim_start_matches(':');
      match (name, arguments.as_slice()) {
        ("Option" | "calcit.core/Option", [item]) => Ok(ComponentAbiType::Option(Box::new(component_abi_type_inner(
          item,
          definition,
          &format!("{path}.item"),
          nominal_stack,
          program_data,
        )?))),
        ("Result" | "calcit.core/Result", [ok, error]) => Ok(ComponentAbiType::Result(
          Box::new(component_abi_type_inner(
            ok,
            definition,
            &format!("{path}.ok"),
            nominal_stack,
            program_data,
          )?),
          Box::new(component_abi_type_inner(
            error,
            definition,
            &format!("{path}.error"),
            nominal_stack,
            program_data,
          )?),
        )),
        ("StreamConsumeError" | "calcit.core/StreamConsumeError", []) => Ok(ComponentAbiType::Enum(ComponentEnumType {
          id: "calcit.core/StreamConsumeError".into(),
          variants: vec![ComponentEnumVariant {
            tag: "total-limit".into(),
            payload: vec![],
            internal_index: 0,
          }],
        })),
        ("Option" | "calcit.core/Option", _) => Err(format!(
          "E_COMPONENT_ABI_TYPE_ARGUMENT_ARITY: `{definition}` at `{path}` requires Option<T> with exactly one type argument"
        )),
        ("Result" | "calcit.core/Result", _) => Err(format!(
          "E_COMPONENT_ABI_TYPE_ARGUMENT_ARITY: `{definition}` at `{path}` requires Result<T, E> with exactly two type arguments"
        )),
        _ => {
          if let Some(struct_def) = resolve_component_struct_ref(name, definition, program_data) {
            component_abi_type_inner(
              &CalcitTypeAnnotation::Struct(struct_def, arguments.clone()),
              definition,
              path,
              nominal_stack,
              program_data,
            )
          } else if let Some(enum_def) = resolve_component_enum_ref(name, definition, program_data) {
            component_abi_type_inner(
              &CalcitTypeAnnotation::Enum(enum_def, arguments.clone()),
              definition,
              path,
              nominal_stack,
              program_data,
            )
          } else {
            let expanded = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(annotation.clone()));
            if expanded.as_ref() != annotation {
              return component_abi_type_inner(expanded.as_ref(), definition, path, nominal_stack, program_data);
            }
            Err(format!(
              "E_COMPONENT_ABI_UNSUPPORTED_TYPE: `{definition}` at `{path}` uses `{annotation}`, but this adapter slice only supports Unit results, Bool, Char, Buffer, List<T>, Tuple<...>, Number, Option<T>, Result<T, E>, String, monomorphic Struct records, and monomorphic Enum variants"
            ))
          }
        }
      }
    }
    CalcitTypeAnnotation::Struct(struct_def, arguments) => {
      if struct_def.generics.len() != arguments.len() {
        return Err(format!(
          "E_COMPONENT_ABI_TYPE_ARGUMENT_ARITY: `{definition}` at `{path}` requires `{}` with {} type argument(s), got {}",
          struct_def.name,
          struct_def.generics.len(),
          arguments.len()
        ));
      }
      if struct_def.fields.len() != struct_def.field_types.len() {
        return Err(format!(
          "E_COMPONENT_ABI_STRUCT_FIELDS: `{definition}` at `{path}` uses `{}` with {} field name(s) but {} field type(s)",
          struct_def.name,
          struct_def.fields.len(),
          struct_def.field_types.len()
        ));
      }
      if struct_def.declaration_fields().len() != struct_def.fields.len() {
        return Err(format!(
          "E_COMPONENT_ABI_STRUCT_FIELDS: `{definition}` at `{path}` uses `{}` with {} declaration field(s) but {} normalized field(s)",
          struct_def.name,
          struct_def.declaration_fields().len(),
          struct_def.fields.len()
        ));
      }
      let id = struct_def
        .definition_ref
        .as_deref()
        .unwrap_or_else(|| struct_def.name.ref_str())
        .to_owned();
      let application = if arguments.is_empty() {
        id.clone()
      } else {
        format!(
          "{id}<{}>",
          arguments.iter().map(|item| item.to_brief_string()).collect::<Vec<_>>().join(",")
        )
      };
      if nominal_stack.contains(&application) {
        return Err(format!(
          "E_COMPONENT_ABI_RECURSIVE_STRUCT: `{definition}` at `{path}` recursively reaches `{application}`, which is not supported by the synchronous record adapter"
        ));
      }
      nominal_stack.push(application);
      let bindings = struct_def
        .generics
        .iter()
        .cloned()
        .zip(arguments.iter().cloned())
        .collect::<HashMap<_, _>>();
      let fields = struct_def
        .declaration_fields()
        .iter()
        .map(|field| {
          let internal_index = struct_def.index_of(field.ref_str()).ok_or_else(|| {
            format!(
              "E_COMPONENT_ABI_STRUCT_FIELDS: `{definition}` at `{path}` uses `{}` with missing internal slot for field `{}`",
              struct_def.name,
              field.ref_str()
            )
          })?;
          let field_type = &struct_def.field_types[internal_index];
          let resolved = field_type.substitute_type_vars(&bindings);
          let resolved = match struct_def.definition_ref.as_deref().and_then(|r| r.rsplit_once('/')) {
            Some((decl_ns, _)) => calcit_core::calcit::type_refs::qualify_namespace_type_refs(resolved, decl_ns),
            None => resolved,
          };
          component_abi_type_inner(
            resolved.as_ref(),
            definition,
            &format!("{path}.fields.{}", field.ref_str()),
            nominal_stack,
            program_data,
          )
          .map(|value_type| ComponentStructField {
            name: field.ref_str().to_owned(),
            value_type,
            internal_index,
          })
        })
        .collect::<Result<Vec<_>, _>>();
      nominal_stack.pop();
      Ok(ComponentAbiType::Struct(ComponentStructType {
        id,
        tag: struct_def.name.ref_str().to_owned(),
        fields: fields?,
      }))
    }
    CalcitTypeAnnotation::StructValue(struct_def) => component_abi_type_inner(
      &CalcitTypeAnnotation::Struct(struct_def.clone(), Arc::new(vec![])),
      definition,
      path,
      nominal_stack,
      program_data,
    ),
    CalcitTypeAnnotation::Enum(enum_def, arguments) => {
      if !enum_def.generics().is_empty() || !arguments.is_empty() {
        return Err(format!(
          "E_COMPONENT_ABI_UNSUPPORTED_GENERIC: `{definition}` at `{path}` requires a non-generic Enum declaration"
        ));
      }
      let id = enum_def
        .definition_ref()
        .map_or_else(|| enum_def.name().ref_str(), AsRef::as_ref)
        .to_owned();
      if nominal_stack.contains(&id) {
        return Err(format!(
          "E_COMPONENT_ABI_RECURSIVE_ENUM: `{definition}` at `{path}` recursively reaches `{id}`, which is not supported by the synchronous variant adapter"
        ));
      }
      nominal_stack.push(id.clone());
      let variants = enum_def
        .variants_in_declaration_order()
        .into_iter()
        .enumerate()
        .map(|(variant_index, variant)| {
          let internal_index = enum_def.variant_index(&variant.tag).ok_or_else(|| {
            format!(
              "E_COMPONENT_ABI_UNSUPPORTED_TYPE: `{definition}` at `{path}` uses `{}` with missing internal variant `{}`",
              enum_def.name(),
              variant.tag.ref_str()
            )
          })?;
          let payload = variant
            .payload_types()
            .iter()
            .enumerate()
            .map(|(payload_index, payload_type)| {
              let qualified_payload = match enum_def.definition_ref().and_then(|r| r.rsplit_once('/')) {
                Some((decl_ns, _)) => calcit_core::calcit::type_refs::qualify_namespace_type_refs(payload_type.clone(), decl_ns),
                None => payload_type.clone(),
              };
              let converted = component_abi_type_inner(
                qualified_payload.as_ref(),
                definition,
                &format!("{path}.variants[{variant_index}].payload[{payload_index}]"),
                nominal_stack,
                program_data,
              )?;
              if matches!(converted, ComponentAbiType::Unit) {
                return Err(format!(
                  "E_COMPONENT_ABI_UNIT_ENUM_PAYLOAD: `{definition}` at `{path}.variants[{variant_index}].payload[{payload_index}]` cannot use Unit as an explicit payload; omit the payload instead"
                ));
              }
              Ok(converted)
            })
            .collect::<Result<Vec<_>, _>>()?;
          Ok(ComponentEnumVariant {
            tag: variant.tag.ref_str().to_owned(),
            payload,
            internal_index,
          })
        })
        .collect::<Result<Vec<_>, String>>();
      nominal_stack.pop();
      let variants = variants?;
      if variants.is_empty() {
        return Err(format!(
          "E_COMPONENT_ABI_EMPTY_ENUM: `{definition}` at `{path}` uses `{id}` without variants"
        ));
      }
      Ok(ComponentAbiType::Enum(ComponentEnumType { id, variants }))
    }
    CalcitTypeAnnotation::EnumValue(enum_def) => component_abi_type_inner(
      &CalcitTypeAnnotation::Enum(enum_def.clone(), Arc::new(vec![])),
      definition,
      path,
      nominal_stack,
      program_data,
    ),
    other => Err(format!(
      "E_COMPONENT_ABI_UNSUPPORTED_TYPE: `{definition}` at `{path}` uses `{other}`, but this adapter slice only supports Unit results, Bool, Char, Buffer, List<T>, Tuple<...>, Number, Option<T>, Result<T, E>, String, monomorphic Struct records, and monomorphic Enum variants"
    )),
  }
}

fn resolve_component_type_ns_def(name: &str, owner_definition: &str) -> Option<(String, String)> {
  let clean = name.trim_start_matches('\'').trim_start_matches(':');
  if let Some((owner_ns, _)) = owner_definition.rsplit_once('/')
    && let Some((ns, def)) = program::resolve_type_name_in_ns(owner_ns, clean)
  {
    return Some((ns.to_string(), def.to_string()));
  }
  clean
    .rsplit_once('/')
    .or_else(|| owner_definition.rsplit_once('/').map(|(namespace, _)| (namespace, clean)))
    .map(|(ns, def)| (ns.to_string(), def.to_string()))
}

pub(super) fn resolve_component_enum_ref(
  name: &str,
  owner_definition: &str,
  program_data: Option<&program::CompiledProgram>,
) -> Option<Arc<CalcitEnumDef>> {
  let (namespace, definition) = resolve_component_type_ns_def(name, owner_definition)?;
  let compiled = program_data
    .and_then(|program_data| {
      program_data
        .get(namespace.as_str())
        .and_then(|file| file.defs.get(definition.as_str()))
        .cloned()
    })
    .or_else(|| program::lookup_compiled_def(&namespace, &definition))?;
  match compiled.schema.as_ref() {
    CalcitTypeAnnotation::EnumDef(enum_def) => Some(enum_def.clone()),
    CalcitTypeAnnotation::Enum(enum_def, _) | CalcitTypeAnnotation::EnumValue(enum_def) => Some(enum_def.clone()),
    _ => compiled
      .source_code
      .iter()
      .chain([&compiled.preprocessed_code, &compiled.codegen_form])
      .find_map(|code| match code {
        Calcit::EnumDef(enum_def) => Some(enum_def.clone()),
        code => match calcit_core::calcit::type_annotation::resolve_type_def_from_code(code) {
          Some(Calcit::EnumDef(enum_def)) => Some(enum_def),
          _ => None,
        },
      }),
  }
}

pub(super) fn resolve_component_struct_ref(
  name: &str,
  owner_definition: &str,
  program_data: Option<&program::CompiledProgram>,
) -> Option<Arc<CalcitStructDef>> {
  let (namespace, definition) = resolve_component_type_ns_def(name, owner_definition)?;
  let compiled = program_data
    .and_then(|program_data| {
      program_data
        .get(namespace.as_str())
        .and_then(|file| file.defs.get(definition.as_str()))
        .cloned()
    })
    .or_else(|| program::lookup_compiled_def(&namespace, &definition))?;
  match compiled.schema.as_ref() {
    CalcitTypeAnnotation::StructDef(struct_def) => Some(struct_def.clone()),
    CalcitTypeAnnotation::Struct(struct_def, _) | CalcitTypeAnnotation::StructValue(struct_def) => Some(struct_def.clone()),
    _ => compiled
      .source_code
      .iter()
      .chain([&compiled.preprocessed_code, &compiled.codegen_form])
      .find_map(|code| match code {
        Calcit::StructDef(struct_def) => Some(struct_def.clone()),
        code => match calcit_core::calcit::type_annotation::resolve_type_def_from_code(code) {
          Some(Calcit::StructDef(struct_def)) => Some(struct_def),
          _ => None,
        },
      }),
  }
}

pub(super) fn component_function_schema(
  compiled: &program::CompiledDef,
  definition: &str,
  source_arity: usize,
  program_data: &program::CompiledProgram,
  allow_readable_byte_stream: bool,
) -> Result<(Vec<ComponentAbiType>, ComponentAbiType, ComponentAbiInvocation), String> {
  let qualified_schema = match definition.rsplit_once('/') {
    Some((ns, _)) => calcit_core::calcit::type_refs::qualify_namespace_type_refs(compiled.schema.clone(), ns),
    None => compiled.schema.clone(),
  };
  let signature = qualified_schema
    .resolve_to_fn()
    .ok_or_else(|| format!("E_COMPONENT_ABI_MISSING_SCHEMA: `{definition}` at `logical_schema` requires a resolved function schema"))?;
  let invocation = if signature.is_async_invocation() {
    ComponentAbiInvocation::Async
  } else {
    ComponentAbiInvocation::Sync
  };
  if !signature.generics.is_empty() {
    return Err(format!(
      "E_COMPONENT_ABI_UNSUPPORTED_GENERIC: `{definition}` at `logical_schema.generics` must be monomorphized"
    ));
  }
  if signature.rest_type.is_some() {
    return Err(format!(
      "E_COMPONENT_ABI_UNSUPPORTED_ARITY: `{definition}` at `logical_schema.rest` must use fixed arity"
    ));
  }
  let parameters = signature
    .arg_types
    .iter()
    .enumerate()
    .map(|(index, annotation)| {
      if is_readable_byte_stream_annotation(annotation) {
        if allow_readable_byte_stream {
          Ok(ComponentAbiType::Numeric(CalcitNumericRefinement::UInt32))
        } else {
          Err(format!(
            "E_COMPONENT_ABI_STREAM_DIRECTION: `{definition}` at `logical_schema.parameters[{index}]` can consume ReadableByteStream only from an async Component export"
          ))
        }
      } else {
        component_abi_type_inner(
          annotation,
          definition,
          &format!("logical_schema.parameters[{index}]"),
          &mut Vec::new(),
          Some(program_data),
        )
      }
    })
    .collect::<Result<Vec<_>, _>>()?;
  if let Some(index) = parameters.iter().position(|parameter| matches!(parameter, ComponentAbiType::Unit)) {
    return Err(format!(
      "E_COMPONENT_ABI_UNIT_PARAMETER: `{definition}` at `logical_schema.parameters[{index}]` cannot use Unit as a parameter; omit that parameter instead"
    ));
  }
  if parameters.len() != source_arity {
    return Err(format!(
      "E_COMPONENT_ABI_SCHEMA_ARITY: `{definition}` declares {source_arity} source parameters but its schema declares {}",
      parameters.len()
    ));
  }
  let result = component_abi_type_inner(
    &signature.return_type,
    definition,
    "logical_schema.result",
    &mut Vec::new(),
    Some(program_data),
  )?;
  Ok((parameters, result, invocation))
}

pub(super) fn is_readable_byte_stream_annotation(annotation: &CalcitTypeAnnotation) -> bool {
  matches!(
    annotation,
    CalcitTypeAnnotation::TypeRef(name, arguments)
      if arguments.is_empty()
        && matches!(name.trim_start_matches('\'').trim_start_matches(':'), "ReadableByteStream" | "calcit.core/ReadableByteStream")
  )
}

pub(super) const COMPONENT_MAX_FLAT_PARAMETERS: usize = 16;

pub(super) fn component_flat_parameter_count(parameters: &[ComponentAbiType]) -> usize {
  parameters
    .iter()
    .map(|parameter| component_flat_types(parameter).len())
    .sum::<usize>()
}

pub(super) fn component_import_uses_indirect_parameters(adapter: &ComponentImportAdapter) -> bool {
  let limit = match adapter.invocation {
    ComponentAbiInvocation::Sync => COMPONENT_MAX_FLAT_PARAMETERS,
    ComponentAbiInvocation::Async => COMPONENT_ASYNC_MAX_FLAT_PARAMETERS,
  };
  component_flat_parameter_count(&adapter.parameters) > limit
}

pub(super) fn component_export_uses_indirect_parameters(adapter: &ComponentExportAdapter) -> bool {
  component_flat_parameter_count(&adapter.parameters) > COMPONENT_MAX_FLAT_PARAMETERS
}

pub(super) fn component_flat_types(value_type: &ComponentAbiType) -> Vec<ValType> {
  match value_type {
    ComponentAbiType::Unit => vec![],
    ComponentAbiType::Bool | ComponentAbiType::Char => vec![ValType::I32],
    ComponentAbiType::Number => vec![ValType::F64],
    ComponentAbiType::Numeric(kind) => vec![component_numeric_flat_type(*kind)],
    ComponentAbiType::Buffer | ComponentAbiType::List(_) | ComponentAbiType::String => vec![ValType::I32, ValType::I32],
    ComponentAbiType::Tuple(items) => items.iter().flat_map(component_flat_types).collect(),
    ComponentAbiType::Option(item) => {
      let mut flattened = vec![ValType::I32];
      flattened.extend(component_join_flat_types(&[], &component_flat_types(item)));
      flattened
    }
    ComponentAbiType::Result(ok, error) => {
      let mut flattened = vec![ValType::I32];
      flattened.extend(component_join_flat_types(&component_flat_types(ok), &component_flat_types(error)));
      flattened
    }
    ComponentAbiType::Struct(record) => record
      .fields
      .iter()
      .flat_map(|field| component_flat_types(&field.value_type))
      .collect(),
    ComponentAbiType::Enum(enum_type) => {
      let joined = enum_type.variants.iter().fold(Vec::new(), |joined, variant| {
        let flattened = variant.payload.iter().flat_map(component_flat_types).collect::<Vec<_>>();
        component_join_flat_types(&joined, &flattened)
      });
      let mut flattened = vec![ValType::I32];
      flattened.extend(joined);
      flattened
    }
  }
}

pub(super) fn component_join_flat_types(left: &[ValType], right: &[ValType]) -> Vec<ValType> {
  let width = left.len().max(right.len());
  (0..width)
    .map(|index| match (left.get(index), right.get(index)) {
      (Some(left), Some(right)) if left == right => *left,
      (Some(ValType::I32), Some(ValType::F32)) | (Some(ValType::F32), Some(ValType::I32)) => ValType::I32,
      (Some(_), Some(_)) => ValType::I64,
      (Some(value), None) | (None, Some(value)) => *value,
      (None, None) => unreachable!("join width is derived from the longer shape"),
    })
    .collect()
}

pub(super) fn component_numeric_flat_type(kind: CalcitNumericRefinement) -> ValType {
  match kind {
    CalcitNumericRefinement::Int8
    | CalcitNumericRefinement::UInt8
    | CalcitNumericRefinement::Int16
    | CalcitNumericRefinement::UInt16
    | CalcitNumericRefinement::Int32
    | CalcitNumericRefinement::UInt32
    | CalcitNumericRefinement::Char => ValType::I32,
    CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 => ValType::I64,
    CalcitNumericRefinement::Float32 => ValType::F32,
    CalcitNumericRefinement::Float64 => ValType::F64,
  }
}

pub(super) fn collect_component_import_adapters(
  program_data: &program::CompiledProgram,
) -> Result<Vec<ComponentImportAdapter>, String> {
  collect_component_import_adapters_inner(program_data, false, true)
}

pub(super) fn collect_component_import_adapters_inner(
  program_data: &program::CompiledProgram,
  wrap_http_db_errors: bool,
  allow_custom_imports: bool,
) -> Result<Vec<ComponentImportAdapter>, String> {
  let mut adapters = Vec::new();
  for namespace in deterministic_namespace_order(program_data, None) {
    let file = program_data.get(namespace.as_str()).expect("ordered namespace must exist");
    for (name, compiled) in deterministic_definition_order(file) {
      if !is_wasm_import_def(&compiled.preprocessed_code) {
        continue;
      }
      let definition = format!("{namespace}/{name}");
      let (module, symbol, args) = parse_wasm_import_def(&compiled.preprocessed_code)
        .ok_or_else(|| format!("E_COMPONENT_ABI_IMPORT: `{definition}` must use `defwasm-import name (args) |module |field`"))?;
      if !allow_custom_imports && module != http_outgoing::MODULE && !http_proxy::is_wasi_http_db_module(&module) {
        return Err(format!(
          "E_WASM_CAPABILITY: `{definition}` declares custom WASM import `{module}`; only `calcit:db/sql@0.1.0`, `calcit:db/kv@0.1.0` and `calcit:http/upstream@0.1.0` are permitted on `calcit wasi --world http` (pass `--emit-core` to emit a composable core module)"
        ));
      }
      if matches!(
        module.as_str(),
        COMPONENT_ASYNC_ROOT_IMPORT_MODULE | COMPONENT_ASYNC_EXPORT_IMPORT_MODULE
      ) {
        return Err(format!(
          "E_COMPONENT_ABI_RESERVED_IMPORT: `{definition}` cannot declare the compiler-reserved module `{module}`"
        ));
      }
      let map_db_err = |err: String| {
        if wrap_http_db_errors && http_proxy::is_wasi_http_db_module(&module) {
          let context = format!("{definition} ({module}.{symbol})");
          http_proxy::format_wasi_http_db_import_error(&context, &err)
        } else {
          err
        }
      };
      let source_arity = wasm_import_arity(&args)
        .map_err(|reason| format!("E_COMPONENT_ABI_UNSUPPORTED_ARITY: `{definition}` at `logical_schema.parameters` {reason}"))
        .map_err(&map_db_err)?;
      let (parameters, result, invocation) =
        component_function_schema(compiled, &definition, source_arity as usize, program_data, false).map_err(&map_db_err)?;
      adapters.push(ComponentImportAdapter {
        definition,
        module,
        symbol,
        raw_index: 0,
        source_arity,
        invocation,
        parameters,
        result,
      });
    }
  }
  adapters.sort_unstable_by(|left, right| left.definition.cmp(&right.definition));
  validate_component_import_symbols_inner(&adapters, wrap_http_db_errors)?;
  Ok(adapters)
}

pub(super) fn direct_tail_import_definition(body: &[Calcit], args: &CalcitFnArgs) -> Option<String> {
  let expressions = body
    .iter()
    .filter(|item| !calcit_core::builtins::syntax::is_function_metadata_hint(item))
    .collect::<Vec<_>>();
  let [Calcit::List(call)] = expressions.as_slice() else {
    return None;
  };
  let Calcit::Import(import) = call.first()? else {
    return None;
  };
  let parameters = fn_param_names(args);
  if call.len() != parameters.len() + 1 {
    return None;
  }
  for (argument, parameter) in call.iter().skip(1).zip(parameters) {
    let Calcit::Local(local) = argument else {
      return None;
    };
    if local.sym.as_ref() != parameter {
      return None;
    }
  }
  Some(format!("{}/{}", import.ns, import.def))
}

pub(super) fn direct_definition_reference(value: &Calcit) -> Option<String> {
  match value {
    Calcit::Import(import) => Some(format!("{}/{}", import.ns, import.def)),
    Calcit::Symbol { sym, info, .. } => Some(format!("{}/{}", info.at_ns, sym)),
    Calcit::Fn { info, .. } if info.def_ref.is_some() => info
      .def_ref
      .as_ref()
      .map(|def_ref| format!("{}/{}", def_ref.def_ns, def_ref.def_name)),
    _ => None,
  }
}

pub(super) fn is_consume_readable_byte_stream(value: &Calcit) -> bool {
  match value {
    Calcit::Import(import) => import.def.as_ref() == "consume-readable-byte-stream",
    Calcit::Symbol { sym, .. } => sym.as_ref() == "consume-readable-byte-stream",
    _ => false,
  }
}

pub(super) fn positive_u32_literal(value: &Calcit, definition: &str, path: &str) -> Result<u32, String> {
  let Calcit::Number(value) = value else {
    return Err(format!(
      "E_COMPONENT_STREAM_LITERAL_BOUND: `{definition}` at `{path}` must be a positive integer literal"
    ));
  };
  if !value.is_finite() || value.fract() != 0.0 || *value <= 0.0 || *value > i32::MAX as f64 {
    return Err(format!(
      "E_COMPONENT_STREAM_LITERAL_BOUND: `{definition}` at `{path}` must be a positive integer literal no greater than {}",
      i32::MAX
    ));
  }
  Ok(*value as u32)
}

pub(super) fn component_stream_total_limit_variant(result: &ComponentAbiType, definition: &str) -> Result<u32, String> {
  let ComponentAbiType::Result(ok, error) = result else {
    return Err(format!(
      "E_COMPONENT_STREAM_RESULT: `{definition}` must return Result<Unit, StreamConsumeError>"
    ));
  };
  if !matches!(ok.as_ref(), ComponentAbiType::Unit) {
    return Err(format!(
      "E_COMPONENT_STREAM_RESULT: `{definition}` must return Result<Unit, StreamConsumeError>"
    ));
  }
  let ComponentAbiType::Enum(error) = error.as_ref() else {
    return Err(format!(
      "E_COMPONENT_STREAM_RESULT: `{definition}` must use a named StreamConsumeError enum"
    ));
  };
  if error.id != "calcit.core/StreamConsumeError" {
    return Err(format!(
      "E_COMPONENT_STREAM_RESULT: `{definition}` must return Result<Unit, StreamConsumeError>, not `{}`",
      error.id
    ));
  }
  error
    .variants
    .iter()
    .position(|variant| variant.tag == "total-limit" && variant.payload.is_empty())
    .map(|index| index as u32)
    .ok_or_else(|| {
      format!(
        "E_COMPONENT_STREAM_RESULT: `{definition}` error enum `{}` must define a payload-free `:total-limit` variant",
        error.id
      )
    })
}

pub(super) fn component_stream_consumer(
  definition: &str,
  body: &[Calcit],
  args: &CalcitFnArgs,
  signature: &CalcitFnTypeAnnotation,
  result: &ComponentAbiType,
  program_data: &program::CompiledProgram,
) -> Result<Option<ComponentStreamConsumer>, String> {
  let stream_parameters = signature
    .arg_types
    .iter()
    .enumerate()
    .filter(|(_, annotation)| is_readable_byte_stream_annotation(annotation))
    .map(|(index, _)| index)
    .collect::<Vec<_>>();
  if stream_parameters.is_empty() {
    return Ok(None);
  }
  let [parameter_index] = stream_parameters.as_slice() else {
    return Err(format!(
      "E_COMPONENT_STREAM_PARAMETER_COUNT: `{definition}` must consume exactly one ReadableByteStream"
    ));
  };
  if signature.arg_types.len() != 1 || *parameter_index != 0 {
    return Err(format!(
      "E_COMPONENT_STREAM_PARAMETER_COUNT: `{definition}` first slice requires ReadableByteStream to be the only parameter"
    ));
  }
  if !signature.is_async_invocation() {
    return Err(format!(
      "E_COMPONENT_STREAM_REQUIRES_ASYNC: `{definition}` must use an async function schema"
    ));
  }
  let expressions = body
    .iter()
    .filter(|item| !calcit_core::builtins::syntax::is_function_metadata_hint(item))
    .collect::<Vec<_>>();
  let [Calcit::List(call)] = expressions.as_slice() else {
    return Err(format!(
      "E_COMPONENT_STREAM_CONSUMER_SHAPE: `{definition}` must contain exactly one `consume-readable-byte-stream stream max-total-bytes max-chunk-bytes on-chunk` expression"
    ));
  };
  let (Some(head), Some(stream), Some(max_total), Some(max_chunk), Some(handler)) =
    (call.get(0), call.get(1), call.get(2), call.get(3), call.get(4))
  else {
    return Err(format!(
      "E_COMPONENT_STREAM_CONSUMER_SHAPE: `{definition}` must call `consume-readable-byte-stream` with four arguments"
    ));
  };
  if call.len() != 5 {
    return Err(format!(
      "E_COMPONENT_STREAM_CONSUMER_SHAPE: `{definition}` must call `consume-readable-byte-stream` with four arguments"
    ));
  }
  if !is_consume_readable_byte_stream(head) {
    return Err(format!(
      "E_COMPONENT_STREAM_CONSUMER_SHAPE: `{definition}` must delegate its stream parameter to `consume-readable-byte-stream`"
    ));
  }
  let parameters = fn_param_names(args);
  let Some(parameter_name) = parameters.get(*parameter_index) else {
    return Err(format!(
      "E_COMPONENT_STREAM_PARAMETER: `{definition}` stream parameter is missing from the source arguments"
    ));
  };
  if !matches!(stream, Calcit::Local(local) if local.sym.as_ref() == parameter_name) {
    return Err(format!(
      "E_COMPONENT_STREAM_PARAMETER: `{definition}` must pass its ReadableByteStream parameter directly without storing, copying, or wrapping it"
    ));
  }
  let max_total_bytes = positive_u32_literal(max_total, definition, "consume-readable-byte-stream.max-total-bytes")?;
  let max_chunk_bytes = positive_u32_literal(max_chunk, definition, "consume-readable-byte-stream.max-chunk-bytes")?;
  if max_chunk_bytes > max_total_bytes {
    return Err(format!(
      "E_COMPONENT_STREAM_BOUND_ORDER: `{definition}` max-chunk-bytes ({max_chunk_bytes}) cannot exceed max-total-bytes ({max_total_bytes})"
    ));
  }
  let handler_definition = direct_definition_reference(handler).ok_or_else(|| {
    format!(
      "E_COMPONENT_STREAM_HANDLER: `{definition}` requires a top-level `(Buffer) -> Bool` handler; inline or dynamic callbacks are not supported"
    )
  })?;
  let (handler_namespace, handler_name) = handler_definition
    .rsplit_once('/')
    .ok_or_else(|| format!("E_COMPONENT_STREAM_HANDLER: invalid handler `{handler_definition}`"))?;
  let handler = program_data
    .get(handler_namespace)
    .and_then(|file| file.defs.get(handler_name))
    .ok_or_else(|| format!("E_COMPONENT_STREAM_HANDLER: `{definition}` cannot resolve handler `{handler_definition}`"))?;
  let handler_signature = handler
    .schema
    .resolve_to_fn()
    .ok_or_else(|| format!("E_COMPONENT_STREAM_HANDLER: `{handler_definition}` must declare a `(Buffer) -> Bool` function schema"))?;
  if handler_signature.is_async_invocation()
    || handler_signature.rest_type.is_some()
    || !handler_signature.generics.is_empty()
    || !matches!(handler_signature.arg_types.as_slice(), [item] if matches!(item.as_ref(), CalcitTypeAnnotation::Buffer))
    || !matches!(handler_signature.return_type.as_ref(), CalcitTypeAnnotation::Bool)
  {
    return Err(format!(
      "E_COMPONENT_STREAM_HANDLER: `{handler_definition}` must be a synchronous, monomorphic `(Buffer) -> Bool` function"
    ));
  }
  Ok(Some(ComponentStreamConsumer {
    parameter_index: *parameter_index,
    max_total_bytes,
    max_chunk_bytes,
    handler_definition,
    handler_index: 0,
    total_limit_variant: component_stream_total_limit_variant(result, definition)?,
    stream_read_index: 0,
    stream_cancel_read_index: 0,
    stream_drop_readable_index: 0,
  }))
}

pub(super) fn collect_component_export_adapters(
  program_data: &program::CompiledProgram,
  fn_defs: &[(String, String, CalcitFnArgs, Vec<Calcit>)],
  fn_index: &HashMap<String, u32>,
) -> Result<Vec<ComponentExportAdapter>, String> {
  let mut adapters = Vec::new();
  for (namespace, name, args, body) in fn_defs {
    let definition = format!("{namespace}/{name}");
    let Some(compiled) = program_data.get(namespace.as_str()).and_then(|file| file.defs.get(name.as_str())) else {
      continue;
    };
    if !is_wasm_export_def(&compiled.preprocessed_code) {
      continue;
    }
    if !matches!(args, CalcitFnArgs::Args(_)) {
      return Err(format!(
        "E_COMPONENT_ABI_UNSUPPORTED_ARITY: `{definition}` at `logical_schema.parameters` must use fixed arity"
      ));
    }
    let source_arity = fn_param_names(args).len();
    let (parameters, result, invocation) = component_function_schema(compiled, &definition, source_arity, program_data, true)?;
    let signature = compiled
      .schema
      .resolve_to_fn()
      .expect("component_function_schema already required a resolved function schema");
    let stream_consumer = component_stream_consumer(&definition, body, args, &signature, &result, program_data)?;
    let target_index = *fn_index
      .get(&definition)
      .ok_or_else(|| format!("E_COMPONENT_ABI_TARGET: compiled target `{definition}` is missing"))?;
    let stackless_tail_import = if invocation == ComponentAbiInvocation::Async && stream_consumer.is_none() {
      direct_tail_import_definition(body, args).filter(|import_definition| {
        let Some((import_namespace, import_name)) = import_definition.rsplit_once('/') else {
          return false;
        };
        let Some(imported) = program_data
          .get(import_namespace)
          .and_then(|file| file.defs.get(import_name))
          .filter(|imported| is_wasm_import_def(&imported.preprocessed_code))
        else {
          return false;
        };
        let Ok(import_signature) = component_function_schema(imported, import_definition, source_arity, program_data, false) else {
          return false;
        };
        import_signature.2 == ComponentAbiInvocation::Async && import_signature.0 == parameters && import_signature.1 == result
      })
    } else {
      None
    };
    let wasm_binding = match program::lookup_def_ffi(namespace, name) {
      Some(ffi) => calcit_core::snapshot::parse_wasm_export_binding(&ffi, &definition)
        .map_err(|reason| format!("E_COMPONENT_ABI_INVALID_EXPORT: {reason}"))?
        .unwrap_or_default(),
      None => Default::default(),
    };
    adapters.push(ComponentExportAdapter {
      definition,
      interface: wasm_binding.interface,
      symbol: wasm_binding.symbol.unwrap_or_else(|| name.clone()),
      target_index,
      invocation,
      stackless_tail_import,
      stream_consumer,
      task_return_index: None,
      parameters,
      result,
    });
  }
  if adapters.is_empty() {
    return Err("E_COMPONENT_ABI_EXPORTS: no `defwasm-export` definitions were found for the Component boundary".into());
  }
  adapters.sort_unstable_by(|left, right| left.definition.cmp(&right.definition));
  validate_component_export_symbols(&adapters)?;
  Ok(adapters)
}

pub(super) fn validate_component_export_symbols(adapters: &[ComponentExportAdapter]) -> Result<(), String> {
  let mut symbol_owners = BTreeMap::<String, Vec<&str>>::new();
  for adapter in adapters {
    symbol_owners
      .entry(component_export_emitted_symbol(adapter))
      .or_default()
      .push(adapter.definition.as_str());
    if adapter.stackless_tail_import.is_some() || adapter.stream_consumer.is_some() {
      symbol_owners
        .entry(component_async_callback_symbol(adapter))
        .or_default()
        .push(adapter.definition.as_str());
    }
    if component_export_needs_post_return(adapter) {
      symbol_owners
        .entry(component_post_return_symbol(adapter))
        .or_default()
        .push(adapter.definition.as_str());
    }
  }
  if let Some((symbol, owners)) = symbol_owners.into_iter().find(|(_, owners)| owners.len() > 1) {
    return Err(format!(
      "E_COMPONENT_ABI_SYMBOL_CONFLICT: export symbol `{symbol}` is declared by {}",
      owners.join(", ")
    ));
  }
  Ok(())
}

#[cfg(test)]
pub(super) fn validate_component_import_symbols(adapters: &[ComponentImportAdapter]) -> Result<(), String> {
  validate_component_import_symbols_inner(adapters, false)
}

pub(super) fn validate_component_import_symbols_inner(
  adapters: &[ComponentImportAdapter],
  wrap_http_db_errors: bool,
) -> Result<(), String> {
  let mut symbol_owners = BTreeMap::<(&str, String), Vec<&str>>::new();
  for adapter in adapters {
    symbol_owners
      .entry((adapter.module.as_str(), component_import_emitted_symbol(adapter)))
      .or_default()
      .push(adapter.definition.as_str());
  }
  if let Some(((module, symbol), owners)) = symbol_owners.into_iter().find(|(_, owners)| owners.len() > 1) {
    let base_err = format!(
      "E_COMPONENT_ABI_SYMBOL_CONFLICT: import symbol `{module}/{symbol}` is declared by {}",
      owners.join(", ")
    );
    if wrap_http_db_errors && http_proxy::is_wasi_http_db_module(module) {
      let context = format!("{} ({module}.{symbol})", owners.join(", "));
      return Err(http_proxy::format_wasi_http_db_import_error(&context, &base_err));
    }
    return Err(base_err);
  }
  Ok(())
}

pub(super) fn component_import_signature(adapter: &ComponentImportAdapter) -> (Vec<ValType>, Vec<ValType>) {
  let mut parameters = Vec::new();
  if component_import_uses_indirect_parameters(adapter) {
    parameters.push(ValType::I32);
  } else {
    for parameter in &adapter.parameters {
      parameters.extend(component_flat_types(parameter));
    }
  }
  if adapter.invocation == ComponentAbiInvocation::Async {
    if !matches!(adapter.result, ComponentAbiType::Unit) {
      parameters.push(ValType::I32);
    }
    return (parameters, vec![ValType::I32]);
  }
  let results = component_flat_types(&adapter.result);
  if results.len() > 1 {
    parameters.push(ValType::I32);
    (parameters, vec![])
  } else {
    (parameters, results)
  }
}

pub(super) fn component_task_return_signature(result: &ComponentAbiType) -> Vec<ValType> {
  let flattened = component_flat_types(result);
  if flattened.len() > COMPONENT_MAX_FLAT_PARAMETERS {
    vec![ValType::I32]
  } else {
    flattened
  }
}

pub(super) fn component_bool_i32_to_f64(value: u32) -> Vec<Instruction<'static>> {
  vec![
    Instruction::LocalGet(value),
    Instruction::I32Const(1),
    Instruction::I32GtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(value),
    Instruction::F64ConvertI32U,
  ]
}

pub(super) fn component_bool_f64_to_i32(value: u32, canonical: u32) -> Vec<Instruction<'static>> {
  vec![
    Instruction::LocalGet(value),
    Instruction::I32TruncF64U,
    Instruction::LocalTee(canonical),
    Instruction::F64ConvertI32U,
    Instruction::LocalGet(value),
    Instruction::F64Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(canonical),
    Instruction::I32Const(1),
    Instruction::I32GtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(canonical),
  ]
}

pub(super) fn component_validate_char_i32(instructions: &mut Vec<Instruction<'static>>, value: u32) {
  // Unicode scalar values are 0..=0x10FFFF excluding UTF-16 surrogates 0xD800..=0xDFFF.
  instructions.extend([Instruction::LocalGet(value), Instruction::I32Const(0x10_FFFF), Instruction::I32GtU]);
  component_trap_if(instructions);
  instructions.extend([
    Instruction::LocalGet(value),
    Instruction::I32Const(-0x800), // 0xFFFF_F800u32 as i32
    Instruction::I32And,
    Instruction::I32Const(0xD800),
    Instruction::I32Eq,
  ]);
  component_trap_if(instructions);
}

pub(super) fn component_char_i32_to_f64(value: u32) -> Vec<Instruction<'static>> {
  let mut instructions = Vec::new();
  component_validate_char_i32(&mut instructions, value);
  instructions.extend([Instruction::LocalGet(value), Instruction::F64ConvertI32U]);
  instructions
}

pub(super) fn component_char_f64_to_i32(value: u32, canonical: u32) -> Vec<Instruction<'static>> {
  let mut instructions = Vec::new();
  instructions.extend([Instruction::LocalGet(value), f64_const(0.0), Instruction::F64Lt]);
  component_trap_if(&mut instructions);
  instructions.extend([Instruction::LocalGet(value), f64_const(0x10_FFFF as f64), Instruction::F64Gt]);
  component_trap_if(&mut instructions);
  instructions.extend([
    Instruction::LocalGet(value),
    Instruction::F64Trunc,
    Instruction::LocalGet(value),
    Instruction::F64Ne,
  ]);
  component_trap_if(&mut instructions);
  instructions.extend([
    Instruction::LocalGet(value),
    Instruction::I32TruncF64U,
    Instruction::LocalTee(canonical),
    Instruction::I32Const(-0x800), // 0xFFFF_F800u32 as i32
    Instruction::I32And,
    Instruction::I32Const(0xD800),
    Instruction::I32Eq,
  ]);
  component_trap_if(&mut instructions);
  instructions.push(Instruction::LocalGet(canonical));
  instructions
}

pub(super) fn component_trap_if(instructions: &mut Vec<Instruction<'static>>) {
  instructions.extend([
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
}

pub(super) fn component_numeric_to_f64(kind: CalcitNumericRefinement, value: u32) -> Vec<Instruction<'static>> {
  let mut instructions = Vec::new();
  match kind {
    CalcitNumericRefinement::Int8 | CalcitNumericRefinement::Int16 => {
      let (min, max) = match kind {
        CalcitNumericRefinement::Int8 => (-128, 127),
        CalcitNumericRefinement::Int16 => (-32_768, 32_767),
        _ => unreachable!(),
      };
      instructions.extend([Instruction::LocalGet(value), Instruction::I32Const(min), Instruction::I32LtS]);
      component_trap_if(&mut instructions);
      instructions.extend([Instruction::LocalGet(value), Instruction::I32Const(max), Instruction::I32GtS]);
      component_trap_if(&mut instructions);
      instructions.extend([Instruction::LocalGet(value), Instruction::F64ConvertI32S]);
    }
    CalcitNumericRefinement::UInt8 | CalcitNumericRefinement::UInt16 => {
      let max = if kind == CalcitNumericRefinement::UInt8 { 255 } else { 65_535 };
      instructions.extend([Instruction::LocalGet(value), Instruction::I32Const(max), Instruction::I32GtU]);
      component_trap_if(&mut instructions);
      instructions.extend([Instruction::LocalGet(value), Instruction::F64ConvertI32U]);
    }
    CalcitNumericRefinement::Int32 => instructions.extend([Instruction::LocalGet(value), Instruction::F64ConvertI32S]),
    CalcitNumericRefinement::UInt32 => instructions.extend([Instruction::LocalGet(value), Instruction::F64ConvertI32U]),
    CalcitNumericRefinement::Char => instructions.extend(component_char_i32_to_f64(value)),
    CalcitNumericRefinement::Int64 => {
      instructions.extend([
        Instruction::LocalGet(value),
        Instruction::I64Const(-9_007_199_254_740_991),
        Instruction::I64LtS,
      ]);
      component_trap_if(&mut instructions);
      instructions.extend([
        Instruction::LocalGet(value),
        Instruction::I64Const(9_007_199_254_740_991),
        Instruction::I64GtS,
      ]);
      component_trap_if(&mut instructions);
      instructions.extend([Instruction::LocalGet(value), Instruction::F64ConvertI64S]);
    }
    CalcitNumericRefinement::UInt64 => {
      instructions.extend([
        Instruction::LocalGet(value),
        Instruction::I64Const(9_007_199_254_740_991),
        Instruction::I64GtU,
      ]);
      component_trap_if(&mut instructions);
      instructions.extend([Instruction::LocalGet(value), Instruction::F64ConvertI64U]);
    }
    CalcitNumericRefinement::Float32 => {
      instructions.extend([Instruction::LocalGet(value), Instruction::LocalGet(value), Instruction::F32Ne]);
      component_trap_if(&mut instructions);
      instructions.extend([Instruction::LocalGet(value), Instruction::F64PromoteF32]);
    }
    CalcitNumericRefinement::Float64 => instructions.push(Instruction::LocalGet(value)),
  }
  instructions
}

pub(super) fn component_numeric_from_f64(kind: CalcitNumericRefinement, value: u32) -> Vec<Instruction<'static>> {
  let mut instructions = Vec::new();
  match kind {
    CalcitNumericRefinement::Float64 => instructions.push(Instruction::LocalGet(value)),
    CalcitNumericRefinement::Float32 => {
      instructions.extend([
        Instruction::LocalGet(value),
        Instruction::F32DemoteF64,
        Instruction::F64PromoteF32,
        Instruction::LocalGet(value),
        Instruction::F64Ne,
      ]);
      component_trap_if(&mut instructions);
      instructions.extend([Instruction::LocalGet(value), Instruction::F32DemoteF64]);
    }
    kind => {
      let (min, max) = match kind {
        CalcitNumericRefinement::Int8 => (-128.0, 127.0),
        CalcitNumericRefinement::UInt8 => (0.0, 255.0),
        CalcitNumericRefinement::Int16 => (-32_768.0, 32_767.0),
        CalcitNumericRefinement::UInt16 => (0.0, 65_535.0),
        CalcitNumericRefinement::Int32 => (i32::MIN as f64, i32::MAX as f64),
        CalcitNumericRefinement::UInt32 => (0.0, u32::MAX as f64),
        CalcitNumericRefinement::Char => unreachable!("Char uses component_char_f64_to_i32"),
        CalcitNumericRefinement::Int64 => (-9_007_199_254_740_991.0, 9_007_199_254_740_991.0),
        CalcitNumericRefinement::UInt64 => (0.0, 9_007_199_254_740_991.0),
        _ => unreachable!(),
      };
      instructions.extend([Instruction::LocalGet(value), f64_const(min), Instruction::F64Lt]);
      component_trap_if(&mut instructions);
      instructions.extend([Instruction::LocalGet(value), f64_const(max), Instruction::F64Gt]);
      component_trap_if(&mut instructions);
      instructions.extend([
        Instruction::LocalGet(value),
        Instruction::F64Trunc,
        Instruction::LocalGet(value),
        Instruction::F64Ne,
      ]);
      component_trap_if(&mut instructions);
      instructions.push(Instruction::LocalGet(value));
      instructions.push(match kind {
        CalcitNumericRefinement::Int8 | CalcitNumericRefinement::Int16 | CalcitNumericRefinement::Int32 => Instruction::I32TruncF64S,
        CalcitNumericRefinement::UInt8 | CalcitNumericRefinement::UInt16 | CalcitNumericRefinement::UInt32 => Instruction::I32TruncF64U,
        CalcitNumericRefinement::Int64 => Instruction::I64TruncF64S,
        CalcitNumericRefinement::UInt64 => Instruction::I64TruncF64U,
        _ => unreachable!(),
      });
    }
  }
  instructions
}

pub(super) fn emit_track_component_live_change(
  instructions: &mut Vec<Instruction<'static>>,
  comp: ComponentMemoryGlobals,
  header_local: u32,
  allocate: bool,
) {
  if allocate {
    instructions.extend([
      Instruction::GlobalGet(comp.total_live),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::GlobalSet(comp.total_live),
      Instruction::GlobalGet(comp.turn_mark),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(header_local),
      Instruction::GlobalGet(comp.turn_mark),
      Instruction::I32GeU,
      Instruction::I32And,
      Instruction::If(wasm_encoder::BlockType::Empty),
      Instruction::GlobalGet(comp.live_above_mark),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::GlobalSet(comp.live_above_mark),
      Instruction::End,
    ]);
  } else {
    instructions.extend([
      Instruction::GlobalGet(comp.total_live),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::If(wasm_encoder::BlockType::Empty),
      Instruction::GlobalGet(comp.total_live),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::GlobalSet(comp.total_live),
      Instruction::End,
      Instruction::GlobalGet(comp.turn_mark),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(header_local),
      Instruction::GlobalGet(comp.turn_mark),
      Instruction::I32GeU,
      Instruction::I32And,
      Instruction::GlobalGet(comp.live_above_mark),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::I32And,
      Instruction::If(wasm_encoder::BlockType::Empty),
      Instruction::GlobalGet(comp.live_above_mark),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::GlobalSet(comp.live_above_mark),
      Instruction::End,
    ]);
  }
}

pub(super) fn build_cabi_free_fn(comp: ComponentMemoryGlobals) -> CompiledFn {
  let header = 2;
  let capacity = 3;
  let mut instructions = vec![
    Instruction::LocalGet(0),
    Instruction::I32Eqz,
    Instruction::LocalGet(1),
    Instruction::I32Eqz,
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Const(8),
    Instruction::I32LtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Const(8),
    Instruction::I32Sub,
    Instruction::LocalTee(header),
    Instruction::I32Load(mem_arg_i32(0)),
    Instruction::LocalTee(capacity),
    Instruction::LocalGet(1),
    Instruction::I32LtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(header),
    Instruction::I32Load(mem_arg_i32(4)),
    Instruction::I32Const(-1),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(header),
    Instruction::GlobalGet(comp.free_head),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::LocalGet(header),
    Instruction::GlobalSet(comp.free_head),
  ];
  emit_track_component_live_change(&mut instructions, comp, header, false);
  CompiledFn {
    export_name: None,
    params: vec![ValType::I32; 2],
    results: vec![],
    locals: vec![ValType::I32; 2],
    instructions,
  }
}

pub(super) fn build_cabi_realloc_fn(cabi_free_index: u32, comp: ComponentMemoryGlobals) -> CompiledFn {
  let new_ptr = 4;
  let new_end = 5;
  let copy_len = 6;
  let current_pages = 7;
  let current_free = 8;
  let previous_free = 9;
  let next_free = 10;
  let free_capacity = 11;
  let header = 12;
  let aligned_end = 13;
  let mut instructions = vec![
    Instruction::LocalGet(3),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)),
    Instruction::LocalGet(0),
    Instruction::LocalGet(1),
    Instruction::Call(cabi_free_index),
    Instruction::I32Const(0),
    Instruction::Else,
    Instruction::LocalGet(2),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(2),
    Instruction::LocalGet(2),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32And,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::I32Const(0),
    Instruction::LocalSet(new_ptr),
    Instruction::GlobalGet(comp.free_head),
    Instruction::LocalSet(current_free),
    Instruction::I32Const(0),
    Instruction::LocalSet(previous_free),
    Instruction::Block(wasm_encoder::BlockType::Empty),
    Instruction::Loop(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(current_free),
    Instruction::I32Eqz,
    Instruction::BrIf(1),
    Instruction::LocalGet(current_free),
    Instruction::I32Load(mem_arg_i32(0)),
    Instruction::LocalSet(free_capacity),
    Instruction::LocalGet(current_free),
    Instruction::I32Load(mem_arg_i32(4)),
    Instruction::LocalSet(next_free),
    Instruction::LocalGet(free_capacity),
    Instruction::LocalGet(3),
    Instruction::I32GeU,
    Instruction::LocalGet(current_free),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalGet(2),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32And,
    Instruction::I32Eqz,
    Instruction::I32And,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(previous_free),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(next_free),
    Instruction::GlobalSet(comp.free_head),
    Instruction::Else,
    Instruction::LocalGet(previous_free),
    Instruction::LocalGet(next_free),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::End,
    Instruction::LocalGet(current_free),
    Instruction::I32Const(-1),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::LocalGet(current_free),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalSet(new_ptr),
  ];
  emit_track_component_live_change(&mut instructions, comp, current_free, true);
  instructions.extend([
    Instruction::Br(2),
    Instruction::End,
    Instruction::LocalGet(current_free),
    Instruction::LocalSet(previous_free),
    Instruction::LocalGet(next_free),
    Instruction::LocalSet(current_free),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(new_ptr),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::GlobalGet(HEAP_PTR_GLOBAL),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalGet(2),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32Add,
    Instruction::I32Const(0),
    Instruction::LocalGet(2),
    Instruction::I32Sub,
    Instruction::I32And,
    Instruction::LocalTee(new_ptr),
    Instruction::GlobalGet(HEAP_PTR_GLOBAL),
    Instruction::I32LtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(new_ptr),
    Instruction::LocalGet(3),
    Instruction::I32Add,
    Instruction::LocalTee(new_end),
    Instruction::LocalGet(new_ptr),
    Instruction::I32LtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(new_end),
    Instruction::I32Const(7),
    Instruction::I32Add,
    Instruction::LocalTee(aligned_end),
    Instruction::LocalGet(new_end),
    Instruction::I32LtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(aligned_end),
    Instruction::I32Const(-8),
    Instruction::I32And,
    Instruction::LocalSet(aligned_end),
    Instruction::MemorySize(0),
    Instruction::LocalTee(current_pages),
    Instruction::I32Const(65_536),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(aligned_end),
    Instruction::LocalGet(current_pages),
    Instruction::I32Const(16),
    Instruction::I32Shl,
    Instruction::I32GtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(aligned_end),
    Instruction::I64ExtendI32U,
    Instruction::LocalGet(current_pages),
    Instruction::I64ExtendI32U,
    Instruction::I64Const(16),
    Instruction::I64Shl,
    Instruction::I64Sub,
    Instruction::I64Const(65_535),
    Instruction::I64Add,
    Instruction::I64Const(16),
    Instruction::I64ShrU,
    Instruction::I32WrapI64,
    Instruction::MemoryGrow(0),
    Instruction::I32Const(-1),
    Instruction::I32Eq,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(new_ptr),
    Instruction::I32Const(8),
    Instruction::I32Sub,
    Instruction::LocalTee(header),
    Instruction::LocalGet(3),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(header),
    Instruction::I32Const(-1),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::LocalGet(aligned_end),
    Instruction::GlobalSet(HEAP_PTR_GLOBAL),
  ]);
  emit_track_component_live_change(&mut instructions, comp, header, true);
  instructions.extend([
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Eqz,
    Instruction::I32Eqz,
    Instruction::LocalGet(1),
    Instruction::I32Eqz,
    Instruction::I32Eqz,
    Instruction::I32And,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(1),
    Instruction::LocalGet(3),
    Instruction::I32LtU,
    Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)),
    Instruction::LocalGet(1),
    Instruction::Else,
    Instruction::LocalGet(3),
    Instruction::End,
    Instruction::LocalSet(copy_len),
    Instruction::LocalGet(new_ptr),
    Instruction::LocalGet(0),
    Instruction::LocalGet(copy_len),
    Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
    Instruction::LocalGet(0),
    Instruction::LocalGet(1),
    Instruction::Call(cabi_free_index),
    Instruction::End,
    Instruction::LocalGet(new_ptr),
    Instruction::End,
  ]);
  CompiledFn {
    export_name: Some("cabi_realloc".into()),
    params: vec![ValType::I32; 4],
    results: vec![ValType::I32],
    locals: vec![ValType::I32; 10],
    instructions,
  }
}

pub(super) fn push_component_indirect_parameters(
  adapter: &ComponentImportAdapter,
  parameter_count: usize,
  locals: &mut Vec<ValType>,
  instructions: &mut Vec<Instruction<'static>>,
  codecs: &ComponentValueCodecs<'_>,
  lowered_owned_areas: &mut Vec<(ComponentAbiType, u32)>,
) {
  let (layout, offsets) = component_fields_layout(adapter.parameters.iter());
  let record_ptr = parameter_count as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  let scalar_tmp = parameter_count as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  instructions.extend([
    Instruction::I32Const(layout.size),
    Instruction::Call(codecs.arena_alloc_index),
    Instruction::LocalSet(record_ptr),
  ]);
  for (index, (parameter, offset)) in adapter.parameters.iter().zip(offsets).enumerate() {
    let parameter_index = index as u32;
    match parameter {
      ComponentAbiType::Unit => unreachable!("Unit Component parameters are rejected before adapter construction"),
      ComponentAbiType::Bool => {
        instructions.push(Instruction::LocalGet(record_ptr));
        instructions.extend(component_bool_f64_to_i32(parameter_index, scalar_tmp));
        instructions.push(Instruction::I32Store8(mem_arg_byte(offset as u64)));
      }
      ComponentAbiType::Char => {
        instructions.push(Instruction::LocalGet(record_ptr));
        instructions.extend(component_char_f64_to_i32(parameter_index, scalar_tmp));
        instructions.push(Instruction::I32Store(mem_arg_i32(offset as u64)));
      }
      ComponentAbiType::Number => instructions.extend([
        Instruction::LocalGet(record_ptr),
        Instruction::LocalGet(parameter_index),
        Instruction::F64Store(mem_arg_f64(offset as u64)),
      ]),
      ComponentAbiType::Numeric(kind) => {
        instructions.push(Instruction::LocalGet(record_ptr));
        instructions.extend(component_numeric_from_f64(*kind, parameter_index));
        instructions.push(match kind {
          CalcitNumericRefinement::Int8 | CalcitNumericRefinement::UInt8 => Instruction::I32Store8(mem_arg_byte(offset as u64)),
          CalcitNumericRefinement::Int16 | CalcitNumericRefinement::UInt16 => Instruction::I32Store16(mem_arg_i16(offset as u64)),
          CalcitNumericRefinement::Int32 | CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
            Instruction::I32Store(mem_arg_i32(offset as u64))
          }
          CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 => Instruction::I64Store(mem_arg_i64(offset as u64)),
          CalcitNumericRefinement::Float32 => Instruction::F32Store(mem_arg_f32(offset as u64)),
          CalcitNumericRefinement::Float64 => Instruction::F64Store(mem_arg_f64(offset as u64)),
        });
      }
      ComponentAbiType::Buffer | ComponentAbiType::String => instructions.extend([
        Instruction::LocalGet(record_ptr),
        Instruction::LocalGet(parameter_index),
        Instruction::I32TruncF64U,
        Instruction::I32Const(8),
        Instruction::I32Add,
        Instruction::I32Store(mem_arg_i32(offset as u64)),
        Instruction::LocalGet(record_ptr),
        Instruction::LocalGet(parameter_index),
        Instruction::I32TruncF64U,
        Instruction::F64Load(mem_arg_f64(0)),
        Instruction::I32TruncF64U,
        Instruction::I32Store(mem_arg_i32(offset as u64 + 4)),
      ]),
      ComponentAbiType::List(_)
      | ComponentAbiType::Tuple(_)
      | ComponentAbiType::Option(_)
      | ComponentAbiType::Result(_, _)
      | ComponentAbiType::Enum(_)
      | ComponentAbiType::Struct(_) => {
        let lower_index = match parameter {
          ComponentAbiType::List(_) => {
            codecs
              .list_codecs
              .get(parameter)
              .expect("Component List import parameter codec must be registered")
              .lower_index
          }
          ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) | ComponentAbiType::Enum(_) => {
            codecs
              .variant_codecs
              .get(parameter)
              .expect("Component variant import parameter codec must be registered")
              .lower_index
          }
          ComponentAbiType::Struct(_) => {
            codecs
              .struct_codecs
              .get(parameter)
              .expect("Component Struct import parameter codec must be registered")
              .lower_index
          }
          ComponentAbiType::Tuple(_) => {
            codecs
              .tuple_codecs
              .get(parameter)
              .expect("Component Tuple import parameter codec must be registered")
              .lower_index
          }
          _ => unreachable!("compound parameter branch must use a registered codec"),
        };
        if component_type_owns_memory(parameter) {
          let field_ptr = if offset == 0 {
            record_ptr
          } else {
            let local = parameter_count as u32 + locals.len() as u32;
            locals.push(ValType::I32);
            instructions.extend([
              Instruction::LocalGet(record_ptr),
              Instruction::I32Const(offset),
              Instruction::I32Add,
              Instruction::LocalSet(local),
            ]);
            local
          };
          instructions.extend([
            Instruction::LocalGet(parameter_index),
            Instruction::LocalGet(field_ptr),
            Instruction::Call(lower_index),
          ]);
          lowered_owned_areas.push((parameter.clone(), field_ptr));
        } else {
          instructions.push(Instruction::LocalGet(parameter_index));
          instructions.push(Instruction::LocalGet(record_ptr));
          if offset != 0 {
            instructions.extend([Instruction::I32Const(offset), Instruction::I32Add]);
          }
          instructions.push(Instruction::Call(lower_index));
        }
      }
    }
  }
  instructions.push(Instruction::LocalGet(record_ptr));
}

pub(super) fn emit_reclaim_import_buffers(
  instructions: &mut Vec<Instruction<'static>>,
  params_len: usize,
  locals: &mut Vec<ValType>,
  drop_indices: &BTreeMap<ComponentAbiType, u32>,
  lowered_owned_areas: &[(ComponentAbiType, u32)],
  result_type: &ComponentAbiType,
  ret_ptr: Option<u32>,
) {
  let param_drops: Vec<(u32, u32)> = lowered_owned_areas
    .iter()
    .filter_map(|(ty, area_ptr)| drop_indices.get(ty).map(|&drop_idx| (*area_ptr, drop_idx)))
    .collect();
  let result_drop = ret_ptr.and_then(|ptr| drop_indices.get(result_type).map(|&drop_idx| (ptr, drop_idx)));
  if param_drops.is_empty() && result_drop.is_none() {
    return;
  }
  let lifted_result = params_len as u32 + locals.len() as u32;
  locals.push(ValType::F64);
  instructions.push(Instruction::LocalSet(lifted_result));
  for (area_ptr, drop_idx) in param_drops {
    instructions.extend([Instruction::LocalGet(area_ptr), Instruction::Call(drop_idx)]);
  }
  if let Some((ptr, drop_idx)) = result_drop {
    instructions.extend([Instruction::LocalGet(ptr), Instruction::Call(drop_idx)]);
  }
  instructions.push(Instruction::LocalGet(lifted_result));
}

pub(super) fn build_component_import_adapter(
  adapter: &ComponentImportAdapter,
  async_imports: Option<&ComponentAsyncCanonicalImports>,
  drop_indices: &BTreeMap<ComponentAbiType, u32>,
  codecs: &ComponentValueCodecs<'_>,
) -> CompiledFn {
  let params = vec![ValType::F64; adapter.parameters.len()];
  let mut locals = Vec::new();
  let mut instructions = Vec::new();
  let mut lowered_owned_areas = Vec::new();

  if component_import_uses_indirect_parameters(adapter) {
    push_component_indirect_parameters(
      adapter,
      params.len(),
      &mut locals,
      &mut instructions,
      codecs,
      &mut lowered_owned_areas,
    );
  } else {
    for (index, parameter) in adapter.parameters.iter().enumerate() {
      match parameter {
        ComponentAbiType::Unit => unreachable!("Unit Component parameters are rejected before adapter construction"),
        ComponentAbiType::Bool => {
          let canonical = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::I32);
          instructions.extend(component_bool_f64_to_i32(index as u32, canonical));
        }
        ComponentAbiType::Char => {
          let canonical = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::I32);
          instructions.extend(component_char_f64_to_i32(index as u32, canonical));
        }
        ComponentAbiType::Number => instructions.push(Instruction::LocalGet(index as u32)),
        ComponentAbiType::Numeric(kind) => instructions.extend(component_numeric_from_f64(*kind, index as u32)),
        ComponentAbiType::Buffer | ComponentAbiType::String => instructions.extend([
          Instruction::LocalGet(index as u32),
          Instruction::I32TruncF64U,
          Instruction::I32Const(8),
          Instruction::I32Add,
          Instruction::LocalGet(index as u32),
          Instruction::I32TruncF64U,
          Instruction::F64Load(mem_arg_f64(0)),
          Instruction::I32TruncF64U,
        ]),
        ComponentAbiType::List(_) => {
          let pair_ptr = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::I32);
          let codec = codecs
            .list_codecs
            .get(parameter)
            .expect("Component List import parameter codec must be registered");
          instructions.extend([
            Instruction::I32Const(8),
            Instruction::Call(codecs.arena_alloc_index),
            Instruction::LocalSet(pair_ptr),
            Instruction::LocalGet(index as u32),
            Instruction::LocalGet(pair_ptr),
            Instruction::Call(codec.lower_index),
            Instruction::LocalGet(pair_ptr),
            Instruction::I32Load(mem_arg_i32(0)),
            Instruction::LocalGet(pair_ptr),
            Instruction::I32Load(mem_arg_i32(4)),
          ]);
          lowered_owned_areas.push((parameter.clone(), pair_ptr));
        }
        ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) | ComponentAbiType::Enum(_) => {
          let canonical_ptr = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::I32);
          let layout = component_memory_layout(parameter);
          let codec = codecs
            .variant_codecs
            .get(parameter)
            .expect("Component variant import parameter codec must be registered");
          instructions.extend([
            Instruction::I32Const(layout.size),
            Instruction::Call(codecs.arena_alloc_index),
            Instruction::LocalSet(canonical_ptr),
            Instruction::LocalGet(index as u32),
            Instruction::LocalGet(canonical_ptr),
            Instruction::Call(codec.lower_index),
          ]);
          push_load_value_flat(&mut instructions, parameter, canonical_ptr);
          lowered_owned_areas.push((parameter.clone(), canonical_ptr));
        }
        ComponentAbiType::Struct(_) | ComponentAbiType::Tuple(_) => {
          let canonical_ptr = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::I32);
          let layout = component_memory_layout(parameter);
          let lower_index = match parameter {
            ComponentAbiType::Struct(_) => {
              codecs
                .struct_codecs
                .get(parameter)
                .expect("Component Struct import parameter codec must be registered")
                .lower_index
            }
            ComponentAbiType::Tuple(_) => {
              codecs
                .tuple_codecs
                .get(parameter)
                .expect("Component Tuple import parameter codec must be registered")
                .lower_index
            }
            _ => unreachable!(),
          };
          instructions.extend([
            Instruction::I32Const(layout.size),
            Instruction::Call(codecs.arena_alloc_index),
            Instruction::LocalSet(canonical_ptr),
            Instruction::LocalGet(index as u32),
            Instruction::LocalGet(canonical_ptr),
            Instruction::Call(lower_index),
          ]);
          push_load_value_flat(&mut instructions, parameter, canonical_ptr);
          lowered_owned_areas.push((parameter.clone(), canonical_ptr));
        }
      }
    }
  }

  if adapter.invocation == ComponentAbiInvocation::Async {
    return finish_component_async_import_adapter(
      adapter,
      async_imports.expect("async Component imports must register canonical lifecycle builtins"),
      params,
      locals,
      instructions,
      drop_indices,
      codecs,
      &lowered_owned_areas,
    );
  }

  let mut sync_ret_ptr = None;
  match &adapter.result {
    ComponentAbiType::Unit => {
      instructions.push(Instruction::Call(adapter.raw_index));
      instructions.push(f64_const(0.0));
    }
    ComponentAbiType::Bool => {
      instructions.push(Instruction::Call(adapter.raw_index));
      let canonical = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      instructions.push(Instruction::LocalSet(canonical));
      instructions.extend(component_bool_i32_to_f64(canonical));
    }
    ComponentAbiType::Char => {
      instructions.push(Instruction::Call(adapter.raw_index));
      let canonical = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      instructions.push(Instruction::LocalSet(canonical));
      instructions.extend(component_char_i32_to_f64(canonical));
    }
    ComponentAbiType::Number => instructions.push(Instruction::Call(adapter.raw_index)),
    ComponentAbiType::Numeric(kind) => {
      instructions.push(Instruction::Call(adapter.raw_index));
      let canonical = params.len() as u32 + locals.len() as u32;
      locals.push(component_numeric_flat_type(*kind));
      instructions.push(Instruction::LocalSet(canonical));
      instructions.extend(component_numeric_to_f64(*kind, canonical));
    }
    ComponentAbiType::Buffer | ComponentAbiType::String => {
      let ret_ptr = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let bytes_new_index = match &adapter.result {
        ComponentAbiType::Buffer => codecs.buffer_new_index,
        ComponentAbiType::String => codecs.str_new_index,
        _ => unreachable!("byte result branch must use a byte-backed Component type"),
      };
      instructions.extend([
        Instruction::I32Const(8),
        Instruction::Call(codecs.arena_alloc_index),
        Instruction::LocalTee(ret_ptr),
        Instruction::Call(adapter.raw_index),
        Instruction::LocalGet(ret_ptr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalGet(ret_ptr),
        Instruction::I32Load(mem_arg_i32(4)),
        Instruction::Call(bytes_new_index),
      ]);
      sync_ret_ptr = Some(ret_ptr);
    }
    ComponentAbiType::List(_) => {
      let ret_ptr = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let codec = codecs
        .list_codecs
        .get(&adapter.result)
        .expect("Component List import result codec must be registered");
      instructions.extend([
        Instruction::I32Const(8),
        Instruction::Call(codecs.arena_alloc_index),
        Instruction::LocalTee(ret_ptr),
        Instruction::Call(adapter.raw_index),
        Instruction::LocalGet(ret_ptr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalGet(ret_ptr),
        Instruction::I32Load(mem_arg_i32(4)),
        Instruction::Call(codec.lift_index),
      ]);
      sync_ret_ptr = Some(ret_ptr);
    }
    ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) | ComponentAbiType::Enum(_) => {
      let ret_ptr = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let layout = component_memory_layout(&adapter.result);
      let codec = codecs
        .variant_codecs
        .get(&adapter.result)
        .expect("Component variant import result codec must be registered");
      instructions.extend([
        Instruction::I32Const(layout.size),
        Instruction::Call(codecs.arena_alloc_index),
        Instruction::LocalSet(ret_ptr),
      ]);
      if component_flat_types(&adapter.result).len() > 1 {
        instructions.push(Instruction::LocalGet(ret_ptr));
        instructions.push(Instruction::Call(adapter.raw_index));
      } else {
        let discriminant = params.len() as u32 + locals.len() as u32;
        locals.push(ValType::I32);
        instructions.extend([Instruction::Call(adapter.raw_index), Instruction::LocalSet(discriminant)]);
        push_store_value_flat(&mut instructions, &adapter.result, discriminant, ret_ptr, 0);
      }
      instructions.extend([Instruction::LocalGet(ret_ptr), Instruction::Call(codec.lift_index)]);
      sync_ret_ptr = Some(ret_ptr);
    }
    ComponentAbiType::Struct(_) | ComponentAbiType::Tuple(_) => {
      let ret_ptr = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let layout = component_memory_layout(&adapter.result);
      let lift_index = match &adapter.result {
        ComponentAbiType::Struct(_) => {
          codecs
            .struct_codecs
            .get(&adapter.result)
            .expect("Component Struct import result codec must be registered")
            .lift_index
        }
        ComponentAbiType::Tuple(_) => {
          codecs
            .tuple_codecs
            .get(&adapter.result)
            .expect("Component Tuple import result codec must be registered")
            .lift_index
        }
        _ => unreachable!(),
      };
      instructions.extend([
        Instruction::I32Const(layout.size),
        Instruction::Call(codecs.arena_alloc_index),
        Instruction::LocalSet(ret_ptr),
      ]);
      let flat_types = component_flat_types(&adapter.result);
      if flat_types.len() > 1 {
        instructions.extend([Instruction::LocalGet(ret_ptr), Instruction::Call(adapter.raw_index)]);
      } else if let Some(flat_type) = flat_types.first().copied() {
        let result_local = params.len() as u32 + locals.len() as u32;
        locals.push(flat_type);
        instructions.extend([Instruction::Call(adapter.raw_index), Instruction::LocalSet(result_local)]);
        push_store_value_flat(&mut instructions, &adapter.result, result_local, ret_ptr, 0);
      } else {
        instructions.push(Instruction::Call(adapter.raw_index));
      }
      instructions.extend([Instruction::LocalGet(ret_ptr), Instruction::Call(lift_index)]);
      sync_ret_ptr = Some(ret_ptr);
    }
  }

  emit_reclaim_import_buffers(
    &mut instructions,
    params.len(),
    &mut locals,
    drop_indices,
    &lowered_owned_areas,
    &adapter.result,
    sync_ret_ptr,
  );

  CompiledFn {
    export_name: None,
    params,
    results: vec![ValType::F64],
    locals,
    instructions,
  }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_component_async_import_adapter(
  adapter: &ComponentImportAdapter,
  canonical: &ComponentAsyncCanonicalImports,
  params: Vec<ValType>,
  mut locals: Vec<ValType>,
  mut instructions: Vec<Instruction<'static>>,
  drop_indices: &BTreeMap<ComponentAbiType, u32>,
  codecs: &ComponentValueCodecs<'_>,
  lowered_owned_areas: &[(ComponentAbiType, u32)],
) -> CompiledFn {
  let ret_ptr = if matches!(adapter.result, ComponentAbiType::Unit) {
    None
  } else {
    let local = params.len() as u32 + locals.len() as u32;
    locals.push(ValType::I32);
    let layout = component_memory_layout(&adapter.result);
    instructions.extend([
      Instruction::I32Const(layout.size),
      Instruction::Call(codecs.arena_alloc_index),
      Instruction::LocalTee(local),
    ]);
    Some(local)
  };

  let status = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  let status_kind = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  instructions.extend([
    Instruction::Call(adapter.raw_index),
    Instruction::LocalTee(status),
    Instruction::I32Const(0x0f),
    Instruction::I32And,
    Instruction::LocalSet(status_kind),
    Instruction::LocalGet(status_kind),
    Instruction::I32Const(2),
    Instruction::I32Eq,
    Instruction::If(wasm_encoder::BlockType::Empty),
    // Immediate completion has no subtask in the high status bits.
    Instruction::LocalGet(status),
    Instruction::I32Const(2),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::Else,
    // Only the starting and started states may carry a subtask.
    Instruction::LocalGet(status_kind),
    Instruction::I32Const(1),
    Instruction::I32GtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);

  let subtask = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  let waitable_set = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  let event_ptr = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  let subtask_state = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  instructions.extend([
    Instruction::LocalGet(status),
    Instruction::I32Const(4),
    Instruction::I32ShrU,
    Instruction::LocalTee(subtask),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::Call(canonical.waitable_set_new),
    Instruction::LocalSet(waitable_set),
    Instruction::LocalGet(subtask),
    Instruction::LocalGet(waitable_set),
    Instruction::Call(canonical.waitable_join),
    Instruction::I32Const(8),
    Instruction::Call(codecs.arena_alloc_index),
    Instruction::LocalSet(event_ptr),
    Instruction::Block(wasm_encoder::BlockType::Empty),
    Instruction::Loop(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(waitable_set),
    Instruction::LocalGet(event_ptr),
    Instruction::Call(canonical.waitable_set_wait),
    Instruction::I32Const(1),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(event_ptr),
    Instruction::I32Load(mem_arg_i32(0)),
    Instruction::LocalGet(subtask),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(event_ptr),
    Instruction::I32Load(mem_arg_i32(4)),
    Instruction::LocalTee(subtask_state),
    Instruction::I32Const(2),
    Instruction::I32Eq,
    Instruction::BrIf(1),
    Instruction::LocalGet(subtask_state),
    Instruction::I32Const(1),
    Instruction::I32GtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    // Cancellation is terminal. Drop the resolved handles before trapping,
    // since Calcit does not expose a cancellation value at this boundary.
    Instruction::LocalGet(subtask),
    Instruction::I32Const(0),
    Instruction::Call(canonical.waitable_join),
    Instruction::LocalGet(subtask),
    Instruction::Call(canonical.subtask_drop),
    Instruction::LocalGet(waitable_set),
    Instruction::Call(canonical.waitable_set_drop),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(subtask),
    Instruction::I32Const(0),
    Instruction::Call(canonical.waitable_join),
    Instruction::LocalGet(subtask),
    Instruction::Call(canonical.subtask_drop),
    Instruction::LocalGet(waitable_set),
    Instruction::Call(canonical.waitable_set_drop),
    Instruction::End,
  ]);

  match &adapter.result {
    ComponentAbiType::Unit => instructions.push(f64_const(0.0)),
    ComponentAbiType::Bool => {
      let value = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      instructions.extend([
        Instruction::LocalGet(ret_ptr.expect("non-Unit async result must have a return area")),
        Instruction::I32Load8U(mem_arg_byte(0)),
        Instruction::LocalSet(value),
      ]);
      instructions.extend(component_bool_i32_to_f64(value));
    }
    ComponentAbiType::Char => {
      let value = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      instructions.extend([
        Instruction::LocalGet(ret_ptr.expect("non-Unit async result must have a return area")),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalSet(value),
      ]);
      instructions.extend(component_char_i32_to_f64(value));
    }
    ComponentAbiType::Number => instructions.extend([
      Instruction::LocalGet(ret_ptr.expect("Number async result must have a return area")),
      Instruction::F64Load(mem_arg_f64(0)),
    ]),
    ComponentAbiType::Numeric(kind) => {
      let value = params.len() as u32 + locals.len() as u32;
      locals.push(component_numeric_flat_type(*kind));
      push_load_value_flat(
        &mut instructions,
        &adapter.result,
        ret_ptr.expect("numeric async result must have a return area"),
      );
      instructions.push(Instruction::LocalSet(value));
      instructions.extend(component_numeric_to_f64(*kind, value));
    }
    ComponentAbiType::Buffer | ComponentAbiType::String => {
      let bytes_new_index = if matches!(adapter.result, ComponentAbiType::Buffer) {
        codecs.buffer_new_index
      } else {
        codecs.str_new_index
      };
      let ptr = ret_ptr.expect("byte-backed async result must have a return area");
      instructions.extend([
        Instruction::LocalGet(ptr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalGet(ptr),
        Instruction::I32Load(mem_arg_i32(4)),
        Instruction::Call(bytes_new_index),
      ]);
    }
    ComponentAbiType::List(_) => {
      let ptr = ret_ptr.expect("List async result must have a return area");
      let codec = codecs
        .list_codecs
        .get(&adapter.result)
        .expect("Component List async import result codec must be registered");
      instructions.extend([
        Instruction::LocalGet(ptr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalGet(ptr),
        Instruction::I32Load(mem_arg_i32(4)),
        Instruction::Call(codec.lift_index),
      ]);
    }
    ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) | ComponentAbiType::Enum(_) => {
      let codec = codecs
        .variant_codecs
        .get(&adapter.result)
        .expect("Component variant async import result codec must be registered");
      instructions.extend([
        Instruction::LocalGet(ret_ptr.expect("variant async result must have a return area")),
        Instruction::Call(codec.lift_index),
      ]);
    }
    ComponentAbiType::Struct(_) => {
      let codec = codecs
        .struct_codecs
        .get(&adapter.result)
        .expect("Component Struct async import result codec must be registered");
      instructions.extend([
        Instruction::LocalGet(ret_ptr.expect("Struct async result must have a return area")),
        Instruction::Call(codec.lift_index),
      ]);
    }
    ComponentAbiType::Tuple(_) => {
      let codec = codecs
        .tuple_codecs
        .get(&adapter.result)
        .expect("Component Tuple async import result codec must be registered");
      instructions.extend([
        Instruction::LocalGet(ret_ptr.expect("Tuple async result must have a return area")),
        Instruction::Call(codec.lift_index),
      ]);
    }
  }

  emit_reclaim_import_buffers(
    &mut instructions,
    params.len(),
    &mut locals,
    drop_indices,
    lowered_owned_areas,
    &adapter.result,
    ret_ptr,
  );

  CompiledFn {
    export_name: None,
    params,
    results: vec![ValType::F64],
    locals,
    instructions,
  }
}

pub(super) fn finish_component_async_export(
  adapter: &ComponentExportAdapter,
  params_len: usize,
  locals: &mut Vec<ValType>,
  instructions: &mut Vec<Instruction<'static>>,
  runtime: &ComponentExportRuntime<'_>,
) {
  let codecs = &runtime.codecs;
  let cabi_realloc_index = codecs.cabi_realloc_index;
  let task_return_index = adapter
    .task_return_index
    .expect("async Component export must have a task.return import");
  let mut result_area = None;
  match &adapter.result {
    ComponentAbiType::Unit => instructions.push(Instruction::Drop),
    ComponentAbiType::Bool => {
      let value = params_len as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let canonical = params_len as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      instructions.push(Instruction::LocalSet(value));
      instructions.extend(component_bool_f64_to_i32(value, canonical));
    }
    ComponentAbiType::Char => {
      let value = params_len as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let canonical = params_len as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      instructions.push(Instruction::LocalSet(value));
      instructions.extend(component_char_f64_to_i32(value, canonical));
    }
    ComponentAbiType::Number => {}
    ComponentAbiType::Numeric(kind) => {
      let value = params_len as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      instructions.push(Instruction::LocalSet(value));
      instructions.extend(component_numeric_from_f64(*kind, value));
    }
    ComponentAbiType::Buffer | ComponentAbiType::String => {
      let value = params_len as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let value_ptr = params_len as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let len = params_len as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let data_ptr = params_len as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let pair_ptr = params_len as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      instructions.extend([
        Instruction::LocalTee(value),
        Instruction::I32TruncF64U,
        Instruction::LocalSet(value_ptr),
        Instruction::LocalGet(value_ptr),
        Instruction::F64Load(mem_arg_f64(0)),
        Instruction::I32TruncF64U,
        Instruction::LocalSet(len),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(1),
        Instruction::LocalGet(len),
        Instruction::Call(cabi_realloc_index),
        Instruction::LocalSet(data_ptr),
        Instruction::LocalGet(data_ptr),
        Instruction::LocalGet(value_ptr),
        Instruction::I32Const(8),
        Instruction::I32Add,
        Instruction::LocalGet(len),
        Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(4),
        Instruction::I32Const(8),
        Instruction::Call(cabi_realloc_index),
        Instruction::LocalTee(pair_ptr),
        Instruction::LocalGet(data_ptr),
        Instruction::I32Store(mem_arg_i32(0)),
        Instruction::LocalGet(pair_ptr),
        Instruction::LocalGet(len),
        Instruction::I32Store(mem_arg_i32(4)),
        Instruction::LocalGet(pair_ptr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalGet(pair_ptr),
        Instruction::I32Load(mem_arg_i32(4)),
      ]);
      result_area = Some(pair_ptr);
    }
    ComponentAbiType::List(_) => {
      let value = params_len as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let pair_ptr = params_len as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let codec = codecs
        .list_codecs
        .get(&adapter.result)
        .expect("Component List async export result codec must be registered");
      instructions.extend([
        Instruction::LocalSet(value),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(4),
        Instruction::I32Const(8),
        Instruction::Call(cabi_realloc_index),
        Instruction::LocalSet(pair_ptr),
        Instruction::LocalGet(value),
        Instruction::LocalGet(pair_ptr),
        Instruction::Call(codec.lower_index),
        Instruction::LocalGet(pair_ptr),
        Instruction::I32Load(mem_arg_i32(0)),
        Instruction::LocalGet(pair_ptr),
        Instruction::I32Load(mem_arg_i32(4)),
      ]);
      result_area = Some(pair_ptr);
    }
    ComponentAbiType::Tuple(_)
    | ComponentAbiType::Option(_)
    | ComponentAbiType::Result(_, _)
    | ComponentAbiType::Enum(_)
    | ComponentAbiType::Struct(_) => {
      let value = params_len as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let result_ptr = params_len as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let layout = component_memory_layout(&adapter.result);
      instructions.extend([
        Instruction::LocalSet(value),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(layout.alignment),
        Instruction::I32Const(layout.size),
        Instruction::Call(cabi_realloc_index),
        Instruction::LocalSet(result_ptr),
        Instruction::LocalGet(value),
        Instruction::LocalGet(result_ptr),
      ]);
      let lower_index = match &adapter.result {
        ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) | ComponentAbiType::Enum(_) => {
          codecs
            .variant_codecs
            .get(&adapter.result)
            .expect("Component variant async export result codec must be registered")
            .lower_index
        }
        ComponentAbiType::Struct(_) => {
          codecs
            .struct_codecs
            .get(&adapter.result)
            .expect("Component Struct async export result codec must be registered")
            .lower_index
        }
        ComponentAbiType::Tuple(_) => {
          codecs
            .tuple_codecs
            .get(&adapter.result)
            .expect("Component Tuple async export result codec must be registered")
            .lower_index
        }
        _ => unreachable!(),
      };
      instructions.push(Instruction::Call(lower_index));
      if component_flat_types(&adapter.result).len() > COMPONENT_MAX_FLAT_PARAMETERS {
        instructions.push(Instruction::LocalGet(result_ptr));
      } else {
        push_load_value_flat(instructions, &adapter.result, result_ptr);
      }
      result_area = Some(result_ptr);
    }
  }
  instructions.push(Instruction::Call(task_return_index));
  if let Some(result_area) = result_area {
    push_component_result_reclaim(
      &adapter.result,
      result_area,
      runtime.cabi_free_index,
      runtime.drop_indices,
      instructions,
    );
  }
  instructions.push(Instruction::Call(runtime.turn_exit_index));
}

pub(super) fn push_component_task_return_from_area(
  result: &ComponentAbiType,
  ret_ptr: Option<u32>,
  instructions: &mut Vec<Instruction<'static>>,
) {
  if matches!(result, ComponentAbiType::Unit) {
    return;
  }
  let ret_ptr = ret_ptr.expect("non-Unit stackless result must have a return area");
  if component_flat_types(result).len() > COMPONENT_MAX_FLAT_PARAMETERS {
    instructions.push(Instruction::LocalGet(ret_ptr));
  } else {
    push_load_value_flat(instructions, result, ret_ptr);
  }
}

pub(super) fn push_component_stackless_cleanup(
  canonical: &ComponentAsyncCanonicalImports,
  subtask: u32,
  waitable_set: u32,
  instructions: &mut Vec<Instruction<'static>>,
) {
  instructions.extend([
    Instruction::LocalGet(subtask),
    Instruction::I32Const(0),
    Instruction::Call(canonical.waitable_join),
    Instruction::LocalGet(subtask),
    Instruction::Call(canonical.subtask_drop),
    Instruction::LocalGet(waitable_set),
    Instruction::Call(canonical.waitable_set_drop),
  ]);
}

pub(super) const STREAM_STATE_HANDLE: u64 = 0;
pub(super) const STREAM_STATE_WAITABLE_SET: u64 = 4;
pub(super) const STREAM_STATE_CHUNK_PTR: u64 = 8;
pub(super) const STREAM_STATE_TOTAL: u64 = 12;
pub(super) const STREAM_STATE_CANCEL_REQUESTED: u64 = 16;
pub(super) const STREAM_STATE_SIZE: i32 = 20;

pub(super) fn push_component_stream_cleanup(
  consumer: &ComponentStreamConsumer,
  canonical: &ComponentAsyncCanonicalImports,
  stackless: &ComponentStacklessCanonicalImports,
  cabi_free_index: u32,
  state: u32,
  instructions: &mut Vec<Instruction<'static>>,
) {
  instructions.extend([
    Instruction::LocalGet(state),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_HANDLE)),
    Instruction::I32Const(0),
    Instruction::Call(canonical.waitable_join),
    Instruction::LocalGet(state),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_HANDLE)),
    Instruction::Call(consumer.stream_drop_readable_index),
    Instruction::LocalGet(state),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_WAITABLE_SET)),
    Instruction::Call(canonical.waitable_set_drop),
    Instruction::I32Const(0),
    Instruction::Call(stackless.context_set),
    Instruction::LocalGet(state),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_CHUNK_PTR)),
    Instruction::I32Const(consumer.max_chunk_bytes as i32),
    Instruction::Call(cabi_free_index),
    Instruction::LocalGet(state),
    Instruction::I32Const(STREAM_STATE_SIZE),
    Instruction::Call(cabi_free_index),
  ]);
}

pub(super) fn push_component_stream_task_return(
  adapter: &ComponentExportAdapter,
  result_discriminant: i32,
  error_variant: i32,
  turn_exit_index: u32,
  instructions: &mut Vec<Instruction<'static>>,
) {
  instructions.extend([
    Instruction::I32Const(result_discriminant),
    Instruction::I32Const(error_variant),
    Instruction::Call(adapter.task_return_index.expect("stream export must have task.return")),
    Instruction::Call(turn_exit_index),
    Instruction::I32Const(0),
    Instruction::Return,
  ]);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_component_stream_export(
  adapter: &ComponentExportAdapter,
  canonical: &ComponentAsyncCanonicalImports,
  stackless: &ComponentStacklessCanonicalImports,
  buffer_new_index: u32,
  cabi_free_index: u32,
  cabi_realloc_index: u32,
  step_index: u32,
  global_layout: &WasmGlobalLayout,
  turn_enter_index: u32,
  turn_exit_index: u32,
) -> [CompiledFn; 3] {
  let consumer = adapter
    .stream_consumer
    .as_ref()
    .expect("stream export builder requires a stream consumer");

  // step(state, return-code) drives immediate reads in a loop and yields only
  // while exactly one canonical stream read is outstanding.
  let step_params = vec![ValType::I32, ValType::I32];
  let mut step_locals = Vec::new();
  let local = |locals: &mut Vec<ValType>, ty| {
    let index = step_params.len() as u32 + locals.len() as u32;
    locals.push(ty);
    index
  };
  let kind = local(&mut step_locals, ValType::I32);
  let count = local(&mut step_locals, ValType::I32);
  let total = local(&mut step_locals, ValType::I32);
  let continue_reading = local(&mut step_locals, ValType::I32);
  let handler_result = local(&mut step_locals, ValType::F64);
  let read_len = local(&mut step_locals, ValType::I32);
  let chunk_mark = local(&mut step_locals, ValType::I32);
  let saved_live_above = local(&mut step_locals, ValType::I32);
  let saved_free_head = local(&mut step_locals, ValType::I32);
  let mut step = vec![Instruction::Loop(wasm_encoder::BlockType::Empty)];
  step.extend([
    Instruction::LocalGet(1),
    Instruction::I32Const(-1),
    Instruction::I32Eq,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Call(turn_exit_index),
    Instruction::LocalGet(0),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_WAITABLE_SET)),
    Instruction::I32Const(4),
    Instruction::I32Shl,
    Instruction::I32Const(2),
    Instruction::I32Or,
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(1),
    Instruction::I32Const(0x0f),
    Instruction::I32And,
    Instruction::LocalTee(kind),
    Instruction::I32Const(1),
    Instruction::I32GtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(1),
    Instruction::I32Const(4),
    Instruction::I32ShrU,
    Instruction::LocalSet(count),
    Instruction::I32Const(1),
    Instruction::LocalSet(continue_reading),
    Instruction::LocalGet(0),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_TOTAL)),
    Instruction::LocalSet(total),
    Instruction::LocalGet(count),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Empty),
  ]);
  // A zero-item completed read cannot make progress and would otherwise spin
  // inside this core call. Treat it as a terminal empty read, just like EOF.
  push_component_stream_cleanup(consumer, canonical, stackless, cabi_free_index, 0, &mut step);
  push_component_stream_task_return(adapter, 0, 0, turn_exit_index, &mut step);
  step.extend([
    Instruction::Else,
    Instruction::LocalGet(total),
    Instruction::LocalGet(count),
    Instruction::I32Add,
    Instruction::LocalTee(total),
    Instruction::I32Const(consumer.max_total_bytes as i32),
    Instruction::I32GtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
  ]);
  push_component_stream_cleanup(consumer, canonical, stackless, cabi_free_index, 0, &mut step);
  push_component_stream_task_return(adapter, 1, consumer.total_limit_variant as i32, turn_exit_index, &mut step);
  step.extend([
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::LocalGet(total),
    Instruction::I32Store(mem_arg_i32(STREAM_STATE_TOTAL)),
    Instruction::GlobalGet(HEAP_PTR_GLOBAL),
    Instruction::LocalSet(chunk_mark),
  ]);
  if let Some(comp) = &global_layout.component {
    step.extend([
      Instruction::GlobalGet(comp.live_above_mark),
      Instruction::LocalSet(saved_live_above),
      Instruction::GlobalGet(comp.free_head),
      Instruction::LocalSet(saved_free_head),
    ]);
  }
  step.extend([
    Instruction::LocalGet(0),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_CHUNK_PTR)),
    Instruction::LocalGet(count),
    Instruction::Call(buffer_new_index),
    Instruction::Call(consumer.handler_index),
    Instruction::LocalTee(handler_result),
    Instruction::I32TruncF64U,
    Instruction::LocalTee(continue_reading),
    Instruction::F64ConvertI32U,
    Instruction::LocalGet(handler_result),
    Instruction::F64Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(continue_reading),
    Instruction::I32Const(1),
    Instruction::I32GtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
  // Reclaim ephemeral chunk buffer allocations immediately between stream chunks
  // as long as no outer turn, deferred compaction, or unmatched cabi_realloc block needs them.
  step.extend([
    Instruction::GlobalGet(global_layout.active_turns),
    Instruction::I32Const(1),
    Instruction::I32Eq,
  ]);
  if let Some(pers) = &global_layout.persistent {
    step.extend([
      Instruction::GlobalGet(pers.needs_compact),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::I32And,
    ]);
  }
  if let Some(comp) = &global_layout.component {
    step.extend([
      Instruction::GlobalGet(comp.live_above_mark),
      Instruction::LocalGet(saved_live_above),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::GlobalGet(comp.free_head),
      Instruction::LocalGet(saved_free_head),
      Instruction::I32Eq,
      Instruction::I32And,
    ]);
  }
  step.extend([
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(chunk_mark),
    Instruction::GlobalSet(HEAP_PTR_GLOBAL),
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(kind),
    Instruction::I32Const(1),
    Instruction::I32Eq,
    Instruction::LocalGet(continue_reading),
    Instruction::I32Eqz,
    Instruction::I32Or,
    Instruction::If(wasm_encoder::BlockType::Empty),
  ]);
  push_component_stream_cleanup(consumer, canonical, stackless, cabi_free_index, 0, &mut step);
  push_component_stream_task_return(adapter, 0, 0, turn_exit_index, &mut step);
  step.extend([
    Instruction::End,
    Instruction::I32Const(consumer.max_total_bytes as i32),
    Instruction::LocalGet(total),
    Instruction::I32Sub,
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::I32Const(consumer.max_chunk_bytes as i32),
    Instruction::I32LtU,
    Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)),
    Instruction::I32Const(consumer.max_total_bytes as i32),
    Instruction::LocalGet(total),
    Instruction::I32Sub,
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::Else,
    Instruction::I32Const(consumer.max_chunk_bytes as i32),
    Instruction::End,
    Instruction::LocalSet(read_len),
    Instruction::LocalGet(0),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_HANDLE)),
    Instruction::LocalGet(0),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_CHUNK_PTR)),
    Instruction::LocalGet(read_len),
    Instruction::Call(consumer.stream_read_index),
    Instruction::LocalSet(1),
    Instruction::Br(0),
    Instruction::End,
    Instruction::Unreachable,
  ]);
  let step_fn = CompiledFn {
    export_name: None,
    params: step_params,
    results: vec![ValType::I32],
    locals: step_locals,
    instructions: step,
  };

  let entry_params = vec![ValType::I32];
  let entry_locals = vec![ValType::I32, ValType::I32, ValType::I32];
  let state = 1;
  let waitable_set = 2;
  let chunk_ptr = 3;
  let entry = vec![
    Instruction::Call(turn_enter_index),
    Instruction::Call(canonical.waitable_set_new),
    Instruction::LocalSet(waitable_set),
    Instruction::LocalGet(0),
    Instruction::LocalGet(waitable_set),
    Instruction::Call(canonical.waitable_join),
    Instruction::I32Const(0),
    Instruction::I32Const(0),
    Instruction::I32Const(1),
    Instruction::I32Const(consumer.max_chunk_bytes as i32),
    Instruction::Call(cabi_realloc_index),
    Instruction::LocalSet(chunk_ptr),
    Instruction::I32Const(0),
    Instruction::I32Const(0),
    Instruction::I32Const(4),
    Instruction::I32Const(STREAM_STATE_SIZE),
    Instruction::Call(cabi_realloc_index),
    Instruction::LocalSet(state),
    Instruction::LocalGet(state),
    Instruction::LocalGet(0),
    Instruction::I32Store(mem_arg_i32(STREAM_STATE_HANDLE)),
    Instruction::LocalGet(state),
    Instruction::LocalGet(waitable_set),
    Instruction::I32Store(mem_arg_i32(STREAM_STATE_WAITABLE_SET)),
    Instruction::LocalGet(state),
    Instruction::LocalGet(chunk_ptr),
    Instruction::I32Store(mem_arg_i32(STREAM_STATE_CHUNK_PTR)),
    Instruction::LocalGet(state),
    Instruction::I32Const(0),
    Instruction::I32Store(mem_arg_i32(STREAM_STATE_TOTAL)),
    Instruction::LocalGet(state),
    Instruction::I32Const(0),
    Instruction::I32Store(mem_arg_i32(STREAM_STATE_CANCEL_REQUESTED)),
    Instruction::LocalGet(state),
    Instruction::Call(stackless.context_set),
    Instruction::LocalGet(state),
    Instruction::LocalGet(0),
    Instruction::LocalGet(chunk_ptr),
    Instruction::I32Const(consumer.max_chunk_bytes as i32),
    Instruction::Call(consumer.stream_read_index),
    Instruction::Call(step_index),
  ];
  let entry_fn = CompiledFn {
    export_name: Some(component_async_export_symbol(adapter)),
    params: entry_params,
    results: vec![ValType::I32],
    locals: entry_locals,
    instructions: entry,
  };

  let callback_params = vec![ValType::I32; 3];
  let callback_locals = vec![ValType::I32, ValType::I32];
  let callback_state = 3;
  let cancel_status = 4;
  let mut callback = vec![
    Instruction::Call(turn_enter_index),
    Instruction::Call(stackless.context_get),
    Instruction::LocalTee(callback_state),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(callback_state),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_CANCEL_REQUESTED)),
    Instruction::If(wasm_encoder::BlockType::Empty),
  ];
  push_component_stream_cleanup(consumer, canonical, stackless, cabi_free_index, callback_state, &mut callback);
  callback.extend([
    Instruction::Call(stackless.task_cancel),
    Instruction::Call(turn_exit_index),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Const(6),
    Instruction::I32Eq,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(callback_state),
    Instruction::I32Const(1),
    Instruction::I32Store(mem_arg_i32(STREAM_STATE_CANCEL_REQUESTED)),
    Instruction::LocalGet(callback_state),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_HANDLE)),
    Instruction::Call(consumer.stream_cancel_read_index),
    Instruction::LocalTee(cancel_status),
    Instruction::I32Const(-1),
    Instruction::I32Eq,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Call(turn_exit_index),
    Instruction::LocalGet(callback_state),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_WAITABLE_SET)),
    Instruction::I32Const(4),
    Instruction::I32Shl,
    Instruction::I32Const(2),
    Instruction::I32Or,
    Instruction::Return,
    Instruction::End,
  ]);
  push_component_stream_cleanup(consumer, canonical, stackless, cabi_free_index, callback_state, &mut callback);
  callback.extend([
    Instruction::Call(stackless.task_cancel),
    Instruction::Call(turn_exit_index),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Const(2),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(1),
    Instruction::LocalGet(callback_state),
    Instruction::I32Load(mem_arg_i32(STREAM_STATE_HANDLE)),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(callback_state),
    Instruction::LocalGet(2),
    Instruction::Call(step_index),
  ]);
  let callback_fn = CompiledFn {
    export_name: Some(component_async_callback_symbol(adapter)),
    params: callback_params,
    results: vec![ValType::I32],
    locals: callback_locals,
    instructions: callback,
  };
  [step_fn, entry_fn, callback_fn]
}

pub(super) fn push_component_cancelled_result_cleanup(
  result: &ComponentAbiType,
  ret_ptr: u32,
  status_local: u32,
  cabi_free_index: u32,
  drop_indices: &BTreeMap<ComponentAbiType, u32>,
  instructions: &mut Vec<Instruction<'static>>,
) {
  instructions.extend([
    Instruction::LocalGet(status_local),
    Instruction::I32Const(2),
    Instruction::I32Eq,
    Instruction::If(wasm_encoder::BlockType::Empty),
  ]);
  push_component_result_reclaim(result, ret_ptr, cabi_free_index, drop_indices, instructions);
  instructions.extend([
    Instruction::Else,
    Instruction::LocalGet(ret_ptr),
    Instruction::I32Const(component_memory_layout(result).size),
    Instruction::Call(cabi_free_index),
    Instruction::End,
  ]);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_component_stackless_tail_export(
  adapter: &ComponentExportAdapter,
  imported: &ComponentImportAdapter,
  canonical: &ComponentAsyncCanonicalImports,
  stackless: &ComponentStacklessCanonicalImports,
  cabi_free_index: u32,
  cabi_realloc_index: u32,
  drop_indices: &BTreeMap<ComponentAbiType, u32>,
  turn_enter_index: u32,
  turn_exit_index: u32,
) -> [CompiledFn; 2] {
  const STATE_RET_PTR: u64 = 0;
  const STATE_SUBTASK: u64 = 4;
  const STATE_WAITABLE_SET: u64 = 8;
  const STATE_CANCEL_REQUESTED: u64 = 12;
  const STATE_PARAM_RECORD: u64 = 16;
  const STATE_SIZE: i32 = 20;

  let export_indirect_params = component_export_uses_indirect_parameters(adapter);
  let params = if export_indirect_params {
    vec![ValType::I32]
  } else {
    adapter.parameters.iter().flat_map(component_flat_types).collect::<Vec<_>>()
  };
  let mut locals = Vec::new();
  let mut instructions = vec![Instruction::Call(turn_enter_index)];
  let ret_ptr = if matches!(adapter.result, ComponentAbiType::Unit) {
    None
  } else {
    let local = params.len() as u32 + locals.len() as u32;
    locals.push(ValType::I32);
    let layout = component_memory_layout(&adapter.result);
    instructions.extend([
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(layout.alignment),
      Instruction::I32Const(layout.size),
      Instruction::Call(cabi_realloc_index),
      Instruction::LocalSet(local),
    ]);
    Some(local)
  };

  let indirect_param_record = if export_indirect_params {
    let (layout, _) = component_fields_layout(imported.parameters.iter());
    instructions.push(Instruction::LocalGet(0));
    Some((0u32, layout.size))
  } else if component_import_uses_indirect_parameters(imported) {
    let (layout, offsets) = component_fields_layout(imported.parameters.iter());
    let record_ptr = params.len() as u32 + locals.len() as u32;
    locals.push(ValType::I32);
    instructions.extend([
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(layout.alignment),
      Instruction::I32Const(layout.size),
      Instruction::Call(cabi_realloc_index),
      Instruction::LocalSet(record_ptr),
    ]);
    let mut flat_start = 0;
    for ((parameter, offset), width) in imported
      .parameters
      .iter()
      .zip(offsets)
      .zip(imported.parameters.iter().map(|parameter| component_flat_types(parameter).len()))
    {
      push_store_value_flat(&mut instructions, parameter, flat_start, record_ptr, offset);
      flat_start += width as u32;
    }
    instructions.push(Instruction::LocalGet(record_ptr));
    Some((record_ptr, layout.size))
  } else {
    for index in 0..params.len() {
      instructions.push(Instruction::LocalGet(index as u32));
    }
    None
  };
  if let Some(ret_ptr) = ret_ptr {
    instructions.push(Instruction::LocalGet(ret_ptr));
  }

  let status = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  let status_kind = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  let subtask = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  let waitable_set = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  let state = params.len() as u32 + locals.len() as u32;
  locals.push(ValType::I32);
  instructions.extend([
    Instruction::Call(imported.raw_index),
    Instruction::LocalTee(status),
    Instruction::I32Const(0x0f),
    Instruction::I32And,
    Instruction::LocalTee(status_kind),
    Instruction::I32Const(2),
    Instruction::I32Eq,
    Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)),
    Instruction::LocalGet(status),
    Instruction::I32Const(2),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
  push_component_task_return_from_area(&adapter.result, ret_ptr, &mut instructions);
  instructions.push(Instruction::Call(
    adapter.task_return_index.expect("stackless export must have task.return"),
  ));
  if let Some(ret_ptr) = ret_ptr {
    push_component_result_reclaim(&adapter.result, ret_ptr, cabi_free_index, drop_indices, &mut instructions);
  }
  if let Some((record_ptr, record_size)) = indirect_param_record {
    instructions.extend([
      Instruction::LocalGet(record_ptr),
      Instruction::I32Const(record_size),
      Instruction::Call(cabi_free_index),
    ]);
  }
  instructions.extend([
    Instruction::Call(turn_exit_index),
    Instruction::I32Const(0),
    Instruction::Else,
    Instruction::LocalGet(status_kind),
    Instruction::I32Const(1),
    Instruction::I32GtU,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(status),
    Instruction::I32Const(4),
    Instruction::I32ShrU,
    Instruction::LocalTee(subtask),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::Call(canonical.waitable_set_new),
    Instruction::LocalSet(waitable_set),
    Instruction::LocalGet(subtask),
    Instruction::LocalGet(waitable_set),
    Instruction::Call(canonical.waitable_join),
    Instruction::I32Const(0),
    Instruction::I32Const(0),
    Instruction::I32Const(4),
    Instruction::I32Const(STATE_SIZE),
    Instruction::Call(cabi_realloc_index),
    Instruction::LocalTee(state),
    Instruction::I32Const(0),
    Instruction::I32Store(mem_arg_i32(STATE_RET_PTR)),
  ]);
  if let Some(ret_ptr) = ret_ptr {
    instructions.extend([
      Instruction::LocalGet(state),
      Instruction::LocalGet(ret_ptr),
      Instruction::I32Store(mem_arg_i32(STATE_RET_PTR)),
    ]);
  }
  instructions.extend([
    Instruction::LocalGet(state),
    Instruction::LocalGet(subtask),
    Instruction::I32Store(mem_arg_i32(STATE_SUBTASK)),
    Instruction::LocalGet(state),
    Instruction::LocalGet(waitable_set),
    Instruction::I32Store(mem_arg_i32(STATE_WAITABLE_SET)),
    Instruction::LocalGet(state),
    Instruction::I32Const(0),
    Instruction::I32Store(mem_arg_i32(STATE_CANCEL_REQUESTED)),
    Instruction::LocalGet(state),
    Instruction::I32Const(0),
    Instruction::I32Store(mem_arg_i32(STATE_PARAM_RECORD)),
  ]);
  if let Some((record_ptr, record_size)) = indirect_param_record {
    instructions.extend([
      Instruction::LocalGet(status_kind),
      Instruction::I32Eqz,
      Instruction::If(wasm_encoder::BlockType::Empty),
      Instruction::LocalGet(state),
      Instruction::LocalGet(record_ptr),
      Instruction::I32Store(mem_arg_i32(STATE_PARAM_RECORD)),
      Instruction::Else,
      Instruction::LocalGet(record_ptr),
      Instruction::I32Const(record_size),
      Instruction::Call(cabi_free_index),
      Instruction::End,
    ]);
  }
  instructions.extend([
    Instruction::LocalGet(state),
    Instruction::Call(stackless.context_set),
    Instruction::Call(turn_exit_index),
    Instruction::LocalGet(waitable_set),
    Instruction::I32Const(4),
    Instruction::I32Shl,
    Instruction::I32Const(2),
    Instruction::I32Or,
    Instruction::End,
  ]);

  let entry = CompiledFn {
    export_name: Some(component_async_export_symbol(adapter)),
    params,
    results: vec![ValType::I32],
    locals,
    instructions,
  };

  let callback_params = vec![ValType::I32; 3];
  let mut callback_locals = Vec::new();
  let callback_state = callback_params.len() as u32 + callback_locals.len() as u32;
  callback_locals.push(ValType::I32);
  let callback_ret_ptr = callback_params.len() as u32 + callback_locals.len() as u32;
  callback_locals.push(ValType::I32);
  let callback_subtask = callback_params.len() as u32 + callback_locals.len() as u32;
  callback_locals.push(ValType::I32);
  let callback_set = callback_params.len() as u32 + callback_locals.len() as u32;
  callback_locals.push(ValType::I32);
  let cancel_requested = callback_params.len() as u32 + callback_locals.len() as u32;
  callback_locals.push(ValType::I32);
  let cancel_status = callback_params.len() as u32 + callback_locals.len() as u32;
  callback_locals.push(ValType::I32);
  let callback_param_record = callback_params.len() as u32 + callback_locals.len() as u32;
  callback_locals.push(ValType::I32);
  let emit_free_param_record = |insns: &mut Vec<Instruction<'static>>| {
    if let Some((_, record_size)) = indirect_param_record {
      insns.extend([
        Instruction::LocalGet(callback_param_record),
        Instruction::If(wasm_encoder::BlockType::Empty),
        Instruction::LocalGet(callback_state),
        Instruction::I32Const(0),
        Instruction::I32Store(mem_arg_i32(STATE_PARAM_RECORD)),
        Instruction::LocalGet(callback_param_record),
        Instruction::I32Const(record_size),
        Instruction::Call(cabi_free_index),
        Instruction::I32Const(0),
        Instruction::LocalSet(callback_param_record),
        Instruction::End,
      ]);
    }
  };
  let mut callback_instructions = vec![
    Instruction::Call(turn_enter_index),
    Instruction::Call(stackless.context_get),
    Instruction::LocalTee(callback_state),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(callback_state),
    Instruction::I32Load(mem_arg_i32(STATE_RET_PTR)),
    Instruction::LocalSet(callback_ret_ptr),
    Instruction::LocalGet(callback_state),
    Instruction::I32Load(mem_arg_i32(STATE_SUBTASK)),
    Instruction::LocalSet(callback_subtask),
    Instruction::LocalGet(callback_state),
    Instruction::I32Load(mem_arg_i32(STATE_WAITABLE_SET)),
    Instruction::LocalSet(callback_set),
    Instruction::LocalGet(callback_state),
    Instruction::I32Load(mem_arg_i32(STATE_CANCEL_REQUESTED)),
    Instruction::LocalSet(cancel_requested),
    Instruction::LocalGet(callback_state),
    Instruction::I32Load(mem_arg_i32(STATE_PARAM_RECORD)),
    Instruction::LocalSet(callback_param_record),
    Instruction::LocalGet(0),
    Instruction::I32Const(6),
    Instruction::I32Eq,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(callback_state),
    Instruction::I32Const(1),
    Instruction::I32Store(mem_arg_i32(STATE_CANCEL_REQUESTED)),
    Instruction::LocalGet(callback_subtask),
    Instruction::I32Const(0),
    Instruction::Call(canonical.waitable_join),
    Instruction::LocalGet(callback_subtask),
    Instruction::Call(stackless.subtask_cancel),
    Instruction::LocalTee(cancel_status),
    Instruction::I32Const(-1),
    Instruction::I32Eq,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(callback_subtask),
    Instruction::LocalGet(callback_set),
    Instruction::Call(canonical.waitable_join),
    Instruction::Call(turn_exit_index),
    Instruction::LocalGet(callback_set),
    Instruction::I32Const(4),
    Instruction::I32Shl,
    Instruction::I32Const(2),
    Instruction::I32Or,
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(cancel_status),
    Instruction::I32Const(2),
    Instruction::I32LtS,
    Instruction::LocalGet(cancel_status),
    Instruction::I32Const(4),
    Instruction::I32GtU,
    Instruction::I32Or,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ];
  push_component_stackless_cleanup(canonical, callback_subtask, callback_set, &mut callback_instructions);
  callback_instructions.extend([Instruction::I32Const(0), Instruction::Call(stackless.context_set)]);
  emit_free_param_record(&mut callback_instructions);
  callback_instructions.extend([
    Instruction::LocalGet(callback_state),
    Instruction::I32Const(STATE_SIZE),
    Instruction::Call(cabi_free_index),
  ]);
  if ret_ptr.is_some() {
    push_component_cancelled_result_cleanup(
      &adapter.result,
      callback_ret_ptr,
      cancel_status,
      cabi_free_index,
      drop_indices,
      &mut callback_instructions,
    );
  }
  callback_instructions.extend([
    Instruction::Call(stackless.task_cancel),
    Instruction::Call(turn_exit_index),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Const(1),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(1),
    Instruction::LocalGet(callback_subtask),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(2),
    Instruction::I32Const(1),
    Instruction::I32LeU,
    Instruction::If(wasm_encoder::BlockType::Empty),
  ]);
  if indirect_param_record.is_some() {
    callback_instructions.extend([
      Instruction::LocalGet(2),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(wasm_encoder::BlockType::Empty),
    ]);
    emit_free_param_record(&mut callback_instructions);
    callback_instructions.push(Instruction::End);
  }
  callback_instructions.extend([
    Instruction::Call(turn_exit_index),
    Instruction::LocalGet(callback_set),
    Instruction::I32Const(4),
    Instruction::I32Shl,
    Instruction::I32Const(2),
    Instruction::I32Or,
    Instruction::Return,
    Instruction::End,
  ]);
  push_component_stackless_cleanup(canonical, callback_subtask, callback_set, &mut callback_instructions);
  callback_instructions.extend([Instruction::I32Const(0), Instruction::Call(stackless.context_set)]);
  emit_free_param_record(&mut callback_instructions);
  callback_instructions.extend([
    Instruction::LocalGet(callback_state),
    Instruction::I32Const(STATE_SIZE),
    Instruction::Call(cabi_free_index),
    Instruction::LocalGet(cancel_requested),
    Instruction::I32Eqz,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::LocalGet(2),
    Instruction::I32Const(2),
    Instruction::I32Ne,
    Instruction::If(wasm_encoder::BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);
  push_component_task_return_from_area(&adapter.result, ret_ptr.map(|_| callback_ret_ptr), &mut callback_instructions);
  callback_instructions.extend([Instruction::Call(
    adapter.task_return_index.expect("stackless callback must have task.return"),
  )]);
  if ret_ptr.is_some() {
    push_component_result_reclaim(
      &adapter.result,
      callback_ret_ptr,
      cabi_free_index,
      drop_indices,
      &mut callback_instructions,
    );
  }
  callback_instructions.push(Instruction::Else);
  if ret_ptr.is_some() {
    push_component_cancelled_result_cleanup(
      &adapter.result,
      callback_ret_ptr,
      2,
      cabi_free_index,
      drop_indices,
      &mut callback_instructions,
    );
  }
  callback_instructions.extend([
    Instruction::Call(stackless.task_cancel),
    Instruction::End,
    Instruction::Call(turn_exit_index),
    Instruction::I32Const(0),
  ]);

  let callback = CompiledFn {
    export_name: Some(component_async_callback_symbol(adapter)),
    params: callback_params,
    results: vec![ValType::I32],
    locals: callback_locals,
    instructions: callback_instructions,
  };
  [entry, callback]
}

pub(super) fn build_component_export_adapter(adapter: &ComponentExportAdapter, runtime: &ComponentExportRuntime<'_>) -> CompiledFn {
  let str_new_index = runtime.codecs.str_new_index;
  let buffer_new_index = runtime.codecs.buffer_new_index;
  let arena_alloc_index = runtime.codecs.arena_alloc_index;
  let cabi_realloc_index = runtime.codecs.cabi_realloc_index;
  let list_codecs = runtime.codecs.list_codecs;
  let struct_codecs = runtime.codecs.struct_codecs;
  let tuple_codecs = runtime.codecs.tuple_codecs;
  let variant_codecs = runtime.codecs.variant_codecs;
  let indirect_params = component_export_uses_indirect_parameters(adapter);
  let params = if indirect_params {
    vec![ValType::I32]
  } else {
    adapter.parameters.iter().flat_map(component_flat_types).collect()
  };

  let mut locals = Vec::new();
  let mut instructions = vec![Instruction::Call(runtime.turn_enter_index)];
  let needs_post_return = component_export_needs_post_return(adapter);
  let per_call_rewind = adapter.invocation == ComponentAbiInvocation::Sync && !needs_post_return;
  let (call_mark_local, saved_live_above_local) = if per_call_rewind {
    let call_mark = params.len() as u32 + locals.len() as u32;
    locals.push(ValType::I32);
    let saved_live = params.len() as u32 + locals.len() as u32;
    locals.push(ValType::I32);
    instructions.extend([Instruction::GlobalGet(HEAP_PTR_GLOBAL), Instruction::LocalSet(call_mark)]);
    (Some(call_mark), Some(saved_live))
  } else {
    (None, None)
  };
  let mut lowered = Vec::with_capacity(adapter.parameters.len());
  if indirect_params {
    let (layout, offsets) = component_fields_layout(adapter.parameters.iter());
    push_checked_alignment(&mut instructions, 0, layout.alignment);
    push_checked_memory_region_const(&mut instructions, 0, i64::from(layout.size));
    let field_addr = params.len() as u32 + locals.len() as u32;
    locals.push(ValType::I32);
    let scalar_tmp = params.len() as u32 + locals.len() as u32;
    locals.push(ValType::I32);
    for (parameter, offset) in adapter.parameters.iter().zip(offsets) {
      let local = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      instructions.push(Instruction::LocalGet(0));
      if offset != 0 {
        instructions.extend([Instruction::I32Const(offset), Instruction::I32Add]);
      }
      instructions.push(Instruction::LocalSet(field_addr));
      push_lift_element(&mut instructions, parameter, field_addr, scalar_tmp, &runtime.codecs);
      instructions.push(Instruction::LocalSet(local));
      if let Some(&drop_idx) = runtime.drop_indices.get(parameter) {
        instructions.extend([Instruction::LocalGet(field_addr), Instruction::Call(drop_idx)]);
      }
      lowered.push(local);
    }
    if layout.size > 0 {
      instructions.extend([
        Instruction::LocalGet(0),
        Instruction::I32Const(layout.size),
        Instruction::Call(runtime.cabi_free_index),
      ]);
    }
  } else {
    let mut flat_index = 0u32;
    for parameter in &adapter.parameters {
      match parameter {
        ComponentAbiType::Unit => unreachable!("Unit Component parameters are rejected before adapter construction"),
        ComponentAbiType::Bool => {
          let local = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::F64);
          instructions.extend(component_bool_i32_to_f64(flat_index));
          instructions.push(Instruction::LocalSet(local));
          lowered.push(local);
          flat_index += 1;
        }
        ComponentAbiType::Char => {
          let local = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::F64);
          instructions.extend(component_char_i32_to_f64(flat_index));
          instructions.push(Instruction::LocalSet(local));
          lowered.push(local);
          flat_index += 1;
        }
        ComponentAbiType::Number => {
          lowered.push(flat_index);
          flat_index += 1;
        }
        ComponentAbiType::Numeric(kind) => {
          let local = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::F64);
          instructions.extend(component_numeric_to_f64(*kind, flat_index));
          instructions.push(Instruction::LocalSet(local));
          lowered.push(local);
          flat_index += 1;
        }
        ComponentAbiType::Buffer | ComponentAbiType::String => {
          let local = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::F64);
          let bytes_new_index = match parameter {
            ComponentAbiType::Buffer => buffer_new_index,
            ComponentAbiType::String => str_new_index,
            _ => unreachable!("byte parameter branch must use a byte-backed Component type"),
          };
          instructions.extend([
            Instruction::LocalGet(flat_index),
            Instruction::LocalGet(flat_index + 1),
            Instruction::Call(bytes_new_index),
            Instruction::LocalSet(local),
            Instruction::LocalGet(flat_index + 1),
            Instruction::If(wasm_encoder::BlockType::Empty),
            Instruction::LocalGet(flat_index),
            Instruction::LocalGet(flat_index + 1),
            Instruction::Call(runtime.cabi_free_index),
            Instruction::End,
          ]);
          lowered.push(local);
          flat_index += 2;
        }
        ComponentAbiType::List(_) => {
          let local = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::F64);
          let codec = list_codecs
            .get(parameter)
            .expect("Component List export parameter codec must be registered");
          instructions.extend([
            Instruction::LocalGet(flat_index),
            Instruction::LocalGet(flat_index + 1),
            Instruction::Call(codec.lift_index),
            Instruction::LocalSet(local),
          ]);
          if let Some(&drop_idx) = runtime.drop_indices.get(parameter) {
            let pair_ptr = params.len() as u32 + locals.len() as u32;
            locals.push(ValType::I32);
            instructions.extend([
              Instruction::I32Const(8),
              Instruction::Call(arena_alloc_index),
              Instruction::LocalTee(pair_ptr),
              Instruction::LocalGet(flat_index),
              Instruction::I32Store(mem_arg_i32(0)),
              Instruction::LocalGet(pair_ptr),
              Instruction::LocalGet(flat_index + 1),
              Instruction::I32Store(mem_arg_i32(4)),
              Instruction::LocalGet(pair_ptr),
              Instruction::Call(drop_idx),
            ]);
          }
          lowered.push(local);
          flat_index += 2;
        }
        ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) | ComponentAbiType::Enum(_) => {
          let canonical_ptr = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::I32);
          let local = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::F64);
          let layout = component_memory_layout(parameter);
          let codec = variant_codecs
            .get(parameter)
            .expect("Component variant export parameter codec must be registered");
          instructions.extend([
            Instruction::I32Const(layout.size),
            Instruction::Call(arena_alloc_index),
            Instruction::LocalSet(canonical_ptr),
          ]);
          push_store_value_flat(&mut instructions, parameter, flat_index, canonical_ptr, 0);
          instructions.extend([
            Instruction::LocalGet(canonical_ptr),
            Instruction::Call(codec.lift_index),
            Instruction::LocalSet(local),
          ]);
          if let Some(&drop_idx) = runtime.drop_indices.get(parameter) {
            instructions.extend([Instruction::LocalGet(canonical_ptr), Instruction::Call(drop_idx)]);
          }
          lowered.push(local);
          flat_index += component_flat_types(parameter).len() as u32;
        }
        ComponentAbiType::Struct(_) | ComponentAbiType::Tuple(_) => {
          let canonical_ptr = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::I32);
          let local = params.len() as u32 + locals.len() as u32;
          locals.push(ValType::F64);
          let layout = component_memory_layout(parameter);
          let lift_index = match parameter {
            ComponentAbiType::Struct(_) => {
              struct_codecs
                .get(parameter)
                .expect("Component Struct export parameter codec must be registered")
                .lift_index
            }
            ComponentAbiType::Tuple(_) => {
              tuple_codecs
                .get(parameter)
                .expect("Component Tuple export parameter codec must be registered")
                .lift_index
            }
            _ => unreachable!(),
          };
          instructions.extend([
            Instruction::I32Const(layout.size),
            Instruction::Call(arena_alloc_index),
            Instruction::LocalSet(canonical_ptr),
          ]);
          push_store_value_flat(&mut instructions, parameter, flat_index, canonical_ptr, 0);
          instructions.extend([
            Instruction::LocalGet(canonical_ptr),
            Instruction::Call(lift_index),
            Instruction::LocalSet(local),
          ]);
          if let Some(&drop_idx) = runtime.drop_indices.get(parameter) {
            instructions.extend([Instruction::LocalGet(canonical_ptr), Instruction::Call(drop_idx)]);
          }
          lowered.push(local);
          flat_index += component_flat_types(parameter).len() as u32;
        }
      }
    }
  }
  if let Some(saved_live) = saved_live_above_local {
    instructions.extend([
      Instruction::GlobalGet(runtime.comp_globals.live_above_mark),
      Instruction::LocalSet(saved_live),
    ]);
  }
  for local in lowered {
    instructions.push(Instruction::LocalGet(local));
  }
  instructions.push(Instruction::Call(adapter.target_index));

  if adapter.invocation == ComponentAbiInvocation::Async {
    finish_component_async_export(adapter, params.len(), &mut locals, &mut instructions, runtime);
    return CompiledFn {
      export_name: Some(component_export_emitted_symbol(adapter)),
      params,
      results: vec![],
      locals,
      instructions,
    };
  }
  let results = match &adapter.result {
    ComponentAbiType::Unit => {
      instructions.push(Instruction::Drop);
      vec![]
    }
    ComponentAbiType::Bool => {
      let value = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let canonical = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      instructions.push(Instruction::LocalSet(value));
      instructions.extend(component_bool_f64_to_i32(value, canonical));
      vec![ValType::I32]
    }
    ComponentAbiType::Char => {
      let value = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let canonical = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      instructions.push(Instruction::LocalSet(value));
      instructions.extend(component_char_f64_to_i32(value, canonical));
      vec![ValType::I32]
    }
    ComponentAbiType::Number => vec![ValType::F64],
    ComponentAbiType::Numeric(kind) => {
      let value = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      instructions.push(Instruction::LocalSet(value));
      instructions.extend(component_numeric_from_f64(*kind, value));
      vec![component_numeric_flat_type(*kind)]
    }
    ComponentAbiType::Buffer | ComponentAbiType::String => {
      let value = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let value_ptr = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let len = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let data_ptr = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let ret_ptr = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      instructions.extend([
        Instruction::LocalTee(value),
        Instruction::I32TruncF64U,
        Instruction::LocalSet(value_ptr),
        Instruction::LocalGet(value_ptr),
        Instruction::F64Load(mem_arg_f64(0)),
        Instruction::I32TruncF64U,
        Instruction::LocalSet(len),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(1),
        Instruction::LocalGet(len),
        Instruction::Call(cabi_realloc_index),
        Instruction::LocalTee(data_ptr),
        Instruction::LocalGet(value_ptr),
        Instruction::I32Const(8),
        Instruction::I32Add,
        Instruction::LocalGet(len),
        Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(4),
        Instruction::I32Const(8),
        Instruction::Call(cabi_realloc_index),
        Instruction::LocalTee(ret_ptr),
        Instruction::LocalGet(data_ptr),
        Instruction::I32Store(mem_arg_i32(0)),
        Instruction::LocalGet(ret_ptr),
        Instruction::LocalGet(len),
        Instruction::I32Store(mem_arg_i32(4)),
        Instruction::LocalGet(ret_ptr),
      ]);
      vec![ValType::I32]
    }
    ComponentAbiType::List(_) => {
      let value = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let ret_ptr = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let codec = list_codecs
        .get(&adapter.result)
        .expect("Component List export result codec must be registered");
      instructions.extend([
        Instruction::LocalSet(value),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(4),
        Instruction::I32Const(8),
        Instruction::Call(cabi_realloc_index),
        Instruction::LocalSet(ret_ptr),
        Instruction::LocalGet(value),
        Instruction::LocalGet(ret_ptr),
        Instruction::Call(codec.lower_index),
        Instruction::LocalGet(ret_ptr),
      ]);
      vec![ValType::I32]
    }
    ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) | ComponentAbiType::Enum(_) => {
      let value = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let ret_ptr = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let layout = component_memory_layout(&adapter.result);
      let codec = variant_codecs
        .get(&adapter.result)
        .expect("Component variant export result codec must be registered");
      let flat_types = component_flat_types(&adapter.result);
      instructions.push(Instruction::LocalSet(value));
      if flat_types.len() > 1 {
        instructions.extend([
          Instruction::I32Const(0),
          Instruction::I32Const(0),
          Instruction::I32Const(layout.alignment),
          Instruction::I32Const(layout.size),
          Instruction::Call(cabi_realloc_index),
        ]);
      } else {
        instructions.extend([Instruction::I32Const(layout.size), Instruction::Call(arena_alloc_index)]);
      }
      instructions.extend([
        Instruction::LocalSet(ret_ptr),
        Instruction::LocalGet(value),
        Instruction::LocalGet(ret_ptr),
        Instruction::Call(codec.lower_index),
      ]);
      if flat_types.len() > 1 {
        instructions.push(Instruction::LocalGet(ret_ptr));
        vec![ValType::I32]
      } else {
        push_load_value_flat(&mut instructions, &adapter.result, ret_ptr);
        flat_types
      }
    }
    ComponentAbiType::Struct(_) | ComponentAbiType::Tuple(_) => {
      let value = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::F64);
      let ret_ptr = params.len() as u32 + locals.len() as u32;
      locals.push(ValType::I32);
      let layout = component_memory_layout(&adapter.result);
      let lower_index = match &adapter.result {
        ComponentAbiType::Struct(_) => {
          struct_codecs
            .get(&adapter.result)
            .expect("Component Struct export result codec must be registered")
            .lower_index
        }
        ComponentAbiType::Tuple(_) => {
          tuple_codecs
            .get(&adapter.result)
            .expect("Component Tuple export result codec must be registered")
            .lower_index
        }
        _ => unreachable!(),
      };
      let flat_types = component_flat_types(&adapter.result);
      instructions.push(Instruction::LocalSet(value));
      if flat_types.len() > 1 {
        instructions.extend([
          Instruction::I32Const(0),
          Instruction::I32Const(0),
          Instruction::I32Const(layout.alignment),
          Instruction::I32Const(layout.size),
          Instruction::Call(cabi_realloc_index),
        ]);
      } else {
        instructions.extend([Instruction::I32Const(layout.size), Instruction::Call(arena_alloc_index)]);
      }
      instructions.extend([
        Instruction::LocalSet(ret_ptr),
        Instruction::LocalGet(value),
        Instruction::LocalGet(ret_ptr),
        Instruction::Call(lower_index),
      ]);
      if flat_types.len() > 1 {
        instructions.push(Instruction::LocalGet(ret_ptr));
        vec![ValType::I32]
      } else {
        push_load_value_flat(&mut instructions, &adapter.result, ret_ptr);
        flat_types
      }
    }
  };

  if !needs_post_return {
    let push_per_call_rewind = |insns: &mut Vec<Instruction<'static>>| {
      if let (Some(call_mark), Some(saved_live)) = (call_mark_local, saved_live_above_local) {
        insns.extend([
          Instruction::GlobalGet(runtime.active_turns_global),
          Instruction::I32Const(0),
          Instruction::I32GtU,
          Instruction::GlobalGet(runtime.comp_globals.live_above_mark),
          Instruction::LocalGet(saved_live),
          Instruction::I32Eq,
          Instruction::I32And,
        ]);
        if let Some(needs_compact) = runtime.pers_needs_compact_global {
          insns.extend([
            Instruction::GlobalGet(needs_compact),
            Instruction::I32Const(2),
            Instruction::I32Ne,
            Instruction::I32And,
          ]);
        }
        insns.extend([
          Instruction::If(wasm_encoder::BlockType::Empty),
          Instruction::LocalGet(call_mark),
          Instruction::Call(runtime.rewind_to_mark_index),
          Instruction::End,
        ]);
      }
    };
    if let Some(&result_ty) = results.first() {
      let ret_flat = params.len() as u32 + locals.len() as u32;
      locals.push(result_ty);
      instructions.extend([Instruction::LocalSet(ret_flat), Instruction::Call(runtime.turn_exit_index)]);
      push_per_call_rewind(&mut instructions);
      instructions.push(Instruction::LocalGet(ret_flat));
    } else {
      instructions.push(Instruction::Call(runtime.turn_exit_index));
      push_per_call_rewind(&mut instructions);
    }
  }

  CompiledFn {
    export_name: Some(component_export_emitted_symbol(adapter)),
    params,
    results,
    locals,
    instructions,
  }
}
