//! Summaries of the built-in checker rules behind `calcit.core` signatures
//! marked `(:open :intrinsic)` (#2649).
//!
//! Such a signature keeps the open shape the runtime accepts, while the
//! checker decides argument and result types per receiver kind (see
//! `checked_call_contract`, `type_checking` and `type_inference`). The
//! summaries here are what `query peek` / `query schema` show for them; a
//! test keeps this table and the marked core schemas in step.

/// One line per receiver kind: `receiver: argument and result types`.
/// Rules already declared as `:cases` data in `calcit-core.cirru` (#2736) are
/// rendered directly from the schema and omitted here.
pub fn intrinsic_rule_summary(def: &str) -> Option<&'static [&'static str]> {
  let lines: &'static [&'static str] = match def {
    "first" | "last" => &["enum value -> Option Dynamic (payload by position)"],
    "nth" => &[
      "List T, Number -> Option T",
      "String, Number -> Option String",
      "Tuple: literal index -> that slot's type",
    ],
    "get" => &["enum value, Number -> Option Dynamic"],
    "update" => &[
      "List T, Number, (Fn T (-> T)) -> List T",
      "Map K V, K, (Fn V (-> V)) -> Map K V",
      "Struct S, field tag, (Fn F (-> F)) -> S, F being the field's type",
    ],
    "assoc" => &[
      "List T, Number, T -> List T",
      "Map K V, K, V -> Map K V",
      "Struct S, field tag, the field's type -> S",
      "enum value, Number, payload -> the same enum",
    ],
    "get-in" => &[
      "nested Map / List / Struct with a literal path -> Result of the leaf type and PathError",
      "otherwise -> Result Dynamic PathError",
    ],
    "contains-in?" => &["nested Map / List / Struct, a path whose Struct steps are literal field tags -> Bool"],
    "assoc-in" => &["nested Map with a literal path, the leaf value type -> the same Map type"],
    "update-in" => &["nested Map with a literal path, (Fn (Option Leaf) (-> Leaf)) -> the same Map type"],
    "dissoc-in" => &["nested Map / List with a literal path -> the receiver's type"],
    "apply" => &["(Fn A... (-> R)), a List literal or List of matching arguments -> R"],
    "&list:foldl-shortcut" => &["List/Set/Map, initial Acc, default Acc, shortcut reducer -> inferred Acc"],
    "foldr-shortcut" => &["List T, initial U, default U, shortcut reducer -> inferred shortcut Acc U"],
    "&{}" => &["key/value pairs -> inferred nominal Map K V from key and value types"],
    "&map:assoc" => &["Map K V, key/value pairs -> widened Map type preserving keys and values"],
    "&%{}" => &["StructDef, field/value pairs -> nominal Struct type validating declared fields"],
    "?{}" => &["tag/value pairs -> anonymous Struct type"],
    "::" => &["Tag variant, optional payloads -> anonymous Enum type"],
    "&list:sort-by" => &["List T, field tag -> List T"],
    "&fs-read-dir" => &[
      "由已知 enum 定义和单 String 字段的路径 struct 推断结果，成功分支包含该 struct 的 List",
      "构造器不透明或形状无法证明时，返回 Dynamic",
    ],
    "impl-traits" => &["struct or enum definition, & Impl -> the same definition with the impls attached"],
    "with-type-slot" => &["compile-time form: the slot override is erased; the body's type is the result"],
    "defn" | "defmacro" => &["definition syntax: the compiler builds the function from its parameters and body"],
    _ => return None,
  };
  Some(lines)
}

#[cfg(test)]
mod tests {
  use super::intrinsic_rule_summary;
  use crate::calcit::{CalcitTypeAnnotation, FnOpenReason};
  use std::collections::BTreeSet;

  /// Every calcit.core signature marked `(:open :intrinsic)` has `:cases` data
  /// or a rule summary, and every summary belongs to a marked signature.
  #[test]
  fn intrinsic_marks_and_rule_summaries_match() {
    let core_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cirru/calcit-core.cirru");
    let content = std::fs::read_to_string(core_path).expect("read calcit-core.cirru");
    let edn = cirru_edn::parse(&content).expect("parse calcit-core.cirru");
    let snapshot = crate::snapshot::load_snapshot_data(&edn, "calcit-core.cirru").expect("load core snapshot");
    let core = &snapshot.files[crate::calcit::CORE_NS];
    let mut marked = BTreeSet::new();
    let mut with_cases = BTreeSet::new();
    for (name, entry) in &core.defs {
      if let CalcitTypeAnnotation::Fn(signature) = entry.schema.as_ref()
        && signature.open_reason.0 == Some(FnOpenReason::Intrinsic)
      {
        marked.insert(name.as_str());
        if !signature.cases.is_empty() {
          with_cases.insert(name.as_str());
        }
        assert!(
          !signature.cases.is_empty() || intrinsic_rule_summary(name).is_some(),
          "calcit.core/{name} is marked `(:open :intrinsic)` but has neither `:cases` nor a rule summary"
        );
      }
    }
    for name in core.defs.keys() {
      if intrinsic_rule_summary(name).is_some() {
        assert!(
          marked.contains(name.as_str()),
          "calcit.core/{name} has a rule summary but its schema is not marked `(:open :intrinsic)`"
        );
      }
    }
    // Tier-1 pure-data collection contracts are declared via `:cases` (#2736).
    for name in [
      "first",
      "last",
      "get",
      "any?",
      "every?",
      "each",
      "filter",
      "map",
      "dissoc",
      "includes?",
      "pairs-map",
      "&list:sort-by",
    ] {
      assert!(marked.contains(name), "calcit.core/{name} should be marked `(:open :intrinsic)`");
      assert!(with_cases.contains(name), "calcit.core/{name} should declare `:cases`");
    }
    // Fully migrated defs no longer duplicate prose in `intrinsic_rule_summary`.
    for name in ["any?", "every?", "each", "filter", "map", "dissoc", "includes?", "pairs-map"] {
      assert!(
        intrinsic_rule_summary(name).is_none(),
        "calcit.core/{name} is fully covered by `:cases` and should not duplicate prose in intrinsic_rule_summary"
      );
    }
  }
}
