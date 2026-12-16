use super::*;

thread_local! {
  /// Lexical capability permissions of the current function being preprocessed.
  /// Invocation metadata such as async stays on the owning callable.
  pub(super) static CURRENT_FN_FEATURES: RefCell<Option<Arc<HashSet<EdnTag>>>> = const { RefCell::new(None) };
  /// Lexical `(:open ...)` boundary reason of the current function being preprocessed.
  pub(super) static CURRENT_FN_OPEN_REASON: RefCell<Option<calcit::FnOpenReason>> = const { RefCell::new(None) };
  /// Source expressions in tail position of a function whose declared result is
  /// `JsNullish`. Other expressions in that function remain business code.
  pub(super) static HOST_NULLISH_RETURN_FORMS: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
  /// One entry per form being preprocessed, innermost last.
  pub(super) static HOST_SINK_FRAMES: RefCell<Vec<HostSinkFrameState>> = const { RefCell::new(Vec::new()) };
}

pub(super) struct HostSinkFrameState {
  /// The form hands its arguments to a JS host.
  pub(super) is_sink: bool,
  /// The argument being preprocessed fills a `JsNullish` parameter.
  pub(super) arg_host_nullish: bool,
  /// The source form, for tail-position checks by identity.
  pub(super) form: Calcit,
  /// The head symbol is a local binding when the frame was entered. The
  /// namespace lookup waits until a reader asks, see `head_is_core`.
  pub(super) head_is_local: bool,
}

impl HostSinkFrameState {
  /// The head is not a local or project binding that shadows a core form of
  /// the same name, such as a local function called `do` or `or`.
  pub(super) fn head_is_core(&self) -> bool {
    let Calcit::List(xs) = &self.form else {
      return true;
    };
    match xs.first() {
      Some(Calcit::Symbol { sym, info, .. }) => {
        !self.head_is_local
          && (CalcitSyntax::is_valid(sym)
            || program::resolve_type_name_in_ns(&info.at_ns, sym).is_some_and(|(target, _)| target.as_ref() == calcit::CORE_NS))
      }
      _ => true,
    }
  }

  pub(super) fn source_ptr(&self) -> usize {
    match &self.form {
      Calcit::List(items) => Arc::as_ptr(items) as usize,
      _ => 0,
    }
  }

  pub(super) fn takes_host_value(&self) -> bool {
    self.is_sink || self.arg_host_nullish
  }
}

pub(super) struct HostSinkFrame;

impl HostSinkFrame {
  pub(super) fn enter(expr: &Calcit, scope_defs: &HashSet<Arc<str>>) -> Option<Self> {
    let Calcit::List(xs) = expr else {
      return None;
    };
    let is_sink = xs.first().is_some_and(is_host_sink_head) || is_postfix_native_call(xs) || is_host_property_write(xs);
    let head_is_local = matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if scope_defs.contains(sym));
    HOST_SINK_FRAMES.with(|frames| {
      frames.borrow_mut().push(HostSinkFrameState {
        is_sink,
        arg_host_nullish: false,
        form: expr.to_owned(),
        head_is_local,
      })
    });
    Some(Self)
  }

  /// Marks the innermost form as a host sink once its head resolves to an
  /// external-object method, which the raw head cannot show.
  pub(super) fn mark_current_sink() {
    HOST_SINK_FRAMES.with(|frames| {
      if let Some(top) = frames.borrow_mut().last_mut() {
        top.is_sink = true;
      }
    });
  }

  /// Records whether the argument about to be preprocessed fills a parameter
  /// the callee declares as `JsNullish`, where nil is the declared absence.
  pub(super) fn set_current_arg_host_nullish(host_nullish: bool) {
    HOST_SINK_FRAMES.with(|frames| {
      if let Some(top) = frames.borrow_mut().last_mut() {
        top.arg_host_nullish = host_nullish;
      }
    });
  }
}

