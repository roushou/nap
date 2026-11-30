//! What Nap prints with `--json`: the same reports as the rest of
//! [`output`](super), as one JSON document for a program to read.
//!
//! The shapes here are a compatibility contract, like the history format:
//! they are snapshot-tested, and changing one is a break. Durations are whole
//! milliseconds in keys ending `_ms`, sizes whole bytes in keys ending
//! `_bytes`, as in the history.

use std::collections::BTreeMap;
use std::time::Duration;

use jiff::Timestamp;
use serde::Serialize;

use crate::engine::{
    Check, CommandSpec, Evaluation, FactError, ItemError, Next, Notification, Planned, RunRecord,
    Selection,
};
use crate::manifest::{ConfigDiagnostic, Trigger};

use super::Upcoming;

/// `nap check` on a config with nothing wrong.
pub fn valid(file: &str, rules: usize) -> String {
    document(&CheckReport {
        file,
        valid: true,
        rules: Some(rules),
        errors: Vec::new(),
    })
}

/// A config with something wrong, from `nap check` or any command that loads
/// the config.
pub fn invalid(file: &str, diagnostics: &[ConfigDiagnostic]) -> String {
    document(&CheckReport {
        file,
        valid: false,
        rules: None,
        errors: diagnostics.iter().map(ErrorReport::from).collect(),
    })
}

/// The history, one record per line, exactly as the history file stores it.
pub fn history(records: &[&RunRecord]) -> String {
    let mut out = String::new();
    for record in records {
        // A record is plain data with string keys; serializing it cannot
        // fail. Should it ever, the line is left out rather than garbled.
        if let Ok(line) = serde_json::to_string(record) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// What a dry run of `rule` would have done, and whether its `when` holds.
pub fn dry_run(
    rule: &str,
    planned: &[Planned],
    condition: Option<&Result<Evaluation, FactError>>,
) -> String {
    document(&DryRunReport {
        rule,
        actions: planned.iter().map(ActionReport::from).collect(),
        for_each: None,
        when: condition.map(ConditionReport::from),
    })
}

/// What a dry run of a `for-each` rule found: the command it would run in
/// each item, the items in order, and whether `until` and `when` hold.
pub fn dry_run_for_each(
    rule: &str,
    command: &CommandSpec,
    selection: &Result<Selection, ItemError>,
    until: Option<&Result<Evaluation, FactError>>,
    condition: Option<&Result<Evaluation, FactError>>,
) -> String {
    let for_each = match selection {
        Ok(selection) => ForEachReport::Found {
            found: selection.found,
            unmeasured: selection.unmeasured,
            items: selection
                .selected
                .iter()
                .map(|item| ItemReport {
                    path: item.path.to_string_lossy().into_owned(),
                    size_bytes: item.size.get(),
                    age_ms: millis(item.age),
                })
                .collect(),
            until: until.map(ConditionReport::from),
        },
        Err(error) => ForEachReport::Failed {
            error: error.to_string(),
        },
    };
    document(&DryRunReport {
        rule,
        actions: vec![ActionReport::Exec(CommandReport::from(command))],
        for_each: Some(for_each),
        when: condition.map(ConditionReport::from),
    })
}

/// When each rule last ran and is next due, as of `now`.
pub fn next(now: Timestamp, rules: &[Upcoming<'_>]) -> String {
    document(&NextReport {
        now,
        rules: rules
            .iter()
            .map(|upcoming| UpcomingReport {
                rule: upcoming.rule.name.as_str(),
                trigger: &upcoming.rule.trigger,
                conditional: upcoming.rule.when.is_some(),
                last_start: upcoming.last_start,
                next: match upcoming.next {
                    Next::Now => NextDue::Now,
                    Next::At(at) => NextDue::At(at),
                    Next::OnChange => NextDue::OnChange,
                    Next::AtLogin => NextDue::AtLogin,
                    Next::Manual => NextDue::Manual,
                    Next::Unknown => NextDue::Unknown,
                },
            })
            .collect(),
    })
}

/// One pretty-printed JSON document and a newline.
fn document(value: &impl Serialize) -> String {
    // The reports are plain data with string keys; serializing them cannot
    // fail.
    let mut out = serde_json::to_string_pretty(value).unwrap_or_default();
    out.push('\n');
    out
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[derive(Serialize)]
struct CheckReport<'a> {
    file: &'a str,
    valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    rules: Option<usize>,
    errors: Vec<ErrorReport<'a>>,
}

#[derive(Serialize)]
struct ErrorReport<'a> {
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    help: Option<&'a str>,
}

impl<'a> From<&'a ConfigDiagnostic> for ErrorReport<'a> {
    fn from(diagnostic: &'a ConfigDiagnostic) -> Self {
        let location = diagnostic.location();
        Self {
            message: diagnostic.message(),
            line: location.map(|location| location.line),
            column: location.map(|location| location.column),
            label: diagnostic.label(),
            help: diagnostic.help(),
        }
    }
}

#[derive(Serialize)]
struct DryRunReport<'a> {
    rule: &'a str,
    actions: Vec<ActionReport<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    for_each: Option<ForEachReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<ConditionReport>,
}

