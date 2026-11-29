//! `nap schema`: print the JSON Schema of the config.

use std::process::ExitCode;

use anyhow::Context;

use crate::manifest::schema;

/// Prints the schema generated from the config types.
pub fn execute() -> anyhow::Result<ExitCode> {
    let schema = serde_json::to_string_pretty(&schema())
        .context("cannot write the config schema as JSON")?;
    super::print(&format!("{schema}\n"))?;
    Ok(ExitCode::SUCCESS)
}
