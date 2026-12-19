//! IEEE-754 float parsing and validation helpers emitted into WASM modules.

mod bigint_midpoint;
mod parse_float;
mod u128_ops;
mod validate;

use crate::compiled_fn::CompiledFn;

use bigint_midpoint::{build_rt_bigint_mul_add, build_rt_parse_float_midpoint_in_scratch};
use parse_float::build_rt_parse_float_from_slice;
use validate::build_rt_parse_float_valid_from_slice;

pub(crate) fn compile_number_parse_slice(base: u32, scratch: i32) -> [CompiledFn; 3] {
  [
    build_rt_bigint_mul_add(),
    build_rt_parse_float_midpoint_in_scratch(base, scratch),
    build_rt_parse_float_from_slice(base + 1),
  ]
}

pub(crate) fn compile_number_parse_slice_validator() -> CompiledFn {
  build_rt_parse_float_valid_from_slice()
}
