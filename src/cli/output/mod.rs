//! What Nap prints: dry runs, run summaries, the history table, and (in
//! [`diagnostics`]) config errors; and (in [`json`]) the same for programs.

pub mod diagnostics;
pub mod json;

use std::ffi::OsStr;
use std::fmt::Write;
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::engine::{
    Check, CommandSpec, Evaluation, FactError, ItemError, Next, Notification, Planned, Request,
    RunRecord, RunResult, Selection,
};
use crate::manifest::{Bytes, ForEach, Rule, Trigger};

/// A duration for people: `340ms`, `1.2s`, `2m 5s`, `1h 30m`.
pub fn duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < 1000 {
        return format!("{millis}ms");
    }
    let seconds = duration.as_secs();
    if seconds < 60 {
        let tenths = (millis % 1000) / 100;
        return if tenths == 0 {
            format!("{seconds}s")
        } else {
            format!("{seconds}.{tenths}s")
        };
    }
    let parts = [
        ('d', seconds / 86_400),
        ('h', seconds / 3600 % 24),
        ('m', seconds / 60 % 60),
        ('s', seconds % 60),
    ];
    let parts: Vec<String> = parts
        .iter()
        .filter(|(_, count)| *count > 0)
        .map(|(unit, count)| format!("{count}{unit}"))
        .collect();
    parts.join(" ")
}

/// A command on one line, quoted so it reads unambiguously. For display
/// only: Nap never hands this string to a shell.
pub fn command_line(command: &CommandSpec) -> String {
    let words: Vec<String> = std::iter::once(&command.program)
        .chain(&command.args)
        .map(|word| quote(word))
        .collect();
    words.join(" ")
}

