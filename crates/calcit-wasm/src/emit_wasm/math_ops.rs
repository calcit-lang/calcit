use super::*;
use wasm_encoder::reencode::{Error as ReencodeError, Reencode};
use wasmparser::{DataKind, Operator, Parser, Payload, TypeRef};

pub(super) const MATH_TABLE_BASE: i32 = 12288;

/// The embedded object is regenerated from wasm-runtime/math-ops.
/// It has at most one imported memory, pure-WASM `libm` functions, at most one
/// stack global, and at most one read-only data segment. No host math imports
/// survive the link.
const MATH_OBJECT: &[u8] = include_bytes!("math-ops.wasm");

pub(super) struct MathFunctions {
  pub(super) fns: Vec<CompiledFn>,
  pub(super) sin_idx: u32,
  pub(super) cos_idx: u32,
  pub(super) pow_idx: u32,
}

struct MathReencoder {
  function_base: u32,
  stack_global: u32,
  function_count: u32,
  has_stack_global: bool,
}

impl Reencode for MathReencoder {
  type Error = String;

  fn function_index(&mut self, index: u32) -> Result<u32, ReencodeError<Self::Error>> {
    if index >= self.function_count {
      return Err(ReencodeError::UserError(format!("Math ops calls external function {index}")));
    }
    Ok(self.function_base + index)
  }

  fn global_index(&mut self, index: u32) -> Result<u32, ReencodeError<Self::Error>> {
    if !self.has_stack_global || index != 0 {
      return Err(ReencodeError::UserError(format!("Math ops uses unexpected global {index}")));
    }
    Ok(self.stack_global)
  }
}

