use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use strum::IntoEnumIterator;
use strum_macros::{AsRefStr, EnumIter, EnumString};

use crate::calcit::CalcitTypeAnnotation;

#[derive(Debug, Clone)]
pub struct SyntaxTypeSignature {
  pub param_names: Vec<&'static str>,
  pub param_types: Vec<Arc<CalcitTypeAnnotation>>,
  pub return_type: Arc<CalcitTypeAnnotation>,
}

pub const FN_TYPE_SYNTAX_NAME: &str = "fn-type";
pub const LEGACY_HINT_FN_SYNTAX_NAME: &str = "hint-fn";

/// core syntax inside Calcit
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, EnumString, EnumIter, strum_macros::Display, AsRefStr, PartialOrd, Ord)]
pub enum CalcitSyntax {
  #[strum(serialize = "defn")]
  Defn,
  /// Define a function that is exported from a generated WASM module.
  #[strum(serialize = "defwasm-export")]
  DefWasmExport,
  /// Declare a host function imported by a generated WASM module.
  #[strum(serialize = "defwasm-import")]
  DefWasmImport,
  #[strum(serialize = "defmacro")]
  Defmacro,
  #[strum(serialize = "if")]
  If,
  /// `&let` that binds only 1 local
  #[strum(serialize = "&let")]
  CoreLet,
  /// to turn code into quoted data
  #[strum(serialize = "quote")]
  Quote,
  /// used inside macro
  #[strum(serialize = "quasiquote")]
  Quasiquote,
  #[strum(serialize = "gensym")]
  Gensym,
  /// expand macro until recursive calls are resolved
  #[strum(serialize = "macroexpand")]
  Macroexpand,
  /// expand macro just once for debugging, even `Recur` is returned
  #[strum(serialize = "macroexpand-1")]
  Macroexpand1,
  /// expand macro until macros inside are resolved
  #[strum(serialize = "macroexpand-all")]
  MacroexpandAll,
  /// it has special behaviors of try catch
  #[strum(serialize = "try")]
  Try,
  /// referenced state defined and attached to its namespace
  #[strum(serialize = "defref")]
  Defref,
  /// `reset!` value to atom
  #[strum(serialize = "reset!")]
  Reset,
  /// Function type / effect / async specification inside a function body (`fn-type`).
  #[strum(serialize = "fn-type")]
  HintFn,
  /// special call for handling `&` spreading
  #[strum(serialize = "&call-spread")]
  CallSpread,
  /// spreading in function definition and call
  #[strum(serialize = "&")]
  ArgSpread,
  /// interpolate value in macro
  #[strum(serialize = "~")]
  MacroInterpolate,
  /// spreading interpolate value in macro
  #[strum(serialize = "~@")]
  MacroInterpolateSpread,
  /// placeholder for upcoming local type annotations
  #[strum(serialize = "assert-type")]
  AssertType,
  /// Explicitly attach a type annotation without a runtime validation.
  #[strum(serialize = "unsafe-coerce")]
  UnsafeCoerce,
  /// Check a JavaScript host object's declared external-trait member shape.
  #[strum(serialize = "js-cast")]
  JsCast,
  /// Non-throwing check of a JavaScript host object's declared external-trait member shape, returning Option.
  #[strum(serialize = "try-js-cast")]
  TryJsCast,
  /// Capture JavaScript host exceptions (sync throws, getter throws, async Promise rejections) as Result<T, String>.
  #[strum(serialize = "try-js")]
  TryJs,
  /// Compile-time typed JS dictionary construction from a closed nominal defstruct (`to-js-dict value` -> `JsObject`).
  #[strum(serialize = "to-js-dict")]
  ToJsDict,
  /// Parse Cirru EDN and deeply validate/construct the declared closed type.
  #[strum(serialize = "parse-cirru-edn-as")]
  ParseCirruEdnAs,
  /// Parse Cirru EDN into a closed type and return runtime failures as Result.
  #[strum(serialize = "try-parse-cirru-edn-as")]
  TryParseCirruEdnAs,
  /// Format a statically typed value into canonical schema-directed Cirru EDN text.
  #[strum(serialize = "format-cirru-edn-as")]
  FormatCirruEdnAs,
  /// Parse JSON text into a closed type and return runtime failures as Result.
  #[strum(serialize = "try-parse-json-as")]
  TryParseJsonAs,
  /// Format a statically typed value into a JSON string according to the declared closed type.
  #[strum(serialize = "format-json-as")]
  FormatJsonAs,
  /// Decode an evaluated Calcit Map into a declared typed data shape.
  #[strum(serialize = "decode-map-as")]
  DecodeMapAs,
  /// Decode an evaluated value into a closed type and return runtime failures as Result.
  #[strum(serialize = "try-decode-map-as")]
  TryDecodeMapAs,
  /// Encode a typed value into the open shape `decode-map-as` reads back.
  #[strum(serialize = "encode-map-as")]
  EncodeMapAs,
  /// Box a closed, monomorphic value into the closed `Any` existential container.
  #[strum(serialize = "any:box")]
  AnyBox,
  /// Downcast a closed `Any` box into `Option<TargetType>` by canonical `TypeId`.
  #[strum(serialize = "any:downcast")]
  AnyDowncast,
  /// placeholder for trait requirement assertions
  #[strum(serialize = "assert-traits")]
  AssertTraits,
  /// Box a concrete value into an object-safe `(Dyn Trait)` fat pointer.
  #[strum(serialize = "dyn:box")]
  DynBox,
  /// pattern matching on enums with exhaustiveness detection
  #[strum(serialize = "match")]
  Match,
  /// Embed a UTF-8 text file relative to the project root as a static String at preprocess time.
  #[strum(serialize = "include-text")]
  IncludeText,
  /// Embed a binary file relative to the project root as a static Buffer at preprocess time.
  #[strum(serialize = "include-bytes")]
  IncludeBytes,
}