fn quote(word: &OsStr) -> String {
    let word = word.to_string_lossy();
    let plain = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-~".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.into_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// What a dry run of `rule` would have done, and whether the rule's `when`
/// condition (if it has one) holds right now.
pub fn dry_run(
    rule: &str,
    planned: &[Planned],
    confirm: Option<Duration>,
    condition: Option<&Result<Evaluation, FactError>>,
) -> String {
    let mut out = String::new();
    for step in planned {
        // Writing to a `String` cannot fail.
        let _ = match step {
            Planned::Exec(command) => planned_command(&mut out, rule, command),
            Planned::Notify(notification) => planned_notification(&mut out, rule, notification),
        };
    }
    confirm_section(&mut out, rule, confirm);
    condition_section(&mut out, condition);
    out.push_str(DRY_RUN_FOOTER);
    out
}

/// That the scheduler would ask before running, if the action has `confirm`.
fn confirm_section(out: &mut String, rule: &str, confirm: Option<Duration>) {
    if let Some(within) = confirm {
        out.push_str(&format!(
            "the scheduler would ask first, and wait up to {} for `nap confirm {rule}`; `nap run` does not ask\n",
            duration(within)
        ));
    }
}

const DRY_RUN_FOOTER: &str = "dry run: nothing was run and nothing was recorded\n";

/// Whether the rule's `when` holds right now, if it has one.
fn condition_section(out: &mut String, condition: Option<&Result<Evaluation, FactError>>) {
    match condition {
        None => {}
        Some(Ok(evaluation)) => {
            let (holds, scheduler) = if evaluation.holds {
                ("holds", "would run this rule")
            } else {
                ("does not hold", "would skip this rule")
            };
            out.push_str(&format!("its `when` condition {holds} right now:\n"));
            for check in &evaluation.checks {
                condition_lines(out, check, 1);
            }
            out.push_str(&format!(
                "`nap run` ignores `when`; the scheduler {scheduler} right now\n"
            ));
        }
        Some(Err(error)) => {
            out.push_str(&format!(
                "its `when` condition cannot be evaluated: {error}\n"
            ));
        }
    }
}

/// What a dry run of a `for-each` rule found: the command, the items it
/// would run in, in order, and whether `until` would let it start.
pub fn dry_run_for_each(
    rule: &Rule,
    for_each: &ForEach,
    command: &CommandSpec,
    selection: &Result<Selection, ItemError>,
    until: Option<&Result<Evaluation, FactError>>,
    confirm: Option<Duration>,
    condition: Option<&Result<Evaluation, FactError>>,
) -> String {
    let mut out = format!(
        "rule `{}` would run, in each directory listed below:\n",
        rule.name
    );
    out.push_str(&format!("  {}\n", command_line(command)));
    for (name, value) in &command.env {
        out.push_str(&format!("  with {name}={}\n", quote(OsStr::new(value))));
    }
    if let Some(timeout) = command.timeout {
        out.push_str(&format!("  for at most {} in each\n", duration(timeout)));
    }

    let source = format!(
        "under `{}` containing `{}`",
        for_each.dir.under, for_each.dir.containing
    );
    let measured = for_each
        .measure
        .as_ref()
        .map_or("the directory", |path| path.as_str());
    match selection {
        Err(error) => out.push_str(&format!("its items cannot be found: {error}\n")),
        Ok(selection) => {
            let found = selection.found;
            let directories = if found == 1 {
                "directory"
            } else {
                "directories"
            };
            let order = for_each
                .first
                .map_or(String::new(), |first| format!(", {first} first"));
            match selection.selected.len() {
                0 => out.push_str(&format!(
                    "none of the {found} {directories} {source} match\n"
                )),
                matching => out.push_str(&format!(
                    "{matching} of {found} {directories} {source} match{order}:\n"
                )),
            }
            let width = selection
                .selected
                .iter()
                .map(|item| item.path.as_os_str().len())
                .max()
                .unwrap_or(0);
            for (position, item) in selection.selected.iter().enumerate() {
                out.push_str(&format!(
                    "  {:>2}. {:width$}  {measured}: {}, modified {} ago\n",
                    position + 1,
                    item.path.display(),
                    item.size.approximately(),
                    rough(item.age),
                ));
            }
            match selection.unmeasured {
                0 => {}
                1 => out.push_str(&format!(
                    "(1 of them has no `{measured}` and is passed over)\n"
                )),
                several => out.push_str(&format!(
                    "({several} of them have no `{measured}` and are passed over)\n"
                )),
            }
        }
    }

    match until {
        None => {}
        Some(Ok(evaluation)) => {
            if evaluation.holds {
                out.push_str("its `until` already holds, so it would run in none of them:\n");
            } else {
                out.push_str(
                    "it would stop as soon as its `until` holds, which it does not yet:\n",
                );
            }
            for check in &evaluation.checks {
                condition_lines(&mut out, check, 1);
            }
        }
        Some(Err(error)) => out.push_str(&format!("its `until` cannot be evaluated: {error}\n")),
    }

    confirm_section(&mut out, rule.name.as_str(), confirm);
    condition_section(&mut out, condition);
    out.push_str(DRY_RUN_FOOTER);
    out
}

/// A duration to the nearest sensible unit, for "how long ago": `21d`.
fn rough(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        86_400.. => format!("{}d", seconds / 86_400),
        3600.. => format!("{}h", seconds / 3600),
        60.. => format!("{}m", seconds / 60),
        _ => format!("{seconds}s"),
    }
}

fn condition_lines(out: &mut String, check: &Check, depth: usize) {
    let mark = if check.holds { '✓' } else { '✗' };
    let colon = if check.parts.is_empty() { "" } else { ":" };
    out.push_str(&format!(
        "{}{mark} {}{colon}\n",
        "  ".repeat(depth),
        check.text
    ));
    for part in &check.parts {
        condition_lines(out, part, depth + 1);
    }
}

fn planned_command(out: &mut String, rule: &str, command: &CommandSpec) -> std::fmt::Result {
    writeln!(out, "rule `{rule}` would run:")?;
    writeln!(out, "  {}", command_line(command))?;
    if let Some(cwd) = &command.cwd {
        writeln!(out, "  in {}", cwd.display())?;
    }
    for (name, value) in &command.env {
        writeln!(out, "  with {name}={}", quote(OsStr::new(value)))?;
    }
    if let Some(timeout) = command.timeout {
        writeln!(out, "  for at most {}", duration(timeout))?;
    }
    Ok(())
}

