use super::super::*;

pub fn preprocess_quote(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  _scope_defs: &HashSet<Arc<str>>,
  _file_ns: &str,
) -> Result<Calcit, CalcitErr> {
  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);

  args.traverse_result::<CalcitErr>(&mut |a| {
    xs = xs.push_right(a.to_owned());
    Ok(())
  })?;
  Ok(Calcit::List(Arc::new(xs.into())))
}

fn include_resource_err(msg: String, ctx: &PreprocessContext, location: Option<NodeLocation>) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(CalcitErrKind::Syntax, msg, "E_INCLUDE_RESOURCE", ctx.call_stack, location)
}

/// Lexically validate a relative path for `include-text` / `include-bytes`,
/// rejecting empty paths, NUL bytes, absolute/rooted paths, and `..` traversal
/// that would escape the project root before touching the filesystem.
fn validate_include_relative_path(raw: &str) -> Result<(), String> {
  use std::path::{Component, Path};

  if raw.is_empty() {
    return Err("path cannot be empty".to_owned());
  }
  if raw.contains('\0') {
    return Err("path cannot contain NUL bytes".to_owned());
  }
  let path = Path::new(raw);
  if path.is_absolute() || raw.starts_with('/') || raw.starts_with('\\') {
    return Err(format!(
      "absolute path `{raw}` is forbidden; use a path relative to the project root"
    ));
  }
  let mut depth: isize = 0;
  for component in path.components() {
    match component {
      Component::Prefix(_) | Component::RootDir => {
        return Err(format!(
          "absolute path `{raw}` is forbidden; use a path relative to the project root"
        ));
      }
      Component::CurDir => {}
      Component::Normal(_) => {
        depth += 1;
      }
      Component::ParentDir => {
        depth -= 1;
        if depth < 0 {
          return Err(format!("path `{raw}` escapes the project root directory"));
        }
      }
    }
  }
  if depth == 0 {
    return Err(format!("path `{raw}` must name a file inside the project root"));
  }
  Ok(())
}

/// If `rel_path` lexically targets a file inside a direct module directory under
/// `<canonical_base>/.calcit/modules/<pkg>/...`, return that module directory's
/// canonical root path.
///
/// This allows `caps`-installed symlinked modules (whose directory entry under
/// `.calcit/modules/<pkg>` points to an external module cache) to serve assets via
/// `include-text` / `include-bytes`, while keeping `.calcit/modules` itself confined
/// to `canonical_base` and requiring the resolved target to stay inside that module's
/// canonical root.
fn canonical_symlinked_module_root(canonical_base: &std::path::Path, rel_path: &str) -> Option<std::path::PathBuf> {
  use std::ffi::OsStr;
  use std::path::{Component, Path};

  let modules_rel = crate::project_module_folder(Path::new(""));
  let modules_prefix: Vec<&OsStr> = modules_rel
    .components()
    .filter_map(|component| match component {
      Component::Normal(part) => Some(part),
      _ => None,
    })
    .collect();
  if modules_prefix.is_empty() {
    return None;
  }

  let mut normalized: Vec<&OsStr> = Vec::new();
  for component in Path::new(rel_path).components() {
    match component {
      Component::CurDir => {}
      Component::Normal(part) => normalized.push(part),
      Component::ParentDir => {
        normalized.pop()?;
      }
      Component::Prefix(_) | Component::RootDir => return None,
    }
  }

  // Require `<modules_prefix>/<pkg>/<at-least-one-path-segment>` so a symlinked
  // file placed directly inside `.calcit/modules/` cannot bypass root confinement.
  if normalized.len() <= modules_prefix.len() + 1 || !normalized.starts_with(&modules_prefix) {
    return None;
  }

  let pkg_name = normalized[modules_prefix.len()];
  let modules_dir = crate::project_module_folder(canonical_base);
  let canonical_modules_dir = std::fs::canonicalize(&modules_dir).ok()?;
  if !canonical_modules_dir.starts_with(canonical_base) || !canonical_modules_dir.is_dir() {
    return None;
  }

  let canonical_module_root = std::fs::canonicalize(canonical_modules_dir.join(pkg_name)).ok()?;
  if !canonical_module_root.is_dir() {
    return None;
  }

  Some(canonical_module_root)
}

