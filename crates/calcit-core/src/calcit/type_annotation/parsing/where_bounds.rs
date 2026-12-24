use super::super::*;

impl CalcitTypeAnnotation {
  pub(in crate::calcit::type_annotation) fn parse_where_bound_name(form: &Calcit, generics: &[Arc<str>]) -> Option<Arc<str>> {
    let name = match form {
      Calcit::Symbol { sym, .. } => Arc::from(sym.trim_start_matches('\'')),
      Calcit::Str(text) => Arc::from(text.trim_start_matches(['\'', ':'])),
      _ => Self::parse_type_var_form(form)?,
    };

    Self::generic_in_scope(generics, name.as_ref())
  }

  pub(in crate::calcit::type_annotation) fn trait_bound_with_source_ref(
    form: &Calcit,
    trait_def: &Arc<CalcitTrait>,
  ) -> Arc<CalcitTrait> {
    if trait_def.definition_ref.is_some() {
      return trait_def.clone();
    }
    let Some(source_name) = Self::extract_type_ref_name(form) else {
      return trait_def.clone();
    };
    let Some((ns, def)) = source_name.rsplit_once('/') else {
      return trait_def.clone();
    };
    if def != trait_def.name.ref_str() {
      return trait_def.clone();
    }
    Arc::new(trait_def.as_ref().clone().with_definition_ref(ns, def))
  }

  pub(in crate::calcit::type_annotation) fn parse_trait_bounds_value(
    form: &Calcit,
    generics: &[Arc<str>],
  ) -> Option<Vec<Arc<CalcitTrait>>> {
    // Macro expansion turns a quoted name into a quote expression. It denotes
    // one bound, not a list of bounds whose first member is the quote syntax.
    if let Calcit::List(items) = form
      && Self::parse_type_var_form(form).is_none()
    {
      let start = if items.first().map(Self::is_args_list_head).unwrap_or(false) {
        1
      } else {
        0
      };
      let mut traits: Vec<Arc<CalcitTrait>> = vec![];
      for item in items.iter().skip(start) {
        let parsed = Self::parse_type_annotation_form_inner(item, generics, true);
        match parsed.as_ref() {
          CalcitTypeAnnotation::TraitSet(parsed_traits) if parsed_traits.len() == 1 => {
            traits.push(Self::trait_bound_with_source_ref(item, &parsed_traits[0]));
          }
          CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => traits.push(Arc::new(CalcitTrait::new_reference(name))),
          _ => return None,
        }
      }
      if !traits.is_empty() {
        return Some(traits);
      }
    }

    match Self::parse_type_annotation_form_inner(form, generics, true).as_ref() {
      CalcitTypeAnnotation::TraitSet(parsed_traits) if parsed_traits.len() == 1 => {
        Some(vec![Self::trait_bound_with_source_ref(form, &parsed_traits[0])])
      }
      CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => Some(vec![Arc::new(CalcitTrait::new_reference(name))]),
      _ => None,
    }
  }

  pub(crate) fn parse_where_bounds_form(form: &Calcit, generics: &[Arc<str>], _strict_named_refs: bool) -> Vec<CalcitGenericBound> {
    let mut bounds: Vec<CalcitGenericBound> = vec![];

    let mut visit_pair = |key: &Calcit, value: &Calcit| {
      let Some(name) = Self::parse_where_bound_name(key, generics) else {
        return;
      };
      let Some(traits) = Self::parse_trait_bounds_value(value, generics) else {
        return;
      };
      if traits.is_empty() {
        return;
      }
      bounds.push(CalcitGenericBound {
        name,
        traits: Arc::new(traits),
      });
    };

    match form {
      Calcit::Map(xs) => {
        for (key, value) in xs {
          visit_pair(key, value);
        }
      }
      Calcit::List(xs) => {
        if !matches!(xs.first(), Some(head) if Self::is_schema_map_literal_head(head)) {
          return vec![];
        }
        for entry in xs.iter().skip(1) {
          let Calcit::List(pair) = entry else {
            continue;
          };
          let (Some(key), Some(value)) = (pair.get(0), pair.get(1)) else {
            continue;
          };
          visit_pair(key, value);
        }
      }
      _ => return vec![],
    }

    bounds.sort_by(|a, b| a.name.cmp(&b.name));
    bounds
  }

  pub(in crate::calcit::type_annotation) fn parse_where_bounds_from_edn(
    form: &Edn,
    generics: &[Arc<str>],
  ) -> Option<Vec<CalcitGenericBound>> {
    let Edn::Map(map) = form else {
      return None;
    };

    let parse_trait_from_edn = |value: &Edn| -> Option<Arc<CalcitTrait>> {
      match value {
        Edn::Symbol(sym) if !Self::generics_contains(generics, sym.as_ref()) => {
          Some(Arc::new(CalcitTrait::new_reference(sym.trim_start_matches('\''))))
        }
        Edn::Tag(tag) => Some(Arc::new(CalcitTrait::new(EdnTag::new(tag.ref_str()), vec![], vec![]))),
        _ => {
          let parsed = Self::parse_type_annotation_form_inner(&Self::edn_type_to_unscoped_calcit(value), generics, true);
          parsed.single_trait().cloned()
        }
      }
    };

    let mut bounds: Vec<CalcitGenericBound> = vec![];
    for (key, value) in &map.0 {
      let name = match key {
        Edn::Symbol(sym) => {
          let trimmed = sym.trim_start_matches('\'');
          if Self::generics_contains(generics, trimmed) {
            Arc::from(trimmed)
          } else {
            continue;
          }
        }
        _ => continue,
      };

      let traits = match value {
        Edn::List(xs) => {
          let mut traits: Vec<Arc<CalcitTrait>> = vec![];
          for item in &xs.0 {
            let trait_def = parse_trait_from_edn(item)?;
            traits.push(trait_def);
          }
          traits
        }
        _ => {
          let trait_def = parse_trait_from_edn(value)?;
          vec![trait_def]
        }
      };

      if traits.is_empty() {
        continue;
      }

      bounds.push(CalcitGenericBound {
        name,
        traits: Arc::new(traits),
      });
    }

    bounds.sort_by(|a, b| a.name.cmp(&b.name));
    Some(bounds)
  }

  pub fn extract_where_bounds_from_hint_form(form: &Calcit) -> Option<Vec<CalcitGenericBound>> {
    if let Some(signature) = Self::checked_hint_signature_field(form, "where") {
      return (!signature.where_bounds.is_empty()).then(|| signature.where_bounds.as_ref().clone());
    }
    let generics = Self::extract_generics_from_hint_form(form).unwrap_or_default();
    let items = Self::get_surrounding_hint_fn_items(form)?;
    for item in items.iter().skip(1) {
      if let Some(where_form) = Self::extract_schema_value_single(item, "where") {
        let bounds = Self::parse_where_bounds_form(where_form, generics.as_slice(), true);
        return if bounds.is_empty() { None } else { Some(bounds) };
      }
      if let Some(signature) = Self::resolve_fn_type_alias_from_hint_payload(item, generics.as_slice(), true) {
        return (!signature.where_bounds.is_empty()).then(|| signature.where_bounds.as_ref().clone());
      }
    }
    None
  }
}
