use super::super::*;

/// One call's inference variables are distinct from the caller's rigid variables.
/// Source annotations and diagnostics keep their original names.
#[derive(Clone, Default)]
pub(crate) struct CallTypeProof {
  pub(in super::super) renaming: TypeBindings,
  pub(in super::super) bindings: TypeBindings,
  pub(in super::super) fresh_names: HashSet<Arc<str>>,
  pub(in super::super) prepared_input_names: HashSet<Arc<str>>,
  pub(in super::super) unresolved_inputs: HashSet<Arc<str>>,
  /// Fresh variables whose prepared binding is a peer upper bound strictly
  /// wider than some contributor, such as `Scalar` from `Number` and `Scalar`.
  pub(in super::super) widened_inputs: HashSet<Arc<str>>,
  pub(in super::super) caller_capabilities: Option<Arc<TypeBindings>>,
  pub(in super::super) renamed_where_bounds: Vec<CalcitGenericBound>,
}

impl CallTypeProof {
  /// Starts a proof for one call: each callee generic is renamed to a fresh
  /// variable so caller variables with the same name stay distinct and rigid.
  pub(crate) fn new(generics: &[Arc<str>], expected: &[Arc<CalcitTypeAnnotation>], actual: &[Arc<CalcitTypeAnnotation>]) -> Self {
    if generics.is_empty() {
      return Self::default();
    }
    let mut occupied = type_variable_names(actual);
    occupied.extend(type_variable_names(expected));
    let mut ordered = generics.to_vec();
    ordered.sort();
    ordered.dedup();
    let mut renaming = TypeBindings::new();
    let mut fresh_names = HashSet::new();
    let mut index = 0;
    for name in ordered {
      let fresh = loop {
        let candidate: Arc<str> = Arc::from(format!("#call-type:{index}"));
        index += 1;
        if occupied.insert(candidate.clone()) {
          break candidate;
        }
      };
      fresh_names.insert(fresh.clone());
      renaming.insert(name, Arc::new(CalcitTypeAnnotation::TypeVar(fresh)));
    }
    Self {
      renaming,
      bindings: TypeBindings::new(),
      fresh_names,
      prepared_input_names: HashSet::new(),
      unresolved_inputs: HashSet::new(),
      widened_inputs: HashSet::new(),
      caller_capabilities: None,
      renamed_where_bounds: Vec::new(),
    }
  }

  pub(crate) fn with_caller_capabilities(mut self, capabilities: Option<Arc<TypeBindings>>) -> Self {
    self.caller_capabilities = capabilities;
    self
  }

  pub(crate) fn with_where_bounds(mut self, bounds: &[CalcitGenericBound]) -> Self {
    if !bounds.is_empty() {
      self.renamed_where_bounds = bounds
        .iter()
        .map(|bound| {
          let renamed_name = self
            .renaming
            .get(&bound.name)
            .and_then(|ty| match ty.as_ref() {
              CalcitTypeAnnotation::TypeVar(fresh) => Some(fresh.clone()),
              _ => None,
            })
            .unwrap_or_else(|| bound.name.clone());
          CalcitGenericBound {
            name: renamed_name,
            traits: bound.traits.clone(),
          }
        })
        .collect();
    }
    self
  }

