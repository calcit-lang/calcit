//! Special-form preprocessing split by domain.

mod any_forms;
mod codec_forms;
mod let_form;
mod quote_include;
mod trait_forms;
mod type_forms;
mod type_syntax;

pub use self::any_forms::{preprocess_any_box, preprocess_any_downcast};

pub(in crate::runner) use self::codec_forms::desugar_decoder_type_form;
pub use self::codec_forms::{
  preprocess_decode_map_as, preprocess_encode_map_as, preprocess_format_cirru_edn_as, preprocess_format_json_as,
  preprocess_parse_cirru_edn_as, preprocess_try_parse_json_as,
};

pub use self::let_form::preprocess_core_let;
pub(super) use self::let_form::{
  DeferredLetLambda, deferred_let_lambda_index, has_deferred_let_lambda, let_lambda_call_note, recheck_let_lambda_call,
  reports_let_lambda_recheck, resolve_deferred_let_lambda,
};

pub use self::quote_include::{
  preprocess_defref, preprocess_include_file, preprocess_quasiquote, preprocess_quasiquote_internal, preprocess_quote,
};

pub use self::trait_forms::preprocess_assert_traits;

pub(super) use self::type_forms::{is_source_hint_form, preprocess_assert_type_with_obligation};
pub use self::type_forms::{preprocess_assert_type, preprocess_hint_fn, preprocess_unsafe_coerce};

pub(in crate::runner) use self::type_syntax::desugar_compact_type_form;
pub(super) use self::type_syntax::{desugar_struct_field_types, reject_forbidden_nil_type_form, reject_retired_any_type_form};