pub(super) fn load_math_functions(function_base: u32, stack_global: u32) -> Result<MathFunctions, String> {
  let number_table_end = number_format::NUMBER_TABLE_BASE as usize + number_format::number_table_data()?.len();
  if number_table_end > MATH_TABLE_BASE as usize {
    return Err("Math ops read-only table overlaps Number formatter table".into());
  }

  wasmparser::Validator::new()
    .validate_all(MATH_OBJECT)
    .map_err(|error| format!("invalid embedded Math ops: {error}"))?;

  let mut signatures: Vec<(Vec<ValType>, Vec<ValType>)> = Vec::new();
  let mut function_types = Vec::new();
  let mut bodies = Vec::new();
  let mut data: Option<Vec<u8>> = None;
  let mut imports = 0u32;
  let mut globals = 0u32;
  let mut sin_local: Option<u32> = None;
  let mut cos_local: Option<u32> = None;
  let mut pow_local: Option<u32> = None;

  for payload in Parser::new(0).parse_all(MATH_OBJECT) {
    match payload.map_err(|error| error.to_string())? {
      Payload::TypeSection(section) => {
        for signature in section.into_iter_err_on_gc_types() {
          let signature = signature.map_err(|error| error.to_string())?;
          let mut converter = wasm_encoder::reencode::RoundtripReencoder;
          let params = signature
            .params()
            .iter()
            .map(|ty| converter.val_type(*ty).map_err(|error| error.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
          let results = signature
            .results()
            .iter()
            .map(|ty| converter.val_type(*ty).map_err(|error| error.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
          signatures.push((params, results));
        }
      }
      Payload::ImportSection(section) => {
        for import in section.into_imports() {
          let import = import.map_err(|error| error.to_string())?;
          if import.module != "env" || import.name != "memory" || !matches!(import.ty, TypeRef::Memory(_)) {
            return Err(format!("Math ops has unexpected import {}.{}", import.module, import.name));
          }
          imports += 1;
        }
      }
      Payload::FunctionSection(section) => {
        for index in section {
          function_types.push(index.map_err(|error| error.to_string())? as usize);
        }
      }
      Payload::GlobalSection(section) => {
        globals += section.count();
      }
      Payload::ExportSection(section) => {
        for export in section {
          let export = export.map_err(|error| error.to_string())?;
          if export.kind != wasmparser::ExternalKind::Func {
            return Err(format!("Math ops has unexpected non-function export {}", export.name));
          }
          match export.name {
            "math_sin" if sin_local.replace(export.index).is_none() => {}
            "math_cos" if cos_local.replace(export.index).is_none() => {}
            "math_pow" if pow_local.replace(export.index).is_none() => {}
            other => return Err(format!("Math ops has unexpected export {other}")),
          }
        }
      }
      Payload::CodeSectionEntry(body) => bodies.push(body),
      Payload::DataSection(section) => {
        for segment in section {
          let segment = segment.map_err(|error| error.to_string())?;
          let DataKind::Active {
            memory_index: 0,
            offset_expr,
          } = segment.kind
          else {
            return Err("Math ops has a nonconstant data segment".into());
          };
          let mut operators = offset_expr.get_operators_reader();
          if !matches!(operators.read().map_err(|error| error.to_string())?, Operator::I32Const { value } if value == MATH_TABLE_BASE)
            || !matches!(operators.read().map_err(|error| error.to_string())?, Operator::End)
          {
            return Err("Math ops data table has an unexpected offset".into());
          }
          if data.replace(segment.data.to_vec()).is_some() {
            return Err("Math ops has multiple data segments".into());
          }
        }
      }
      Payload::TableSection(_) | Payload::MemorySection(_) | Payload::ElementSection(_) | Payload::StartSection { .. } => {
        return Err("Math ops has unexpected table, memory, element, or start section".into());
      }
      _ => {}
    }
  }

  let (Some(sin_local), Some(cos_local), Some(pow_local)) = (sin_local, cos_local, pow_local) else {
    return Err("Math ops object is missing required math_sin, math_cos, or math_pow exports".into());
  };
  if imports > 1 || globals > 1 || function_types.len() != bodies.len() {
    return Err("Math ops object does not match its pinned ABI".into());
  }
  if let Some(bytes) = data.as_ref()
    && MATH_TABLE_BASE as usize + bytes.len() > HEAP_BASE as usize
  {
    return Err("Math ops read-only table overlaps Calcit heap".into());
  }

  let mut converter = MathReencoder {
    function_base,
    stack_global,
    function_count: bodies.len() as u32,
    has_stack_global: globals == 1,
  };
  let mut functions = Vec::with_capacity(bodies.len());
  for (body, type_index) in bodies.into_iter().zip(function_types) {
    let (params, results) = signatures
      .get(type_index)
      .ok_or_else(|| format!("Math ops type {type_index} is missing"))?
      .clone();
    let mut locals = Vec::new();
    for local in body.get_locals_reader().map_err(|error| error.to_string())? {
      let (count, ty) = local.map_err(|error| error.to_string())?;
      let ty = converter.val_type(ty).map_err(|error| error.to_string())?;
      locals.extend(std::iter::repeat_n(ty, count as usize));
    }
    let mut instructions = Vec::new();
    let mut reader = body.get_operators_reader().map_err(|error| error.to_string())?;
    while !reader.eof() {
      let operator = reader.read().map_err(|error| error.to_string())?;
      instructions.push(converter.instruction(operator).map_err(|error| error.to_string())?);
    }
    if !matches!(instructions.pop(), Some(Instruction::End)) {
      return Err("Math ops function is missing its final end".into());
    }
    functions.push(CompiledFn {
      export_name: None,
      params,
      results,
      locals,
      instructions,
    });
  }

  let check_sig = |idx: u32, expected_params: &[ValType], name: &str| -> Result<(), String> {
    let f = functions
      .get(idx as usize)
      .ok_or_else(|| format!("Math ops export {name} index {idx} is out of bounds"))?;
    if f.params != expected_params || f.results != [ValType::F64] {
      return Err(format!("Math ops export {name} has an unexpected signature"));
    }
    Ok(())
  };
  check_sig(sin_local, &[ValType::F64], "math_sin")?;
  check_sig(cos_local, &[ValType::F64], "math_cos")?;
  check_sig(pow_local, &[ValType::F64, ValType::F64], "math_pow")?;

  Ok(MathFunctions {
    fns: functions,
    sin_idx: function_base + sin_local,
    cos_idx: function_base + cos_local,
    pow_idx: function_base + pow_local,
  })
}

pub(super) fn math_table_data() -> Result<&'static [u8], String> {
  for payload in Parser::new(0).parse_all(MATH_OBJECT) {
    if let Payload::DataSection(section) = payload.map_err(|error| error.to_string())? {
      let mut segments = section.into_iter();
      let Some(segment) = segments.next() else {
        return Ok(&[]);
      };
      let segment = segment.map_err(|error| error.to_string())?;
      if segments.next().is_some() {
        return Err("Math ops has multiple data segments".into());
      }
      return Ok(segment.data);
    }
  }
  Ok(&[])
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn embedded_math_ops_validates_memory_bounds_and_exports_without_math_imports() {
    let loaded = load_math_functions(10, 4).expect("embedded math-ops.wasm should validate and reencode");
    assert!(!loaded.fns.is_empty());
    let sin_fn = &loaded.fns[(loaded.sin_idx - 10) as usize];
    let cos_fn = &loaded.fns[(loaded.cos_idx - 10) as usize];
    let pow_fn = &loaded.fns[(loaded.pow_idx - 10) as usize];
    assert_eq!(sin_fn.params, vec![ValType::F64]);
    assert_eq!(sin_fn.results, vec![ValType::F64]);
    assert_eq!(cos_fn.params, vec![ValType::F64]);
    assert_eq!(cos_fn.results, vec![ValType::F64]);
    assert_eq!(pow_fn.params, vec![ValType::F64, ValType::F64]);
    assert_eq!(pow_fn.results, vec![ValType::F64]);

    let number_end = number_format::NUMBER_TABLE_BASE as usize + number_format::number_table_data().unwrap().len();
    assert!(number_end <= MATH_TABLE_BASE as usize);
    let math_table = math_table_data().expect("math table data should parse");
    assert!(MATH_TABLE_BASE as usize + math_table.len() <= HEAP_BASE as usize);
  }
}