impl Drop for HostSinkFrame {
  fn drop(&mut self) {
    HOST_SINK_FRAMES.with(|frames| {
      frames.borrow_mut().pop();
    });
  }
}

/// Source heads whose arguments go straight to JavaScript: `js/` globals,
/// native method calls, host constructors and host field writes.
pub(super) fn is_host_sink_head(head: &Calcit) -> bool {
  match head {
    Calcit::Symbol { sym, .. } => {
      let sym = sym.as_ref();
      sym.starts_with("js/")
        || sym.starts_with(".!")
        || sym.starts_with(".?!")
        || matches!(sym, "new" | "js-array" | "js-object" | "js-set" | "aset")
    }
    Calcit::Method(
      _,
      calcit::MethodKind::InvokeNative
      | calcit::MethodKind::InvokeNativeOptional
      | calcit::MethodKind::ExternalInvoke(_)
      | calcit::MethodKind::ExternalSet(_),
    ) => true,
    _ => false,
  }
}

/// `receiver .!method args…`: the native method sits after its receiver.
pub(super) fn is_postfix_native_call(xs: &CalcitList) -> bool {
  match xs.get(1) {
    Some(Calcit::Symbol { sym, .. }) => sym.starts_with(".!") || sym.starts_with(".?!"),
    Some(Calcit::Method(_, calcit::MethodKind::InvokeNative | calcit::MethodKind::InvokeNativeOptional)) => true,
    _ => false,
  }
}

/// `set!` writes to the host only when its target is a JS property; a
/// lexical-local target is a Calcit binding like any other.
pub(super) fn is_host_property_write(xs: &CalcitList) -> bool {
  if !xs.first().is_some_and(is_local_assignment) {
    return false;
  }
  match xs.get(1) {
    Some(Calcit::Symbol { sym, .. }) => sym.starts_with("js/"),
    Some(Calcit::List(target)) => match target.first() {
      Some(Calcit::Symbol { sym, .. }) => sym.starts_with(".-"),
      Some(Calcit::Method(_, calcit::MethodKind::Access | calcit::MethodKind::ExternalAccess(_))) => true,
      _ => false,
    },
    _ => false,
  }
}

/// A parameter declared `JsNullish<T>` takes JavaScript null/undefined as its contract.
pub(super) fn is_js_nullish_param(expected: &Arc<CalcitTypeAnnotation>) -> bool {
  matches!(expected.as_ref(), CalcitTypeAnnotation::Nullable(_, NullableOrigin::JsHost))
}

/// Whether the value of the form currently being preprocessed goes to a JS
/// host: it is an argument of a host call or of a `JsNullish` parameter, or a
/// result branch of an `if`/`match`/`let`/`do` that is such an argument.
/// The innermost frame is the form itself. An ordinary call in between, such
/// as `str`, consumes the value, so the form is no longer at the boundary.
pub(super) fn current_form_feeds_host() -> bool {
  HOST_SINK_FRAMES.with(|frames| {
    let frames = frames.borrow();
    let Some((current, ancestors)) = frames.split_last() else {
      return false;
    };
    let Some(consumer_index) = ancestors.iter().rposition(HostSinkFrameState::takes_host_value) else {
      return false;
    };
    if consumer_index + 1 == ancestors.len() {
      return true;
    }
    let Calcit::List(items) = &ancestors[consumer_index].form else {
      return false;
    };
    // A postfix native call passes its receiver, item zero, to the host too.
    let first_value = usize::from(!is_postfix_native_call(items));
    let mut result_forms = items.iter().skip(first_value).filter_map(list_ptr).collect::<HashSet<_>>();
    // Every form between the consumer and the current one must pass its
    // value through unchanged: it is a result position of the form outside
    // it, or the macro expansion of that form, such as `let` → `&let`.
    // Each form is a frame of its own, so its head is classified with the
    // bindings in scope where it is written.
    let mut outer: Option<&HostSinkFrameState> = None;
    for frame in ancestors[consumer_index + 1..].iter().chain(std::iter::once(current)) {
      let in_result_position = result_forms.contains(&frame.source_ptr());
      // A form written inside the outer one is a sub-expression, such as a
      // `let` binding value, not its expansion.
      let expands_outer = outer.is_some_and(|outer| !contains_form_ptr(&outer.form, frame.source_ptr()));
      if !in_result_position && !expands_outer {
        return false;
      }
      if frame.head_is_core()
        && let Calcit::List(frame_items) = &frame.form
      {
        result_forms.extend(tail_result_children(frame_items).into_iter().filter_map(list_ptr));
      }
      outer = Some(frame);
    }
    true
  })
}

