//! `List`, `Map`, `Set`, `String`, `Buffer`, and `BufList` lowering helpers for [`FnCodegen`].

use super::*;

mod buffer;
mod helpers;
mod hof;
mod list;
mod list_algo;
pub(super) mod list_builder;
mod map;
mod map_hof;
mod set;
mod string_ops;
mod string_transform;

#[derive(Clone, Copy)]
pub(super) enum SetBinOp {
  Union,
  Difference,
  Intersection,
}
