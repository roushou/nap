//! `nap next`: when each rule last ran and when it is next due.

use std::process::ExitCode;

use anyhow::bail;
use jiff::tz::TimeZone;

use crate::cli::output::{self, Upcoming};
use crate::engine::{Clock, Planner, SystemClock};
use crate::env::Env;
use crate::files::Files;

/// Shows when every rule, or one, is next due, as a running scheduler would
/// see it. Starts nothing and does not ask whether a scheduler is running.
pub fn execute(
    files: &Files,
    env: &Env,
    rule: Option<&str>,
    json: bool,
) -> anyhow::Result<ExitCode> {
    let loaded = match super::load(files, env, json)? {
        Ok(loaded) => loaded,
        Err(code) => return Ok(code),
    };
    let rules = &loaded.config().rules;
    if let Some(name) = rule
        && !rules.iter().any(|rule| rule.name.as_str() == name)
    {
        bail!("no rule named `{name}` in `{}`", loaded.file());
    }

    let history = super::read_history(files)?;
    let mut planner = Planner::new();
    planner.observe(&history);
    let now = SystemClock.now();
    let zone = TimeZone::system();
    let upcoming: Vec<Upcoming<'_>> = rules
        .iter()
        .filter(|candidate| rule.is_none_or(|name| candidate.name.as_str() == name))
        .map(|rule| Upcoming {
            rule,
            last_start: history
                .iter()
                .filter(|record| record.rule == rule.name)
                .map(|record| record.started_at)
                .max(),
            next: planner.next(rule, now, &zone),
        })
        .collect();

    let report = if json {
        output::json::next(now, &upcoming)
    } else if upcoming.is_empty() {
        format!("`{}` has no rules\n", loaded.file())
    } else {
        output::next_table(&upcoming, &zone)
    };
    super::print(&report)?;
    Ok(ExitCode::SUCCESS)
}