/// Externally tagged, like actions in the config: `{ "exec": … }`.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ActionReport<'a> {
    Exec(CommandReport),
    Notify(NotificationReport<'a>),
}

impl<'a> From<&'a Planned> for ActionReport<'a> {
    fn from(planned: &'a Planned) -> Self {
        match planned {
            Planned::Exec(command) => Self::Exec(CommandReport::from(command)),
            Planned::Notify(notification) => Self::Notify(NotificationReport::from(notification)),
        }
    }
}

#[derive(Serialize)]
struct CommandReport {
    /// The program, then its arguments, with `~` expanded.
    argv: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_ms: Option<u64>,
}

impl From<&CommandSpec> for CommandReport {
    fn from(command: &CommandSpec) -> Self {
        Self {
            argv: std::iter::once(&command.program)
                .chain(&command.args)
                .map(|word| word.to_string_lossy().into_owned())
                .collect(),
            cwd: command
                .cwd
                .as_ref()
                .map(|cwd| cwd.to_string_lossy().into_owned()),
            env: command.env.clone(),
            timeout_ms: command.timeout.map(millis),
        }
    }
}

#[derive(Serialize)]
struct NotificationReport<'a> {
    title: &'a str,
    body: &'a str,
}

impl<'a> From<&'a Notification> for NotificationReport<'a> {
    fn from(notification: &'a Notification) -> Self {
        Self {
            title: &notification.title,
            body: &notification.body,
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum ForEachReport {
    Found {
        found: usize,
        unmeasured: usize,
        items: Vec<ItemReport>,
        #[serde(skip_serializing_if = "Option::is_none")]
        until: Option<ConditionReport>,
    },
    Failed {
        error: String,
    },
}

#[derive(Serialize)]
struct ItemReport {
    path: String,
    size_bytes: u64,
    age_ms: u64,
}

/// Whether a condition holds, with each part; or why it has no answer.
#[derive(Serialize)]
#[serde(untagged)]
enum ConditionReport {
    Evaluated {
        holds: bool,
        checks: Vec<PartReport>,
    },
    Failed {
        error: String,
    },
}

impl From<&Result<Evaluation, FactError>> for ConditionReport {
    fn from(condition: &Result<Evaluation, FactError>) -> Self {
        match condition {
            Ok(evaluation) => Self::Evaluated {
                holds: evaluation.holds,
                checks: evaluation.checks.iter().map(PartReport::from).collect(),
            },
            Err(error) => Self::Failed {
                error: error.to_string(),
            },
        }
    }
}

/// One part of a condition: a fact with what was found, or a group (`any
/// of`, `all of`, `not`) with its parts.
#[derive(Serialize)]
struct PartReport {
    text: String,
    holds: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    parts: Vec<PartReport>,
}

impl From<&Check> for PartReport {
    fn from(check: &Check) -> Self {
        Self {
            text: check.text.clone(),
            holds: check.holds,
            parts: check.parts.iter().map(Self::from).collect(),
        }
    }
}

#[derive(Serialize)]
struct NextReport<'a> {
    now: Timestamp,
    rules: Vec<UpcomingReport<'a>>,
}

#[derive(Serialize)]
struct UpcomingReport<'a> {
    rule: &'a str,
    /// As written in the config: `{ "every": "6h" }`, `"login"`.
    trigger: &'a Trigger,
    /// Whether the rule has a `when`, which must hold for it to run.
    conditional: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_start: Option<Timestamp>,
    next: NextDue,
}

/// Externally tagged: `"now"`, `{ "at": "…" }`, `"on_change"`.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum NextDue {
    Now,
    At(Timestamp),
    OnChange,
    AtLogin,
    Manual,
    Unknown,
}