pub(super) fn list_ptr(form: &Calcit) -> Option<usize> {
  match form {
    Calcit::List(items) => Some(Arc::as_ptr(items) as usize),
    _ => None,
  }
}

/// Whether the source form `form`, while it is being preprocessed, has a head
/// that is the core form of its name rather than a local or project binding.
pub(super) fn source_form_head_is_core(form: &Calcit) -> Option<bool> {
  HOST_SINK_FRAMES.with(|frames| {
    frames
      .borrow()
      .iter()
      .rev()
      .find(|frame| same_form(&frame.form, form))
      .map(|frame| frame.head_is_core())
  })
}

pub(super) fn contains_form_ptr(form: &Calcit, ptr: usize) -> bool {
  match form {
    Calcit::List(items) => items
      .iter()
      .any(|item| matches!(item, Calcit::List(child) if Arc::as_ptr(child) as usize == ptr) || contains_form_ptr(item, ptr)),
    _ => false,
  }
}

pub(super) fn current_form_is_host_nullish_return() -> bool {
  let source_form = HOST_SINK_FRAMES.with(|frames| frames.borrow().last().map(HostSinkFrameState::source_ptr));
  source_form.is_some_and(|source| HOST_NULLISH_RETURN_FORMS.with(|forms| forms.borrow().contains(&source)))
}

pub(super) struct HostNullishReturnScope {
  pub(super) previous: HashSet<usize>,
}

impl HostNullishReturnScope {
  pub(super) fn enter(forms: HashSet<usize>) -> Self {
    Self {
      previous: HOST_NULLISH_RETURN_FORMS.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), forms)),
    }
  }
}

impl Drop for HostNullishReturnScope {
  fn drop(&mut self) {
    HOST_NULLISH_RETURN_FORMS.with(|cell| *cell.borrow_mut() = std::mem::take(&mut self.previous));
  }
}

thread_local! {
  /// Local names this definition may reassign with `set!`. `None` means the
  /// definition is unknown, so every local counts as assignable.
  pub(super) static ASSIGNABLE_LOCALS: RefCell<Option<HashSet<Arc<str>>>> = const { RefCell::new(None) };
}

/// Calcit values are immutable, so only a `set!` can make a predicate fact
/// about a local stale. Collect the targets written in the definition source;
/// `note_local_assignment` adds the ones that macro expansion produces.
pub(super) struct AssignableLocalsScope {
  pub(super) previous: Option<HashSet<Arc<str>>>,
}

impl AssignableLocalsScope {
  pub(super) fn enter(ns: &str, source: &Calcit) -> Self {
    // A user macro may emit a `set!` the source does not spell; its targets
    // are only known after expansion, too late for closures compiled before.
    let names = (!uses_assignment_macro(source, ns, &mut HashSet::new())).then(|| {
      let mut names = HashSet::new();
      collect_assignment_targets(source, &mut names);
      names
    });
    Self {
      previous: ASSIGNABLE_LOCALS.with(|cell| cell.replace(names)),
    }
  }
}

pub(super) fn is_assignment_spelling(text: &str) -> bool {
  matches!(
    text,
    "set!" | "calcit.js/set!" | "|set!" | "\"set!" | "|calcit.js/set!" | "\"calcit.js/set!"
  )
}

