//! `nap history`: show past runs.

use std::process::ExitCode;

use jiff::tz::TimeZone;

use crate::cli::output;
use crate::engine::{HistoryStore, JsonlHistory, RunRecord};
use crate::files::Files;

/// Shows past runs, of every rule or of one.
pub fn execute(files: &Files, rule: Option<&str>, json: bool) -> anyhow::Result<ExitCode> {
    let store = JsonlHistory::new(files.history()?);
    let history = store.read()?;
    if !history.malformed_lines.is_empty() {
        let lines: Vec<String> = history
            .malformed_lines
            .iter()
            .map(usize::to_string)
            .collect();
        let (noun, verb) = if lines.len() == 1 {
            ("line", "is")
        } else {
            ("lines", "are")
        };
        eprintln!(
            "warning: skipped {noun} {} of `{}`, which {verb} not valid history",
            lines.join(", "),
            store.path().display()
        );
    }

    let records: Vec<&RunRecord> = history
        .records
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