fn planned_notification(
    out: &mut String,
    rule: &str,
    notification: &Notification,
) -> std::fmt::Result {
    writeln!(out, "rule `{rule}` would show a notification:")?;
    writeln!(out, "  title: {}", notification.title)?;
    writeln!(out, "  text: {}", notification.body)
}

/// The requests waiting for an answer, as of `now`, with times in `zone`.
pub fn pending(requests: &[&Request], now: Timestamp, zone: &TimeZone) -> String {
    if requests.is_empty() {
        return "Nothing is waiting for an answer.\n".to_owned();
    }
    let mut out = String::new();
    for request in requests {
        let rule = &request.rule;
        let left = Duration::try_from(request.deadline.duration_since(now)).unwrap_or_default();
        let deadline = request.deadline.to_zoned(zone.clone()).strftime("%H:%M");
        let argv: Vec<String> = request
            .command
            .argv
            .iter()
            .map(|word| quote(OsStr::new(word)))
            .collect();
        out.push_str(&format!(
            "rule `{rule}` asks to run, until {deadline} ({} left):\n  {}\n",
            rough(left),
            argv.join(" ")
        ));
        if let Some(cwd) = &request.command.cwd {
            out.push_str(&format!("  in {cwd}\n"));
        }
        for (name, value) in &request.command.env {
            out.push_str(&format!("  with {name}={}\n", quote(OsStr::new(value))));
        }
        if let Some(timeout) = request.command.timeout_ms {
            let timeout = duration(Duration::from_millis(timeout));
            out.push_str(&format!("  for at most {timeout}\n"));
        }
        if let Some(items) = &request.items {
            let noun = if items.len() == 1 { "item" } else { "items" };
            out.push_str(&format!("  in each of these {} {noun}:\n", items.len()));
            let width = items.iter().map(|item| item.path.len()).max().unwrap_or(0);
            for (position, item) in items.iter().enumerate() {
                out.push_str(&format!(
                    "  {:>2}. {:width$}  {}, modified {} ago\n",
                    position + 1,
                    item.path,
                    Bytes::new(item.size_bytes).approximately(),
                    rough(Duration::from_millis(item.age_ms)),
                ));
            }
        }
        out.push_str(&format!(
            "  answer with `nap confirm {rule}` or `nap skip {rule}`\n"
        ));
    }
    out
}

/// One line saying how a run went.
pub fn run_summary(record: &RunRecord) -> String {
    let rule = &record.rule;
    let took = duration(record.duration);
    if let Some(items) = &record.items {
        let count = items.len();
        let noun = if count == 1 { "item" } else { "items" };
        match &record.result {
            RunResult::Success if count == 0 => {
                return format!("rule `{rule}` found nothing to do ({took})");
            }
            RunResult::Success => {
                return format!("rule `{rule}` succeeded in {count} {noun} in {took}");
            }
            RunResult::ItemsFailed { failed } => {
                return format!("rule `{rule}` failed in {failed} of {count} {noun} after {took}");
            }
            RunResult::Interrupted => {
                return format!("rule `{rule}` was interrupted in item {count} after {took}");
            }
            _ => {}
        }
    }
    match &record.result {
        RunResult::Success => format!("rule `{rule}` succeeded in {took}"),
        RunResult::Failed { exit_code } => {
            format!("rule `{rule}` failed with exit code {exit_code} after {took}")
        }
        RunResult::Signaled { signal } => {
            format!("rule `{rule}` was killed by signal {signal} after {took}")
        }
        RunResult::TimedOut { timeout } => {
            format!(
                "rule `{rule}` timed out after {} and was stopped",
                duration(*timeout)
            )
        }
        RunResult::Interrupted => format!("rule `{rule}` was interrupted after {took}"),
        RunResult::Error { message } => format!("rule `{rule}` could not run: {message}"),
        RunResult::ItemsFailed { failed } => {
            format!("rule `{rule}` failed in {failed} items after {took}")
        }
        RunResult::Declined => format!("rule `{rule}` was not run: the answer was no"),
        RunResult::Unanswered => {
            format!("rule `{rule}` was not run: nobody answered within {took}")
        }
        RunResult::DryRun => format!("rule `{rule}` was not run"),
    }
}