impl CalcitSyntax {
  /// check is given name is a syntax name
  pub fn is_valid(s: &str) -> bool {
    s.parse::<CalcitSyntax>().is_ok()
  }

  /// True when `s` names the `fn-type` syntax form.
  pub fn is_fn_type_head(s: &str) -> bool {
    s == FN_TYPE_SYNTAX_NAME
  }

  pub fn get_type_signature(self) -> Option<SyntaxTypeSignature> {
    static SIGNATURES: LazyLock<HashMap<CalcitSyntax, SyntaxTypeSignature, foldhash::fast::FixedState>> = LazyLock::new(|| {
      use CalcitSyntax::*;
      let dyn_t = Arc::clone(&crate::calcit::DYNAMIC_TYPE);
      let bool_t = Arc::new(CalcitTypeAnnotation::Bool);
      let symbol_t = Arc::new(CalcitTypeAnnotation::Symbol);
      let tag_t = Arc::new(CalcitTypeAnnotation::Tag);
      let string_t = Arc::new(CalcitTypeAnnotation::String);
      let buffer_t = Arc::new(CalcitTypeAnnotation::Buffer);
      let nil_t = Arc::new(CalcitTypeAnnotation::Nil);
      let cirru_quote_t = Arc::new(CalcitTypeAnnotation::CirruQuote);
      let any_t = Arc::new(CalcitTypeAnnotation::Any);
      let syntax_t = Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(super::MacroSyntaxType::Syntax)));
      let list_dyn = Arc::new(CalcitTypeAnnotation::List(Arc::clone(&dyn_t)));
      let value_t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
      let result_value_t = Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Result"),
        Arc::new(vec![Arc::clone(&value_t), Arc::clone(&string_t)]),
      ));
      let ref_value_t = Arc::new(CalcitTypeAnnotation::Ref(Arc::clone(&value_t), super::FnOpenReasonNote(None)));

      let mut map = HashMap::with_hasher(foldhash::fast::FixedState::default());
      for syntax in CalcitSyntax::iter() {
        let sig = match syntax {
          If => Some(SyntaxTypeSignature {
            param_names: vec!["condition", "then-expr", "else-expr"],
            param_types: vec![Arc::clone(&bool_t), Arc::clone(&dyn_t), Arc::clone(&dyn_t)],
            return_type: Arc::clone(&dyn_t),
          }),
          Quote | Quasiquote => Some(SyntaxTypeSignature {
            param_names: vec!["expr"],
            param_types: vec![Arc::clone(&dyn_t)],
            return_type: Arc::clone(&cirru_quote_t),
          }),
          Gensym => Some(SyntaxTypeSignature {
            param_names: vec!["name"],
            param_types: vec![Arc::clone(&symbol_t)],
            return_type: Arc::clone(&symbol_t),
          }),
          Macroexpand | Macroexpand1 | MacroexpandAll => Some(SyntaxTypeSignature {
            param_names: vec!["expr"],
            param_types: vec![Arc::clone(&cirru_quote_t)],
            return_type: Arc::clone(&cirru_quote_t),
          }),
          Try => Some(SyntaxTypeSignature {
            param_names: vec!["expr", "err", "catch-expr"],
            param_types: vec![Arc::clone(&dyn_t), Arc::clone(&symbol_t), Arc::clone(&dyn_t)],
            return_type: Arc::clone(&dyn_t),
          }),
          TryJs => Some(SyntaxTypeSignature {
            param_names: vec!["body"],
            param_types: vec![Arc::clone(&value_t)],
            return_type: Arc::new(CalcitTypeAnnotation::TypeRef(
              Arc::from("calcit.core/Result"),
              Arc::new(vec![Arc::clone(&value_t), Arc::clone(&string_t)]),
            )),
          }),
          ToJsDict => Some(SyntaxTypeSignature {
            param_names: vec!["value"],
            param_types: vec![Arc::clone(&value_t)],
            return_type: Arc::new(CalcitTypeAnnotation::JsObject),
          }),
          Defref => Some(SyntaxTypeSignature {
            param_names: vec!["name", "init"],
            param_types: vec![Arc::clone(&symbol_t), Arc::clone(&value_t)],
            return_type: Arc::clone(&ref_value_t),
          }),
          Reset => Some(SyntaxTypeSignature {
            param_names: vec!["ref", "value"],
            param_types: vec![Arc::clone(&ref_value_t), Arc::clone(&value_t)],
            return_type: Arc::clone(&value_t),
          }),
          HintFn => Some(SyntaxTypeSignature {
            param_names: vec!["target-or-schema", "schema"],
            param_types: vec![Arc::clone(&dyn_t), Arc::clone(&dyn_t)],
            return_type: Arc::clone(&nil_t),
          }),
          AssertType => Some(SyntaxTypeSignature {
            param_names: vec!["expr", "type"],
            param_types: vec![Arc::clone(&value_t), Arc::clone(&dyn_t)],
            return_type: Arc::clone(&value_t),
          }),
          UnsafeCoerce | JsCast | TryJsCast => Some(SyntaxTypeSignature {
            param_names: vec!["value", "type"],
            param_types: vec![Arc::clone(&dyn_t), Arc::clone(&dyn_t)],
            return_type: Arc::clone(&dyn_t),
          }),
          DecodeMapAs => Some(SyntaxTypeSignature {
            param_names: vec!["value", "type"],
            param_types: vec![Arc::clone(&dyn_t), Arc::clone(&syntax_t)],
            return_type: Arc::clone(&value_t),
          }),
          TryDecodeMapAs => Some(SyntaxTypeSignature {
            param_names: vec!["value", "type"],
            param_types: vec![Arc::clone(&dyn_t), Arc::clone(&syntax_t)],
            return_type: Arc::clone(&result_value_t),
          }),
          EncodeMapAs => Some(SyntaxTypeSignature {
            param_names: vec!["value", "type"],
            param_types: vec![Arc::clone(&value_t), Arc::clone(&syntax_t)],
            return_type: Arc::clone(&dyn_t),
          }),
          ParseCirruEdnAs => Some(SyntaxTypeSignature {
            param_names: vec!["text", "type"],
            param_types: vec![Arc::clone(&string_t), Arc::clone(&syntax_t)],
            return_type: Arc::clone(&value_t),
          }),
          TryParseCirruEdnAs => Some(SyntaxTypeSignature {
            param_names: vec!["text", "type"],
            param_types: vec![Arc::clone(&string_t), Arc::clone(&syntax_t)],
            return_type: Arc::clone(&result_value_t),
          }),
          FormatCirruEdnAs => Some(SyntaxTypeSignature {
            param_names: vec!["value", "type"],
            param_types: vec![Arc::clone(&value_t), Arc::clone(&syntax_t)],
            return_type: Arc::clone(&string_t),
          }),
          TryParseJsonAs => Some(SyntaxTypeSignature {
            param_names: vec!["text", "type"],
            param_types: vec![Arc::clone(&string_t), Arc::clone(&syntax_t)],
            return_type: Arc::clone(&result_value_t),
          }),
          FormatJsonAs => Some(SyntaxTypeSignature {
            param_names: vec!["value", "type"],
            param_types: vec![Arc::clone(&value_t), Arc::clone(&syntax_t)],
            return_type: Arc::clone(&string_t),
          }),
          AnyBox => Some(SyntaxTypeSignature {
            param_names: vec!["value"],
            param_types: vec![Arc::clone(&value_t)],
            return_type: Arc::clone(&any_t),
          }),
          AnyDowncast => Some(SyntaxTypeSignature {
            param_names: vec!["box", "type"],
            param_types: vec![Arc::clone(&any_t), Arc::clone(&dyn_t)],
            return_type: Arc::clone(&dyn_t),
          }),
          AssertTraits => Some(SyntaxTypeSignature {
            param_names: vec!["expr", "trait"],
            param_types: vec![Arc::clone(&value_t), Arc::clone(&tag_t)],
            return_type: Arc::clone(&value_t),
          }),
          DynBox => Some(SyntaxTypeSignature {
            param_names: vec!["expr", "trait"],
            param_types: vec![Arc::clone(&dyn_t), Arc::clone(&dyn_t)],
            return_type: Arc::clone(&dyn_t),
          }),
          CoreLet => Some(SyntaxTypeSignature {
            param_names: vec!["binding", "body"],
            param_types: vec![Arc::clone(&list_dyn), Arc::clone(&dyn_t)],
            return_type: Arc::clone(&dyn_t),
          }),
          CallSpread => Some(SyntaxTypeSignature {
            param_names: vec!["f", "args"],
            param_types: vec![Arc::clone(&dyn_t), Arc::clone(&list_dyn)],
            return_type: Arc::clone(&dyn_t),
          }),
          Match => Some(SyntaxTypeSignature {
            param_names: vec!["value", "branches"],
            param_types: vec![Arc::clone(&dyn_t), Arc::clone(&dyn_t)],
            return_type: Arc::clone(&dyn_t),
          }),
          IncludeText => Some(SyntaxTypeSignature {
            param_names: vec!["path"],
            param_types: vec![Arc::clone(&string_t)],
            return_type: Arc::clone(&string_t),
          }),
          IncludeBytes => Some(SyntaxTypeSignature {
            param_names: vec!["path"],
            param_types: vec![Arc::clone(&string_t)],
            return_type: Arc::clone(&buffer_t),
          }),
          Defn | Defmacro | DefWasmExport | DefWasmImport | ArgSpread | MacroInterpolate | MacroInterpolateSpread => None,
        };
        if let Some(sig) = sig {
          map.insert(syntax, sig);
        }
      }
      map
    });

    SIGNATURES.get(&self).cloned()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reset_signature_preserves_the_ref_value_type() {
    let signature = CalcitSyntax::Reset.get_type_signature().expect("reset! signature");
    let CalcitTypeAnnotation::Ref(inner, _) = signature.param_types[0].as_ref() else {
      panic!("reset! first parameter must be Ref<T>");
    };
    assert_eq!(inner, &signature.param_types[1]);
    assert_eq!(signature.return_type, signature.param_types[1]);
    assert!(matches!(
      signature.return_type.as_ref(),
      CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"
    ));
  }

  #[test]
  fn assertion_signatures_preserve_the_checked_value_type() {
    for syntax in [CalcitSyntax::AssertType, CalcitSyntax::AssertTraits] {
      let signature = syntax.get_type_signature().expect("assertion signature");
      assert_eq!(signature.return_type, signature.param_types[0]);
      assert!(matches!(
        signature.return_type.as_ref(),
        CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"
      ));
    }
  }

  #[test]
  fn fn_type_parses_canonical_name_and_rejects_retired_hint_fn_alias() {
    assert_eq!(CalcitSyntax::HintFn.to_string(), "fn-type");
    assert_eq!(CalcitSyntax::HintFn.as_ref(), "fn-type");
    assert_eq!("fn-type".parse::<CalcitSyntax>(), Ok(CalcitSyntax::HintFn));
    assert!("hint-fn".parse::<CalcitSyntax>().is_err());
    assert!(CalcitSyntax::is_valid("fn-type"));
    assert!(!CalcitSyntax::is_valid("hint-fn"));
    assert!(CalcitSyntax::is_fn_type_head("fn-type"));
    assert!(!CalcitSyntax::is_fn_type_head("hint-fn"));
    assert!(!CalcitSyntax::is_fn_type_head("assert-type"));
  }

  #[test]
  fn codec_syntax_signatures_use_syntax_type_expr_and_typed_returns() {
    for syntax in [
      CalcitSyntax::DecodeMapAs,
      CalcitSyntax::TryDecodeMapAs,
      CalcitSyntax::EncodeMapAs,
      CalcitSyntax::ParseCirruEdnAs,
      CalcitSyntax::TryParseCirruEdnAs,
      CalcitSyntax::FormatCirruEdnAs,
      CalcitSyntax::TryParseJsonAs,
      CalcitSyntax::FormatJsonAs,
    ] {
      let sig = syntax.get_type_signature().expect("codec syntax signature");
      assert!(
        matches!(sig.param_types.get(1).map(AsRef::as_ref), Some(CalcitTypeAnnotation::Syntax(_))),
        "{syntax} second parameter must be Syntax, got {:?}",
        sig.param_types.get(1)
      );
    }

    let parse_sig = CalcitSyntax::TryParseCirruEdnAs
      .get_type_signature()
      .expect("try-parse-cirru-edn-as signature");
    assert_eq!(parse_sig.param_types[0].as_ref(), &CalcitTypeAnnotation::String);
    assert!(matches!(
      parse_sig.return_type.as_ref(),
      CalcitTypeAnnotation::TypeRef(name, args)
        if name.as_ref() == "calcit.core/Result"
          && matches!(args.first().map(AsRef::as_ref), Some(CalcitTypeAnnotation::TypeVar(t)) if t.as_ref() == "T")
          && matches!(args.get(1).map(AsRef::as_ref), Some(CalcitTypeAnnotation::String))
    ));

    let try_decode_sig = CalcitSyntax::TryDecodeMapAs
      .get_type_signature()
      .expect("try-decode-map-as signature");
    assert_eq!(try_decode_sig.return_type, parse_sig.return_type);

    let decode_sig = CalcitSyntax::DecodeMapAs.get_type_signature().expect("decode-map-as signature");
    assert!(matches!(
      decode_sig.return_type.as_ref(),
      CalcitTypeAnnotation::TypeVar(t) if t.as_ref() == "T"
    ));

    let encode_sig = CalcitSyntax::EncodeMapAs.get_type_signature().expect("encode-map-as signature");
    assert!(matches!(
      encode_sig.param_types[0].as_ref(),
      CalcitTypeAnnotation::TypeVar(t) if t.as_ref() == "T"
    ));

    let try_parse_json_sig = CalcitSyntax::TryParseJsonAs
      .get_type_signature()
      .expect("try-parse-json-as signature");
    assert_eq!(try_parse_json_sig.param_types[0].as_ref(), &CalcitTypeAnnotation::String);
    assert_eq!(try_parse_json_sig.return_type, parse_sig.return_type);

    let format_json_sig = CalcitSyntax::FormatJsonAs.get_type_signature().expect("format-json-as signature");
    assert!(matches!(
      format_json_sig.param_types[0].as_ref(),
      CalcitTypeAnnotation::TypeVar(t) if t.as_ref() == "T"
    ));
    assert_eq!(format_json_sig.return_type.as_ref(), &CalcitTypeAnnotation::String);
  }
}
