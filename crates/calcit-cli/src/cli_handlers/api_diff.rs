use crate::api_diff::{analyze_api_diff_files, format_api_diff_human};
use crate::cli_args::ApiDiffCommand;

use super::structured_output::{StructuredOutputFormat, format_json_value_as_edn};

pub fn handle_api_diff_command(cmd: &ApiDiffCommand, default_snapshot_file: &str) -> Result<(), String> {
  let format = StructuredOutputFormat::parse(&cmd.format, "analyze api-diff")?;
  let target_path = cmd.target_snapshot.as_deref().unwrap_or(default_snapshot_file);
  let report = analyze_api_diff_files(&cmd.base_snapshot, target_path)?;

  match format {
    StructuredOutputFormat::Human => {
      print!("{}", format_api_diff_human(&report));
    }
    StructuredOutputFormat::Edn => {
      let value = serde_json::json!({
        "schema_version": 1,
        "kind": "api-diff",
        "data": report,
      });
      println!("{}", format_json_value_as_edn(&value)?);
    }
    StructuredOutputFormat::Json => {
      let value = serde_json::json!({
        "schema_version": 1,
        "kind": "api-diff",
        "data": report,
      });
      println!(
        "{}",
        serde_json::to_string_pretty(&value).map_err(|error| format!("Failed to encode api-diff JSON: {error}"))?
      );
    }
  }

  Ok(())
}
