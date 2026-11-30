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
    Check, CheckKind, CommandSpec, Evaluation, FactError, ItemError, Next, Notification, Planned,
    Request, RunRecord, Selection,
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
    confirm: Option<Duration>,
    condition: Option<&Result<Evaluation, FactError>>,
) -> String {
    document(&DryRunReport {
        rule,
        actions: planned.iter().map(ActionReport::from).collect(),
        for_each: None,
        confirm: confirm.map(ConfirmReport::from),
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
    confirm: Option<Duration>,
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
        confirm: confirm.map(ConfirmReport::from),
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

/// The requests waiting for an answer, as of `now`, each as its request
/// file stores it.
pub fn pending(now: Timestamp, requests: &[&Request]) -> String {
    #[derive(Serialize)]
    struct PendingReport<'a> {
        now: Timestamp,
        requests: &'a [&'a Request],
    }
    document(&PendingReport { now, requests })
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
    confirm: Option<ConfirmReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<ConditionReport>,
}

/// That the scheduler asks before running, and how long it waits.
#[derive(Serialize)]
struct ConfirmReport {
    within_ms: u64,
}

impl From<Duration> for ConfirmReport {
    fn from(within: Duration) -> Self {
        Self {
            within_ms: millis(within),
        }
    }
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
/// of`, `all of`, `not`) with its parts. `text` is for people; the other
/// keys say the same for programs.
#[derive(Serialize)]
struct PartReport {
    text: String,
    holds: bool,
    /// The fact's key in the config: `disk-free`, `power`.
    #[serde(skip_serializing_if = "Option::is_none")]
    fact: Option<&'static str>,
    /// Where a fact that measures a place was read, with `~` expanded.
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// What was read: whole bytes for a size, the config's word otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Reading>,
    /// What the fact had to be, in the same units as `value`.
    #[serde(skip_serializing_if = "Option::is_none")]
    wanted: Option<Wanted>,
    /// For a group: `any`, `all` or `not`.
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    parts: Vec<PartReport>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Reading {
    Bytes(u64),
    Word(&'static str),
}

/// A comparison, `{ "below": …, "above": … }` with either or both, or the
/// one value a fact must equal.
#[derive(Serialize)]
#[serde(untagged)]
enum Wanted {
    Range {
        #[serde(skip_serializing_if = "Option::is_none")]
        below: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        above: Option<u64>,
    },
    Exactly(&'static str),
}

impl From<&Check> for PartReport {
    fn from(check: &Check) -> Self {
        let mut report = Self {
            text: check.text.clone(),
            holds: check.holds,
            fact: None,
            path: None,
            value: None,
            wanted: None,
            group: None,
            parts: check.parts.iter().map(Self::from).collect(),
        };
        match &check.kind {
            CheckKind::DiskFree { path, free, wanted } => {
                report.fact = Some("disk-free");
                report.path = Some(path.to_string_lossy().into_owned());
                report.value = Some(Reading::Bytes(free.get()));
                report.wanted = Some(Wanted::Range {
                    below: wanted.below().map(|bytes| bytes.get()),
                    above: wanted.above().map(|bytes| bytes.get()),
                });
            }
            CheckKind::Power { power, wanted } => {
                report.fact = Some("power");
                report.value = Some(Reading::Word(power.as_str()));
                report.wanted = Some(Wanted::Exactly(wanted.as_str()));
            }
            CheckKind::Any => report.group = Some("any"),
            CheckKind::All => report.group = Some("all"),
            CheckKind::Not => report.group = Some("not"),
        }
        report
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::engine::{Facts, evaluate};
    use crate::manifest::{Bytes, PowerSource};

    use super::*;

    /// 42GiB free everywhere, on mains power.
    struct Fixed;

    impl Facts for Fixed {
        fn disk_free(&mut self, _path: &Path) -> Result<Bytes, FactError> {
            Ok(Bytes::new(42 << 30))
        }

        fn power(&mut self) -> Result<PowerSource, FactError> {
            Ok(PowerSource::Ac)
        }
    }

    #[test]
    fn each_check_carries_its_fact_value_and_wanted_range() {
        let text = r#"[[rule]]
name = "reclaim-rust-targets"
trigger = { every = "6h" }
when = { disk-free = { below = "30GiB" }, any = [
  { power = "ac" },
  { not = { power = "battery" } },
  { disk-free = { path = "~/code", above = "1GiB", below = "1TiB" }, power = "battery" },
] }
action = { exec = ["cargo", "clean"] }
"#;
        let rules = crate::manifest::load_str("nap.toml", text)
            .unwrap()
            .into_config()
            .rules;
        let when = rules[0].when.as_ref().unwrap();
        let evaluation = evaluate(when, Some(Path::new("/home/nap")), &mut Fixed);
        insta::assert_snapshot!(dry_run(
            "reclaim-rust-targets",
            &[],
            Some(Duration::from_secs(7200)),
            Some(&evaluation)
        ));
    }
}