/// Preprocess `(include-text |relative/path)` or `(include-bytes |relative/path)`
/// into a static `Calcit::Str` or `Calcit::Buffer` literal at compile time.
pub fn preprocess_include_file(head: &CalcitSyntax, args: &CalcitList, ctx: &PreprocessContext) -> Result<Calcit, CalcitErr> {
  let form_name = head.as_ref();
  let error_location = ctx.call_location.clone().or_else(|| args.first().and_then(Calcit::get_location));

  if args.len() != 1 {
    return Err(include_resource_err(
      format!(
        "`{form_name}` expects exactly 1 static string literal path argument, got {}",
        args.len()
      ),
      ctx,
      error_location,
    ));
  }

  let rel_path = match args.first() {
    Some(Calcit::Str(s)) => s.as_ref(),
    Some(other) => {
      return Err(include_resource_err(
        format!("`{form_name}` requires a static string literal path argument (dynamic expressions are not allowed), got `{other}`"),
        ctx,
        other.get_location().or(error_location),
      ));
    }
    None => unreachable!("checked args.len() == 1"),
  };

  if let Err(reason) = validate_include_relative_path(rel_path) {
    return Err(include_resource_err(
      format!("`{form_name}` invalid path: {reason}"),
      ctx,
      error_location,
    ));
  }

  let base_dir = match program::active_include_base_dir() {
    Some(dir) => dir,
    None => std::env::current_dir().map_err(|err| {
      include_resource_err(
        format!("`{form_name}` failed to determine project root directory: {err}"),
        ctx,
        error_location.clone(),
      )
    })?,
  };

  let canonical_base = std::fs::canonicalize(&base_dir).map_err(|err| {
    include_resource_err(
      format!(
        "`{form_name}` failed to resolve project root directory `{}`: {err}",
        base_dir.display()
      ),
      ctx,
      error_location.clone(),
    )
  })?;

  let candidate = canonical_base.join(rel_path);
  let canonical_target = match std::fs::canonicalize(&candidate) {
    Ok(target) => target,
    Err(err) => {
      // Record the pending normalized path (already lexically confined under
      // `canonical_base`) so watch mode can subscribe to an existing ancestor
      // directory and recover once the missing file is created.
      program::record_included_file(candidate);
      return Err(include_resource_err(
        format!("`{form_name}` failed to locate `{rel_path}` under `{}`: {err}", base_dir.display()),
        ctx,
        error_location,
      ));
    }
  };

  let within_project_root = canonical_target.starts_with(&canonical_base);
  let within_module_root = !within_project_root
    && canonical_symlinked_module_root(&canonical_base, rel_path).is_some_and(|module_root| canonical_target.starts_with(&module_root));

  if !within_project_root && !within_module_root {
    return Err(include_resource_err(
      format!(
        "`{form_name}` resolved path `{rel_path}` escapes the project root directory `{}`",
        base_dir.display()
      ),
      ctx,
      error_location,
    ));
  }

  program::record_included_file(canonical_target.clone());

  match head {
    CalcitSyntax::IncludeText => {
      let text = std::fs::read_to_string(&canonical_target).map_err(|err| {
        include_resource_err(
          format!("`{form_name}` failed to read UTF-8 text file `{rel_path}`: {err}"),
          ctx,
          error_location,
        )
      })?;
      Ok(Calcit::Str(Arc::from(text)))
    }
    CalcitSyntax::IncludeBytes => {
      let bytes = std::fs::read(&canonical_target).map_err(|err| {
        include_resource_err(
          format!("`{form_name}` failed to read binary file `{rel_path}`: {err}"),
          ctx,
          error_location,
        )
      })?;
      Ok(Calcit::Buffer(Arc::from(bytes)))
    }
    _ => unreachable!("preprocess_include_file only handles IncludeText and IncludeBytes"),
  }
}

pub fn preprocess_defref(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  preprocess_each_items(head, head_ns, args, ctx)
}

/// Handle expressions inside unquote snippets within `quasiquote`.
pub fn preprocess_quasiquote(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);

  args.traverse_result::<CalcitErr>(&mut |a| {
    let form = preprocess_quasiquote_internal(a, ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?;
    xs = xs.push_right(form);
    Ok(())
  })?;
  Ok(Calcit::List(Arc::new(xs.into())))
}

pub fn preprocess_quasiquote_internal(
  x: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  match x {
    Calcit::List(ys) if ys.is_empty() => Ok(x.to_owned()),
    Calcit::List(ys) => match &ys[0] {
      Calcit::Syntax(CalcitSyntax::MacroInterpolate, _) | &Calcit::Syntax(CalcitSyntax::MacroInterpolateSpread, _) => {
        let mut xs = vec![];
        for y in &**ys {
          let form = preprocess_expr(y, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
          xs.push(form);
        }
        Ok(Calcit::from(xs))
      }
      _ => {
        let mut xs = vec![];
        for y in &**ys {
          xs.push(preprocess_quasiquote_internal(
            y,
            scope_defs,
            scope_types,
            file_ns,
            check_warnings,
            call_stack,
          )?);
        }
        Ok(Calcit::from(xs))
      }
    },
    _ => Ok(x.to_owned()),
  }
}
