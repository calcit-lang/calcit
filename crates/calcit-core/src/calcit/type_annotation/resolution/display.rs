use super::super::*;

impl CalcitTypeAnnotation {
  /// Render a concise representation used in warnings or logs
  pub fn to_brief_string(&self) -> String {
    let mut remaining = 128;
    self.to_brief_string_bounded(0, &mut remaining)
  }

  pub(in super::super) fn to_brief_string_bounded(&self, depth: usize, remaining: &mut usize) -> String {
    if depth >= TYPE_DIAGNOSTIC_DEPTH_LIMIT || *remaining == 0 {
      return "…".to_owned();
    }
    *remaining -= 1;
    // Collection tags describe the runtime kind, not their generic contract.
    if !matches!(
      self,
      Self::List(_) | Self::Map(_, _) | Self::Set(_) | Self::Ref(_, _) | Self::BufList(_)
    ) && let Some(tag) = self.builtin_tag_name()
    {
      return format!(":{tag}");
    }

    match self {
      Self::Fn(signature) => signature.render_signature_brief_bounded(depth + 1, remaining),
      Self::Variadic(inner) => format!("&{}", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::List(inner) => format!("list<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::Map(k, v) => format!(
        "map<{},{}>",
        k.to_brief_string_bounded(depth + 1, remaining),
        v.to_brief_string_bounded(depth + 1, remaining)
      ),
      Self::Set(inner) => format!("set<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::Ref(inner, _) => format!("ref<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::BufList(inner) => format!("buf-list<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::Tuple(items) => {
        let rendered = render_bounded_type_list(items, depth + 1, remaining, CalcitTypeAnnotation::to_brief_string_bounded);
        format!("tuple<{rendered}>")
      }
      Self::Union(u) => format!("{}", Calcit::UnionDef(u.clone())),
      Self::TraitDef(t) => format!("{}", Calcit::Trait(t.clone())),
      Self::ImplDef(i) => format!("{}", Calcit::Impl(i.clone())),
      Self::OpenFamily(family) => format!(":{}", family.tag_name()),
      Self::Nullable(inner) => format!("js-nullish<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::JsPromise(inner) => format!("js-promise<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      Self::Struct(base, args) => {
        if args.is_empty() {
          format!("struct {}", base.name)
        } else {
          let rendered = render_bounded_type_list(args, depth + 1, remaining, CalcitTypeAnnotation::to_brief_string_bounded);
          format!("struct {}<{}>", base.name, rendered)
        }
      }
      Self::DynTrait(trait_def) => format!("dyn {}", trait_def.name),
      Self::TraitSet(traits) => match traits.as_slice() {
        [trait_def] => format!("trait {}", trait_def.name),
        _ => {
          let rendered = traits.iter().map(|t| t.name.to_string()).collect::<Vec<_>>().join(" ");
          format!("traits {rendered}")
        }
      },
      Self::TypeVar(name) => format!("'{}", source_type_variable(name)),
      Self::TypeRef(name, args) => {
        if args.is_empty() {
          format!("'{name}")
        } else {
          let rendered = render_bounded_type_list(args, depth + 1, remaining, CalcitTypeAnnotation::to_brief_string_bounded);
          format!("'{name}<{rendered}>")
        }
      }
      Self::Enum(enum_def, args) => {
        if args.is_empty() {
          format!("enum {}", enum_def.name())
        } else {
          let rendered = render_bounded_type_list(args, depth + 1, remaining, CalcitTypeAnnotation::to_brief_string_bounded);
          format!("enum {}<{}>", enum_def.name(), rendered)
        }
      }
      Self::StructDef(struct_def) => format!("struct-def {}", struct_def.name),
      Self::EnumDef(enum_def) => format!("enum-def {}", enum_def.name()),
      Self::Dynamic => "dynamic".to_string(),
      Self::Syntax(contract) => match contract.as_ref() {
        MacroSyntaxType::Syntax => "Syntax".to_string(),
        MacroSyntaxType::SyntaxSymbol => "SyntaxSymbol".to_string(),
        MacroSyntaxType::SyntaxList => "SyntaxList".to_string(),
        MacroSyntaxType::Expr(inner) => format!("Expr<{}>", inner.to_brief_string_bounded(depth + 1, remaining)),
      },
      Self::TypeSlot(name) => format!("type-slot({name})"),
      Self::AssocType(base, assoc, args) => {
        let head = format!("{}::{}", base.to_brief_string_bounded(depth + 1, remaining), assoc.ref_str());
        if args.is_empty() {
          head
        } else {
          let rendered_args = args
            .iter()
            .map(|arg| arg.to_brief_string_bounded(depth + 1, remaining))
            .collect::<Vec<_>>()
            .join(", ");
          format!("{head}<{rendered_args}>")
        }
      }
      _ => "unknown".to_string(),
    }
  }
}
