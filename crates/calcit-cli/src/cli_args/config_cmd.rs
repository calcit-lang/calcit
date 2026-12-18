//! Project configuration management subcommands (`calcit config ...`).

use argh::FromArgs;

/// manage project configuration
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "config")]
pub struct ConfigCommand {
  #[argh(subcommand)]
  pub subcommand: ConfigSubcommand,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum ConfigSubcommand {
  /// show project configuration values and entries
  Show(ConfigShowCommand),
  /// list modules included in the project
  Modules(ConfigModulesCommand),
  /// list entry-level type-slot bindings
  TypeSlots(ConfigTypeSlotsCommand),
  /// set a configuration key to a value (package, mode, target, init-fn, reload-fn, description, feature-policy.<name>); use caps version for project versions
  Set(ConfigSetCommand),
  /// unset target, or remove a named entry with an explicit --entry
  Unset(ConfigUnsetCommand),
  /// create a named entry with a complete configuration, or clone one with --from
  AddEntry(ConfigAddEntryCommand),
  /// add a module path to an entry's modules
  AddModule(ConfigAddModuleCommand),
  /// remove a module path from an entry's modules
  RmModule(ConfigRmModuleCommand),
  /// bind a type slot to a full namespace/definition path
  SetTypeSlot(ConfigSetTypeSlotCommand),
  /// remove an entry-level type-slot binding
  RmTypeSlot(ConfigRmTypeSlotCommand),
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "show")]
/// show project configuration values and entries
pub struct ConfigShowCommand {
  /// show a named entry (e.g. "test"); defaults to showing all entries
  #[argh(option)]
  pub entry: Option<String>,
  /// output format: human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "modules")]
/// list modules included in the project
pub struct ConfigModulesCommand {
  /// list modules for a named entry (e.g. "test"); defaults to "default"
  #[argh(option)]
  pub entry: Option<String>,
  /// output format: human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "type-slots")]
/// list entry-level type-slot bindings
pub struct ConfigTypeSlotsCommand {
  /// list bindings for a named entry; defaults to "default"
  #[argh(option)]
  pub entry: Option<String>,
  /// output format: human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "set")]
/// set a configuration key (package, mode, target, init-fn, reload-fn, description, feature-policy.<name>); use caps version for project versions
pub struct ConfigSetCommand {
  /// apply to a named entry (e.g. "test"); defaults to "default"; package is project-level and rejects --entry
  #[argh(option)]
  pub entry: Option<String>,
  /// config key: package, mode, target, init-fn, reload-fn, description, feature-policy.<name>; project versions use caps version
  #[argh(positional)]
  pub key: String,
  /// config value; package is a namespace prefix; target accepts browser|node|native|wasm
  #[argh(positional)]
  pub value: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "unset")]
/// unset target, or remove a named entry with an explicit --entry
pub struct ConfigUnsetCommand {
  /// entry to change; defaults to "default" for target, required and non-default for entry removal
  #[argh(option)]
  pub entry: Option<String>,
  /// config key to unset: target or entry; entry removes the entire named configuration
  #[argh(positional)]
  pub key: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "add-entry")]
/// create a named entry; without --from, --mode, --init-fn and --reload-fn are required and :feature-policy defaults to (:dynamic :error)
pub struct ConfigAddEntryCommand {
  /// name of the new entry; must not exist yet
  #[argh(positional)]
  pub name: String,
  /// copy every field (modules, type slots, feature policy included) from an existing entry
  #[argh(option)]
  pub from: Option<String>,
  /// run mode: native or js
  #[argh(option)]
  pub mode: Option<String>,
  /// host target: browser, node, native or wasm
  #[argh(option)]
  pub target: Option<String>,
  /// init function as a full namespace/definition path
  #[argh(option)]
  pub init_fn: Option<String>,
  /// reload function as a full namespace/definition path
  #[argh(option)]
  pub reload_fn: Option<String>,
  /// human-readable purpose of the entry
  #[argh(option)]
  pub description: Option<String>,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "add-module")]
/// add a module path to an entry
pub struct ConfigAddModuleCommand {
  /// add to a named entry (e.g. "test"); defaults to "default"
  #[argh(option)]
  pub entry: Option<String>,
  /// module path to add (e.g. "calcit-test/")
  #[argh(positional)]
  pub module_path: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "rm-module")]
/// remove a module path from an entry
pub struct ConfigRmModuleCommand {
  /// remove from a named entry (e.g. "test"); defaults to "default"
  #[argh(option)]
  pub entry: Option<String>,
  /// module path to remove
  #[argh(positional)]
  pub module_path: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "set-type-slot")]
/// bind a type slot to a full namespace/definition path
pub struct ConfigSetTypeSlotCommand {
  /// apply to a named entry; defaults to "default"
  #[argh(option)]
  pub entry: Option<String>,
  /// slot name, with or without a leading colon
  #[argh(positional)]
  pub slot: String,
  /// full namespace/definition type path, or :dynamic
  #[argh(positional)]
  pub type_path: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "rm-type-slot")]
/// remove an entry-level type-slot binding
pub struct ConfigRmTypeSlotCommand {
  /// remove from a named entry; defaults to "default"
  #[argh(option)]
  pub entry: Option<String>,
  /// slot name, with or without a leading colon
  #[argh(positional)]
  pub slot: String,
}