  pub(in super::super) fn collect_prepared_constraints<'a>(
    &self,
    inputs: impl IntoIterator<Item = (&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation)>,
  ) -> HashMap<Arc<str>, Vec<Arc<CalcitTypeAnnotation>>> {
    let mut constraints: HashMap<Arc<str>, Vec<Arc<CalcitTypeAnnotation>>> = HashMap::new();
    for (actual, expected) in inputs {
      // A polymorphic callback owns its quantifiers. Its existing contextual
      // instantiation below must run before its output can become evidence.
      if matches!((actual, expected), (CalcitTypeAnnotation::Fn(actual), CalcitTypeAnnotation::Fn(_))
        if !actual.generics.is_empty())
      {
        continue;
      }
      let expected = expected.substitute_type_vars(&self.renaming);
      let mut independent = TypeBindings::new();
      if actual
        .prove_available_bindings_for_fresh(&expected, &mut independent, &self.fresh_names)
        .is_mismatch()
        || independent.keys().any(|name| !self.fresh_names.contains(name))
      {
        continue;
      }
      for (name, evidence) in independent {
        constraints.entry(name).or_default().push(evidence);
      }
    }
    constraints
  }

  /// Returns the closed meta-type annotation shared by all entries when every
  /// peer describes the same runtime definition kind (`StructDef`, `EnumDef`,
  /// `Trait`, or `Impl`), without ever widening across unrelated kinds.
  pub(in super::super) fn closed_definition_supertype(evidence: &[Arc<CalcitTypeAnnotation>]) -> Option<Arc<CalcitTypeAnnotation>> {
    let kind_of = |annotation: &CalcitTypeAnnotation| -> Option<OpenTypeFamily> {
      match annotation {
        CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::StructDef) => {
          Some(OpenTypeFamily::StructDef)
        }
        CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::EnumDef) => Some(OpenTypeFamily::EnumDef),
        CalcitTypeAnnotation::TraitDef(_) | CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::TraitDef) => {
          Some(OpenTypeFamily::TraitDef)
        }
        CalcitTypeAnnotation::ImplDef(_) | CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::ImplDef) => Some(OpenTypeFamily::ImplDef),
        _ => None,
      }
    };
    let first_kind = kind_of(evidence.first()?.as_ref())?;
    if evidence.iter().all(|item| kind_of(item.as_ref()) == Some(first_kind)) {
      Some(Arc::new(CalcitTypeAnnotation::OpenFamily(first_kind)))
    } else {
      None
    }
  }

  pub(in super::super) fn reconcile_prepared_constraints(&mut self, constraints: HashMap<Arc<str>, Vec<Arc<CalcitTypeAnnotation>>>) {
    let rigidly_proves = |actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation| {
      Self::default()
        .with_caller_capabilities(self.caller_capabilities.clone())
        .prove(actual, expected)
        .is_proven()
    };
    for (name, evidence) in constraints {
      // A single non-reflexive producer needs no peer reconciliation. Leave
      // its first bind to argument proof: storing a nominal trait value in T
      // is not a claim that it implements that same trait as a capability.
      if evidence.len() == 1 && !rigidly_proves(&evidence[0], &evidence[0]) {
        continue;
      }
      // A possible upper bound can replace the previous candidate only when
      // it accepts it. Checking all contributors at the end is linear and also
      // handles an explicit open producer appearing after incompatible peers.
      let mut candidate = evidence[0].clone();
      for actual in evidence.iter().skip(1) {
        if rigidly_proves(&candidate, actual) {
          candidate = actual.clone();
        } else if let Some(joined) = CalcitTypeAnnotation::join_never_types(&candidate, actual)
          && rigidly_proves(&candidate, &joined)
          && rigidly_proves(actual, &joined)
        {
          candidate = joined;
        }
      }
      let definition_evidence: Vec<_> = evidence
        .iter()
        .filter(|actual| !matches!(actual.as_ref(), CalcitTypeAnnotation::Never))
        .cloned()
        .collect();
      if evidence.iter().all(|actual| rigidly_proves(actual, &candidate)) {
        // Only a closed common bound may widen an earlier argument: an open
        // peer such as `Map Tag Dynamic` must not relax a narrower contract.
        if !candidate.mentions_dynamic() && evidence.iter().any(|actual| !rigidly_proves(&candidate, actual)) {
          self.widened_inputs.insert(name.clone());
        }
        self.bindings.insert(name, candidate);
      } else if let Some(supertype) = Self::closed_definition_supertype(&definition_evidence)
        && evidence.iter().all(|actual| rigidly_proves(actual, &supertype))
      {
        // Distinct definition values (`StructDef`, `EnumDef`, `Trait`, `Impl`)
        // share their closed meta-type contract (`&core-def-impls`) when compared
        // or merged across two definitions.
        self.widened_inputs.insert(name.clone());
        self.bindings.insert(name, supertype);
      } else {
        // Keep unrelated projections available, but no later speculative
        // argument match may expose a conflicted narrow binding as a result.
        self.unresolved_inputs.insert(name);
      }
    }
  }

  /// Prepare one invocation from independent input evidence before checking it.
  /// A common bound must be one of the actual annotations and accept every
  /// contributor under rigid proof; incompatible peers never invent Dynamic.
  /// Argument proof still checks variance, invariant references and bounds.
  pub(crate) fn prepare_inputs<'a>(&mut self, inputs: impl IntoIterator<Item = (&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation)>) {
    if self.fresh_names.is_empty() {
      return;
    }
    let constraints = self.collect_prepared_constraints(inputs);
    self.prepared_input_names.extend(constraints.keys().cloned());
    self.reconcile_prepared_constraints(constraints);
  }

  /// Prepare deferred fallback evidence (such as output-only callback returns)
  /// only for callee variables that received no primary input evidence.
  pub(crate) fn prepare_deferred_inputs<'a>(
    &mut self,
    inputs: impl IntoIterator<Item = (&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation)>,
  ) {
    if self.fresh_names.is_empty() {
      return;
    }
    let mut constraints = self.collect_prepared_constraints(inputs);
    constraints.retain(|name, _| {
      let only_never = self
        .bindings
        .get(name)
        .is_some_and(|bound| matches!(bound.as_ref(), CalcitTypeAnnotation::Never));
      ((!self.prepared_input_names.contains(name) && !self.bindings.contains_key(name)) || only_never)
        && !self.unresolved_inputs.contains(name)
    });
    self.reconcile_prepared_constraints(constraints);
  }

  /// Proves one argument against its expected contract, binding only fresh
  /// callee variables; a binding that would specialize a caller variable needs
  /// a boundary. Bindings are kept only when the argument is not a mismatch.
  pub(crate) fn prove(&mut self, actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation) -> TypeProof {
    if let CalcitTypeAnnotation::TypeVar(name) = expected
      && let Some(fresh) = self.renaming.get(name)
      && let CalcitTypeAnnotation::TypeVar(fresh_name) = fresh.as_ref()
    {
      // A payload-free argument can transport bottom through a generic call.
      // It supplies no constraint on later peers and never binds caller slots.
      if matches!(actual, CalcitTypeAnnotation::Never) {
        self.bindings.entry(fresh_name.clone()).or_insert_with(|| NEVER_TYPE.clone());
        return TypeProof::Proven;
      }
      if self
        .bindings
        .get(fresh_name)
        .is_some_and(|bound| matches!(bound.as_ref(), CalcitTypeAnnotation::Never))
      {
        self.bindings.remove(fresh_name);
      }
    }
    // A direct, callee-owned generic can transport an explicitly open value.
    // Do not retain a concrete result inferred from an earlier peer argument.
    // Captured caller variables and nested concrete contracts are not transport.
    if matches!(actual, CalcitTypeAnnotation::Dynamic)
      && let CalcitTypeAnnotation::TypeVar(name) = expected
      && let Some(fresh) = self.renaming.get(name)
      && let CalcitTypeAnnotation::TypeVar(fresh_name) = fresh.as_ref()
    {
      // Keep a relation to a caller variable recorded by an earlier argument;
      // the open value transports through it without erasing that relation.
      let captured_caller = self
        .bindings
        .get(fresh_name)
        .is_some_and(|bound| matches!(bound.as_ref(), CalcitTypeAnnotation::TypeVar(name) if !self.fresh_names.contains(name)));
      if !captured_caller {
        self.bindings.insert(fresh_name.clone(), DYNAMIC_TYPE.clone());
      }
      return TypeProof::Proven;
    }
    let requires_universal_callback = matches!(
      (actual, expected),
      (CalcitTypeAnnotation::Fn(actual), CalcitTypeAnnotation::Fn(expected))
        if actual.generics.is_empty() && !expected.generics.is_empty()
    );
    let expected = if requires_universal_callback && let CalcitTypeAnnotation::Fn(signature) = expected {
      CalcitTypeAnnotation::Fn(Arc::new(signature.with_lexical_binders())).substitute_free_type_vars(&self.renaming)
    } else {
      expected.substitute_free_type_vars(&self.renaming)
    };
    let expected = if !self.renamed_where_bounds.is_empty()
      && expected.any_component(|node| matches!(node, CalcitTypeAnnotation::AssocType(_, _, _)))
    {
      expected.substitute_type_vars_with_where_bounds(&self.bindings, &self.renamed_where_bounds)
    } else {
      expected
    };
    if matches!(actual, CalcitTypeAnnotation::TypeVar(name)
      if self.caller_capabilities.as_deref().is_some_and(|items| items.contains_key(name)))
    {
      let required = expected.substitute_type_vars(&self.bindings);
      // A bound provides an interface, not a replacement for the caller's
      // identity. Only trait obligations may consume this evidence.
      if proves_trait_bound(actual, &required, self.caller_capabilities.as_deref()) {
        return TypeProof::Proven;
      }
    }
    let instantiated_actual;
    let actual = if let (CalcitTypeAnnotation::Fn(actual_signature), CalcitTypeAnnotation::Fn(expected_signature)) =
      (actual, expected.as_ref())
      && !actual_signature.generics.is_empty()
    {
      let expected_inputs = expected_signature
        .arg_types
        .iter()
        .map(|input| input.substitute_type_vars(&self.bindings))
        .collect::<Vec<_>>();
      let mut owned_types = actual_signature.arg_types.clone();
      owned_types.push(actual_signature.return_type.clone());
      owned_types.extend(actual_signature.rest_type.iter().cloned());
      let mut contextual_types = expected_inputs.clone();
      contextual_types.extend(
        expected_signature
          .rest_type
          .iter()
          .map(|rest| rest.substitute_type_vars(&self.bindings)),
      );
      if !expected_signature.generics.is_empty() {
        contextual_types.push(expected_signature.return_type.substitute_type_vars(&self.bindings));
      }
      let mut callback_proof = Self::new(&actual_signature.generics, &owned_types, &contextual_types)
        .with_caller_capabilities(self.caller_capabilities.clone());
      for (index, input) in expected_inputs.iter().enumerate() {
        let Some(parameter) = actual_signature.arg_types.get(index).or(actual_signature.rest_type.as_ref()) else {
          return TypeProof::Mismatch;
        };
        let proof = callback_proof.prove(input, parameter);
        if !proof.is_proven() {
          return proof;
        }
      }
      if let Some(expected_rest) = &expected_signature.rest_type {
        let expected_rest = expected_rest.substitute_type_vars(&self.bindings);
        match &actual_signature.rest_type {
          Some(actual_rest) => {
            let proof = callback_proof.prove(&expected_rest, actual_rest);
            if !proof.is_proven() {
              return proof;
            }
          }
          // #2612: a fixed-arity callable takes the rest values in its extra parameters.
          None => {
            for parameter in actual_signature.arg_types.iter().skip(expected_inputs.len()) {
              let proof = callback_proof.prove(&expected_rest, parameter);
              if !proof.is_proven() {
                return proof;
              }
            }
          }
        }
      }
      if !expected_signature.generics.is_empty() {
        // A universally quantified contract is not a single callback invocation.
        // Its rigid result variables can relate return-only binders without
        // erasing them to Dynamic. The final covariant result proof still runs;
        // a failed reverse constraint must not reject bottom or commit bindings.
        let mut result_proof = callback_proof.clone();
        if result_proof
          .prove(
            &expected_signature.return_type.substitute_type_vars(&self.bindings),
            &actual_signature.return_type,
          )
          .is_proven()
        {
          callback_proof = result_proof;
        }
      }
      let bound_proof = callback_proof.prove_where_bounds(&actual_signature.where_bounds, Some(&self.fresh_names));
      if !bound_proof.is_proven() {
        return bound_proof;
      }
      // Only this invocation loses its quantifiers; source metadata is unchanged.
      let mut signature = actual_signature.as_ref().clone();
      signature.generics = Arc::new(vec![]);
      signature.where_bounds = Arc::new(vec![]);
      signature.arg_types = signature
        .arg_types
        .iter()
        .map(|input| callback_proof.result_or_open(input))
        .collect();
      signature.return_type = callback_proof.result_or_open(&signature.return_type);
      signature.rest_type = signature.rest_type.as_ref().map(|rest| callback_proof.result_or_open(rest));
      instantiated_actual = CalcitTypeAnnotation::Fn(Arc::new(signature));
      &instantiated_actual
    } else {
      actual
    };
    let mut staged = self.bindings.clone();
    // Instantiate callee variables from a callback's input contract before
    // checking contravariance. Caller variables remain rigid, and the complete
    // callback (including its output) must still independently satisfy the call.
    // References do not erase the callback's input evidence. Seed only fresh
    // callee variables, then prove the original reference in both directions.
    let (mut input_actual, mut input_expected) = (actual, expected.as_ref());
    while let (CalcitTypeAnnotation::Ref(actual, _), CalcitTypeAnnotation::Ref(expected, _)) = (input_actual, input_expected) {
      (input_actual, input_expected) = (actual.as_ref(), expected.as_ref());
    }
    if let (CalcitTypeAnnotation::Fn(actual), CalcitTypeAnnotation::Fn(expected)) = (input_actual, input_expected) {
      for (actual_parameter, expected_parameter) in actual.arg_types.iter().zip(&expected.arg_types) {
        let mut candidate = staged.clone();
        if actual_parameter
          .prove_with_bindings_for_fresh(expected_parameter, &mut candidate, &self.fresh_names)
          .is_proven()
          && candidate.keys().all(|name| self.fresh_names.contains(name))
        {
          staged = candidate;
        }
      }
    }
    let proof = actual.prove_available_bindings_for_fresh(&expected, &mut staged, &self.fresh_names);
    if requires_universal_callback
      && let CalcitTypeAnnotation::Fn(signature) = expected.as_ref()
      && (matches!(proof, TypeProof::NeedsBoundary(TypeBoundaryReason::UnboundTypeVariable))
        || signature.generics.iter().any(|name| staged.contains_key(name)))
    {
      // A caller cannot instantiate the universal variables of the required callback.
      return TypeProof::Mismatch;
    }
    self.orient_variable_bindings(&mut staged);
    // A later argument cannot specialize a lexical caller variable merely
    // because the callee's fresh variable was previously bound to it.
    if staged.keys().any(|name| !self.fresh_names.contains(name)) {
      return TypeProof::NeedsBoundary(TypeBoundaryReason::UnboundTypeVariable);
    }
    if !proof.is_mismatch() {
      self.bindings = staged;
    }
    proof
  }

  /// Check obligations after input evidence has instantiated this invocation.
  pub(crate) fn prove_where_bounds(&self, bounds: &[CalcitGenericBound], pending: Option<&HashSet<Arc<str>>>) -> TypeProof {
    for bound in bounds {
      let variable = CalcitTypeAnnotation::TypeVar(bound.name.clone());
      let Some(resolved) = self.result(&variable) else {
        return TypeProof::NeedsBoundary(TypeBoundaryReason::UnboundTypeVariable);
      };
      if !proves_trait_bound(&resolved, &bound.as_type_annotation(), self.caller_capabilities.as_deref()) {
        return match resolved.as_ref() {
          CalcitTypeAnnotation::TypeVar(name) if pending.is_some_and(|names| names.contains(name)) => {
            TypeProof::NeedsBoundary(TypeBoundaryReason::UnboundTypeVariable)
          }
          CalcitTypeAnnotation::Dynamic => TypeProof::NeedsBoundary(TypeBoundaryReason::Dynamic),
          _ => TypeProof::Mismatch,
        };
      }
    }
    TypeProof::Proven
  }

  /// A contravariant position (a callback parameter, possibly nested in an
  /// invariant `Ref`) proves in the reverse direction and records a caller
  /// variable as bound to a fresh callee variable. That only equates the two;
  /// record it on the callee side so the caller variable stays rigid.
  pub(in super::super) fn orient_variable_bindings(&self, staged: &mut TypeBindings) {
    let reversed = staged
      .iter()
      .filter(|(name, _)| !self.fresh_names.contains(*name))
      .filter_map(|(name, value)| match value.as_ref() {
        CalcitTypeAnnotation::TypeVar(fresh) if self.fresh_names.contains(fresh) => Some((name.clone(), fresh.clone())),
        _ => None,
      })
      .collect::<Vec<_>>();
    for (caller, fresh) in reversed {
      let caller_type = Arc::new(CalcitTypeAnnotation::TypeVar(caller.clone()));
      match staged.get(&fresh) {
        Some(existing) if existing.as_ref() != caller_type.as_ref() => continue,
        _ => {}
      }
      staged.remove(&caller);
      staged.insert(fresh, caller_type);
    }
  }

  /// The prepared binding of a callee generic when peer inputs widened it
  /// past an earlier, narrower argument (#2608). Argument-order checks seed
  /// it so the first argument does not fix the variable to its own type.
  pub(crate) fn widened_input_binding(&self, name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
    let CalcitTypeAnnotation::TypeVar(fresh) = self.renaming.get(name)?.as_ref() else {
      return None;
    };
    if !self.widened_inputs.contains(fresh) || self.unresolved_inputs.contains(fresh) {
      return None;
    }
    self.bindings.get(fresh).cloned()
  }

  pub(crate) fn result(&self, expected: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
    let available;
    let bindings = if self.unresolved_inputs.is_empty() {
      &self.bindings
    } else {
      available = self
        .bindings
        .iter()
        .filter(|(name, _)| !self.unresolved_inputs.contains(*name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
      &available
    };
    let resolved = expected
      .substitute_type_vars(&self.renaming)
      .substitute_type_vars_with_where_bounds(bindings, &self.renamed_where_bounds);
    if self.fresh_names.iter().any(|name| resolved.contains_type_var_named(name)) {
      None
    } else {
      Some(resolved)
    }
  }

  /// Substitute bound callee variables (and project associated types) for diagnostics,
  /// restoring any still-unbound fresh variables back to their source names.
  pub(crate) fn display_expected(&self, expected: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
    let mut bindings = self.bindings.clone();
    for (orig, fresh_ty) in &self.renaming {
      if let CalcitTypeAnnotation::TypeVar(fresh_name) = fresh_ty.as_ref() {
        bindings
          .entry(fresh_name.clone())
          .or_insert_with(|| Arc::new(CalcitTypeAnnotation::TypeVar(orig.clone())));
      }
    }
    expected
      .substitute_type_vars(&self.renaming)
      .substitute_type_vars_with_where_bounds(&bindings, &self.renamed_where_bounds)
  }

  /// Ordinary inference retains its existing open-payload fallback; proof
  /// consumers use `result` when all callee variables must have evidence.
  pub(crate) fn result_or_open(&self, expected: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
    let mut bindings = self.bindings.clone();
    for name in &self.fresh_names {
      if self.unresolved_inputs.contains(name) {
        bindings.insert(name.clone(), DYNAMIC_TYPE.clone());
      } else {
        bindings.entry(name.clone()).or_insert_with(|| DYNAMIC_TYPE.clone());
      }
    }
    expected
      .substitute_type_vars(&self.renaming)
      .substitute_type_vars_with_where_bounds(&bindings, &self.renamed_where_bounds)
  }
}
