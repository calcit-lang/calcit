use wasm_encoder::{Instruction, MemArg, ValType};

/// Intermediate representation of a compiled function before encoding.
#[derive(Clone)]
pub(crate) struct CompiledFn {
  pub(crate) export_name: Option<String>,
  pub(crate) params: Vec<ValType>,
  pub(crate) results: Vec<ValType>,
  /// All local variables (including temporaries), indexed by declaration order
  pub(crate) locals: Vec<ValType>,
  /// Instruction sequence for the function body
  pub(crate) instructions: Vec<Instruction<'static>>,
}

pub(crate) struct RuntimeFnBuilder {
  locals: Vec<ValType>,
  next_local: u32,
  pub(crate) instructions: Vec<Instruction<'static>>,
}

impl RuntimeFnBuilder {
  pub(crate) fn new(param_count: u32) -> Self {
    Self {
      locals: Vec::new(),
      next_local: param_count,
      instructions: Vec::new(),
    }
  }

  pub(crate) fn alloc_i32(&mut self) -> u32 {
    let idx = self.next_local;
    self.next_local += 1;
    self.locals.push(ValType::I32);
    idx
  }

  pub(crate) fn alloc_i64(&mut self) -> u32 {
    let idx = self.next_local;
    self.next_local += 1;
    self.locals.push(ValType::I64);
    idx
  }

  pub(crate) fn alloc_f64(&mut self) -> u32 {
    let idx = self.next_local;
    self.next_local += 1;
    self.locals.push(ValType::F64);
    idx
  }

  pub(crate) fn emit(&mut self, instr: Instruction<'static>) {
    self.instructions.push(instr);
  }

  pub(crate) fn finish(self, params: Vec<ValType>, results: Vec<ValType>) -> CompiledFn {
    self.finish_exported(None, params, results)
  }

  pub(crate) fn finish_exported(self, export_name: Option<String>, params: Vec<ValType>, results: Vec<ValType>) -> CompiledFn {
    CompiledFn {
      export_name,
      params,
      results,
      locals: self.locals,
      instructions: self.instructions,
    }
  }
}

/// MemArg for f64 load/store (8-byte aligned, memory 0).
pub(crate) fn mem_arg_f64(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 3, // log2(8) = 3
    memory_index: 0,
  }
}

/// MemArg for i64 load/store (8-byte aligned, memory 0).
pub(crate) fn mem_arg_i64(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 3,
    memory_index: 0,
  }
}

pub(crate) fn mem_arg_f32(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 2,
    memory_index: 0,
  }
}

pub(crate) fn mem_arg_i16(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 1,
    memory_index: 0,
  }
}

/// MemArg for i32 load/store (4-byte aligned, memory 0).
pub(crate) fn mem_arg_i32(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 2, // log2(4) = 2
    memory_index: 0,
  }
}

/// MemArg for single-byte load/store (1-byte aligned, memory 0).
pub(crate) fn mem_arg_byte(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 0, // 2^0 = 1 byte
    memory_index: 0,
  }
}

/// Emit an "is ASCII whitespace" check for local `loc`, leaving an i32 (0/1) on the stack.
/// Whitespace: 0x09 (tab), 0x0A (LF), 0x0D (CR), 0x20 (space).
pub(crate) fn emit_is_ws_check(b: &mut Vec<Instruction<'static>>, loc: u32) {
  b.push(Instruction::LocalGet(loc));
  b.push(Instruction::I32Const(0x09));
  b.push(Instruction::I32Eq);
  b.push(Instruction::LocalGet(loc));
  b.push(Instruction::I32Const(0x0A));
  b.push(Instruction::I32Eq);
  b.push(Instruction::I32Or);
  b.push(Instruction::LocalGet(loc));
  b.push(Instruction::I32Const(0x0D));
  b.push(Instruction::I32Eq);
  b.push(Instruction::I32Or);
  b.push(Instruction::LocalGet(loc));
  b.push(Instruction::I32Const(0x20));
  b.push(Instruction::I32Eq);
  b.push(Instruction::I32Or);
}
