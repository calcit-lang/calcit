//! `calcit init` handler for initializing standalone executable Snapshot scripts or project files.

use std::path::Path;

use calcit_core::snapshot;
use colored::Colorize;

use crate::cli_args::InitCommand;

pub const SCRIPT_SHEBANG: &str = "#!/usr/bin/env -S calcit --script";

fn validate_package_name(package: &str) -> Result<(), String> {
  if package.is_empty()
    || !package.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    || !package.chars().next().is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
  {
    return Err(format!(
      "Invalid package name '{package}': expected an ASCII identifier (letters, digits, `-`, `_`, starting with a letter or `_`)."
    ));
  }
  Ok(())
}

/// Handle `calcit init [--script] [<output>] [--package <name>] [--force]`.
pub fn handle_init_command(opts: &InitCommand) -> Result<(), String> {
  let output_path = opts.output.as_deref().unwrap_or(if opts.script {
    "script.cirru"
  } else {
    calcit_core::DEFAULT_SNAPSHOT_FILE
  });
  let path = Path::new(output_path);
  if path.exists() && !opts.force {
    return Err(format!(
      "Refusing to overwrite existing file '{output_path}'. Pass --force to replace it."
    ));
  }

  let package = opts.package.as_deref().unwrap_or(if opts.script { "script" } else { "app" });
  validate_package_name(package)?;

  let template = if opts.script {
    format!(
      r#"
{{}} (:package |{package})
  :entries $ {{}}
    :default $ {{}} (:init-fn '{package}.main/main!) (:reload-fn '{package}.main/reload!) (:target :native)
  :files $ {{}}
    '{package}.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry
          :code $ quote $ defn main! ()
            let
                args (get-args)
              println args
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{{}} 'CodeEntry
          :code $ quote $ defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry
        :code $ quote $ ns {package}.main
"#
    )
  } else {
    format!(
      r#"
{{}} (:package |{package})
  :entries $ {{}}
    :default $ {{}} (:init-fn '{package}.main/main!) (:reload-fn '{package}.main/reload!) (:target :native)
  :files $ {{}}
    '{package}.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry
          :code $ quote $ defn main! ()
            println "|Hello, Calcit!"
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{{}} 'CodeEntry
          :code $ quote $ defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry
        :code $ quote $ ns {package}.main
"#
    )
  };

  let edn = cirru_edn::parse(&template).map_err(|e| format!("Failed to parse starter Snapshot template: {e}"))?;
  let loaded = snapshot::load_snapshot_data(&edn, output_path).map_err(|e| format!("Failed to build starter Snapshot: {e}"))?;
  let rendered = snapshot::render_snapshot_content(&loaded)?;
  let content = if opts.script {
    format!("{SCRIPT_SHEBANG}\n{rendered}")
  } else {
    rendered
  };

  calcit_core::util::atomic_write::write_snapshot(path, content.as_bytes())?;

  if opts.script {
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("Failed to set executable permissions on '{output_path}': {e}"))?;
    }
  }

  if !calcit_core::quiet_tool_output() {
    if opts.script {
      println!(
        "{} Initialized executable script snapshot '{}' (run directly or with `calcit --script {}`)",
        "✓".green(),
        output_path.cyan(),
        output_path
      );
    } else {
      println!("{} Initialized snapshot '{}'", "✓".green(), output_path.cyan());
    }
  }

  Ok(())
}