/// Whether `expr` names a non-core macro whose source, or a macro it names in
/// turn, mentions `set!` as a symbol or string.
pub(super) fn uses_assignment_macro(expr: &Calcit, ns: &str, visited: &mut HashSet<(Arc<str>, Arc<str>)>) -> bool {
  match expr {
    Calcit::List(items) => items.iter().any(|item| uses_assignment_macro(item, ns, visited)),
    Calcit::Symbol { sym, .. } => {
      let Some((target_ns, def)) = program::resolve_type_name_in_ns(ns, sym) else {
        return false;
      };
      if target_ns.as_ref() == calcit::CORE_NS || !visited.insert((target_ns.clone(), def.clone())) {
        return false;
      }
      let Some(code) = program::lookup_def_code(&target_ns, &def) else {
        return false;
      };
      matches!(&code, Calcit::List(forms) if matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro"))
        && (mentions_assignment(&code) || uses_assignment_macro(&code, &target_ns, visited))
    }
    _ => false,
  }
}

pub(super) fn mentions_assignment(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(items) => items.iter().any(mentions_assignment),
    Calcit::Symbol { sym, .. } | Calcit::Str(sym) => is_assignment_spelling(sym),
    _ => false,
  }
}

impl Drop for AssignableLocalsScope {
  fn drop(&mut self) {
    ASSIGNABLE_LOCALS.with(|cell| *cell.borrow_mut() = self.previous.take());
  }
}

pub(super) fn assignment_target_name(target: &Calcit) -> Option<Arc<str>> {
  match target {
    Calcit::Symbol { sym, .. } => Some(sym.clone()),
    Calcit::Local(local) => Some(local.sym.clone()),
    _ => None,
  }
}

pub(super) fn collect_assignment_targets(expr: &Calcit, names: &mut HashSet<Arc<str>>) {
  let Calcit::List(items) = expr else { return };
  if items.first().is_some_and(is_local_assignment)
    && let Some(name) = items.get(1).and_then(assignment_target_name)
  {
    names.insert(name);
  }
  for item in items.iter() {
    collect_assignment_targets(item, names);
  }
}

pub(super) fn note_local_assignment(expr: &Calcit) {
  if let Calcit::List(items) = expr
    && items.first().is_some_and(is_local_assignment)
    && let Some(name) = items.get(1).and_then(assignment_target_name)
  {
    ASSIGNABLE_LOCALS.with(|cell| {
      if let Some(names) = cell.borrow_mut().as_mut() {
        names.insert(name);
      }
    });
  }
}

pub(super) fn has_assignable_refinements(scope_types: &ScopeTypes) -> bool {
  ASSIGNABLE_LOCALS.with(|cell| match cell.borrow().as_ref() {
    Some(names) => scope_types.refined_names().any(|name| names.contains(name)),
    None => scope_types.has_refinements(),
  })
}

/// Effects revoke only the refinements of locals that a `set!` may rewrite.
pub(super) fn invalidate_assignable_refinements(scope_types: &mut ScopeTypes) {
  ASSIGNABLE_LOCALS.with(|cell| match cell.borrow().as_ref() {
    Some(names) => scope_types.invalidate_refinements_where(|name| names.contains(name)),
    None => scope_types.invalidate_refinements(),
  });
}

/// A nil passed directly to a JS host call or a `JsNullish` parameter, or
/// returned from a function that declares a `JsNullish` return, is the host's
/// absence rather than an erasure.
/// A `:js-ffi` feature alone does not exempt the business code around it.
pub(super) fn option_to_nil_is_host_boundary() -> bool {
  current_form_feeds_host() || current_form_is_host_nullish_return()
}

/// Record only expressions that can supply the function's final value. A
/// nullish return contract must not exempt a binding initializer, condition,
/// or ordinary argument elsewhere in the function body.
pub(super) fn collect_tail_return_forms(expr: &Calcit, forms: &mut HashSet<usize>) {
  let Calcit::List(items) = expr else {
    return;
  };
  forms.insert(Arc::as_ptr(items) as usize);
  for child in tail_result_children(items) {
    collect_tail_return_forms(child, forms);
  }
}