/// One line per item of a `for-each` run: how it went, where, how long.
pub fn item_lines(record: &RunRecord) -> String {
    let Some(items) = &record.items else {
        return String::new();
    };
    let results: Vec<String> = items.iter().map(|item| result(&item.result)).collect();
    let width = results
        .iter()
        .map(|result| result.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for (item, result) in items.iter().zip(&results) {
        out.push_str(&format!(
            "  {result:width$}  {} ({})\n",
            item.path,
            duration(item.duration)
        ));
    }
    out
}

/// The history as a table, oldest run first, with times in `zone`.
pub fn history_table(records: &[&RunRecord], zone: &TimeZone) -> String {
    let rows: Vec<[String; 5]> = records
        .iter()
        .map(|record| {
            [
                record
                    .started_at
                    .to_zoned(zone.clone())
                    .strftime("%Y-%m-%d %H:%M:%S")
                    .to_string(),
                record.rule.to_string(),
                record.reason.as_str().to_owned(),
                duration(record.duration),
                outcome(record),
            ]
        })
        .collect();

    table(["WHEN", "RULE", "WHY", "TOOK", "RESULT"], &rows)
}

/// Rows under a header, each column as wide as its widest cell.
fn table<const N: usize>(header: [&str; N], rows: &[[String; N]]) -> String {
    let header = header.map(str::to_owned);
    let mut widths = header.each_ref().map(|title| title.chars().count());
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }

    let mut out = String::new();
    for row in std::iter::once(&header).chain(rows) {
        let mut line = String::new();
        for (cell, width) in row.iter().zip(widths) {
            // Writing to a `String` cannot fail.
            let _ = write!(line, "{cell:width$}  ");
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// One rule in `nap next`: when it last started and when it is next due.
#[derive(Debug, Clone, Copy)]
pub struct Upcoming<'a> {
    /// The rule.
    pub rule: &'a Rule,
    /// When it last started, from the history; `None` if it never ran.
    pub last_start: Option<Timestamp>,
    /// When it is next due.
    pub next: Next,
}

/// A trigger as it reads in a sentence: `every 6h`, `at 03:00`.
pub fn trigger(trigger: &Trigger) -> String {
    match trigger {
        Trigger::Every(interval) => format!("every {interval}"),
        Trigger::At(time) => format!("at {time}"),
        Trigger::Watch(paths) => {
            let paths: Vec<String> = paths.as_slice().iter().map(ToString::to_string).collect();
            format!("watch {}", paths.join(", "))
        }
        Trigger::Login => "login".to_owned(),
        Trigger::Manual => "manual".to_owned(),
    }
}

/// When each rule last ran and is next due, with times in `zone`.
pub fn next_table(rules: &[Upcoming<'_>], zone: &TimeZone) -> String {
    let time = |at: Timestamp| {
        at.to_zoned(zone.clone())
            .strftime("%Y-%m-%d %H:%M:%S")
            .to_string()
    };
    let rows: Vec<[String; 4]> = rules
        .iter()
        .map(|upcoming| {
            let next = match upcoming.next {
                Next::Now => "now".to_owned(),
                Next::At(at) => time(at),
                Next::OnChange => "on change".to_owned(),
                Next::AtLogin => "at login".to_owned(),
                Next::Manual => "only by `nap run`".to_owned(),
                Next::Unknown => "unknown".to_owned(),
            };
            let conditional = upcoming.rule.when.is_some()
                && !matches!(upcoming.next, Next::Manual | Next::Unknown);
            [
                upcoming.rule.name.to_string(),
                trigger(&upcoming.rule.trigger),
                upcoming.last_start.map_or_else(|| "never".to_owned(), time),
                if conditional {
                    format!("{next}, if `when` holds")
                } else {
                    next
                },
            ]
        })
        .collect();
    table(["RULE", "TRIGGER", "LAST RUN", "NEXT"], &rows)
}

/// The RESULT column of the history: how the run ended, with a count for a
/// run over several items.
fn outcome(record: &RunRecord) -> String {
    let Some(items) = &record.items else {
        return result(&record.result);
    };
    let count = items.len();
    let noun = if count == 1 { "item" } else { "items" };
    match &record.result {
        RunResult::Success if count == 0 => "ok (no items)".to_owned(),
        RunResult::Success => format!("ok ({count} {noun})"),
        RunResult::ItemsFailed { failed } => format!("{failed} of {count} {noun} failed"),
        RunResult::Interrupted => format!("interrupted in item {count}"),
        other => result(other),
    }
}

fn result(result: &RunResult) -> String {
    match result {
        RunResult::Success => "ok".to_owned(),
        RunResult::Failed { exit_code } => format!("exit code {exit_code}"),
        RunResult::Signaled { signal } => format!("killed by signal {signal}"),
        RunResult::TimedOut { timeout } => format!("timed out after {}", duration(*timeout)),
        RunResult::Interrupted => "interrupted".to_owned(),
        RunResult::Error { message } => format!("error: {message}"),
        RunResult::ItemsFailed { failed } => format!("{failed} items failed"),
        RunResult::Declined => "declined".to_owned(),
        RunResult::Unanswered => "unanswered".to_owned(),
        RunResult::DryRun => "dry run".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use crate::engine::{Candidate, ItemRecord, RunReason};

    use super::*;

    #[test]
    fn durations_read_naturally_at_every_scale() {
        let cases = [
            (0, "0ms"),
            (340, "340ms"),
            (999, "999ms"),
            (1000, "1s"),
            (1234, "1.2s"),
            (59_999, "59.9s"),
            (60_000, "1m"),
            (125_400, "2m 5s"),
            (5_400_000, "1h 30m"),
            (90_061_000, "1d 1h 1m 1s"),
        ];
        for (millis, expected) in cases {
            assert_eq!(duration(Duration::from_millis(millis)), expected);
        }
    }

    fn command() -> CommandSpec {
        CommandSpec {
            program: "cargo".into(),
            args: [
                "sweep",
                "--time",
                "14",
                "-r",
                "/home/nap/my code",
                "it's",
                "",
            ]
            .map(Into::into)
            .to_vec(),
            cwd: Some(PathBuf::from("/home/nap/code")),
            env: BTreeMap::from([
                ("NO_COLOR".to_owned(), "1".to_owned()),
                ("GREETING".to_owned(), "hi there".to_owned()),
            ]),
            timeout: Some(Duration::from_secs(1800)),
        }
    }

    #[test]
    fn command_lines_quote_only_what_needs_it() {
        assert_eq!(
            command_line(&command()),
            r"cargo sweep --time 14 -r '/home/nap/my code' 'it'\''s' ''"
        );
    }

    #[test]
    fn a_dry_run_lists_everything_about_the_command() {
        insta::assert_snapshot!(dry_run(
            "tidy",
            &[Planned::Exec(command())],
            Some(Duration::from_secs(7200)),
            None
        ));
    }

    #[test]
    fn a_dry_run_of_a_bare_command_is_short() {
        let bare = CommandSpec {
            program: "true".into(),
            args: vec![],
            cwd: None,
            env: BTreeMap::new(),
            timeout: None,
        };
        assert_eq!(
            dry_run("noop", &[Planned::Exec(bare)], None, None),
            "rule `noop` would run:\n  true\ndry run: nothing was run and nothing was recorded\n"
        );
    }

    #[test]
    fn a_dry_run_shows_the_notification() {
        let notification = Notification {
            title: "Nap".into(),
            body: "Disk is almost full".into(),
        };
        insta::assert_snapshot!(dry_run(
            "warn",
            &[Planned::Notify(notification)],
            None,
            None
        ));
    }

    /// A check for the text output, which reads only `text`, `holds` and
    /// `parts`; `kind` is a stand-in.
    fn check(text: &str, holds: bool, parts: Vec<Check>) -> Check {
        let kind = match text {
            "any of" => crate::engine::CheckKind::Any,
            "all of" => crate::engine::CheckKind::All,
            "not" => crate::engine::CheckKind::Not,
            _ => crate::engine::CheckKind::Power {
                power: crate::manifest::PowerSource::Ac,
                wanted: crate::manifest::PowerSource::Ac,
            },
        };
        Check {
            text: text.to_owned(),
            holds,
            kind,
            parts,
        }
    }

    #[test]
    fn a_dry_run_shows_each_part_of_the_condition() {
        let evaluation = Evaluation {
            holds: false,
            checks: vec![
                check(
                    "disk-free of `/home/nap` is 29.2GiB, wanted below 30GiB",
                    true,
                    vec![],
                ),
                check(
                    "any of",
                    false,
                    vec![
                        check("power is battery, wanted ac", false, vec![]),
                        check(
                            "not",
                            false,
                            vec![check("power is battery, wanted battery", true, vec![])],
                        ),
                    ],
                ),
            ],
        };
        insta::assert_snapshot!(dry_run(
            "tidy",
            &[Planned::Exec(command())],
            None,
            Some(&Ok(evaluation))
        ));
    }

    #[test]
    fn a_dry_run_says_when_the_condition_holds_or_cannot_be_evaluated() {
        let bare = || CommandSpec {
            program: "true".into(),
            args: vec![],
            cwd: None,
            env: BTreeMap::new(),
            timeout: None,
        };
        let holds = Evaluation {
            holds: true,
            checks: vec![check("power is ac, wanted ac", true, vec![])],
        };
        assert_eq!(
            dry_run("noop", &[Planned::Exec(bare())], None, Some(&Ok(holds))),
            "rule `noop` would run:\n  true\n\
             its `when` condition holds right now:\n  ✓ power is ac, wanted ac\n\
             `nap run` ignores `when`; the scheduler would run this rule right now\n\
             dry run: nothing was run and nothing was recorded\n"
        );

        let error = FactError {
            fact: "`power`".to_owned(),
            detail: "cannot run `pmset`".to_owned(),
        };
        assert_eq!(
            dry_run("noop", &[Planned::Exec(bare())], None, Some(&Err(error))),
            "rule `noop` would run:\n  true\n\
             its `when` condition cannot be evaluated: cannot read `power`: cannot run `pmset`\n\
             dry run: nothing was run and nothing was recorded\n"
        );
    }

    fn record(rule: &str, started_at: &str, millis: u64, result: RunResult) -> RunRecord {
        RunRecord {
            rule: rule.parse().unwrap(),
            started_at: started_at.parse().unwrap(),
            duration: Duration::from_millis(millis),
            reason: RunReason::Manual,
            result,
            items: None,
        }
    }

    fn item(path: &str, millis: u64, result: RunResult) -> ItemRecord {
        ItemRecord {
            path: path.to_owned(),
            duration: Duration::from_millis(millis),
            result,
        }
    }

    fn for_each_records() -> Vec<RunRecord> {
        let with = |result, items| RunRecord {
            items: Some(items),
            ..record(
                "reclaim-rust-targets",
                "2026-11-28T18:22:03Z",
                83_400,
                result,
            )
        };
        vec![
            with(
                RunResult::Success,
                vec![
                    item("/home/nap/code/big", 61_000, RunResult::Success),
                    item("/home/nap/code/large", 22_400, RunResult::Success),
                ],
            ),
            with(RunResult::Success, vec![]),
            with(
                RunResult::Success,
                vec![item("/home/nap/code/big", 61_000, RunResult::Success)],
            ),
            with(
                RunResult::ItemsFailed { failed: 2 },
                vec![
                    item(
                        "/home/nap/code/broken",
                        30,
                        RunResult::Failed { exit_code: 101 },
                    ),
                    item("/home/nap/code/big", 61_000, RunResult::Success),
                    item(
                        "/home/nap/code/stuck",
                        600_000,
                        RunResult::TimedOut {
                            timeout: Duration::from_secs(600),
                        },
                    ),
                ],
            ),
            with(
                RunResult::Interrupted,
                vec![
                    item("/home/nap/code/big", 61_000, RunResult::Success),
                    item("/home/nap/code/large", 2_000, RunResult::Interrupted),
                ],
            ),
            with(
                RunResult::Error {
                    message: "cannot search `/home/nap/code`: Permission denied".into(),
                },
                vec![],
            ),
        ]
    }

    #[test]
    fn for_each_runs_are_summarised_with_their_item_counts() {
        let records = for_each_records();
        let lines: Vec<String> = records.iter().map(run_summary).collect();
        insta::assert_snapshot!(lines.join("\n"));
    }

    #[test]
    fn for_each_runs_show_a_count_in_the_history() {
        let records = for_each_records();
        let records: Vec<&RunRecord> = records.iter().collect();
        insta::assert_snapshot!(history_table(&records, &TimeZone::UTC));
    }

    #[test]
    fn each_item_of_a_run_gets_a_line() {
        insta::assert_snapshot!(item_lines(&for_each_records()[3]));
        assert_eq!(item_lines(&records()[0]), "");
    }

    fn for_each_rule(for_each: &str) -> Rule {
        let text = format!(
            "[[rule]]\nname = \"reclaim-rust-targets\"\ntrigger = \"manual\"\nfor-each = {{ {for_each} }}\n\
             action = {{ exec = [\"cargo\", \"clean\"], timeout = \"10m\" }}\n"
        );
        crate::manifest::load_str("nap.toml", text)
            .unwrap()
            .into_config()
            .rules
            .remove(0)
    }

    fn candidate(name: &str, gib: u64, days: u64) -> Candidate {
        Candidate {
            path: PathBuf::from(format!("/home/nap/code/{name}")),
            size: crate::manifest::Bytes::new(gib << 30),
            age: Duration::from_secs(days * 86_400),
        }
    }

    fn clean() -> CommandSpec {
        CommandSpec {
            program: "cargo".into(),
            args: vec!["clean".into()],
            cwd: None,
            env: BTreeMap::new(),
            timeout: Some(Duration::from_secs(600)),
        }
    }

    const FULL: &str = r#"dir = { under = "~/code", containing = "Cargo.toml" }, measure = "target",
        where = { size = { above = "1GiB" } }, first = "largest", until = { disk-free = { above = "50GiB" } }"#;

    #[test]
    fn a_for_each_dry_run_lists_the_items_in_order() {
        let rule = for_each_rule(FULL);
        let selection = Ok(Selection {
            found: 12,
            unmeasured: 3,
            selected: vec![
                candidate("big", 9, 21),
                candidate("a-much-longer-name", 6, 40),
                candidate("medium", 4, 15),
            ],
        });
        let until = Ok(Evaluation {
            holds: false,
            checks: vec![check(
                "disk-free of `/home/nap` is 22.5GiB, wanted above 50GiB",
                false,
                vec![],
            )],
        });
        let when = Ok(Evaluation {
            holds: true,
            checks: vec![check(
                "disk-free of `/home/nap` is 22.5GiB, wanted below 30GiB",
                true,
                vec![],
            )],
        });
        let for_each = rule.for_each.as_ref().unwrap();
        insta::assert_snapshot!(dry_run_for_each(
            &rule,
            for_each,
            &clean(),
            &selection,
            Some(&until),
            Some(Duration::from_secs(3600)),
            Some(&when)
        ));
    }

    #[test]
    fn a_for_each_dry_run_says_when_nothing_would_run() {
        let rule = for_each_rule(FULL);
        let for_each = rule.for_each.as_ref().unwrap();

        let none = Ok(Selection {
            found: 12,
            unmeasured: 0,
            selected: vec![],
        });
        let text = dry_run_for_each(&rule, for_each, &clean(), &none, None, None, None);
        assert!(
            text.contains(
                "none of the 12 directories under `~/code` containing `Cargo.toml` match\n"
            ),
            "{text}"
        );

        let some = Ok(Selection {
            found: 1,
            unmeasured: 0,
            selected: vec![candidate("big", 9, 21)],
        });
        let holds = Ok(Evaluation {
            holds: true,
            checks: vec![check(
                "disk-free of `/home/nap` is 80.0GiB, wanted above 50GiB",
                true,
                vec![],
            )],
        });
        let text = dry_run_for_each(&rule, for_each, &clean(), &some, Some(&holds), None, None);
        assert!(
            text.contains(
                "1 of 1 directory under `~/code` containing `Cargo.toml` match, largest first:\n"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "its `until` already holds, so it would run in none of them:\n  ✓ disk-free"
            ),
            "{text}"
        );

        let error = Err(ItemError {
            action: "search `/home/nap/code`".into(),
            detail: "Permission denied".into(),
        });
        let text = dry_run_for_each(&rule, for_each, &clean(), &error, None, None, None);
        assert!(
            text.contains(
                "its items cannot be found: cannot search `/home/nap/code`: Permission denied\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn ages_are_rounded_down_to_one_unit() {
        let cases = [
            (0, "0s"),
            (59, "59s"),
            (60, "1m"),
            (3599, "59m"),
            (3600, "1h"),
            (86_399, "23h"),
            (86_400 * 21 + 5, "21d"),
        ];
        for (seconds, expected) in cases {
            assert_eq!(rough(Duration::from_secs(seconds)), expected);
        }
    }

    fn records() -> Vec<RunRecord> {
        vec![
            record(
                "reclaim-rust-targets",
                "2026-11-28T18:22:03Z",
                83_400,
                RunResult::Success,
            ),
            record(
                "tidy",
                "2026-11-28T23:30:00Z",
                340,
                RunResult::Failed { exit_code: 2 },
            ),
            record(
                "tidy",
                "2026-11-29T00:00:10Z",
                1250,
                RunResult::Signaled { signal: 9 },
            ),
            record(
                "reclaim-rust-targets",
                "2026-11-29T06:00:00Z",
                1_805_020,
                RunResult::TimedOut {
                    timeout: Duration::from_secs(1800),
                },
            ),
            record("tidy", "2026-11-29T07:00:00Z", 4000, RunResult::Interrupted),
            record(
                "hello",
                "2026-11-29T08:00:00Z",
                12,
                RunResult::Error {
                    message: "cannot start `nope`: No such file or directory (os error 2)".into(),
                },
            ),
        ]
    }

    #[test]
    fn history_is_an_aligned_table_in_local_time() {
        let records = records();
        let records: Vec<&RunRecord> = records.iter().collect();
        // One hour ahead of UTC: the second run lands on the next day.
        let zone = TimeZone::fixed(jiff::tz::offset(1));
        insta::assert_snapshot!(history_table(&records, &zone));
    }

    #[test]
    fn every_result_has_a_summary_line() {
        let lines: Vec<String> = records().iter().map(run_summary).collect();
        insta::assert_snapshot!(lines.join("\n"));
    }

    #[test]
    fn next_shows_each_rule_with_its_trigger_last_run_and_next_time() {
        let text = r#"
[[rule]]
name = "reclaim-rust-targets"
trigger = { every = "6h" }
when = { power = "ac" }
action = { exec = ["true"] }

[[rule]]
name = "nightly"
trigger = { at = "03:00" }
action = { exec = ["true"] }

[[rule]]
name = "inbox"
trigger = { watch = ["~/Downloads", "/tmp/inbox"] }
when = { power = "ac" }
action = { exec = ["true"] }

[[rule]]
name = "hello"
trigger = "login"
action = { notify = "hi" }

[[rule]]
name = "tidy"
trigger = "manual"
when = { power = "ac" }
action = { exec = ["true"] }
"#;
        let rules = crate::manifest::load_str("nap.toml", text)
            .unwrap()
            .into_config()
            .rules;
        let time = |text: &str| text.parse::<Timestamp>().unwrap();
        let next = [
            Next::At(time("2026-11-28T16:00:00Z")),
            Next::Now,
            Next::OnChange,
            Next::AtLogin,
            Next::Manual,
        ];
        let upcoming: Vec<Upcoming<'_>> = rules
            .iter()
            .zip(next)
            .enumerate()
            .map(|(index, (rule, next))| Upcoming {
                rule,
                last_start: (index == 0).then(|| time("2026-11-28T10:00:00Z")),
                next,
            })
            .collect();
        insta::assert_snapshot!(next_table(&upcoming, &TimeZone::UTC));
        insta::assert_snapshot!(json::next(time("2026-11-28T12:00:00Z"), &upcoming));
    }
}
