//! `nap history`: show past runs.

use std::process::ExitCode;

use jiff::tz::TimeZone;

use crate::cli::output;
use crate::engine::RunRecord;
use crate::files::Files;

/// Shows past runs, of every rule or of one.
pub fn execute(files: &Files, rule: Option<&str>, json: bool) -> anyhow::Result<ExitCode> {
    let history = super::read_history(files)?;
    let records: Vec<&RunRecord> = history
        .iter()
        .filter(|record| rule.is_none_or(|rule| record.rule.as_str() == rule))
        .collect();
    if json {
        // No runs is no lines: nothing for a program to skip.
        super::print(&output::json::history(&records))?;
    } else if records.is_empty() {
        match rule {
            Some(rule) => super::print(&format!("No runs of `{rule}` recorded yet.\n"))?,
            None => super::print("No runs recorded yet.\n")?,
        }
    } else {
        super::print(&output::history_table(&records, &TimeZone::system()))?;
    }
    Ok(ExitCode::SUCCESS)
}