/// The items of an `if`, `match`, `let`, `&let` or `do` form whose value is
/// the value of the form.
pub(super) fn tail_result_children(items: &CalcitList) -> Vec<&Calcit> {
  // Source forms still spell `if`/`match` as symbols before preprocessing.
  let head = match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::If, _)) => "if",
    Some(Calcit::Syntax(CalcitSyntax::Match, _)) => "match",
    Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => "&let",
    Some(Calcit::Symbol { sym, .. }) => sym.as_ref(),
    _ => return vec![],
  };
  match head {
    "if" => items.iter().skip(2).collect(),
    "match" => items
      .iter()
      .skip(2)
      .filter_map(|branch| match branch {
        Calcit::List(pair) if pair.len() == 2 => pair.get(1),
        _ => None,
      })
      .collect(),
    "&let" | "let" if items.len() > 2 => items.get(items.len() - 1).into_iter().collect(),
    "do" if items.len() > 1 => items.get(items.len() - 1).into_iter().collect(),
    _ => vec![],
  }
}

pub(super) fn host_nullish_return_forms(args: &CalcitList, returns_host_nullish: bool) -> HashSet<usize> {
  if !returns_host_nullish {
    return HashSet::new();
  }
  let Some(body) = args
    .iter()
    .skip(2)
    .filter(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    .last()
  else {
    return HashSet::new();
  };
  let mut forms = HashSet::new();
  collect_tail_return_forms(body, &mut forms);
  forms
}

/// Restore lexical permissions on every exit, including errors and unwinding.
pub(super) struct FunctionFeaturesScope {
  pub(super) previous: Option<Arc<HashSet<EdnTag>>>,
}

pub(super) fn lexical_function_features(features: Arc<HashSet<EdnTag>>) -> Arc<HashSet<EdnTag>> {
  if features
    .iter()
    .any(|feature| feature.ref_str() == crate::calcit::type_annotation::ASYNC_INVOCATION_FEATURE)
  {
    Arc::new(
      features
        .iter()
        .filter(|feature| feature.ref_str() != crate::calcit::type_annotation::ASYNC_INVOCATION_FEATURE)
        .cloned()
        .collect(),
    )
  } else {
    features
  }
}

impl Drop for FunctionFeaturesScope {
  fn drop(&mut self) {
    CURRENT_FN_FEATURES.with(|cell| *cell.borrow_mut() = self.previous.take());
  }
}

/// Restore lexical `(:open ...)` boundary reason on every exit, including errors and unwinding.
pub(super) struct FunctionOpenReasonScope {
  pub(super) previous: Option<calcit::FnOpenReason>,
}

impl Drop for FunctionOpenReasonScope {
  fn drop(&mut self) {
    CURRENT_FN_OPEN_REASON.with(|cell| *cell.borrow_mut() = self.previous.take());
  }
}

pub(super) fn current_function_allows_runtime_type_predicates() -> bool {
  !static_core::static_core_mode()
    && CURRENT_FN_OPEN_REASON.with(|cell| matches!(*cell.borrow(), Some(calcit::FnOpenReason::Reflect | calcit::FnOpenReason::Decode)))
}

pub(super) fn current_function_allows_nil_literal() -> bool {
  !static_core::static_core_mode()
    && (js_ffi::current_function_has_js_ffi_feature()
      || CURRENT_FN_OPEN_REASON.with(|cell| matches!(*cell.borrow(), Some(calcit::FnOpenReason::Host | calcit::FnOpenReason::Reflect))))
}

pub(super) fn current_function_allows_nil_bridge() -> bool {
  !static_core::static_core_mode()
    && (js_ffi::current_function_has_js_ffi_feature()
      || CURRENT_FN_OPEN_REASON.with(|cell| {
        matches!(
          *cell.borrow(),
          Some(calcit::FnOpenReason::Host | calcit::FnOpenReason::Decode | calcit::FnOpenReason::Reflect)
        )
      }))
}
