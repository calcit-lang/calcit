use super::super::*;

impl CalcitTypeAnnotation {
  /// Extract `(:types (Name Type) ...)` / `(:types ((Name Param...) Type) ...)` or `(:&associated-types ...)` bindings from raw `defimpl`/`&impl::new` code.
  pub(crate) fn extract_associated_types_from_impl_code_for_trait(
    code: &Calcit,
    generics: &[Arc<str>],
    required_trait: Option<&str>,
  ) -> Option<Vec<crate::calcit::CalcitAssociatedTypeBinding>> {
    fn trait_form_matches(form: Option<&Calcit>, required_trait: Option<&str>) -> bool {
      let Some(req) = required_trait else {
        return true;
      };
      let Some(form) = form else {
        return false;
      };
      let req = req.trim_start_matches('\'').trim_start_matches(':');
      let req_short = req.rsplit_once('/').map_or(req, |(_, name)| name);
      match form {
        Calcit::Import(import) => {
          let full = format!("{}/{}", import.ns, import.def);
          if req.contains('/') {
            full == req
          } else {
            import.def.as_ref() == req_short
          }
        }
        Calcit::Symbol { sym, info, .. } => {
          let s = sym.trim_start_matches('\'');
          if let Some((ns, def)) = s.rsplit_once('/') {
            if req.contains('/') {
              format!("{ns}/{def}") == req
            } else {
              def == req_short
            }
          } else if req.contains('/') {
            format!("{}/{s}", info.at_ns) == req || s == req_short
          } else {
            s == req_short
          }
        }
        Calcit::Trait(trait_def) => {
          if let Some(def_ref) = trait_def.definition_ref.as_deref() {
            if req.contains('/') {
              def_ref == req
            } else {
              trait_def.name.ref_str() == req_short
            }
          } else {
            trait_def.name.ref_str() == req_short
          }
        }
        Calcit::Tag(tag) => tag.ref_str() == req_short,
        _ => false,
      }
    }

    fn peel(form: &Calcit) -> Option<&CalcitList> {
      let mut current = form;
      loop {
        match current {
          Calcit::Thunk(thunk) => current = thunk.get_code(),
          Calcit::List(items) => {
            let head = items.first()?;
            if matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _))
              || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
              || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "quote")
            {
              current = items.get(1)?;
              continue;
            }
            if matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "def")
              || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "def")
            {
              current = items.get(2)?;
              continue;
            }
            return Some(items.as_ref());
          }
          _ => return None,
        }
      }
    }

    fn parse_assoc_header(form: &Calcit) -> Option<(EdnTag, Vec<Arc<str>>)> {
      match form {
        Calcit::Symbol { sym, .. } => Some((EdnTag::new(sym.trim_start_matches('\'')), vec![])),
        Calcit::Tag(tag) => Some((tag.clone(), vec![])),
        Calcit::Str(s) => Some((EdnTag::new(s.as_ref()), vec![])),
        Calcit::List(items) => {
          let offset = usize::from(
            matches!(items.first(), Some(Calcit::Proc(CalcitProc::List)))
              || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "[]")
              || matches!(items.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == CORE_NS && &**def == "[]"),
          );
          let head = items.get(offset)?;
          let name = match head {
            Calcit::Symbol { sym, .. } => EdnTag::new(sym.trim_start_matches('\'')),
            Calcit::Tag(tag) => tag.clone(),
            Calcit::Str(s) => EdnTag::new(s.as_ref()),
            _ => return None,
          };
          let mut params = Vec::new();
          for param in items.iter().skip(offset + 1) {
            let unwrapped = match param {
              Calcit::List(inner)
                if inner.len() == 2
                  && (matches!(inner.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
                    || matches!(inner.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")) =>
              {
                inner.get(1).unwrap_or(param)
              }
              _ => param,
            };
            let param_name = match unwrapped {
              Calcit::Symbol { sym, .. } => sym.trim_start_matches('\'').to_owned(),
              Calcit::Tag(tag) => tag.ref_str().to_owned(),
              Calcit::Str(s) => s.to_string(),
              _ => return None,
            };
            params.push(Arc::from(param_name));
          }
          Some((name, params))
        }
        _ => None,
      }
    }

    fn parse_pair_list(pairs: &[Calcit], generics: &[Arc<str>]) -> Option<Vec<crate::calcit::CalcitAssociatedTypeBinding>> {
      let mut out = Vec::new();
      for item in pairs {
        let Calcit::List(pair) = item else { continue };
        let offset = usize::from(
          matches!(pair.first(), Some(Calcit::Proc(CalcitProc::List | CalcitProc::NativeEnum)))
            || matches!(pair.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "[]" | "::"))
            || matches!(pair.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == CORE_NS && matches!(&**def, "[]" | "::")),
        );
        let (Some(raw_name), Some(raw_type)) = (pair.get(offset), pair.get(offset + 1)) else {
          continue;
        };
        let (name, params) = parse_assoc_header(raw_name)?;
        let mut combined_generics = generics.to_vec();
        combined_generics.extend(params.iter().cloned());
        let ty = crate::builtins::structs::parse_impl_associated_type_form(raw_type, &combined_generics);
        out.push(crate::calcit::CalcitAssociatedTypeBinding::generic(name, params, ty));
      }
      Some(out)
    }

    let items = peel(code)?;
    let head = items.first()?;
    let is_defimpl = matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "defimpl")
      || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "defimpl");
    let is_impl_new = matches!(head, Calcit::Proc(CalcitProc::NativeImplNew))
      || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "&impl::new")
      || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "&impl::new");

    if is_defimpl {
      if !trait_form_matches(items.get(2), required_trait) {
        return None;
      }
      let mut out = Vec::new();
      for clause in items.iter().skip(3) {
        let Calcit::List(list) = clause else { continue };
        if matches!(list.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "types") {
          let rest: Vec<Calcit> = list.iter().skip(1).cloned().collect();
          out.extend(parse_pair_list(&rest, generics)?);
        }
      }
      return (!out.is_empty()).then_some(out);
    }

    if is_impl_new {
      if !trait_form_matches(items.get(1), required_trait) {
        return None;
      }
      let mut out = Vec::new();
      for entry in items.iter().skip(2) {
        let Calcit::List(list) = entry else { continue };
        let offset = usize::from(
          matches!(list.first(), Some(Calcit::Proc(CalcitProc::List | CalcitProc::NativeEnum)))
            || matches!(list.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "[]" | "::"))
            || matches!(list.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == CORE_NS && matches!(&**def, "[]" | "::")),
        );
        if matches!(list.get(offset), Some(Calcit::Tag(tag)) if tag.ref_str() == "&associated-types")
          && let Some(raw_bindings) = list.get(offset + 1)
          && let Some(bindings_list) = peel(raw_bindings)
        {
          let start = usize::from(
            matches!(bindings_list.first(), Some(Calcit::Proc(CalcitProc::List)))
              || matches!(bindings_list.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "[]")
              || matches!(bindings_list.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == CORE_NS && &**def == "[]"),
          );
          let rest: Vec<Calcit> = bindings_list.iter().skip(start).cloned().collect();
          out.extend(parse_pair_list(&rest, generics)?);
        }
      }
      return (!out.is_empty()).then_some(out);
    }

    None
  }
}
