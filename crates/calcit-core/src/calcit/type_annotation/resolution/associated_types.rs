use super::super::*;

impl CalcitTypeAnnotation {
  /// Resolve an associated type projection `Base::Assoc` when `Base` is a concrete type
  /// whose attached trait implementation binds `Assoc`. When `Base` is an unbound type
  /// variable (such as `T` in a `:where`-bounded generic function) or no binding is
  /// statically available, preserves `AssocType(Base, Assoc, [])`.
  pub fn project_associated_type(base: Arc<Self>, assoc: EdnTag) -> Arc<Self> {
    Self::project_associated_type_for_trait_with_args(base, assoc, Arc::new(vec![]), None)
  }

  /// Resolve an associated type or GAT projection `Base::Assoc<Args...>`.
  pub fn project_associated_type_with_args(base: Arc<Self>, assoc: EdnTag, assoc_args: Arc<Vec<Arc<Self>>>) -> Arc<Self> {
    Self::project_associated_type_for_trait_with_args(base, assoc, assoc_args, None)
  }

  /// Trait-scoped associated type projection (`<Base as Trait>::Assoc`).
  /// When `required_trait` is `Some`, only impls for that trait are considered,
  /// preventing colliding associated type names (e.g. `Lookup::Key` vs
  /// `Updatable::Key`) from resolving from the wrong impl depending on attachment order.
  pub fn project_associated_type_for_trait(base: Arc<Self>, assoc: EdnTag, required_trait: Option<&str>) -> Arc<Self> {
    Self::project_associated_type_for_trait_with_args(base, assoc, Arc::new(vec![]), required_trait)
  }

