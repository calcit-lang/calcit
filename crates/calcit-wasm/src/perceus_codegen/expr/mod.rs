//! Core expression, control-flow, closure, boxing/ref, ADT, equality, and reflection
//! lowering helpers for [`FnCodegen`].

use super::*;

mod boxing_refs;
mod core_expr;
mod enum_tuple;
mod eq_hash_cmp;
mod helpers;
mod struct_edn;