  /// Trait-scoped associated type / GAT projection (`<Base as Trait>::Assoc<Args...>`).
  pub fn project_associated_type_for_trait_with_args(
    base: Arc<Self>,
    assoc: EdnTag,
    assoc_args: Arc<Vec<Arc<Self>>>,
    required_trait: Option<&str>,
  ) -> Arc<Self> {
    fn trait_name_matches(actual_name: &str, actual_def_ref: Option<&str>, required: &str) -> bool {
      let req = required.trim_start_matches('\'').trim_start_matches(':');
      if let Some(def_ref) = actual_def_ref
        && def_ref == req
      {
        return true;
      }
      if req.contains('/') && actual_def_ref.is_some() {
        return false;
      }
      let req_short = req.rsplit_once('/').map_or(req, |(_, name)| name);
      let act_short = actual_name.rsplit_once('/').map_or(actual_name, |(_, name)| name);
      act_short == req_short
    }

    fn impl_matches_trait(imp: &CalcitImpl, required_trait: Option<&str>) -> bool {
      let Some(req) = required_trait else {
        return true;
      };
      imp
        .origin()
        .is_some_and(|origin| trait_name_matches(origin.name.ref_str(), origin.definition_ref.as_deref(), req))
    }

    fn instantiate_binding(
      binding: &crate::calcit::CalcitAssociatedTypeBinding,
      base_generics: &[Arc<str>],
      base_args: &[Arc<CalcitTypeAnnotation>],
      assoc_args: &[Arc<CalcitTypeAnnotation>],
    ) -> Option<Arc<CalcitTypeAnnotation>> {
      if binding.params.len() != assoc_args.len() {
        return None;
      }
      let mut bindings: TypeBindings = TypeBindings::new();
      if !base_generics.is_empty() && base_generics.len() == base_args.len() {
        for (g, arg) in base_generics.iter().zip(base_args.iter()) {
          bindings.insert(g.clone(), arg.clone());
          let stripped = source_type_variable(g.trim_start_matches('\''));
          bindings.insert(Arc::from(stripped), arg.clone());
          bindings.insert(Arc::from(format!("'{stripped}")), arg.clone());
        }
      }
      for (p, arg) in binding.params.iter().zip(assoc_args.iter()) {
        bindings.insert(p.clone(), arg.clone());
        let stripped = source_type_variable(p.trim_start_matches('\''));
        bindings.insert(Arc::from(stripped), arg.clone());
        bindings.insert(Arc::from(format!("'{stripped}")), arg.clone());
      }
      if bindings.is_empty() {
        Some(binding.ty.clone())
      } else {
        Some(binding.ty.substitute_type_vars(&bindings))
      }
    }

    fn lookup_in_impls(
      impls: &[Arc<CalcitImpl>],
      assoc: &EdnTag,
      generics: &[Arc<str>],
      args: &[Arc<CalcitTypeAnnotation>],
      assoc_args: &[Arc<CalcitTypeAnnotation>],
      required_trait: Option<&str>,
    ) -> Option<Arc<CalcitTypeAnnotation>> {
      for imp in impls {
        if !impl_matches_trait(imp, required_trait) {
          continue;
        }
        if let Some(binding) = imp.associated_type(assoc.ref_str())
          && let Some(projected) = instantiate_binding(binding, generics, args, assoc_args)
        {
          return Some(projected);
        }
      }
      None
    }

    fn unwrap_code_to_impl_traits(code: &Calcit) -> Option<&CalcitList> {
      let mut current = code;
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
            if matches!(
              head,
              Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)
            ) {
              return Some(items.as_ref());
            }
            return None;
          }
          _ => return None,
        }
      }
    }

    fn lookup_in_attached_source(
      definition_ref: Option<&str>,
      assoc: &EdnTag,
      generics: &[Arc<str>],
      args: &[Arc<CalcitTypeAnnotation>],
      assoc_args: &[Arc<CalcitTypeAnnotation>],
      required_trait: Option<&str>,
    ) -> Option<Arc<CalcitTypeAnnotation>> {
      let (ns, def) = definition_ref?.rsplit_once('/')?;
      if let Some(runtime_val) = lookup_runtime_ready_registered(ns, def) {
        let impls = match &runtime_val {
          Calcit::StructDef(s) => Some(s.impls.as_slice()),
          Calcit::EnumDef(e) => Some(e.impls()),
          _ => None,
        };
        if let Some(impls) = impls
          && let Some(found) = lookup_in_impls(impls, assoc, generics, args, assoc_args, required_trait)
        {
          return Some(found);
        }
      }
      let code = lookup_def_code_registered(ns, def)?;
      let impl_traits = unwrap_code_to_impl_traits(&code)?;
      for impl_ref in impl_traits.iter().skip(2) {
        let (impl_ns, impl_def) = match impl_ref {
          Calcit::Import(import) => (import.ns.as_ref(), import.def.as_ref()),
          Calcit::Symbol { sym, info, .. } => match sym.rsplit_once('/') {
            Some((target_ns, target_def)) => (target_ns, target_def),
            None => (info.at_ns.as_ref(), sym.as_ref()),
          },
          _ => continue,
        };
        if let Some(Calcit::Impl(imp)) = lookup_runtime_ready_registered(impl_ns, impl_def)
          && impl_matches_trait(&imp, required_trait)
          && let Some(binding) = imp.associated_type(assoc.ref_str())
          && let Some(projected) = instantiate_binding(binding, generics, args, assoc_args)
        {
          return Some(projected);
        }
        if let Some(impl_code) = lookup_def_code_registered(impl_ns, impl_def)
          && let Some(assoc_bindings) =
            CalcitTypeAnnotation::extract_associated_types_from_impl_code_for_trait(&impl_code, generics, required_trait)
        {
          for binding in assoc_bindings {
            if binding.name.ref_str() == assoc.ref_str()
              && let Some(projected) = instantiate_binding(&binding, generics, args, assoc_args)
            {
              return Some(projected);
            }
          }
        }
      }
      None
    }

    fn project_map_mapped_tuple(
      assoc: &EdnTag,
      assoc_args: &[Arc<CalcitTypeAnnotation>],
      required_trait: Option<&str>,
    ) -> Option<Arc<CalcitTypeAnnotation>> {
      // `Map`'s `Mappable` callback returns a 2-tuple `(Tuple K2 V2)`; when `Mapped`
      // is applied to a 2-tuple type (including aliases), project `Map<K2, V2>` directly
      // instead of falling back to `Map<Dynamic, Dynamic>`.
      if assoc.ref_str() == "Mapped"
        && required_trait.is_none_or(|t| t == "Mappable" || t.ends_with("/Mappable"))
        && let Some(arg) = assoc_args.first()
      {
        let resolved_arg = CalcitTypeAnnotation::expand_value_type_aliases(arg);
        if let CalcitTypeAnnotation::Tuple(elems) = resolved_arg.as_ref()
          && elems.len() == 2
        {
          return Some(Arc::new(CalcitTypeAnnotation::Map(elems[0].clone(), elems[1].clone())));
        }
      }
      None
    }

    fn lookup_in_core_impl_list(
      symbol: &str,
      assoc: &EdnTag,
      generics: &[Arc<str>],
      args: &[Arc<CalcitTypeAnnotation>],
      assoc_args: &[Arc<CalcitTypeAnnotation>],
      required_trait: Option<&str>,
    ) -> Option<Arc<CalcitTypeAnnotation>> {
      if symbol == "&core-map-impls"
        && let Some(projected) = project_map_mapped_tuple(assoc, assoc_args, required_trait)
      {
        return Some(projected);
      }
      if let Some(value) = lookup_runtime_ready_registered(CORE_NS, symbol)
        && let Some(impls) = CalcitTypeAnnotation::collect_impls_from_value(&value)
        && let Some(found) = lookup_in_impls(&impls, assoc, generics, args, assoc_args, required_trait)
      {
        return Some(found);
      }
      // Bootstrap fallback before `&core-*-impls` has been evaluated at runtime:
      // inspect the raw `def &core-*-impls ([] ... (&impl::new ...))` code directly.
      if let Some(code) = lookup_def_code_registered(CORE_NS, symbol)
        && let Some(Calcit::List(items)) = CalcitTypeAnnotation::extract_def_value_from_code(&code)
      {
        for item in items.iter() {
          if let Some(assoc_bindings) =
            CalcitTypeAnnotation::extract_associated_types_from_impl_code_for_trait(item, generics, required_trait)
          {
            for binding in assoc_bindings {
              if binding.name.ref_str() == assoc.ref_str()
                && let Some(projected) = instantiate_binding(&binding, generics, args, assoc_args)
              {
                return Some(projected);
              }
            }
          }
        }
        return None;
      }
      // Isolated unit tests without a loaded core snapshot still resolve core
      // associated types consistently with `builtin_core_trait_names`.
      let builtin = match (symbol, assoc.ref_str()) {
        ("&core-list-impls", "Item" | "Value" | "Member") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
        )),
        ("&core-list-impls", "Output") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))))),
        )),
        ("&core-list-impls", "Mapped") => Some(crate::calcit::CalcitAssociatedTypeBinding::generic(
          assoc.clone(),
          vec![Arc::from("B")],
          Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("B"))))),
        )),
        ("&core-list-impls", "Key") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Number),
        )),
        ("&core-string-impls", "Item" | "Value" | "Member") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::String),
        )),
        ("&core-string-impls", "Key") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Number),
        )),
        ("&core-enum-impls", "Item" | "Value") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          crate::calcit::DYNAMIC_TYPE.clone(),
        )),
        ("&core-enum-impls", "Key") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Number),
        )),
        ("&core-struct-impls", "Key") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Tag),
        )),
        ("&core-set-impls", "Item" | "Member") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
        )),
        ("&core-set-impls", "Output") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))))),
        )),
        ("&core-set-impls", "Mapped") => Some(crate::calcit::CalcitAssociatedTypeBinding::generic(
          assoc.clone(),
          vec![Arc::from("B")],
          Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("B"))))),
        )),
        ("&core-map-impls", "Key") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("K"))),
        )),
        ("&core-map-impls", "Value" | "Member") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V"))),
        )),
        ("&core-map-impls", "Output") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Map(
            Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("K"))),
            Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V"))),
          )),
        )),
        ("&core-map-impls", "Mapped") => Some(crate::calcit::CalcitAssociatedTypeBinding::generic(
          assoc.clone(),
          vec![Arc::from("B")],
          Arc::new(CalcitTypeAnnotation::Map(
            crate::calcit::DYNAMIC_TYPE.clone(),
            crate::calcit::DYNAMIC_TYPE.clone(),
          )),
        )),
        ("&core-map-impls", "Item") => Some(crate::calcit::CalcitAssociatedTypeBinding::simple(
          assoc.clone(),
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
            Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("K"))),
            Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V"))),
          ]))),
        )),
        _ => None,
      };
      builtin.and_then(|binding| instantiate_binding(&binding, generics, args, assoc_args))
    }

    let resolved_base = match base.as_ref() {
      Self::TypeSlot(slot) => resolve_type_slot(slot).unwrap_or_else(|| base.clone()),
      Self::TypeRef(_, _) => {
        if base.resolve_to_struct().is_none() && base.resolve_to_enum().is_none() {
          Self::expand_value_type_aliases(&base)
        } else {
          base.clone()
        }
      }
      _ => base.clone(),
    };

    match resolved_base.as_ref() {
      Self::Dynamic => return crate::calcit::DYNAMIC_TYPE.clone(),
      Self::Never => {
        return if matches!(assoc.ref_str(), "Member" | "Key") {
          crate::calcit::DYNAMIC_TYPE.clone()
        } else {
          Arc::new(Self::Never)
        };
      }
      Self::Struct(struct_def, args) => {
        if let Some(found) = lookup_in_impls(&struct_def.impls, &assoc, &struct_def.generics, args, &assoc_args, required_trait) {
          return found;
        }
        if let Some(found) = lookup_in_attached_source(
          struct_def.definition_ref.as_deref(),
          &assoc,
          &struct_def.generics,
          args,
          &assoc_args,
          required_trait,
        ) {
          return found;
        }
        if let Some(found) = lookup_in_core_impl_list("&core-struct-impls", &assoc, &[], &[], &assoc_args, required_trait) {
          return found;
        }
      }
      Self::Enum(enum_def, args) => {
        if let Some(found) = lookup_in_impls(enum_def.impls(), &assoc, enum_def.generics(), args, &assoc_args, required_trait) {
          return found;
        }
        if let Some(found) = lookup_in_attached_source(
          enum_def.definition_ref().map(AsRef::as_ref),
          &assoc,
          enum_def.generics(),
          args,
          &assoc_args,
          required_trait,
        ) {
          return found;
        }
        if let Some(found) = lookup_in_core_impl_list("&core-enum-impls", &assoc, &[], &[], &assoc_args, required_trait) {
          return found;
        }
      }
      Self::TypeRef(_, args) => {
        if let Some(struct_def) = resolved_base.resolve_to_struct() {
          if let Some(found) = lookup_in_impls(&struct_def.impls, &assoc, &struct_def.generics, args, &assoc_args, required_trait) {
            return found;
          }
          if let Some(found) = lookup_in_attached_source(
            struct_def.definition_ref.as_deref(),
            &assoc,
            &struct_def.generics,
            args,
            &assoc_args,
            required_trait,
          ) {
            return found;
          }
          if let Some(found) = lookup_in_core_impl_list("&core-struct-impls", &assoc, &[], &[], &assoc_args, required_trait) {
            return found;
          }
        } else if let Some(enum_def) = resolved_base.resolve_to_enum() {
          if let Some(found) = lookup_in_impls(enum_def.impls(), &assoc, enum_def.generics(), args, &assoc_args, required_trait) {
            return found;
          }
          if let Some(found) = lookup_in_attached_source(
            enum_def.definition_ref().map(AsRef::as_ref),
            &assoc,
            enum_def.generics(),
            args,
            &assoc_args,
            required_trait,
          ) {
            return found;
          }
          if let Some(found) = lookup_in_core_impl_list("&core-enum-impls", &assoc, &[], &[], &assoc_args, required_trait) {
            return found;
          }
        }
      }
      Self::List(elem) => {
        let generics = [Arc::from("T")];
        let found = resolved_base
          .collect_static_impls()
          .and_then(|impls| lookup_in_impls(&impls, &assoc, &generics, std::slice::from_ref(elem), &assoc_args, required_trait))
          .or_else(|| {
            lookup_in_core_impl_list(
              "&core-list-impls",
              &assoc,
              &generics,
              std::slice::from_ref(elem),
              &assoc_args,
              required_trait,
            )
          });
        if let Some(found) = found {
          // Empty collections (`List<Never>`) accept any searched `Member` and return `false`.
          return if assoc.ref_str() == "Member" && matches!(found.as_ref(), Self::Never) {
            crate::calcit::DYNAMIC_TYPE.clone()
          } else {
            found
          };
        }
      }
      Self::Tuple(slots) => {
        if assoc.ref_str() == "Key"
          && required_trait.is_some_and(|req| trait_name_matches("ContainsKey", Some("calcit.core/ContainsKey"), req))
        {
          return Arc::new(Self::Number);
        }
        if let Some(elem) = Self::homogeneous_tuple_item(slots) {
          if assoc.ref_str() == "Mapped"
            && let [mapped_elem] = assoc_args.as_slice()
          {
            return Arc::new(Self::Tuple(Arc::new(vec![mapped_elem.clone(); slots.len()])));
          }
          let generics = [Arc::from("T")];
          if let Some(found) = lookup_in_core_impl_list(
            "&core-list-impls",
            &assoc,
            &generics,
            std::slice::from_ref(elem),
            &assoc_args,
            required_trait,
          ) {
            return found;
          }
        }
      }
      Self::Set(elem) => {
        let generics = [Arc::from("T")];
        let found = resolved_base
          .collect_static_impls()
          .and_then(|impls| lookup_in_impls(&impls, &assoc, &generics, std::slice::from_ref(elem), &assoc_args, required_trait))
          .or_else(|| {
            lookup_in_core_impl_list(
              "&core-set-impls",
              &assoc,
              &generics,
              std::slice::from_ref(elem),
              &assoc_args,
              required_trait,
            )
          });
        if let Some(found) = found {
          return if matches!(assoc.ref_str(), "Member" | "Key") && matches!(found.as_ref(), Self::Never) {
            crate::calcit::DYNAMIC_TYPE.clone()
          } else {
            found
          };
        }
      }
      Self::Map(k, v) => {
        if let Some(projected) = project_map_mapped_tuple(&assoc, &assoc_args, required_trait) {
          return projected;
        }
        let generics = [Arc::from("K"), Arc::from("V")];
        let args = [k.clone(), v.clone()];
        let found = resolved_base
          .collect_static_impls()
          .and_then(|impls| lookup_in_impls(&impls, &assoc, &generics, &args, &assoc_args, required_trait))
          .or_else(|| lookup_in_core_impl_list("&core-map-impls", &assoc, &generics, &args, &assoc_args, required_trait));
        if let Some(found) = found {
          return if matches!(assoc.ref_str(), "Member" | "Key") && matches!(found.as_ref(), Self::Never) {
            crate::calcit::DYNAMIC_TYPE.clone()
          } else {
            found
          };
        }
      }
      Self::OpenFamily(OpenTypeFamily::Struct) => {
        if let Some(found) = lookup_in_core_impl_list("&core-struct-impls", &assoc, &[], &[], &assoc_args, required_trait) {
          return found;
        }
      }
      _ => {
        if let Some(impls) = resolved_base.collect_static_impls()
          && let Some(found) = lookup_in_impls(&impls, &assoc, &[], &[], &assoc_args, required_trait)
        {
          return found;
        }
        if let Some(symbol) = resolved_base.core_impl_list_symbol()
          && let Some(found) = lookup_in_core_impl_list(symbol, &assoc, &[], &[], &assoc_args, required_trait)
        {
          return found;
        }
      }
    }

    Arc::new(Self::AssocType(base, assoc, assoc_args))
  }
}
